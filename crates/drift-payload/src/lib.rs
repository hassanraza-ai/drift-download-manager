//! Checkpointed, fixed-length download payloads.
//!
//! Each sink owns one private job directory. The caller must verify the remote
//! source identity and supply the same generation only for the same job and
//! source representation. The directory and its parents must be controlled by
//! the application. Create a fresh directory for a replacement generation.
//! Treat files left by a failed create or open as repair data.

use sha2::{Digest, Sha256};
use std::{
    fmt,
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

pub const BLOCK_SIZE: usize = 64 * 1024;
const MAX_BITMAP_BYTES: u64 = 16 * 1024 * 1024;
const MAGIC: &[u8; 8] = b"DRFTPAY1";
const HEADER_SIZE: usize = MAGIC.len() + 32 + 8;
const DIGEST_SIZE: usize = 32;
const PAYLOAD: &str = "file.part";
const CHECKPOINT: &str = "ranges.bin";
const STAGING: &str = "ranges.bin.tmp";
const LOCK: &str = "payload.lock";

/// A caller-owned generation binds these bytes to a job and a verified source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    pub generation: [u8; 32],
    pub total: u64,
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    InUse,
    InvalidCheckpoint,
    IdentityMismatch,
    PayloadLengthMismatch,
    SizeLimit,
    BlockOutOfRange,
    IncorrectBlockLength,
    BlockAlreadyWritten,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => err.fmt(f),
            Self::InUse => f.write_str("the payload is already open"),
            Self::InvalidCheckpoint => f.write_str("the payload checkpoint is invalid"),
            Self::IdentityMismatch => f.write_str("the payload belongs to a different generation"),
            Self::PayloadLengthMismatch => {
                f.write_str("the payload length differs from the checkpoint")
            }
            Self::SizeLimit => f.write_str("the payload exceeds the checkpoint size limit"),
            Self::BlockOutOfRange => f.write_str("the block is outside the payload"),
            Self::IncorrectBlockLength => f.write_str("the write must contain one complete block"),
            Self::BlockAlreadyWritten => f.write_str("the block has already been written"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A single writer which accepts complete blocks and commits them in batches.
pub struct SegmentSink {
    directory: PathBuf,
    identity: Identity,
    block_count: u64,
    payload: File,
    lock: File,
    written: Vec<u8>,
    committed: Vec<u8>,
}

impl SegmentSink {
    /// Create a new private job directory and size its payload.
    ///
    /// Setting the length permits sparse allocation where the filesystem does
    /// so by default. Other filesystems may reserve space up front.
    pub fn create(directory: &Path, identity: Identity) -> Result<Self, Error> {
        let (block_count, bitmap_len) = layout(identity)?;
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;
        let lock = exclusive_lock(open_new(&directory.join(LOCK))?)?;
        let payload = open_new(&directory.join(PAYLOAD))?;
        payload.set_len(identity.total)?;

        let sink = Self {
            directory: directory.to_owned(),
            identity,
            block_count,
            payload,
            lock,
            written: vec![0; bitmap_len],
            committed: vec![0; bitmap_len],
        };
        sink.write_checkpoint()?;
        let parent = directory
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        sync_directory(parent)?;
        Ok(sink)
    }

    /// Reopen a payload at the last committed checkpoint. The temporary file
    /// from an interrupted checkpoint is ignored. An invalid permanent file
    /// is reported for repair and all job data is retained.
    pub fn open(directory: &Path, expected: Identity) -> Result<Self, Error> {
        let (block_count, _) = layout(expected)?;
        if !directory.symlink_metadata()?.is_dir() {
            return Err(Error::InvalidCheckpoint);
        }
        let lock = exclusive_lock(open_existing(&directory.join(LOCK))?)?;
        let committed = read_checkpoint(&directory.join(CHECKPOINT), expected)?;
        let payload = open_existing(&directory.join(PAYLOAD))?;
        if payload.metadata()?.len() != expected.total {
            return Err(Error::PayloadLengthMismatch);
        }
        Ok(Self {
            directory: directory.to_owned(),
            identity: expected,
            block_count,
            payload,
            lock,
            written: committed.clone(),
            committed,
        })
    }

    pub fn block_count(&self) -> u64 {
        self.block_count
    }

    pub fn is_committed(&self, index: u64) -> Result<bool, Error> {
        let (byte, mask) = self.bit(index)?;
        Ok(self.committed[byte] & mask != 0)
    }

    pub fn committed_len(&self) -> u64 {
        let blocks: u64 = self
            .committed
            .iter()
            .map(|byte| u64::from(byte.count_ones()))
            .sum();
        let last = self.block_count.saturating_sub(1);
        let omitted = if self.is_committed(last).unwrap_or(false) {
            self.block_count * BLOCK_SIZE as u64 - self.identity.total
        } else {
            0
        };
        blocks * BLOCK_SIZE as u64 - omitted
    }

    /// Write the complete block at its absolute byte offset.
    ///
    /// A failed write leaves the block unmarked and safe to retry. Successfully
    /// written blocks cannot be overwritten in this session. After reopening,
    /// blocks absent from the checkpoint can be safely written again.
    pub fn write_block(&mut self, index: u64, data: &[u8]) -> Result<(), Error> {
        let (byte, mask) = self.bit(index)?;
        let offset = index * BLOCK_SIZE as u64;
        let size = (self.identity.total - offset).min(BLOCK_SIZE as u64) as usize;
        if data.len() != size {
            return Err(Error::IncorrectBlockLength);
        }
        if self.written[byte] & mask != 0 {
            return Err(Error::BlockAlreadyWritten);
        }
        self.payload.seek(SeekFrom::Start(offset))?;
        self.payload.write_all(data)?;
        self.written[byte] |= mask;
        Ok(())
    }

    /// Sync the payload before atomically publishing new completion bits.
    ///
    /// Unix also syncs the directory entry after rename. On Windows the
    /// standard rename and file sync are used. Power-loss durability of the
    /// renamed directory entry still needs filesystem-specific validation.
    ///
    /// After an I/O error, the in-memory committed count stays at the last
    /// acknowledged checkpoint. Reopening reads the authoritative snapshot,
    /// which may be newer if only the final directory sync failed.
    pub fn checkpoint(&mut self) -> Result<(), Error> {
        if self.written != self.committed {
            self.write_checkpoint()?;
            self.committed.copy_from_slice(&self.written);
        }
        Ok(())
    }

    fn bit(&self, index: u64) -> Result<(usize, u8), Error> {
        if index >= self.block_count {
            return Err(Error::BlockOutOfRange);
        }
        Ok(((index / 8) as usize, 1 << (index % 8)))
    }

    fn write_checkpoint(&self) -> Result<(), Error> {
        self.payload.sync_all()?;
        let staging = self.directory.join(STAGING);
        match fs::remove_file(&staging) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }

        let header = encode_header(self.identity);
        let mut file = open_new(&staging)?;
        file.write_all(&header)?;
        file.write_all(&self.written)?;
        file.write_all(&checksum(&header, &self.written))?;
        file.sync_all()?;
        drop(file);
        fs::rename(staging, self.directory.join(CHECKPOINT))?;
        sync_directory(&self.directory)
    }
}

impl Drop for SegmentSink {
    fn drop(&mut self) {
        // A child being spawned can briefly inherit the descriptor before exec.
        // Release the lock explicitly as soon as this sink stops owning it.
        let _ = self.lock.unlock();
    }
}

fn layout(identity: Identity) -> Result<(u64, usize), Error> {
    let blocks = identity.total.div_ceil(BLOCK_SIZE as u64);
    let bytes = blocks.div_ceil(8);
    if bytes > MAX_BITMAP_BYTES {
        return Err(Error::SizeLimit);
    }
    Ok((blocks, bytes as usize))
}

fn encode_header(identity: Identity) -> [u8; HEADER_SIZE] {
    let mut header = [0; HEADER_SIZE];
    header[..8].copy_from_slice(MAGIC);
    header[8..40].copy_from_slice(&identity.generation);
    header[40..].copy_from_slice(&identity.total.to_le_bytes());
    header
}

fn checksum(header: &[u8; HEADER_SIZE], bitmap: &[u8]) -> [u8; DIGEST_SIZE] {
    let mut digest = Sha256::new();
    digest.update(header);
    digest.update(bitmap);
    digest.finalize().into()
}

fn read_checkpoint(path: &Path, expected: Identity) -> Result<Vec<u8>, Error> {
    let mut file = open_existing(path)?;
    let mut header = [0; HEADER_SIZE];
    let file_len = file.metadata()?.len();
    if file_len < (HEADER_SIZE + DIGEST_SIZE) as u64 {
        return Err(Error::InvalidCheckpoint);
    }
    read_snapshot(&mut file, &mut header)?;
    if &header[..8] != MAGIC {
        return Err(Error::InvalidCheckpoint);
    }

    let total = u64::from_le_bytes(header[40..].try_into().expect("eight length bytes"));
    let actual = Identity {
        generation: header[8..40].try_into().expect("32 generation bytes"),
        total,
    };
    let (actual_blocks, actual_bitmap_len) =
        layout(actual).map_err(|_| Error::InvalidCheckpoint)?;
    if file_len != (HEADER_SIZE + actual_bitmap_len + DIGEST_SIZE) as u64 {
        return Err(Error::InvalidCheckpoint);
    }

    let mut bitmap = vec![0; actual_bitmap_len];
    let mut digest = [0; DIGEST_SIZE];
    read_snapshot(&mut file, &mut bitmap)?;
    read_snapshot(&mut file, &mut digest)?;
    let unused = (8 - actual_blocks % 8) % 8;
    if digest != checksum(&header, &bitmap)
        || unused != 0 && bitmap.last().is_some_and(|byte| byte >> (8 - unused) != 0)
    {
        return Err(Error::InvalidCheckpoint);
    }
    if actual != expected {
        return Err(Error::IdentityMismatch);
    }
    Ok(bitmap)
}

fn read_snapshot(file: &mut File, bytes: &mut [u8]) -> Result<(), Error> {
    match file.read_exact(bytes) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Err(Error::InvalidCheckpoint),
        result => Ok(result?),
    }
}

fn open_new(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
}

fn open_existing(path: &Path) -> Result<File, Error> {
    if !path.symlink_metadata()?.is_file() {
        return Err(Error::InvalidCheckpoint);
    }
    Ok(OpenOptions::new().read(true).write(true).open(path)?)
}

fn exclusive_lock(file: File) -> Result<File, Error> {
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Error::InUse),
        Err(TryLockError::Error(error)) => Err(Error::Io(error)),
    }
}

fn sync_directory(directory: &Path) -> Result<(), Error> {
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}

#[cfg(test)]
mod tests;
