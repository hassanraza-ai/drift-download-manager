use drift_core::{CancellationToken, Error, Result, validate_url};
use drift_http::{HttpClient, bounds, filename, identity_encoding, length};
use drift_store::prepare_stage;
use hls_m3u8::{MasterPlaylist, MediaPlaylist, tags::VariantStream, types::ByteRange};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};
use url::Url;

const MAX_PLAYLIST_BYTES: usize = 1024 * 1024;
const MAX_SEGMENTS: usize = 10_000;

pub fn is_playlist(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.path().to_ascii_lowercase().ends_with(".m3u8")
}

#[derive(PartialEq)]
struct Part {
    url: Url,
    range: Option<(u64, u64)>,
}

pub async fn download(
    client: &HttpClient,
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    let (mut base, mut text) = fetch_playlist(client, url.clone(), stop).await?;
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
        (base, text) = fetch_playlist(client, variant, stop).await?;
    }
    let (parts, extension) = media_parts(&base, &text)?;
    let original_name = filename(url, None);
    let stem = original_name
        .rsplit_once('.')
        .map_or(original_name.as_str(), |(name, _)| name);
    let name = format!("{stem}.{extension}");
    prepare_stage(stage)?;
    let path = stage.join("hls-output");
    let mut file = File::create(&path)?;
    let total = parts.iter().try_fold(0_u64, |total, part| {
        let (start, end) = part.range?;
        total.checked_add(end - start + 1)
    });
    report(&name, total, 0);
    for part in parts {
        let (_, mut response) = client
            .request_same_origin(part.url, part.range, stop)
            .await?;
        let status = response.status().as_u16();
        let headers = response.headers();
        if !identity_encoding(headers) || !matches!(status, 200 | 206) {
            return Err(Error::Message(format!(
                "The HLS segment returned an unsupported response (HTTP {status})."
            )));
        }
        let mut remaining = if let Some((start, end)) = part.range {
            if status != 206
                || !bounds(headers).is_some_and(|(first, last, total)| {
                    first == start && last == end && end < total
                })
            {
                return Err(Error::RangeMismatch);
            }
            Some(end - start + 1)
        } else {
            if status != 200 {
                return Err(Error::RangeMismatch);
            }
            length(headers)
        };
        let mut wrote = false;
        while let Some(chunk) = response.chunk(stop).await? {
            if let Some(bytes) = &mut remaining {
                *bytes = bytes
                    .checked_sub(chunk.len() as u64)
                    .ok_or(Error::RangeMismatch)?;
            }
            file.write_all(&chunk)?;
            advance(chunk.len() as u64);
            wrote = true;
        }
        if !wrote || remaining.is_some_and(|bytes| bytes != 0) {
            return Err(Error::Transient("An HLS segment was incomplete.".into()));
        }
    }
    file.sync_data()?;
    Ok(path)
}

async fn fetch_playlist(
    client: &HttpClient,
    url: Url,
    stop: &CancellationToken,
) -> Result<(Url, String)> {
    let (url, mut response) = client.request_same_origin(url, None, stop).await?;
    if response.status().as_u16() != 200 || !identity_encoding(response.headers()) {
        return Err(Error::Message(format!(
            "Could not read the HLS playlist (HTTP {}).",
            response.status().as_u16()
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk(stop).await? {
        if bytes.len() + chunk.len() > MAX_PLAYLIST_BYTES {
            return Err(Error::Message("The HLS playlist exceeds 1 MiB.".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(bytes).map_err(|_| invalid_playlist())?;
    reject_protection(&text)?;
    Ok((url, text))
}

fn reject_protection(text: &str) -> Result<()> {
    for line in text.lines() {
        if line.starts_with("#EXT-X-SESSION-KEY:")
            || line
                .strip_prefix("#EXT-X-KEY:")
                .is_some_and(|value| value.trim() != "METHOD=NONE")
        {
            return Err(Error::Message(
                "This HLS playlist is encrypted or protected.".into(),
            ));
        }
    }
    Ok(())
}

fn media_parts(base: &Url, text: &str) -> Result<(Vec<Part>, &'static str)> {
    let playlist = MediaPlaylist::try_from(text).map_err(|_| invalid_playlist())?;
    if !playlist.has_end_list {
        return Err(Error::Message(
            "Open a completed HLS playlist with an end marker.".into(),
        ));
    }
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
        .filter_map(|line| line.strip_prefix("#EXT-X-BYTERANGE:"));
    let mut previous: Option<(Url, u64)> = None;
    for segment in playlist.segments.values() {
        if segment.has_discontinuity || segment.keys.iter().any(|key| key.is_some()) {
            return Err(Error::Message(
                "This playlist requires HLS discontinuity or encryption support.".into(),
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
        let part = make_part(base, segment.uri(), range)?;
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
    let extension = if let Some(init) = init {
        segments.insert(0, init);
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
    Ok((segments, extension))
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
    Ok(Part { url, range })
}

fn same_origin_link(base: &Url, uri: &str) -> Result<Url> {
    let url = base.join(uri).map_err(|_| invalid_playlist())?;
    let mut url = validate_url(url.as_str()).map_err(|_| invalid_playlist())?;
    if url.origin() != base.origin() {
        return Err(Error::Message(
            "The HLS playlist links to another origin.".into(),
        ));
    }
    url.set_fragment(None);
    Ok(url)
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
}
