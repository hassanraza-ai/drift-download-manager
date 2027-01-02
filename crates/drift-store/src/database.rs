//! The settings row doubles as the import marker. No partially imported state
//! becomes visible, even when killed between backup and transaction commit.
use super::{files, read_json, sync_directory};
use drift_core::{Job, Settings, State, clipboard_default, home};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashSet, io, path::Path};

pub struct Database(Connection);

impl Database {
    pub fn open(dir: &Path) -> io::Result<(Self, State)> {
        let conn = Connection::open(dir.join("drift.db")).map_err(io::Error::other)?;
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(io::Error::other)?;
        if version > 1 {
            return Err(io::Error::other("Queue requires a newer Drift version"));
        }
        conn.execute_batch("PRAGMA journal_mode=WAL;
            PRAGMA synchronous=FULL;
            BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS settings(id INTEGER PRIMARY KEY CHECK(id=1), body TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS jobs(id TEXT PRIMARY KEY, position INTEGER NOT NULL, body TEXT NOT NULL,
                status TEXT GENERATED ALWAYS AS (json_extract(body,'$.status')) VIRTUAL,
                name TEXT GENERATED ALWAYS AS (json_extract(body,'$.name')) VIRTUAL);
            CREATE INDEX IF NOT EXISTS jobs_status ON jobs(status);
            CREATE INDEX IF NOT EXISTS jobs_position ON jobs(position);
            CREATE TABLE IF NOT EXISTS host_hints(origin TEXT PRIMARY KEY, failed_ms INTEGER NOT NULL);").map_err(io::Error::other)?;
        // Setting user_version to its current value still dirties page one.
        // Avoid a FULL WAL sync on every resume. Keep the additive schema
        // checks above for early v1 profiles that predate host_hints.
        if version == 0 {
            conn.pragma_update(None, "user_version", 1)
                .map_err(io::Error::other)?;
        }
        conn.execute_batch("COMMIT;").map_err(io::Error::other)?;
        let mut db = Self(conn);
        let state = if let Some(s) = db.load()? {
            s
        } else {
            let legacy = dir.join("queue.json");
            let s = match read_json::<State>(&legacy) {
                Ok(mut s) => {
                    validate(&s)?;
                    // 0.4 could persist Queued and then begin downloading
                    // without another queue save. Treat its interrupted parts
                    // like interrupted Downloading jobs, leaving new jobs ready.
                    for job in &mut s.jobs {
                        if job.status == drift_core::Status::Queued
                            && job.stage().join("parts.json").is_file()
                        {
                            job.status = drift_core::Status::Paused;
                        }
                    }
                    let backup = dir.join("queue.json.bak");
                    if !backup.try_exists()? {
                        let mut copy = tempfile::NamedTempFile::new_in(dir)?;
                        io::copy(&mut files::read(&legacy)?, &mut copy)?;
                        copy.as_file().sync_all()?;
                        copy.persist_noclobber(backup).map_err(|e| e.error)?;
                        sync_directory(dir)?;
                    }
                    drift_core::fault("legacy-backup");
                    s
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => State {
                    settings: Settings {
                        portable_root: None,
                        desktop: drift_core::desktop::Desktop {
                            setup_pending: true,
                            ..Default::default()
                        },
                        automation: Default::default(),
                        folder: home().join("Downloads"),
                        active: 5,
                        connections: 4,
                        watch_clipboard: clipboard_default(),
                    },
                    jobs: Vec::new(),
                },
                Err(e) => return Err(e),
            };
            db.save(&s)?;
            s
        };
        validate(&state)?;
        Ok((db, state))
    }

    fn load(&self) -> io::Result<Option<State>> {
        let settings: Option<String> = self
            .0
            .query_row("SELECT body FROM settings WHERE id=1", [], |r| r.get(0))
            .optional()
            .map_err(io::Error::other)?;
        let Some(settings) = settings else {
            return Ok(None);
        };
        let mut stmt = self
            .0
            .prepare("SELECT id,body FROM jobs ORDER BY position")
            .map_err(io::Error::other)?;
        let mut jobs = Vec::new();
        let mut rows = stmt.query([]).map_err(io::Error::other)?;
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let body: String = row.get(1).map_err(io::Error::other)?;
            let job: Job = serde_json::from_str(&body)?;
            if job.id != row.get::<_, String>(0).map_err(io::Error::other)? {
                return Err(io::Error::other("Job ID mismatch"));
            }
            jobs.push(job);
        }
        Ok(Some(State {
            settings: serde_json::from_str(&settings)?,
            jobs,
        }))
    }

    /// Advisory split history. A queue can outlive its network conditions.
    /// Ignore stale or future timestamps, including after a wall-clock rollback.
    pub fn split_failure_age(
        &self,
        origin: &str,
        now_ms: i64,
    ) -> io::Result<Option<std::time::Duration>> {
        let last: Option<i64> = self
            .0
            .query_row(
                "SELECT failed_ms FROM host_hints WHERE origin=?1",
                [origin],
                |r| r.get(0),
            )
            .optional()
            .map_err(io::Error::other)?;
        Ok(last
            .and_then(|last| now_ms.checked_sub(last))
            .filter(|age| (0..86_400_000).contains(age))
            .map(|ms| std::time::Duration::from_millis(ms as u64)))
    }

    pub fn note_split_failure(&mut self, origin: &str, now_ms: i64) -> io::Result<()> {
        let tx = self.0.transaction().map_err(io::Error::other)?;
        tx.execute(
            "INSERT INTO host_hints(origin,failed_ms) VALUES(?1,?2)
                    ON CONFLICT(origin) DO UPDATE SET failed_ms=excluded.failed_ms",
            params![origin, now_ms],
        )
        .map_err(io::Error::other)?;
        tx.execute(
            "DELETE FROM host_hints WHERE failed_ms <= ?1 OR failed_ms > ?2 OR origin IN
            (SELECT origin FROM host_hints ORDER BY failed_ms DESC,origin LIMIT -1 OFFSET 1024)",
            params![now_ms.saturating_sub(86_400_000), now_ms],
        )
        .map_err(io::Error::other)?;
        tx.commit().map_err(io::Error::other)
    }

    pub fn save(&mut self, state: &State) -> io::Result<()> {
        self.persist(state, 0, true)
    }

    pub fn append(&mut self, state: &State, first: usize) -> io::Result<()> {
        self.persist(state, first, false)
    }

    pub fn update(&self, job: &Job) -> io::Result<()> {
        let changed = self
            .0
            .execute(
                "UPDATE jobs SET body=? WHERE id=?",
                params![serde_json::to_string(job)?, job.id],
            )
            .map_err(io::Error::other)?;
        if changed == 0 {
            return Err(io::Error::other("Missing persistent job"));
        }
        Ok(())
    }

    fn persist(&mut self, state: &State, first: usize, prune: bool) -> io::Result<()> {
        let tx = self.0.transaction().map_err(io::Error::other)?;
        tx.execute("INSERT INTO settings VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET body=excluded.body WHERE body != excluded.body",
            [serde_json::to_string(&state.settings)?]).map_err(io::Error::other)?;
        {
            let mut insert = tx
                .prepare_cached(
                    "INSERT INTO jobs(id,position,body) VALUES(?1,?2,?3)
                ON CONFLICT(id) DO UPDATE SET body=excluded.body, position=excluded.position
                WHERE body!=excluded.body OR position!=excluded.position",
                )
                .map_err(io::Error::other)?;
            for (position, job) in state.jobs.iter().enumerate().skip(first) {
                insert
                    .execute(params![
                        job.id,
                        i64::try_from(position).map_err(io::Error::other)?,
                        serde_json::to_string(job)?
                    ])
                    .map_err(io::Error::other)?;
            }
        }
        if prune {
            let ids = state.jobs.iter().map(|j| &j.id).collect::<Vec<_>>();
            tx.execute(
                "DELETE FROM jobs WHERE id NOT IN (SELECT value FROM json_each(?1))",
                [serde_json::to_string(&ids)?],
            )
            .map_err(io::Error::other)?;
        }
        drift_core::fault("db-commit");
        tx.commit().map_err(io::Error::other)
    }
}

fn validate(s: &State) -> io::Result<()> {
    let mut ids = HashSet::new();
    if !(1..=drift_core::MAX_ACTIVE_JOBS).contains(&s.settings.active)
        || !(1..=32).contains(&s.settings.connections)
        || s.jobs.iter().any(|j| {
            !j.folder.is_absolute()
                || j.id.len() != 32
                || !j.id.bytes().all(|b| b.is_ascii_hexdigit())
                || !ids.insert(j.id.to_ascii_lowercase())
        })
    {
        return Err(io::Error::other(
            "The saved download queue has invalid settings or entries.",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod database_tests {
    use super::*;
    #[test]
    fn reopening_a_current_profile_does_not_commit_a_schema_write() {
        let dir = tempfile::tempdir().unwrap();
        let (first, _) = Database::open(dir.path()).unwrap();
        let version = || {
            first
                .0
                .pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))
                .unwrap()
        };
        let before = version();
        let (second, _) = Database::open(dir.path()).unwrap();
        assert_eq!(before, version());
        drop(second);
        first.0.execute_batch("DROP TABLE host_hints").unwrap();
        let (mut upgraded, _) = Database::open(dir.path()).unwrap();
        upgraded
            .note_split_failure("https://example.test", 1000)
            .unwrap();
    }

    #[test]
    fn cooldown_survives_reopen_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let host = "https://files.example";
        let (mut db, _) = Database::open(dir.path()).unwrap();
        db.note_split_failure(host, 1000).unwrap();
        drop(db);
        let (mut db, _) = Database::open(dir.path()).unwrap();
        assert_eq!(
            db.split_failure_age(host, 6000).unwrap().unwrap().as_secs(),
            5
        );
        assert_eq!(
            db.split_failure_age("https://files.example:8443", 6000)
                .unwrap(),
            None
        );
        assert_eq!(db.split_failure_age(host, 999).unwrap(), None);
        assert_eq!(db.split_failure_age(host, 86_401_000).unwrap(), None);
        db.note_split_failure("https://other.example", 86_401_000)
            .unwrap();
        assert_eq!(db.split_failure_age(host, 6000).unwrap(), None);
    }
}
