//! Durable live recording cursor. Only digests of source references go to disk.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom};

type Fingerprint = [u8; 32];

#[derive(Serialize, Deserialize)]
struct Cursor {
    version: u8,
    source: Fingerprint,
    bytes: u64,
    payload: Fingerprint,
    elapsed: f64,
    next: Option<u64>,
    last: Fingerprint,
}

pub(super) fn reference(part: &Part) -> Fingerprint {
    let mut hash = Sha256::new();
    hash.update(Sha256::digest(part.url.as_str()));
    hash.update(part.duration.to_be_bytes());
    if let Some(timing) = part.timing {
        hash.update(timing.start.to_be_bytes());
        hash.update(timing.end.to_be_bytes());
        hash.update(timing.scale.to_be_bytes());
    }
    hash.update(part.discontinuity.to_be_bytes());
    if let Some(map) = part.map {
        hash.update(map);
    }
    if let Some((start, end)) = part.range {
        hash.update(start.to_be_bytes());
        hash.update(end.to_be_bytes());
    }
    if let Some(enc) = &part.encryption {
        hash.update(Sha256::digest(enc.key.as_str()));
        hash.update(enc.iv);
    }
    hash.finalize().into()
}

fn damaged() -> Error {
    Error::NeedsRepair("Could not verify the saved recording. Staged files retained.".into())
}

async fn verified_prefix(path: &Path, file: &File, cursor: &Cursor) -> Result<Sha256> {
    let mut input = drift_store::read_private(path)?;
    if !drift_store::same_identity(file, &input)? || input.metadata()?.len() < cursor.bytes {
        return Err(damaged());
    }
    let mut hash = Sha256::new();
    let mut remaining = cursor.bytes;
    let mut buffer = vec![0; 256 * 1024];
    while remaining > 0 {
        let count = remaining.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..count])?;
        hash.update(&buffer[..count]);
        remaining -= count as u64;
        tokio::task::yield_now().await;
    }
    if Fingerprint::from(hash.clone().finalize()) != cursor.payload {
        return Err(damaged());
    }
    Ok(hash)
}

pub(super) struct Recorder {
    marker: PathBuf,
    cursor: Cursor,
    hash: Sha256,
    pub max_bytes: u64,
}

impl Recorder {
    pub async fn open(path: &Path, url: &Url, limits: &Recording) -> Result<(Self, File)> {
        Self::open_track(
            path,
            path.with_file_name("recording.json"),
            Sha256::digest(url.as_str()).into(),
            limits,
        )
        .await
    }

    pub async fn open_track(
        path: &Path,
        marker: PathBuf,
        source: Fingerprint,
        limits: &Recording,
    ) -> Result<(Self, File)> {
        let file = drift_store::open_payload(path)?;
        let cursor: Cursor = match drift_store::read_json(&marker) {
            Ok(cursor) => cursor,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && file.metadata()?.len() == 0 => {
                let fresh = Cursor {
                    version: 1,
                    source,
                    bytes: 0,
                    payload: Sha256::digest([]).into(),
                    elapsed: 0.,
                    next: None,
                    last: [0; 32],
                };
                // Allows a retry after an interrupted first map or segment write.
                drift_store::write_json(&marker, &fresh)?;
                fresh
            }
            Err(_) => return Err(damaged()),
        };
        if cursor.version != 1
            || cursor.source != source
            || cursor.bytes > limits.max_bytes
            || !(0.0..=limits.duration as f64 + 1e-8).contains(&cursor.elapsed)
            || cursor.next == Some(0)
            || cursor.next.is_some() != (cursor.bytes > 0)
            || cursor.next.is_some() != (cursor.elapsed > 0.)
        {
            return Err(damaged());
        }
        let hash = verified_prefix(path, &file, &cursor).await?;
        Ok((
            Self {
                marker,
                cursor,
                hash,
                max_bytes: limits.max_bytes,
            },
            file,
        ))
    }

    pub fn boundary(&self) -> u64 {
        self.cursor.bytes
    }
    pub fn elapsed(&self) -> f64 {
        self.cursor.elapsed
    }
    pub fn next(&self) -> Option<u64> {
        self.cursor.next
    }

    // A restarted channel can reuse sequence numbers. Require a matching
    // predecessor before accepting a new window following an interruption.
    pub fn check_predecessor(&self, skipped: &[Part]) -> Result<()> {
        if self.cursor.next.is_some()
            && !skipped
                .last()
                .is_some_and(|p| !p.initialization && reference(p) == self.cursor.last)
        {
            return Err(Error::NeedsRepair(
                "The saved segment no longer matches the live playlist. Staged recording retained."
                    .into(),
            ));
        }
        Ok(())
    }

    pub fn resume(&mut self, file: &mut File, start: u64, skipped: &[Part]) -> Result<()> {
        self.check_predecessor(skipped)?;
        file.seek(SeekFrom::Start(self.cursor.bytes))?;
        file.set_len(self.cursor.bytes)?;
        self.cursor.next.get_or_insert(start);
        Ok(())
    }

    pub fn written(&mut self, file: &File, part: &Part, data: &[u8]) -> Result<()> {
        self.hash.update(data);
        if !part.initialization {
            if data.is_empty() {
                return Err(invalid());
            }
            file.sync_all()?;
            self.cursor.bytes = file.metadata()?.len();
            self.cursor.payload = self.hash.clone().finalize().into();
            self.cursor.last = reference(part);
            let next = self.cursor.next.ok_or_else(invalid)?;
            if let Some(timing) = part.timing {
                if next != timing.start {
                    return Err(invalid());
                }
                self.cursor.next = Some(timing.end);
                self.cursor.elapsed += timing.seconds();
            } else {
                self.cursor.next = Some(next.checked_add(1).ok_or_else(invalid)?);
                self.cursor.elapsed += f64::from(part.duration);
            }
            drift_store::write_json(&self.marker, &self.cursor)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_before_truncating_live_recording() {
        RUNTIME.block_on(async {
            let stage = std::env::temp_dir().join(format!("drift-live-{}", uuid::Uuid::new_v4()));
            drift_store::prepare_stage(&stage).unwrap();
            let path = stage.join("track0.bin");
            let marker = stage.join("recording.json");
            let url = Url::parse("https://media.invalid/feed?token=secret").unwrap();
            let limits = Recording {
                duration: 5,
                max_bytes: 10,
            };
            let mut init = Part::new(&url, "init").unwrap();
            init.initialization = true;
            let mut part = Part::new(&url, "a.ts?key=secret").unwrap();
            part.duration = 2.5;
            part.map = Some(reference(&init));
            {
                let (mut state, mut file) = Recorder::open(&path, &url, &limits).await.unwrap();
                state.resume(&mut file, 73, &[]).unwrap();
                file.write_all(b"map").unwrap();
                state.written(&file, &init, b"map").unwrap();
                assert_eq!(state.boundary(), 0);
                file.write_all(b"data").unwrap();
                state.written(&file, &part, b"data").unwrap();
                file.write_all(b"tail").unwrap();
            }
            assert!(!std::fs::read_to_string(&marker).unwrap().contains("secret"));
            assert!(Recorder::open(&path, &init.url, &limits).await.is_err());
            assert!(
                Recorder::open(
                    &path,
                    &url,
                    &Recording {
                        duration: 2,
                        ..limits
                    }
                )
                .await
                .is_err()
            );
            assert!(
                Recorder::open(
                    &path,
                    &url,
                    &Recording {
                        max_bytes: 6,
                        ..limits
                    }
                )
                .await
                .is_err()
            );
            {
                let (mut state, mut file) = Recorder::open(&path, &url, &limits).await.unwrap();
                assert_eq!(state.next(), Some(74));
                assert_eq!(state.elapsed(), 2.5);
                assert!(state.resume(&mut file, 74, &[]).is_err());
                part.discontinuity = 1;
                assert!(
                    state
                        .resume(&mut file, 73, std::slice::from_ref(&part))
                        .is_err()
                );
                assert_eq!(std::fs::read(&path).unwrap(), b"mapdatatail");
                part.discontinuity = 0;
                state.resume(&mut file, 73, &[part]).unwrap();
                assert_eq!(file.stream_position().unwrap(), 7);
            }
            assert_eq!(std::fs::read(&path).unwrap(), b"mapdata");
            for bytes in [b"mapdAta".as_slice(), b"short"] {
                std::fs::write(&path, bytes).unwrap();
                assert!(Recorder::open(&path, &url, &limits).await.is_err());
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
            std::fs::remove_file(&marker).unwrap();
            assert!(Recorder::open(&path, &url, &limits).await.is_err());
            std::fs::remove_file(&path).unwrap();
            std::fs::remove_dir(stage).unwrap();
        });
    }
}
