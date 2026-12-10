use crate::{Error, JobStatus, Result, Store};
use rusqlite::{Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub(crate) const SETTINGS_KEY: &str = "legacy_queue";
const IMPORT_NAME: &str = "queue-json-v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportOutcome {
    NoLegacyQueue,
    AlreadyImported,
    Imported { jobs: usize },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct LegacySettings {
    pub folder: PathBuf,
    pub active: u8,
    pub connections: u8,
    #[serde(default = "clipboard_default")]
    pub watch_clipboard: bool,
}

fn clipboard_default() -> bool {
    true
}

#[derive(Deserialize)]
struct Queue {
    settings: LegacySettings,
    jobs: Vec<Job>,
}

#[derive(Deserialize)]
struct Job {
    id: String,
    url: String,
    folder: PathBuf,
    name: String,
    status: JobStatus,
    received: u64,
    total: Option<u64>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    error: String,
}

impl Store {
    /// Import the queue from Drift's JSON-based releases while holding their profile lock.
    ///
    /// The import never edits the legacy queue or anything in its download folders. To cut
    /// over a live app, the caller must prevent old versions from writing the profile after
    /// this migration finishes.
    pub fn import_legacy_queue(&mut self) -> Result<ImportOutcome> {
        self.connection.pragma_update(None, "synchronous", "FULL")?;
        let result = import_queue(&mut self.connection, &self.directory);
        let restore = self.connection.pragma_update(None, "synchronous", "NORMAL");
        let outcome = result?;
        restore?;
        Ok(outcome)
    }
}

fn import_queue(connection: &mut rusqlite::Connection, directory: &Path) -> Result<ImportOutcome> {
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let imported: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM imports WHERE name = ?1)",
        [IMPORT_NAME],
        |row| row.get(0),
    )?;
    if imported {
        return Ok(ImportOutcome::AlreadyImported);
    }

    let _lock = lock_legacy_queue(directory)?;
    let bytes = match fs::read(directory.join("queue.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ImportOutcome::NoLegacyQueue);
        }
        Err(error) => return Err(error.into()),
    };
    let queue: Queue =
        serde_json::from_slice(&bytes).map_err(|error| Error::InvalidLegacyJson {
            line: error.line(),
            column: error.column(),
        })?;

    let populated: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs) OR EXISTS(SELECT 1 FROM settings)",
        [],
        |row| row.get(0),
    )?;
    if populated {
        return Err(Error::StoreAlreadyPopulated);
    }
    save_snapshot(&transaction, &queue)?;
    ensure_backup(directory, &bytes)?;
    transaction.execute("INSERT INTO imports (name) VALUES (?1)", [IMPORT_NAME])?;
    transaction.commit()?;
    Ok(ImportOutcome::Imported {
        jobs: queue.jobs.len(),
    })
}

fn lock_legacy_queue(directory: &Path) -> Result<File> {
    let mut open = OpenOptions::new();
    open.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let lock = open.open(directory.join("queue.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(Error::LegacyInUse),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn save_snapshot(transaction: &Transaction<'_>, queue: &Queue) -> Result<()> {
    let settings = &queue.settings;
    if !(1..=5).contains(&settings.active) || !(1..=8).contains(&settings.connections) {
        return Err(Error::InvalidLegacySettings);
    }

    let encoded = serde_json::to_string(settings).map_err(io::Error::other)?;
    transaction.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)",
        params![SETTINGS_KEY, encoded],
    )?;

    let mut insert = transaction.prepare(
        "INSERT INTO jobs (
            id, url, folder, name, status, received, total, path, error,
            sort_order, legacy_status, legacy_stage
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    for (position, job) in queue.jobs.iter().enumerate() {
        if job.id.len() != 32 || Uuid::try_parse(&job.id).is_err() || !job.folder.is_absolute() {
            return Err(Error::InvalidLegacyJob {
                position: position + 1,
            });
        }
        let (status, stage) = recovered_status(job);
        insert.execute(params![
            job.id,
            job.url,
            job.folder.to_str(),
            job.name,
            status.as_db_str(),
            job.received,
            job.total,
            job.path,
            job.error,
            position,
            job.status.as_db_str(),
            stage.as_ref().and_then(|path| path.to_str()),
        ])?;
    }
    Ok(())
}

fn recovered_status(job: &Job) -> (JobStatus, Option<PathBuf>) {
    use JobStatus::*;

    let stage = job.folder.join(format!(".drift-{}.partial", job.id));
    let stage_may_exist = !matches!(
        stage.symlink_metadata(),
        Err(error) if error.kind() == io::ErrorKind::NotFound
    );
    let is_terminal = matches!(job.status, Completed | Cancelled);
    let needs_repair = !is_terminal && (stage_may_exist || job.received > 0);
    let recovered = if needs_repair {
        NeedsRepair
    } else {
        match job.status {
            Downloading | Pausing => Paused,
            Cancelling => Cancelled,
            other => other,
        }
    };
    (
        recovered,
        (needs_repair || stage_may_exist).then_some(stage),
    )
}

fn ensure_backup(directory: &Path, bytes: &[u8]) -> Result<()> {
    let backup = directory.join("queue.json.bak");
    match backup.symlink_metadata() {
        Ok(_) => return verify_backup(directory, &backup, bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    let mut temp = NamedTempFile::new_in(directory)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(&backup) {
        Ok(backup) => {
            backup.sync_all()?;
            sync_backup_directory(directory)
        }
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            verify_backup(directory, &backup, bytes)
        }
        Err(error) => Err(error.error.into()),
    }
}

fn verify_backup(directory: &Path, backup: &Path, bytes: &[u8]) -> Result<()> {
    if !backup.symlink_metadata()?.file_type().is_file() || fs::read(backup)? != bytes {
        return Err(Error::BackupConflict);
    }
    #[cfg(unix)]
    File::open(backup)?.sync_all()?;
    sync_backup_directory(directory)
}

fn sync_backup_directory(directory: &Path) -> Result<()> {
    // Unix directory entries can be flushed separately from the backup file.
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}
