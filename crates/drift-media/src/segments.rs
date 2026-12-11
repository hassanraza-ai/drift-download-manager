use aws_lc_rs::{
    cipher::{AES_128, DecryptionContext, StreamingDecryptingKey, UnboundCipherKey},
    digest::{Context, SHA256},
    iv::FixedLength,
};
use drift_core::{CancellationToken, Error, Result, validate_url};
use drift_http::{HttpClient, bounds, identity_encoding, length};
use drift_store::{prepare_stage, read_json, write_json};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use url::Url;

const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
#[derive(PartialEq)]
pub(crate) struct Part {
    pub url: Url,
    pub range: Option<(u64, u64)>,
    pub encryption: Option<Encryption>,
}

#[derive(PartialEq)]
pub(crate) struct Encryption {
    pub uri: Url,
    pub iv: [u8; 16],
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    playlist: [u8; 32],
    parts: usize,
    bytes: u64,
}

pub(crate) fn identity(url: &Url, text: &str) -> [u8; 32] {
    let mut digest = Context::new(&SHA256);
    digest.update(url.as_str().as_bytes());
    digest.update(b"\0");
    digest.update(text.as_bytes());
    digest
        .finish()
        .as_ref()
        .try_into()
        .expect("SHA-256 digest length")
}

fn open_output(
    stage: &Path,
    url: &Url,
    text: &str,
    parts: usize,
    kind: &str,
) -> Result<(File, Checkpoint)> {
    let playlist = identity(url, text);
    let output = stage.join(format!("{kind}-output"));
    let saved = read_json::<Checkpoint>(&stage.join(format!("{kind}-checkpoint.json"))).ok();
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
    match fs::remove_file(stage.join(format!("{kind}-checkpoint.json"))) {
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

pub fn checkpointed_bytes(stage: &Path, kind: &str) -> io::Result<u64> {
    let checkpoint: Checkpoint = read_json(&stage.join(format!("{kind}-checkpoint.json")))?;
    if fs::metadata(stage.join(format!("{kind}-output")))?.len() < checkpoint.bytes {
        return Err(io::Error::other("Media staging file is too short."));
    }
    Ok(checkpoint.bytes)
}

pub(crate) struct Manifest<'a> {
    pub kind: &'static str,
    pub url: &'a Url,
    pub text: &'a str,
}

impl Manifest<'_> {
    pub async fn save(
        self,
        client: &HttpClient,
        stage: &Path,
        stop: &CancellationToken,
        name: &str,
        parts: Vec<Part>,
        callbacks: (impl Fn(&str, Option<u64>, u64), impl Fn(u64)),
    ) -> Result<PathBuf> {
        let Self { kind, url, text } = self;
        let (report, advance) = callbacks;
        prepare_stage(stage)?;
        let path = stage.join(format!("{kind}-output"));
        let (mut file, mut checkpoint) = open_output(stage, url, text, parts.len(), kind)?;
        let total = parts.iter().try_fold(0_u64, |total, part| {
            if part.encryption.is_some() {
                return None;
            }
            let (start, end) = part.range?;
            total.checked_add(end - start + 1)
        });
        report(name, total, checkpoint.bytes);
        let mut writer = SegmentWriter::new(client, stop);
        for part in parts.into_iter().skip(checkpoint.parts) {
            if !writer.write(part, &mut file, u64::MAX, &advance).await? {
                return Err(Error::RangeMismatch);
            }
            file.sync_data()?;
            checkpoint.parts += 1;
            checkpoint.bytes = file.stream_position()?;
            write_json(&stage.join(format!("{kind}-checkpoint.json")), &checkpoint)?;
        }
        Ok(path)
    }
}

pub(crate) struct SegmentWriter<'a> {
    client: &'a HttpClient,
    stop: &'a CancellationToken,
    keys: HashMap<Url, [u8; 16]>,
    output: Vec<u8>,
}

impl<'a> SegmentWriter<'a> {
    pub fn new(client: &'a HttpClient, stop: &'a CancellationToken) -> Self {
        Self {
            client,
            stop,
            keys: HashMap::new(),
            output: Vec::new(),
        }
    }

    pub async fn write(
        &mut self,
        part: Part,
        file: &mut File,
        budget: u64,
        advance: &impl Fn(u64),
    ) -> Result<bool> {
        let mut decrypt = match part.encryption {
            Some(Encryption { uri, iv }) => {
                let key = match self.keys.entry(uri) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let key = fetch_key(self.client, entry.key().clone(), self.stop).await?;
                        entry.insert(key)
                    }
                };
                let key = UnboundCipherKey::new(&AES_128, key).map_err(|_| invalid_encryption())?;
                let iv = DecryptionContext::Iv128(FixedLength::from(&iv));
                Some(StreamingDecryptingKey::cbc_pkcs7(key, iv).map_err(|_| invalid_encryption())?)
            }
            None => None,
        };
        let (_, mut response) = self
            .client
            .request_same_origin(part.url, part.range, self.stop)
            .await?;
        let status = response.status().as_u16();
        let headers = response.headers();
        if !identity_encoding(headers) || !matches!(status, 200 | 206) {
            return Err(Error::Message(format!(
                "The media segment returned an unsupported response (HTTP {status})."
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
        let mut wrote = 0_u64;
        while let Some(chunk) = response.chunk(self.stop).await? {
            if let Some(bytes) = &mut remaining {
                *bytes = bytes
                    .checked_sub(chunk.len() as u64)
                    .ok_or(Error::RangeMismatch)?;
            }
            let bytes = if let Some(decrypt) = decrypt.as_mut() {
                self.output.resize(chunk.len() + AES_128.block_len(), 0);
                let written = decrypt
                    .update(&chunk, &mut self.output)
                    .map_err(|_| invalid_encryption())?
                    .written()
                    .len();
                &self.output[..written]
            } else {
                &chunk
            };
            if !append(file, bytes, budget, &mut wrote, advance)? {
                return Ok(false);
            }
        }
        if let Some(decrypt) = decrypt {
            self.output.resize(AES_128.block_len(), 0);
            let update = decrypt
                .finish(&mut self.output)
                .map_err(|_| invalid_encryption())?;
            let bytes = update.written();
            if !append(file, bytes, budget, &mut wrote, advance)? {
                return Ok(false);
            }
        }
        if wrote == 0 || remaining.is_some_and(|bytes| bytes != 0) {
            return Err(Error::Transient("A media segment was incomplete.".into()));
        }
        Ok(true)
    }
}

fn append(
    file: &mut File,
    bytes: &[u8],
    budget: u64,
    wrote: &mut u64,
    advance: &impl Fn(u64),
) -> Result<bool> {
    let length = bytes.len() as u64;
    if budget.saturating_sub(*wrote) < length {
        return Ok(false);
    }
    file.write_all(bytes)?;
    *wrote += length;
    advance(length);
    Ok(true)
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

pub(crate) async fn fetch_manifest(
    client: &HttpClient,
    url: Url,
    stop: &CancellationToken,
) -> Result<(Url, String)> {
    let (url, mut response) = client.request_same_origin(url, None, stop).await?;
    if response.status().as_u16() != 200 || !identity_encoding(response.headers()) {
        return Err(Error::Message(format!(
            "Could not read the media manifest (HTTP {}).",
            response.status().as_u16()
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk(stop).await? {
        if bytes.len() + chunk.len() > MAX_MANIFEST_BYTES {
            return Err(Error::Message("The media manifest exceeds 1 MiB.".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::Message("The media manifest must use UTF-8.".into()))?;
    Ok((url, text))
}

fn invalid_encryption() -> Error {
    Error::Message("Could not decrypt an HLS segment with the playlist key.".into())
}

pub(crate) fn same_origin_link(base: &Url, address: &str) -> Result<Url> {
    let mut url = base
        .join(address)
        .ok()
        .and_then(|url| validate_url(url.as_str()).ok())
        .ok_or_else(|| Error::Message("The media manifest contains an invalid URL.".into()))?;
    if url.origin() != base.origin() {
        return Err(Error::Message(
            "The media manifest links to another origin.".into(),
        ));
    }
    url.set_fragment(None);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_checkpoint_keeps_only_completed_parts_for_the_matching_playlist() {
        let stage = std::env::temp_dir().join(format!("drift-hls-{}", uuid::Uuid::new_v4()));
        prepare_stage(&stage).unwrap();
        let url = Url::parse("https://example.test/media.m3u8").unwrap();
        let (mut file, mut state) = open_output(&stage, &url, "first playlist", 3, "hls").unwrap();
        file.write_all(b"finished").unwrap();
        file.sync_data().unwrap();
        state.parts = 1;
        state.bytes = 8;
        write_json(&stage.join("hls-checkpoint.json"), &state).unwrap();
        file.write_all(b"partial").unwrap();
        drop(file);

        let (mut file, resumed) = open_output(&stage, &url, "first playlist", 3, "hls").unwrap();
        assert_eq!(resumed.parts, 1);
        assert_eq!(resumed.bytes, 8);
        assert_eq!(file.stream_position().unwrap(), 8);
        assert_eq!(fs::read(stage.join("hls-output")).unwrap(), b"finished");
        drop(file);

        let (file, resumed) = open_output(&stage, &url, "changed playlist", 3, "hls").unwrap();
        assert_eq!(resumed.bytes, 0);
        assert_eq!(file.metadata().unwrap().len(), 0);
        drop(file);
        fs::remove_dir_all(stage).unwrap();
    }
}
