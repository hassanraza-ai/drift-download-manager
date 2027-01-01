//! Completion bits only become durable after their payload. Offsets and ends
//! are half-open. A partial block is always fetched again after a restart.
use super::files;
use drift_core::Error;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub const BLOCK: u64 = 65536;

pub struct SegmentSink {
    pub path: PathBuf,
    file: File,
    size: u64,
    map: Vec<u8>,
    // Next expected byte in each partially written block. Never persisted.
    prefixes: BTreeMap<u64, u64>,
    due: Instant,
    dirty: bool,
}

impl SegmentSink {
    pub fn open(dir: &Path, size: u64) -> Result<Self, Error> {
        Self::open_interruptible(dir, size, &AtomicBool::new(false))
    }
    pub fn open_interruptible(dir: &Path, size: u64, stop: &AtomicBool) -> Result<Self, Error> {
        let path = dir.join("file.part");
        let map_path = dir.join("ranges.bin");
        let bytes = size.div_ceil(BLOCK).div_ceil(8);
        if bytes > 128 * 1024 * 1024 {
            return Err(Error::Message(
                "File exceeds the bitmap limit (64 TiB)".into(),
            ));
        }
        let repair = || {
            Error::NeedsRepair(
                "Resume data is inconsistent. Bytes retained. Cancel and resume to restart.".into(),
            )
        };
        let map = if map_path.try_exists()? {
            let mut checkpoint = files::read(&map_path)?;
            if checkpoint.metadata()?.len() != bytes + 4
                || path.symlink_metadata().map(|m| m.len()).ok() != Some(size)
            {
                return Err(repair());
            }
            let mut buf = vec![0; bytes as usize + 4];
            checkpoint.read_exact(&mut buf)?;
            let checksum = buf.split_off(bytes as usize);
            if checksum != crc32fast::hash(&buf).to_le_bytes() {
                return Err(repair());
            }
            buf
        } else {
            vec![0; bytes as usize]
        };
        let mut file = super::open_payload(&path)?;
        super::allocation::prepare(dir, &mut file, size, stop)?;
        Ok(Self {
            path,
            file,
            size,
            map,
            prefixes: BTreeMap::new(),
            // Establish an early restore point for new and resumed jobs.
            due: Instant::now() + Duration::from_millis(500),
            dirty: false,
        })
    }

    fn done(&self, i: u64) -> bool {
        self.map[(i / 8) as usize] & (1 << (i % 8)) != 0
    }

    pub fn missing(&self) -> Vec<Range<u64>> {
        let mut gaps = Vec::new();
        let mut start = None;
        for i in 0..self.size.div_ceil(BLOCK) {
            if !self.done(i) {
                start.get_or_insert(i * BLOCK);
            } else if let Some(s) = start.take() {
                gaps.push(s..i * BLOCK);
            }
        }
        if let Some(s) = start {
            gaps.push(s..self.size);
        }
        gaps
    }

    // Convert complete, aligned blocks from validated 0.4 parts. Never modify
    // the original files, including when conversion is interrupted.
    pub fn import(&mut self, part: &Path, span: Range<u64>) -> io::Result<()> {
        if !part.try_exists()? {
            return Ok(());
        }
        let mut old = files::read(part)?;
        let len = old.metadata()?.len();
        if len > span.end - span.start {
            return Ok(());
        }
        let mut offset = span.start.next_multiple_of(BLOCK);
        old.seek(SeekFrom::Start(offset - span.start))?;
        let mut buf = vec![0; BLOCK as usize];
        while offset < span.start + len {
            let end = (offset + BLOCK).min(self.size);
            if end > span.start + len {
                break;
            }
            let data = &mut buf[..(end - offset) as usize];
            old.read_exact(data)?;
            self.write(offset, data)?;
            offset = end;
        }
        Ok(())
    }

    /// Caller supplies sequential chunks within each disjoint block-aligned span.
    pub fn write(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|&n| n <= self.size)
            .ok_or_else(|| io::Error::other("Write exceeds expected length"))?;
        if data.is_empty() {
            return Ok(());
        }
        let first = offset / BLOCK;
        let last = (end - 1) / BLOCK;
        // An unaligned suffix alone can never establish that the prefix
        // survived a restart. Check for overlap before touching any bytes.
        if (!offset.is_multiple_of(BLOCK) && self.prefixes.get(&first) != Some(&offset))
            || (first..=last).any(|i| self.done(i))
            || (last > first && self.prefixes.range((first + 1)..=last).next().is_some())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Non-contiguous or overlapping download block",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.write_all_at(data, offset)?;
        }
        #[cfg(not(unix))]
        {
            self.file.seek(SeekFrom::Start(offset))?;
            self.file.write_all(data)?;
        }
        drift_core::fault("write");
        self.prefixes.remove(&first);
        if end < self.size && !end.is_multiple_of(BLOCK) {
            self.prefixes.insert(last, end);
        }
        let complete = if end == self.size {
            end.div_ceil(BLOCK)
        } else {
            end / BLOCK
        };
        for i in offset / BLOCK..complete {
            self.map[(i / 8) as usize] |= 1 << (i % 8);
            self.dirty = true;
        }
        self.flush_due()
    }

    /// Rate sampling must not force a disk sync. Use the same deadline for
    /// incoming writes and the timer that covers stalled connections.
    pub fn checkpoint_due(&self) -> Option<Instant> {
        self.dirty.then_some(self.due)
    }

    pub fn flush_due(&mut self) -> io::Result<()> {
        if self.dirty && Instant::now() >= self.due {
            self.flush()?;
        }
        Ok(())
    }

    /// Use the validated open handle, never reopen the path for metadata.
    pub fn set_modified(&self, time: std::time::SystemTime) -> io::Result<()> {
        self.file.set_modified(time)
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.file.sync_all()?;
        drift_core::fault("sync");
        let dir = self.path.parent().unwrap();
        files::atomic_write(&dir.join("ranges.bin"), |f| {
            f.write_all(&self.map)?;
            f.write_all(&crc32fast::hash(&self.map).to_le_bytes())
        })?;
        self.due = Instant::now() + Duration::from_secs(2);
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoints_wait_for_the_deadline_but_explicit_flushes_do_not() {
        let tmp = tempfile::tempdir().unwrap();
        let mut sink = SegmentSink::open(tmp.path(), BLOCK * 3).unwrap();
        assert_eq!(sink.checkpoint_due(), None);
        sink.due = Instant::now() + Duration::from_secs(60);
        sink.write(0, &vec![1; BLOCK as usize]).unwrap();
        sink.flush_due().unwrap();
        assert!(!tmp.path().join("ranges.bin").exists());
        sink.due = Instant::now();
        sink.flush_due().unwrap();
        assert_eq!(sink.checkpoint_due(), None);
        assert_eq!(
            SegmentSink::open(tmp.path(), BLOCK * 3).unwrap().missing(),
            vec![BLOCK..BLOCK * 3]
        );
        sink.write(BLOCK, &vec![2; BLOCK as usize]).unwrap();
        assert!(sink.checkpoint_due().is_some());
        sink.flush().unwrap();
        assert_eq!(
            SegmentSink::open(tmp.path(), BLOCK * 3).unwrap().missing(),
            vec![BLOCK * 2..BLOCK * 3]
        );
    }

    #[test]
    fn gaps_and_overlaps_cannot_mark_a_block_complete() {
        let dir = tempfile::tempdir().unwrap();
        let size = BLOCK + 3;
        let mut sink = SegmentSink::open(dir.path(), size).unwrap();
        sink.write(0, b"a").unwrap();
        assert!(sink.write(BLOCK - 1, b"x").is_err());
        assert!(sink.write(size - 1, b"z").is_err());
        sink.write(size, &[]).unwrap();
        assert_eq!(sink.missing().first(), Some(&(0..size)));
        sink.write(BLOCK, b"xyz").unwrap();
        assert!(sink.write(BLOCK, b"abc").is_err());
        assert!(sink.write(1, &vec![0; BLOCK as usize]).is_err());
        sink.flush().unwrap();
        drop(sink);
        let mut sink = SegmentSink::open(dir.path(), size).unwrap();
        assert!(sink.write(1, b"b").is_err());
        assert_eq!(sink.missing().first(), Some(&(0..BLOCK)));
        sink.write(0, &vec![7; BLOCK as usize]).unwrap();
        assert!(sink.missing().is_empty());
        assert_eq!(&std::fs::read(sink.path).unwrap()[BLOCK as usize..], b"xyz");
    }

    #[test]
    fn interleaved_ranges_survive_generated_pause_and_reopen_points() {
        let dir = tempfile::tempdir().unwrap();
        let size = BLOCK * 31 + 137;
        let mut seed = 583u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed >> 32
        };
        let source: Vec<u8> = (0..size).map(|_| next() as u8).collect();
        let mut sink = SegmentSink::open(dir.path(), size).unwrap();
        let mut cursors: Vec<_> = (0..size.div_ceil(BLOCK)).map(|i| i * BLOCK).collect();
        let mut count = 0;
        while !cursors.is_empty() {
            let i = next() as usize % cursors.len();
            let start = cursors[i];
            let limit = ((start / BLOCK + 1) * BLOCK).min(size);
            let end = (start + 1 + next() % BLOCK).min(limit);
            sink.write(start, &source[start as usize..end as usize])
                .unwrap();
            if end == limit {
                cursors.swap_remove(i);
            } else {
                cursors[i] = end;
            }
            if next() % 9 == 0 || cursors.is_empty() {
                count += 1;
                sink.flush().unwrap();
                drop(sink);
                sink = SegmentSink::open(dir.path(), size).unwrap();
                let actual = std::fs::read(&sink.path).unwrap();
                for block in 0..size.div_ceil(BLOCK) {
                    if sink.done(block) {
                        let span =
                            (block * BLOCK) as usize..((block + 1) * BLOCK).min(size) as usize;
                        assert_eq!(actual[span.clone()], source[span]);
                    }
                }
                for cursor in &mut cursors {
                    *cursor = *cursor / BLOCK * BLOCK;
                }
            }
        }
        assert!(count > 1);
        assert!(sink.missing().is_empty());
        assert_eq!(std::fs::read(sink.path).unwrap(), source);
    }
}
