use crate::{read_json, sync_directory, write_atomic, write_json};
use drift_core::{CancellationToken, Error, Result, SourceInfo, Validator, check, validate_url};
use roaring::RoaringTreemap;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const BLOCK_SIZE: u64 = 64 * 1024;
const FORMAT: u8 = 1;
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Deserialize, Serialize)]
struct Manifest {
    version: u8,
    identity: (String, u64, Validator),
    generation: [u8; 16],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_address: Option<String>,
}

#[derive(Deserialize)]
struct LegacyManifest {
    identity: (String, u64, Validator),
    count: u64,
}

struct Checkpoint {
    blocks: RoaringTreemap,
    last_saved: Instant,
    dirty: bool,
}

pub struct SparseFile {
    stage: PathBuf,
    file: File,
    manifest: Manifest,
    checkpoint: Mutex<Checkpoint>,
}

impl SparseFile {
    pub fn open(stage: &Path, identity: (String, u64, Validator)) -> io::Result<Self> {
        let manifest_path = stage.join("manifest.json");
        let payload = stage.join("file.part");
        let existing = read_json::<Manifest>(&manifest_path)
            .ok()
            .filter(|manifest| {
                manifest.version == FORMAT
                    && manifest.identity.1 == identity.1
                    && manifest.identity.2 == identity.2
                    && (manifest.identity.0 == identity.0
                        || manifest.previous_address.as_ref() == Some(&identity.0))
            });

        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&payload)
            .ok();
        let (file, manifest) = match existing.zip(opened) {
            Some((manifest, file)) if file.metadata()?.len() == identity.1 => (file, manifest),
            _ => {
                let manifest = Manifest {
                    version: FORMAT,
                    identity,
                    generation: *Uuid::new_v4().as_bytes(),
                    previous_address: None,
                };
                let temporary = stage.join("file.part.tmp");
                let file = File::create(&temporary)?;
                set_sparse(&file);
                file.set_len(manifest.identity.1)?;
                file.sync_all()?;
                drop(file);

                // Install the new generation before replacing the payload. Any
                // interrupted reset then ignores every bitmap for the old file.
                write_json(&manifest_path, &manifest)?;
                fs::rename(temporary, &payload)?;
                sync_directory(stage)?;
                (
                    OpenOptions::new().read(true).write(true).open(payload)?,
                    manifest,
                )
            }
        };

        let blocks = read_checkpoint(stage, &manifest).unwrap_or_default();
        Ok(Self {
            stage: stage.to_owned(),
            file,
            manifest,
            checkpoint: Mutex::new(Checkpoint {
                blocks,
                last_saved: Instant::now(),
                dirty: false,
            }),
        })
    }

    pub fn path(&self) -> PathBuf {
        self.stage.join("file.part")
    }

    pub fn received(&self) -> u64 {
        received_bytes(
            &self.checkpoint.lock().unwrap().blocks,
            self.manifest.identity.1,
        )
    }

    pub fn refresh_address(stage: &Path, source: &SourceInfo) -> Result<u64> {
        let path = stage.join("manifest.json");
        let mut manifest = match read_json::<Manifest>(&path) {
            Ok(manifest) => manifest,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let old = validate_url(&manifest.identity.0)?;
        if old.origin() != source.url.origin()
            || old.path() != source.url.path()
            || source.size != Some(manifest.identity.1)
            || source.validator.as_ref() != Some(&manifest.identity.2)
        {
            return Err(Error::Message(
                "The replacement address does not match the saved file size and validator.".into(),
            ));
        }
        let received = match Self::checkpointed_progress(stage) {
            Ok((received, _)) => received,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        let address = source.url.as_str();
        if manifest.identity.0 != address {
            // Keep both validated addresses so either queue state can recover if
            // the process exits before the new URL is committed to the queue.
            manifest.previous_address = Some(std::mem::replace(
                &mut manifest.identity.0,
                address.to_owned(),
            ));
            write_json(&path, &manifest)?;
        }
        Ok(received)
    }

    pub fn checkpointed_progress(stage: &Path) -> io::Result<(u64, u64)> {
        let manifest: Manifest = read_json(&stage.join("manifest.json"))?;
        let total = manifest.identity.1;
        if manifest.version != FORMAT || fs::metadata(stage.join("file.part"))?.len() != total {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Staging file does not match its manifest",
            ));
        }
        let blocks = read_checkpoint(stage, &manifest)?;
        Ok((received_bytes(&blocks, total), total))
    }

    pub fn missing(&self, partitions: u64) -> Vec<Range<u64>> {
        let total = self.manifest.identity.1;
        let total_blocks = total.div_ceil(BLOCK_SIZE);
        let ranges = &self.checkpoint.lock().unwrap().blocks;
        let width = total_blocks / partitions;
        let remainder = total_blocks % partitions;
        let boundary = |index| width * index + remainder * index / partitions;
        let mut missing = Vec::new();
        for partition in 0..partitions {
            let end = boundary(partition + 1);
            let mut block = boundary(partition);
            while block < end {
                if ranges.contains(block) {
                    block += 1;
                    continue;
                }
                let start = block;
                block += 1;
                while block < end && !ranges.contains(block) {
                    block += 1;
                }
                missing.push(start * BLOCK_SIZE..block.saturating_mul(BLOCK_SIZE).min(total));
            }
        }
        missing
    }

    pub fn sink(&self, range: Range<u64>) -> io::Result<SegmentSink<'_>> {
        let total = self.manifest.identity.1;
        if range.start >= range.end
            || range.end > total
            || !range.start.is_multiple_of(BLOCK_SIZE)
            || (!range.end.is_multiple_of(BLOCK_SIZE) && range.end != total)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid segment bounds",
            ));
        }
        let mut file = OpenOptions::new().write(true).open(self.path())?;
        file.seek(SeekFrom::Start(range.start))?;
        Ok(SegmentSink {
            file,
            owner: self,
            position: range.start,
            end: range.end,
        })
    }

    pub fn checkpoint(&self) -> io::Result<()> {
        self.save_checkpoint(&mut self.checkpoint.lock().unwrap())
    }

    fn save_checkpoint(&self, state: &mut Checkpoint) -> io::Result<()> {
        if !state.dirty {
            return Ok(());
        }
        // Every bit in the new generation refers to bytes that were synced first.
        self.file.sync_data()?;
        let path = self.stage.join("ranges.bin");
        if let Ok(previous) = fs::read(&path)
            && decode_bitmap(&previous, &self.manifest).is_ok()
        {
            write_atomic(&self.stage.join("ranges.bak"), |backup| {
                backup.write_all(&previous)
            })?;
        }
        let bytes = encode_bitmap(&state.blocks, &self.manifest)?;
        write_atomic(&path, |file| file.write_all(&bytes))?;
        state.last_saved = Instant::now();
        state.dirty = false;
        Ok(())
    }

    pub fn import_legacy_parts(&self, stop: &CancellationToken) -> Result<()> {
        let legacy = read_json::<LegacyManifest>(&self.stage.join("parts.json"));
        let Ok(legacy) = legacy else {
            return Ok(());
        };
        if legacy.identity != self.manifest.identity || !(1..=8).contains(&legacy.count) {
            return Ok(());
        }
        let total = self.manifest.identity.1;
        let width = total / legacy.count;
        let remainder = total % legacy.count;
        let boundary = |index| width * index + remainder * index / legacy.count;
        let mut buffer = vec![0; BLOCK_SIZE as usize];
        for index in 0..legacy.count {
            let mut file = match File::open(self.stage.join(format!("part-{index}"))) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let start = boundary(index);
            let size = file.metadata()?.len();
            if size > boundary(index + 1) - start {
                continue;
            }
            let end = start + size;
            let first = start.div_ceil(BLOCK_SIZE);
            let limit = if end == total {
                total.div_ceil(BLOCK_SIZE)
            } else {
                end / BLOCK_SIZE
            };

            // Only import complete blocks within a validated legacy part.
            for block in first..limit {
                check(stop)?;
                if self.checkpoint.lock().unwrap().blocks.contains(block) {
                    continue;
                }
                let offset = block * BLOCK_SIZE;
                let length = (total - offset).min(BLOCK_SIZE);
                file.seek(SeekFrom::Start(offset - start))?;
                file.read_exact(&mut buffer[..length as usize])?;
                self.sink(offset..offset + length)?
                    .write(&buffer[..length as usize])?;
            }
        }
        self.checkpoint()?;
        Ok(())
    }
}

pub struct SegmentSink<'a> {
    file: File,
    owner: &'a SparseFile,
    position: u64,
    end: u64,
}

impl SegmentSink<'_> {
    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let next = self
            .position
            .checked_add(bytes.len() as u64)
            .filter(|offset| *offset <= self.end)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Transfer exceeded its byte range",
                )
            })?;
        self.file.write_all(bytes)?;
        let first_block = self.position / BLOCK_SIZE;
        let complete_blocks = if next == self.owner.manifest.identity.1 {
            next.div_ceil(BLOCK_SIZE)
        } else {
            next / BLOCK_SIZE
        };
        self.position = next;
        if first_block != complete_blocks {
            let mut checkpoint = self.owner.checkpoint.lock().unwrap();
            checkpoint.blocks.insert_range(first_block..complete_blocks);
            checkpoint.dirty = true;
            if checkpoint.last_saved.elapsed() >= CHECKPOINT_INTERVAL {
                self.owner.save_checkpoint(&mut checkpoint)?;
            }
        }
        Ok(())
    }
}

fn encode_bitmap(blocks: &RoaringTreemap, manifest: &Manifest) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&manifest.generation);
    blocks.serialize_into(&mut bytes)?;
    let checksum = crc32fast::hash(&bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    Ok(bytes)
}

fn received_bytes(blocks: &RoaringTreemap, total: u64) -> u64 {
    let full_blocks = total / BLOCK_SIZE;
    let final_block_size = total % BLOCK_SIZE;
    if final_block_size != 0 && blocks.contains(full_blocks) {
        (blocks.len() - 1) * BLOCK_SIZE + final_block_size
    } else {
        blocks.len() * BLOCK_SIZE
    }
}

fn read_checkpoint(stage: &Path, manifest: &Manifest) -> io::Result<RoaringTreemap> {
    match read_bitmap(&stage.join("ranges.bin"), manifest) {
        Ok(blocks) => Ok(blocks),
        Err(current) => match read_bitmap(&stage.join("ranges.bak"), manifest) {
            Ok(blocks) => Ok(blocks),
            Err(backup) if backup.kind() != io::ErrorKind::NotFound => Err(backup),
            Err(_) => Err(current),
        },
    }
}

fn read_bitmap(path: &Path, manifest: &Manifest) -> io::Result<RoaringTreemap> {
    decode_bitmap(&fs::read(path)?, manifest)
}

fn decode_bitmap(bytes: &[u8], manifest: &Manifest) -> io::Result<RoaringTreemap> {
    let failure = || io::Error::new(io::ErrorKind::InvalidData, "Invalid download range bitmap");
    let (content, checksum) = bytes.split_last_chunk::<4>().ok_or_else(failure)?;
    let (generation, mut data) = content.split_first_chunk::<16>().ok_or_else(failure)?;
    if generation != &manifest.generation
        || crc32fast::hash(content) != u32::from_le_bytes(*checksum)
    {
        return Err(failure());
    }
    let blocks = RoaringTreemap::deserialize_from(&mut data)?;
    if !data.is_empty()
        || blocks
            .max()
            .is_some_and(|block| block >= manifest.identity.1.div_ceil(BLOCK_SIZE))
    {
        return Err(failure());
    }
    Ok(blocks)
}

#[cfg(windows)]
fn set_sparse(file: &File) {
    use std::{os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let mut returned = 0;
    // The just-created file stays open for this synchronous call. A volume
    // without sparse support can still preallocate with set_len.
    unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_SPARSE,
            ptr::null(),
            0,
            ptr::null_mut(),
            0,
            &mut returned,
            ptr::null_mut(),
        );
    }
}

#[cfg(not(windows))]
fn set_sparse(_: &File) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_keeps_verified_blocks_for_two_validated_addresses() {
        let stage = std::env::temp_dir().join(format!("drift-refresh-{}", Uuid::new_v4()));
        fs::create_dir(&stage).unwrap();
        let mut address = validate_url("https://example.test/file?token=old").unwrap();
        let validator = Validator("ETag".into(), "\"v1\"".into());
        let file =
            SparseFile::open(&stage, (address.to_string(), BLOCK_SIZE, validator.clone())).unwrap();
        file.sink(0..BLOCK_SIZE)
            .unwrap()
            .write(&vec![7; BLOCK_SIZE as usize])
            .unwrap();
        file.checkpoint().unwrap();
        drop(file);

        let old_url = address.to_string();
        address.set_query(Some("token=new"));
        let source = SourceInfo {
            url: address.clone(),
            name: "file".into(),
            size: Some(BLOCK_SIZE),
            validator: Some(validator.clone()),
        };
        assert_eq!(
            SparseFile::refresh_address(&stage, &source).unwrap(),
            BLOCK_SIZE
        );
        for url in [old_url, address.to_string()] {
            let resumed = SparseFile::open(&stage, (url, BLOCK_SIZE, validator.clone())).unwrap();
            assert_eq!(resumed.received(), BLOCK_SIZE);
            assert!(resumed.missing(1).is_empty());
        }
        let mismatch = SourceInfo {
            size: Some(BLOCK_SIZE + 1),
            ..source
        };
        assert!(SparseFile::refresh_address(&stage, &mismatch).is_err());
        fs::remove_dir_all(stage).unwrap();
    }

    #[test]
    fn reopens_previous_checkpoint_when_latest_bitmap_is_damaged() {
        struct Stage(PathBuf);
        impl Drop for Stage {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let stage = Stage(std::env::temp_dir().join(format!("drift-sparse-{}", Uuid::new_v4())));
        fs::create_dir(&stage.0).unwrap();
        let identity = (
            "https://example.test/file".to_owned(),
            BLOCK_SIZE * 3 + 1,
            Validator("ETag".to_owned(), "\"v1\"".to_owned()),
        );
        let first_block = vec![137; BLOCK_SIZE as usize];
        let file = SparseFile::open(&stage.0, identity.clone()).unwrap();
        assert!(file.sink(1..BLOCK_SIZE).is_err());
        let mut sink = file.sink(0..BLOCK_SIZE).unwrap();
        sink.write(&first_block).unwrap();
        assert!(sink.write(&[1]).is_err());
        drop(sink);
        file.checkpoint().unwrap();
        file.sink(BLOCK_SIZE..BLOCK_SIZE * 2)
            .unwrap()
            .write(&vec![42; BLOCK_SIZE as usize])
            .unwrap();
        file.checkpoint().unwrap();
        drop(file);

        fs::write(stage.0.join("ranges.bin"), b"corrupt").unwrap();
        let recovered = SparseFile::open(&stage.0, identity).unwrap();
        assert_eq!(recovered.received(), BLOCK_SIZE);
        assert_eq!(recovered.missing(1), vec![BLOCK_SIZE..(BLOCK_SIZE * 3 + 1)]);
        let mut payload = File::open(recovered.path()).unwrap();
        let mut actual = vec![0; BLOCK_SIZE as usize];
        payload.read_exact(&mut actual).unwrap();
        assert_eq!(actual, first_block);
    }
}
