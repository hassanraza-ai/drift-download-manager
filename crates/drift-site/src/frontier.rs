use drift_core::{
    Error, Result,
    site::{FailedResource, Report},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::path::Path;

const PENDING: i64 = 0;
pub(crate) const DONE: i64 = 1;
pub(crate) const FAILED: i64 = 2;
pub(crate) const SKIPPED: i64 = 3;

pub(crate) struct Page {
    pub address: String,
    pub level: u8,
}

pub(crate) fn open(directory: &Path) -> Result<Connection> {
    let connection = Connection::open(directory.join("frontier.sqlite")).map_err(database)?;
    connection
        .execute_batch(
            "PRAGMA busy_timeout = 5000;
         PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS pages (
             address TEXT PRIMARY KEY,
             level INTEGER NOT NULL,
             state INTEGER NOT NULL DEFAULT 0,
             bytes INTEGER NOT NULL DEFAULT 0,
             error TEXT
         );
         CREATE INDEX IF NOT EXISTS frontier ON pages (state, level);
         CREATE TABLE IF NOT EXISTS robots (
             address TEXT PRIMARY KEY,
             contents BLOB NOT NULL,
             received INTEGER NOT NULL,
             expires INTEGER NOT NULL
         ) STRICT;",
        )
        .map_err(database)?;
    Ok(connection)
}

pub(crate) fn retry_failed(connection: &Connection) -> Result<()> {
    connection
        .execute(
            "UPDATE pages SET state = ?1, error = NULL WHERE state = ?2",
            [PENDING, FAILED],
        )
        .map_err(database)?;
    Ok(())
}

pub(crate) fn next(connection: &Connection) -> Result<Option<Page>> {
    connection
        .query_row(
            "SELECT address, level FROM pages WHERE state = ?1 ORDER BY level, rowid LIMIT 1",
            [PENDING],
            |row| {
                Ok(Page {
                    address: row.get(0)?,
                    level: row.get(1)?,
                })
            },
        )
        .optional()
        .map_err(database)
}

pub(crate) fn insert(
    transaction: &Transaction<'_>,
    address: &str,
    level: u8,
    maximum: u32,
) -> Result<bool> {
    if transaction
        .query_row("SELECT 1 FROM pages WHERE address = ?1", [address], |_| {
            Ok(())
        })
        .optional()
        .map_err(database)?
        .is_some()
    {
        return Ok(true);
    }
    let count: u32 = transaction
        .query_row("SELECT count(*) FROM pages", [], |row| row.get(0))
        .map_err(database)?;
    if count >= maximum {
        return Ok(false);
    }
    transaction
        .execute(
            "INSERT INTO pages (address, level) VALUES (?1, ?2)",
            params![address, level],
        )
        .map_err(database)?;
    Ok(true)
}

pub(crate) fn finish(
    connection: &Connection,
    page: &Page,
    state: i64,
    bytes: u64,
    error: Option<&str>,
) -> Result<()> {
    connection
        .execute(
            "UPDATE pages SET state = ?2, bytes = ?3, error = ?4 WHERE address = ?1",
            params![
                page.address,
                state,
                i64::try_from(bytes)
                    .map_err(|_| Error::Message("Invalid site resource size.".into()))?,
                error
            ],
        )
        .map_err(database)?;
    Ok(())
}

pub(crate) fn saved_addresses(connection: &Connection) -> Result<Vec<String>> {
    let mut query = connection
        .prepare("SELECT address FROM pages WHERE state = ?1 ORDER BY rowid")
        .map_err(database)?;
    let saved = query
        .query_map([DONE], |row| row.get(0))
        .map_err(database)?;
    saved
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(database)
}

pub(crate) fn report(connection: &Connection) -> Result<Report> {
    let mut report = connection
        .query_row(
            "SELECT count(*) FILTER (WHERE state = 0),
                count(*) FILTER (WHERE state = 1),
                count(*) FILTER (WHERE state = 2),
                count(*) FILTER (WHERE state = 3),
                coalesce(sum(bytes), 0)
         FROM pages",
            [],
            |row| {
                Ok(Report {
                    pending: count(row, 0)?,
                    saved: count(row, 1)?,
                    failed: count(row, 2)?,
                    skipped: count(row, 3)?,
                    bytes: count(row, 4)?,
                    failures: Vec::new(),
                })
            },
        )
        .map_err(database)?;
    if report.failed > 0 {
        let mut statement = connection
            .prepare(
                "SELECT address, error FROM pages WHERE state = ?1 ORDER BY rowid DESC LIMIT 50",
            )
            .map_err(database)?;
        let failures = statement
            .query_map([FAILED], |row| {
                let address: String = row.get(0)?;
                let address = drift_core::validate_url(&address)
                    .map(|mut url| {
                        url.set_query(None);
                        url.set_fragment(None);
                        url.to_string()
                    })
                    .unwrap_or_default();
                Ok(FailedResource {
                    address,
                    reason: row
                        .get::<_, Option<String>>(1)?
                        .unwrap_or_else(|| "Could not fetch this resource.".into()),
                })
            })
            .map_err(database)?;
        report.failures = failures
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(database)?;
    }
    Ok(report)
}

fn count(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value = row.get::<_, i64>(index)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, value))
}

pub(crate) fn database(error: rusqlite::Error) -> Error {
    Error::Message(format!("Could not update the site project. {error}"))
}
