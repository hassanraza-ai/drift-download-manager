use aws_lc_rs::{
    cipher::{AES_128, DecryptionContext, StreamingDecryptingKey, UnboundCipherKey},
    digest::{Context, SHA256},
    iv::FixedLength,
};
use drift_core::{CancellationToken, Error, Result, validate_url};
use drift_http::{HttpClient, bounds, filename, identity_encoding, length};
use drift_store::{prepare_stage, read_json, write_json};
use hls_m3u8::{
    MasterPlaylist, MediaPlaylist,
    tags::{ExtXKey, VariantStream},
    types::{ByteRange, DecryptionKey, EncryptionMethod, KeyFormat},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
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
    encryption: Option<Encryption>,
}

#[derive(PartialEq)]
struct Encryption {
    uri: Url,
    iv: [u8; 16],
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    playlist: [u8; 32],
    parts: usize,
    bytes: u64,
}

fn open_output(stage: &Path, url: &Url, text: &str, parts: usize) -> Result<(File, Checkpoint)> {
    let mut digest = Context::new(&SHA256);
    digest.update(url.as_str().as_bytes());
    digest.update(b"\0");
    digest.update(text.as_bytes());
    let playlist = digest
        .finish()
        .as_ref()
        .try_into()
        .expect("SHA-256 digest length");
    let output = stage.join("hls-output");
    let saved = read_json::<Checkpoint>(&stage.join("hls-checkpoint.json")).ok();
    if let Some(checkpoint) = saved
        && checkpoint.playlist == playlist
        && (1..=parts).contains(&checkpoint.parts)
        && checkpoint.bytes > 0
        && let Ok(mut file) = OpenOptions::new().write(true).open(&output)
        && file.metadata()?.len() >= checkpoint.bytes
    {
        file.set_len(checkpoint.bytes)?;
        file.seek(SeekFrom::Start(checkpoint.bytes))?;
        return Ok((file, checkpoint));
    }
    match fs::remove_file(stage.join("hls-checkpoint.json")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let file = File::create(output)?;
    Ok((
        file,
        Checkpoint {
            playlist,
            parts: 0,
            bytes: 0,
        },
    ))
}

pub fn checkpointed_bytes(stage: &Path) -> io::Result<u64> {
    let checkpoint: Checkpoint = read_json(&stage.join("hls-checkpoint.json"))?;
    if fs::metadata(stage.join("hls-output"))?.len() < checkpoint.bytes {
        return Err(io::Error::other("HLS staging file is too short."));
    }
    Ok(checkpoint.bytes)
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
    let (mut file, mut checkpoint) = open_output(stage, &base, &text, parts.len())?;
    let total = parts.iter().try_fold(0_u64, |total, part| {
        if part.encryption.is_some() {
            return None;
        }
        let (start, end) = part.range?;
        total.checked_add(end - start + 1)
    });
    report(&name, total, checkpoint.bytes);
    let mut keys = HashMap::<Url, [u8; 16]>::new();
    let mut output = Vec::new();
    for part in parts.into_iter().skip(checkpoint.parts) {
        let mut decrypt = match part.encryption {
            Some(Encryption { uri, iv }) => {
                let key = match keys.entry(uri) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let key = fetch_key(client, entry.key().clone(), stop).await?;
                        entry.insert(key)
                    }
                };
                let key = UnboundCipherKey::new(&AES_128, key).map_err(|_| invalid_encryption())?;
                let iv = DecryptionContext::Iv128(FixedLength::from(&iv));
                Some(StreamingDecryptingKey::cbc_pkcs7(key, iv).map_err(|_| invalid_encryption())?)
            }
            None => None,
        };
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
            let bytes = if let Some(decrypt) = decrypt.as_mut() {
                output.resize(chunk.len() + AES_128.block_len(), 0);
                let written = decrypt
                    .update(&chunk, &mut output)
                    .map_err(|_| invalid_encryption())?
                    .written()
                    .len();
                &output[..written]
            } else {
                &chunk
            };
            file.write_all(bytes)?;
            advance(bytes.len() as u64);
            wrote |= !bytes.is_empty();
        }
        if let Some(decrypt) = decrypt {
            output.resize(AES_128.block_len(), 0);
            let update = decrypt
                .finish(&mut output)
                .map_err(|_| invalid_encryption())?;
            let bytes = update.written();
            file.write_all(bytes)?;
            advance(bytes.len() as u64);
            wrote |= !bytes.is_empty();
        }
        if !wrote || remaining.is_some_and(|bytes| bytes != 0) {
            return Err(Error::Transient("An HLS segment was incomplete.".into()));
        }
        file.sync_data()?;
        checkpoint.parts += 1;
        checkpoint.bytes = file.stream_position()?;
        write_json(&stage.join("hls-checkpoint.json"), &checkpoint)?;
    }
    Ok(path)
}

async fn fetch_key(client: &HttpClient, url: Url, stop: &CancellationToken) -> Result<[u8; 16]> {
    let (_, mut response) = client.request_same_origin(url, None, stop).await?;
    if response.status().as_u16() != 200 || !identity_encoding(response.headers()) {
        return Err(invalid_encryption());
    }
    let mut bytes = [0; 16];
    let mut offset = 0;
    while let Some(chunk) = response.chunk(stop).await? {
        let end = offset + chunk.len();
        bytes
            .get_mut(offset..end)
            .ok_or_else(invalid_encryption)?
            .copy_from_slice(&chunk);
        offset = end;
    }
    if offset == bytes.len() {
        Ok(bytes)
    } else {
        Err(invalid_encryption())
    }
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

fn invalid_encryption() -> Error {
    Error::Message("Could not decrypt an HLS segment with the playlist key.".into())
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

fn media_parts(base: &Url, text: &str) -> Result<(Vec<Part>, &'static str)> {
    validate_playlist_bounds(text)?;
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
    let extension = if let Some(init) = init {
        if text
            .lines()
            .map(str::trim)
            .any(|line| line.starts_with("#EXT-X-KEY:") && line != "#EXT-X-KEY:METHOD=NONE")
        {
            return Err(Error::Message(
                "This HLS playlist uses encrypted fragmented MP4.".into(),
            ));
        }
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
    Ok(Part {
        url,
        range,
        encryption: None,
    })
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
    fn hls_checkpoint_keeps_only_completed_parts_for_the_matching_playlist() {
        let stage = std::env::temp_dir().join(format!("drift-hls-{}", uuid::Uuid::new_v4()));
        prepare_stage(&stage).unwrap();
        let url = Url::parse("https://example.test/media.m3u8").unwrap();
        let (mut file, mut state) = open_output(&stage, &url, "first playlist", 3).unwrap();
        file.write_all(b"finished").unwrap();
        file.sync_data().unwrap();
        state.parts = 1;
        state.bytes = 8;
        write_json(&stage.join("hls-checkpoint.json"), &state).unwrap();
        file.write_all(b"partial").unwrap();
        drop(file);

        let (mut file, resumed) = open_output(&stage, &url, "first playlist", 3).unwrap();
        assert_eq!(resumed.parts, 1);
        assert_eq!(resumed.bytes, 8);
        assert_eq!(file.stream_position().unwrap(), 8);
        assert_eq!(fs::read(stage.join("hls-output")).unwrap(), b"finished");
        drop(file);

        let (file, resumed) = open_output(&stage, &url, "changed playlist", 3).unwrap();
        assert_eq!(resumed.bytes, 0);
        assert_eq!(file.metadata().unwrap().len(), 0);
        drop(file);
        fs::remove_dir_all(stage).unwrap();
    }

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
