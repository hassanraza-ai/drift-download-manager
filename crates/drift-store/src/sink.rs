//! Completion bits only become durable after their payload. Offsets and ends
//! are half-open. A partial block is always fetched again after a restart.
use super::sync_directory;
use drift_core::Error;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const BLOCK: u64 = 65536;

pub struct SegmentSink {
    pub path: PathBuf,
    file: File,
    size: u64,
    map: Vec<u8>,
    last: Instant,
    dirty: bool,
}

impl SegmentSink {
    pub fn open(dir: &Path, size: u64) -> Result<Self, Error> {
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
            if map_path.metadata()?.len() != bytes + 4
                || path.metadata().map(|m| m.len()).ok() != Some(size)
            {
                return Err(repair());
            }
            let mut buf = fs::read(&map_path)?;
            let checksum = buf.split_off(bytes as usize);
            if checksum != crc32fast::hash(&buf).to_le_bytes() {
                return Err(repair());
            }
            buf
        } else {
            vec![0; bytes as usize]
        };
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        if file.metadata()?.len() != size {
            file.set_len(size)?;
        }
        Ok(Self {
            path,
            file,
            size,
            map,
            last: Instant::now(),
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
        let mut old = File::open(part)?;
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
        let complete = if end == self.size {
            end.div_ceil(BLOCK)
        } else {
            end / BLOCK
        };
        for i in offset / BLOCK..complete {
            self.map[(i / 8) as usize] |= 1 << (i % 8);
            self.dirty = true;
        }
        if self.last.elapsed() >= Duration::from_secs(2) {
            self.flush()?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.file.sync_all()?;
        let dir = self.path.parent().unwrap();
        let tmp = dir.join("ranges.tmp");
        let mut f = File::create(&tmp)?;
        f.write_all(&self.map)?;
        f.write_all(&crc32fast::hash(&self.map).to_le_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, dir.join("ranges.bin"))?;
        sync_directory(dir)?;
        self.last = Instant::now();
        self.dirty = false;
        Ok(())
    }
}
