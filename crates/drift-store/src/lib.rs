//! Drift's versioned SQLite store and the read-only input side of legacy migration.

mod legacy;

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior,
    types::{FromSql, FromSqlError, FromSqlResult, ValueRef},
};
use serde::Deserialize;
use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

pub use legacy::{ImportOutcome, LegacySettings};

const DB_NAME: &str = "drift.sqlite3";
const SCHEMA_VERSION: i64 = 1;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Sqlite(rusqlite::Error),
    UnsupportedSchema(i64),
    WalUnavailable,
    LegacyInUse,
    InvalidLegacyJson { line: usize, column: usize },
    InvalidLegacySettings,
    InvalidLegacyJob { position: usize },
    BackupConflict,
    StoreAlreadyPopulated,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "Could not access the Drift profile: {error}"),
            Self::Sqlite(error) => write!(f, "Could not access the Drift database: {error}"),
            Self::UnsupportedSchema(version) => {
                write!(
                    f,
                    "Drift database schema {version} is unsupported by this build."
                )
            }
            Self::WalUnavailable => write!(f, "The Drift database requires SQLite WAL mode."),
            Self::LegacyInUse => write!(f, "Close the previous version of Drift before importing."),
            Self::InvalidLegacyJson { line, column } => {
                write!(
                    f,
                    "The legacy queue contains invalid data at line {line}, column {column}."
                )
            }
            Self::InvalidLegacySettings => write!(f, "The legacy queue has invalid settings."),
            Self::InvalidLegacyJob { position } => {
                write!(f, "The legacy queue has invalid values in job {position}.")
            }
            Self::BackupConflict => {
                write!(
                    f,
                    "The existing queue.json.bak differs from the legacy queue."
                )
            }
            Self::StoreAlreadyPopulated => {
                write!(f, "The Drift database already contains jobs or settings.")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sqlite(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
pub enum JobStatus {
    Queued,
    Downloading,
    Pausing,
    Paused,
    Cancelling,
    Cancelled,
    Failed,
    Completed,
    #[serde(skip)]
    NeedsRepair,
}

impl JobStatus {
    fn as_db_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Pausing => "pausing",
            Self::Paused => "paused",
            Self::Cancelling => "cancelling",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Completed => "completed",
            Self::NeedsRepair => "repair",
        }
    }
}

impl FromSql for JobStatus {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "queued" => Ok(Self::Queued),
            "downloading" => Ok(Self::Downloading),
            "pausing" => Ok(Self::Pausing),
            "paused" => Ok(Self::Paused),
            "cancelling" => Ok(Self::Cancelling),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            "completed" => Ok(Self::Completed),
            "repair" => Ok(Self::NeedsRepair),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredJob {
    pub id: String,
    pub url: String,
    pub folder: PathBuf,
    pub name: String,
    pub status: JobStatus,
    /// Bytes reported by the legacy queue. Recovery must validate the staged payload.
    pub received: u64,
    pub total: Option<u64>,
    pub path: String,
    pub error: String,
    pub sort_order: u64,
    pub legacy_status: Option<JobStatus>,
    pub legacy_stage: Option<PathBuf>,
}

pub struct Store {
    directory: PathBuf,
    connection: Connection,
}

impl Store {
    pub fn open(directory: impl AsRef<Path>) -> Result<Self> {
        let directory = directory.as_ref().to_path_buf();
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(&directory)?;

        let database = directory.join(DB_NAME);
        let mut create = OpenOptions::new();
        create.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            create.mode(0o600);
        }
        match create.open(&database) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }

        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut connection = Connection::open_with_flags(&database, flags)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        let version = schema_version(&connection)?;
        let journal: String =
            connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if !journal.eq_ignore_ascii_case("wal") {
            return Err(Error::WalUnavailable);
        }
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        if version == 0 {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if schema_version(&transaction)? == 0 {
                transaction.execute_batch(include_str!("schema.sql"))?;
                transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            }
            transaction.commit()?;
        }
        Ok(Self {
            directory,
            connection,
        })
    }

    pub fn jobs(&self) -> Result<Vec<StoredJob>> {
        let mut statement = self.connection.prepare(
            "SELECT id, url, folder, name, status, received, total, path, error,
                    sort_order, legacy_status, legacy_stage
             FROM jobs ORDER BY sort_order, id",
        )?;
        let jobs = statement.query_map([], |row| {
            Ok(StoredJob {
                id: row.get(0)?,
                url: row.get(1)?,
                folder: PathBuf::from(row.get::<_, String>(2)?),
                name: row.get(3)?,
                status: row.get(4)?,
                received: row.get(5)?,
                total: row.get(6)?,
                path: row.get(7)?,
                error: row.get(8)?,
                sort_order: row.get(9)?,
                legacy_status: row.get(10)?,
                legacy_stage: row.get::<_, Option<String>>(11)?.map(PathBuf::from),
            })
        })?;
        Ok(jobs.collect::<rusqlite::Result<_>>()?)
    }

    pub fn legacy_settings(&self) -> Result<Option<LegacySettings>> {
        self.connection
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                [legacy::SETTINGS_KEY],
                |row| {
                    let setting = row.get::<_, String>(0)?;
                    serde_json::from_str(&setting).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            0,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }
}

fn schema_version(connection: &Connection) -> Result<i64> {
    let version = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    match version {
        0 | SCHEMA_VERSION => Ok(version),
        _ => Err(Error::UnsupportedSchema(version)),
    }
}

#[cfg(test)]
mod tests;
