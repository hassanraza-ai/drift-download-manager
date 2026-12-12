mod live;

use crate::segments::{self, Encryption, Manifest, Part, same_origin_link};
use drift_core::{CancellationToken, Error, Result};
use drift_http::{HttpClient, filename};
use hls_m3u8::{
    MasterPlaylist, MediaPlaylist,
    tags::{ExtXKey, VariantStream},
    types::{ByteRange, DecryptionKey, EncryptionMethod, KeyFormat, MediaType},
};
use std::{
    num::NonZeroU16,
    path::{Path, PathBuf},
};
use url::Url;

const MAX_SEGMENTS: usize = 10_000;

pub fn is_playlist(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.path().to_ascii_lowercase().ends_with(".m3u8")
}

pub fn checkpointed_bytes(stage: &Path) -> std::io::Result<u64> {
    live::checkpointed_bytes(stage).or_else(|_| {
        segments::checkpointed_bytes(stage, "hls").map(|bytes| {
            bytes.saturating_add(
                segments::checkpointed_bytes(stage, "hls-audio").unwrap_or_default(),
            )
        })
    })
}

pub struct LiveControl<'a> {
    pub save: &'a CancellationToken,
    pub ready: &'a (dyn Fn() + Sync),
}

pub struct Selection<'a> {
    pub live: LiveControl<'a>,
    pub video_height: Option<NonZeroU16>,
}

pub async fn download(
    client: &HttpClient,
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    selection: Selection<'_>,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    let (mut base, mut text) = segments::fetch_manifest(client, url.clone(), stop).await?;
    reject_protection(&text)?;
    let mut audio_url = None;
    if text
        .lines()
        .any(|line| line.starts_with("#EXT-X-STREAM-INF:"))
    {
        let (variant, audio) = select_variant(&base, &text, selection.video_height)?;
        audio_url = audio;
        (base, text) = segments::fetch_manifest(client, variant, stop).await?;
        reject_protection(&text)?;
    }
    let playlist = parse_playlist(&text)?;
    let original_name = filename(url, None);
    let stem = original_name
        .rsplit_once('.')
        .map_or(original_name.as_str(), |(name, _)| name);
    if !playlist.has_end_list || live::has_capture(stage, &base) {
        if audio_url.is_some() {
            return Err(Error::Message(
                "The live HLS stream has a separate audio rendition.".into(),
            ));
        }
        drop(playlist);
        return live::capture(
            client,
            (base, text),
            stage,
            (stop, selection.live),
            stem,
            (report, advance),
        )
        .await;
    }
    let media = media_parts(&base, &text, &playlist)?;
    let expected = playlist.duration().as_secs_f64();
    let format = media.format();
    let extension = if audio_url.is_some() {
        "mp4"
    } else {
        media.extension
    };
    let name = format!("{stem}.{extension}");
    let audio = match audio_url {
        Some(url) => {
            let (url, text) = segments::fetch_manifest(client, url, stop).await?;
            reject_protection(&text)?;
            let audio = parse_playlist(&text)?;
            if !audio.has_end_list {
                return Err(Error::Message(
                    "The HLS audio rendition is still live.".into(),
                ));
            }
            let parts = media_parts(&url, &text, &audio)?;
            drop(audio);
            Some((url, text, parts))
        }
        None => None,
    };
    let output = Manifest {
        kind: "hls",
        url: &base,
        text: &text,
    }
    .save(
        client,
        stage,
        stop,
        &name,
        media.into_parts(),
        (
            |name: &str, total, bytes| {
                report(name, if audio.is_some() { None } else { total }, bytes)
            },
            &advance,
        ),
    )
    .await?;
    if let Some((url, text, parts)) = audio {
        let audio_format = parts.format();
        let offset = output.metadata()?.len();
        let audio = Manifest {
            kind: "hls-audio",
            url: &url,
            text: &text,
        }
        .save(
            client,
            stage,
            stop,
            &name,
            parts.into_parts(),
            (
                |name: &str, total: Option<u64>, bytes: u64| {
                    report(
                        name,
                        total.and_then(|n| n.checked_add(offset)),
                        bytes.saturating_add(offset),
                    )
                },
                &advance,
            ),
        )
        .await?;
        let merged = crate::mux(
            (&output, format),
            (&audio, audio_format),
            stage,
            stop,
            Some(expected),
        )
        .await?;
        let bytes = merged.metadata()?.len();
        report(&name, Some(bytes), bytes);
        return Ok(merged);
    }
    Ok(output)
}

fn select_variant(
    base: &Url,
    text: &str,
    height: Option<NonZeroU16>,
) -> Result<(Url, Option<Url>)> {
    let master = MasterPlaylist::try_from(text).map_err(|_| invalid_playlist())?;
    let (_, video, group) = master
        .variant_streams
        .iter()
        .filter_map(|stream| match stream {
            VariantStream::ExtXStreamInf {
                uri,
                audio,
                stream_data,
                ..
            } if stream_data.video().is_none() => Some((
                crate::quality_rank(
                    stream_data
                        .resolution()
                        .and_then(|size| u16::try_from(size.height()).ok()),
                    stream_data
                        .average_bandwidth()
                        .unwrap_or_else(|| stream_data.bandwidth()),
                    height,
                ),
                uri,
                audio,
            )),
            _ => None,
        })
        .max_by_key(|(rate, _, _)| *rate)
        .ok_or_else(|| Error::Message("This HLS manifest has no supported variant.".into()))?;
    let audio = match group {
        Some(group) => {
            let mut renditions = master
                .media
                .iter()
                .filter(|item| item.media_type == MediaType::Audio && item.group_id() == group);
            let first = renditions.next().ok_or_else(invalid_playlist)?;
            let chosen = std::iter::once(first)
                .chain(renditions)
                .fold(first, |best, item| {
                    if (item.is_default, item.is_autoselect) > (best.is_default, best.is_autoselect)
                    {
                        item
                    } else {
                        best
                    }
                });
            chosen
                .uri()
                .map(|uri| same_origin_link(base, uri))
                .transpose()?
        }
        None => None,
    };
    Ok((same_origin_link(base, video)?, audio))
}

fn reject_protection(text: &str) -> Result<()> {
    for line in text.lines().map(str::trim) {
        let Some(value) = line
            .strip_prefix("#EXT-X-KEY:")
            .or_else(|| line.strip_prefix("#EXT-X-SESSION-KEY:"))
        else {
            continue;
        };
        let value = format!("#EXT-X-KEY:{value}");
        let key = ExtXKey::try_from(value.as_str()).map_err(|_| protected_playlist())?;
        if key.0.as_ref().is_some_and(|key| !supported_key(key)) {
            return Err(protected_playlist());
        }
    }
    Ok(())
}

fn supported_key(key: &DecryptionKey<'_>) -> bool {
    key.method == EncryptionMethod::Aes128 && matches!(key.format, None | Some(KeyFormat::Identity))
}

fn protected_playlist() -> Error {
    Error::Message("This HLS playlist uses unsupported content protection.".into())
}

fn validate_playlist_bounds(text: &str) -> Result<()> {
    let mut segments = 0;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if !line.starts_with('#') {
            segments += 1;
            if segments > MAX_SEGMENTS {
                return Err(invalid_playlist());
            }
        } else if let Some(sequence) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            if sequence
                .trim()
                .parse::<usize>()
                .ok()
                .is_none_or(|value| value > usize::MAX - MAX_SEGMENTS)
            {
                return Err(invalid_playlist());
            }
        } else if let Some(range) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            validate_byte_range(range)?;
        } else if let Some(map) = line.strip_prefix("#EXT-X-MAP:") {
            let mut quoted = false;
            for attribute in map.split(|character| {
                if character == '"' {
                    quoted = !quoted;
                }
                character == ',' && !quoted
            }) {
                if let Some(("BYTERANGE", range)) = attribute.trim().split_once('=') {
                    validate_byte_range(range.trim_matches('"'))?;
                }
            }
        }
    }
    Ok(())
}

fn validate_byte_range(range: &str) -> Result<()> {
    let (length, offset) = range.trim().split_once('@').unwrap_or((range.trim(), "0"));
    let length = length.parse::<usize>().map_err(|_| invalid_playlist())?;
    let offset = offset.parse::<usize>().map_err(|_| invalid_playlist())?;
    if length == 0 || offset.checked_add(length).is_none() {
        return Err(Error::RangeMismatch);
    }
    Ok(())
}

fn parse_playlist(text: &str) -> Result<MediaPlaylist<'_>> {
    validate_playlist_bounds(text)?;
    MediaPlaylist::try_from(text).map_err(|_| invalid_playlist())
}

struct MediaParts {
    init: Option<Part>,
    parts: Vec<Part>,
    extension: &'static str,
}

impl MediaParts {
    fn format(&self) -> &'static str {
        match self.extension {
            "mp4" => "mov",
            "aac" => "aac",
            _ => "mpegts",
        }
    }

    fn into_parts(mut self) -> Vec<Part> {
        if let Some(init) = self.init {
            self.parts.insert(0, init);
        }
        self.parts
    }
}

fn media_parts(base: &Url, text: &str, playlist: &MediaPlaylist<'_>) -> Result<MediaParts> {
    if playlist.has_i_frames_only
        || playlist.segments.is_empty()
        || playlist.segments.num_elements() > MAX_SEGMENTS
    {
        return Err(invalid_playlist());
    }
    let mut init = None;
    let mut segments = Vec::with_capacity(playlist.segments.num_elements() + 1);
    // The parser fills implicit offsets. Retain which offsets were omitted so we can
    // enforce the requirement that the previous range belongs to the same resource.
    let mut ranges = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("#EXT-X-BYTERANGE:"));
    let mut previous: Option<(Url, u64)> = None;
    for segment in playlist.segments.values() {
        if segment.has_discontinuity {
            return Err(Error::Message(
                "This HLS playlist contains discontinuities.".into(),
            ));
        }
        if let Some(map) = &segment.map {
            let part = make_part(base, map.uri(), map.range())?;
            if init.as_ref().is_some_and(|prior| *prior != part)
                || init.is_none() && !segments.is_empty()
            {
                return Err(Error::Message(
                    "This HLS playlist changes its initialization segment.".into(),
                ));
            }
            init = Some(part);
        }
        let range = segment.byte_range.as_ref().map(|range| **range);
        let mut part = make_part(base, segment.uri(), range)?;
        let mut keys = segment.keys.iter().filter_map(|key| key.0.as_ref());
        if let Some(key) = keys.next() {
            if keys.next().is_some() || !supported_key(key) {
                return Err(protected_playlist());
            }
            part.encryption = Some(Encryption {
                uri: same_origin_link(base, key.uri())?,
                iv: key
                    .iv
                    .to_u128()
                    .unwrap_or(segment.number() as u128)
                    .to_be_bytes(),
            });
        }
        if let Some((start, end)) = part.range {
            let declared = ranges.next().ok_or(Error::RangeMismatch)?;
            if !declared.contains('@')
                && !previous
                    .as_ref()
                    .is_some_and(|(url, offset)| url == &part.url && *offset == start)
            {
                return Err(Error::RangeMismatch);
            }
            previous = Some((part.url.clone(), end + 1));
        } else {
            previous = None;
        }
        segments.push(part);
    }
    if ranges.next().is_some() {
        return Err(Error::RangeMismatch);
    }
    let extension = if init.is_some() {
        if text
            .lines()
            .map(str::trim)
            .any(|line| line.starts_with("#EXT-X-KEY:") && line != "#EXT-X-KEY:METHOD=NONE")
        {
            return Err(Error::Message(
                "This HLS playlist uses encrypted fragmented MP4.".into(),
            ));
        }
        "mp4"
    } else if segments
        .iter()
        .all(|part| part.url.path().to_ascii_lowercase().ends_with(".ts"))
    {
        "ts"
    } else if segments
        .iter()
        .all(|part| part.url.path().to_ascii_lowercase().ends_with(".aac"))
    {
        "aac"
    } else {
        return Err(Error::Message(
            "This HLS playlist uses an unsupported segment format.".into(),
        ));
    };
    Ok(MediaParts {
        init,
        parts: segments,
        extension,
    })
}

fn make_part(base: &Url, uri: &str, range: Option<ByteRange>) -> Result<Part> {
    let url = same_origin_link(base, uri)?;
    let range = range
        .map(|range| {
            let start = range
                .start()
                .map(|value| value as u64)
                .ok_or(Error::RangeMismatch)?;
            let end = start
                .checked_add(range.len() as u64)
                .filter(|end| *end > start)
                .ok_or(Error::RangeMismatch)?;
            Ok::<_, Error>((start, end - 1))
        })
        .transpose()?;
    Ok(Part {
        url,
        range,
        encryption: None,
    })
}

fn invalid_playlist() -> Error {
    Error::Message("The HLS playlist is invalid or uses unsupported tags.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_rejects_protected_playlists_and_cross_origin_segments() {
        assert!(reject_protection("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"key\"").is_err());
        assert!(reject_protection("#EXT-X-KEY:METHOD=NONE").is_ok());
        let base = Url::parse("https://example.test/video/index.m3u8").unwrap();
        assert!(same_origin_link(&base, "http://example.test/clear.ts").is_err());
        assert!(same_origin_link(&base, "https://another.test/video.ts").is_err());
        assert!(same_origin_link(&base, "file:///video.ts").is_err());
        assert!(same_origin_link(&base, "part.ts").is_ok());
    }

    #[test]
    fn hls_selects_the_default_audio_rendition() {
        let base = Url::parse("https://example.test/media/index.m3u8").unwrap();
        let master = r#"#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",NAME="Other",URI="other.m3u8"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="sound",NAME="Default",DEFAULT=YES,AUTOSELECT=YES,URI="audio.m3u8"
#EXT-X-STREAM-INF:BANDWIDTH=640000,AUDIO="sound"
video.m3u8
"#;
        let (video, audio) = select_variant(&base, master, None).unwrap();
        assert_eq!(video.path(), "/media/video.m3u8");
        assert_eq!(audio.unwrap().path(), "/media/audio.m3u8");
    }

    #[test]
    fn hls_bounds_reject_offsets_that_could_overflow_during_parsing() {
        assert!(
            validate_playlist_bounds(&format!("#EXT-X-MEDIA-SEQUENCE:{}", usize::MAX)).is_err()
        );
        assert!(validate_playlist_bounds(&format!("#EXT-X-BYTERANGE:2@{}", usize::MAX)).is_err());
        assert!(
            validate_playlist_bounds(&format!(
                "#EXT-X-MAP:URI=\"x\",BYTERANGE=\"2@{}\"",
                usize::MAX
            ))
            .is_err()
        );
    }
}
