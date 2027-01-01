//! Binary responses larger than the in-memory threshold are staged in an
//! anonymous file. Commit chunks and the URL's completion in one transaction.
use super::*;
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, Write};

pub const MAX_FILE: usize = 2 * 1024 * 1024 * 1024;
const INLINE: usize = 4 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;
const DOCUMENT: usize = 64 * 1024 * 1024;

pub(super) struct Spool {
    file: File,
    bytes: usize,
    hash: Sha256,
}

pub(super) fn document(mime: &str) -> bool {
    matches!(mime, "text/html" | "text/css" | "application/xhtml+xml")
}

impl Response {
    pub(super) fn size(&self) -> usize {
        self.spool.as_ref().map_or(self.bytes.len(), |s| s.bytes)
    }

    pub(super) fn budget(&self, limit: usize) -> usize {
        if document(&self.mime) {
            limit.min(DOCUMENT)
        } else {
            limit.min(MAX_FILE)
        }
    }

    pub(super) fn append(&mut self, dir: &Path, limit: usize, chunk: &[u8]) -> Result<()> {
        let budget = self.budget(limit);
        ensure!(
            chunk.len() <= budget.saturating_sub(self.size()),
            "File exceeds budget"
        );
        if self.spool.is_none() && !document(&self.mime) && self.bytes.len() + chunk.len() > INLINE
        {
            let mut file = tempfile::tempfile_in(dir)?;
            file.write_all(&self.bytes)?;
            self.spool = Some(Spool {
                file,
                bytes: self.bytes.len(),
                hash: Sha256::new_with_prefix(&self.bytes),
            });
            self.bytes = Vec::new();
        }
        if let Some(s) = &mut self.spool {
            s.file.write_all(chunk)?;
            s.hash.update(chunk);
            s.bytes += chunk.len();
        } else {
            self.bytes.extend_from_slice(chunk);
        }
        Ok(())
    }

    pub(super) fn store(
        &mut self,
        db: &rusqlite::Transaction<'_>,
        stop: &AtomicBool,
    ) -> Result<Option<String>> {
        let Some(s) = &mut self.spool else {
            let digest = rewrite::digest(&self.bytes);
            db.execute(
                "INSERT INTO contents(sha,payload) VALUES (?,?) ON CONFLICT(sha) DO NOTHING",
                params![digest, self.bytes],
            )?;
            return Ok(Some(digest));
        };
        let digest = format!("{:x}", s.hash.clone().finalize());
        if db.execute(
            "INSERT INTO assets(sha,size) VALUES (?,?) ON CONFLICT(sha) DO NOTHING",
            params![digest, s.bytes as i64],
        )? == 0
        {
            return Ok(Some(digest));
        }
        let mut insert = db.prepare("INSERT INTO asset_chunks(sha,part,payload) VALUES(?,?,?)")?;
        let mut buffer = vec![0u8; CHUNK];
        let mut hash = Sha256::new();
        s.file.rewind()?;
        for (part, offset) in (0..s.bytes).step_by(CHUNK).enumerate() {
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let data = &mut buffer[..CHUNK.min(s.bytes - offset)];
            s.file.read_exact(data)?;
            hash.update(&*data);
            insert.execute(params![digest, part as i64, &*data])?;
        }
        ensure!(
            format!("{:x}", hash.finalize()) == digest,
            "Staged content checksum mismatch"
        );
        Ok(Some(digest))
    }
}

/// Verify the size, sequence and digest before the caller publishes any output.
/// False means cancellation. The caller must discard all temporary files.
pub(super) fn stream(
    db: &Connection,
    sha: &str,
    size: usize,
    stop: &AtomicBool,
    mut write: impl FnMut(&[u8]) -> Result<()>,
) -> Result<bool> {
    ensure!((1..=MAX_FILE).contains(&size), "Invalid stored asset size");
    let mut stmt = db.prepare("SELECT part,payload FROM asset_chunks WHERE sha=? ORDER BY part")?;
    let mut rows = stmt.query([sha])?;
    let mut hash = Sha256::new();
    let mut seen = 0;
    while let Some(row) = rows.next()? {
        if stop.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let bytes = row.get_ref(1)?.as_blob()?;
        ensure!(
            seen < size
                && row.get::<_, i64>(0)? == (seen / CHUNK) as i64
                && bytes.len() == CHUNK.min(size - seen),
            "Invalid stored asset chunk"
        );
        seen += bytes.len();
        hash.update(bytes);
        write(bytes)?;
    }
    ensure!(
        seen == size && format!("{:x}", hash.finalize()) == sha,
        "Stored content checksum mismatch"
    );
    Ok(true)
}
