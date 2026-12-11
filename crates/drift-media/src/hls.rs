mod live;

use crate::segments::{self, Encryption, Manifest, Part, same_origin_link};
use drift_core::{CancellationToken, Error, Result};
use drift_http::{HttpClient, filename};
use hls_m3u8::{
    MasterPlaylist, MediaPlaylist,
    tags::{ExtXKey, VariantStream},
    types::{ByteRange, DecryptionKey, EncryptionMethod, KeyFormat},
};
use std::path::{Path, PathBuf};
use url::Url;

const MAX_SEGMENTS: usize = 10_000;

pub fn is_playlist(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.path().to_ascii_lowercase().ends_with(".m3u8")
}

pub fn checkpointed_bytes(stage: &Path) -> std::io::Result<u64> {
    live::checkpointed_bytes(stage).or_else(|_| segments::checkpointed_bytes(stage, "hls"))
}

pub async fn download(
    client: &HttpClient,
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    let (mut base, mut text) = segments::fetch_manifest(client, url.clone(), stop).await?;
    reject_protection(&text)?;
    if text
        .lines()
        .any(|line| line.starts_with("#EXT-X-STREAM-INF:"))
    {
        let master = MasterPlaylist::try_from(text.as_str()).map_err(|_| invalid_playlist())?;
        let selected = master
            .variant_streams
            .iter()
            .filter_map(|stream| match stream {
                VariantStream::ExtXStreamInf {
                    uri,
                    audio: None,
                    stream_data,
                    ..
                } if stream_data.video().is_none() => Some((
                    stream_data
                        .average_bandwidth()
                        .unwrap_or_else(|| stream_data.bandwidth()),
                    uri,
                )),
                _ => None,
            })
            .max_by_key(|(rate, _)| *rate)
            .ok_or_else(|| {
                Error::Message(
                    "No HLS variant with a combined audio and video stream is available.".into(),
                )
            })?;
        let variant = same_origin_link(&base, selected.1)?;
        (base, text) = segments::fetch_manifest(client, variant, stop).await?;
        reject_protection(&text)?;
    }
    let playlist = parse_playlist(&text)?;
    let original_name = filename(url, None);
    let stem = original_name
        .rsplit_once('.')
        .map_or(original_name.as_str(), |(name, _)| name);
    if !playlist.has_end_list || live::has_capture(stage, &base) {
        drop(playlist);
        return live::capture(client, (base, text), stage, stop, stem, (report, advance)).await;
    }
    let MediaParts {
        init,
        mut parts,
        extension,
    } = media_parts(&base, &text, &playlist)?;
    let name = format!("{stem}.{extension}");
    if let Some(init) = init {
        parts.insert(0, init);
    }
    Manifest {
        kind: "hls",
        url: &base,
        text: &text,
    }
    .save(client, stage, stop, &name, parts, (report, advance))
    .await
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
