//! The settings row doubles as the import marker. No partially imported state
//! becomes visible, even when killed between backup and transaction commit.
use super::{read_json, sync_directory};
use drift_core::{Job, Settings, State, clipboard_default, home};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashSet, fs, io, path::Path};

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
            PRAGMA user_version=1;
            COMMIT;").map_err(io::Error::other)?;
        let mut db = Self(conn);
        let state = if let Some(s) = db.load()? {
            s
        } else {
            let legacy = dir.join("queue.json");
            let s = match read_json::<State>(&legacy) {
                Ok(s) => {
                    validate(&s)?;
                    let backup = dir.join("queue.json.bak");
                    if !backup.try_exists()? {
                        let tmp = dir.join("queue.json.bak.tmp");
                        let mut copy = fs::File::create(&tmp)?;
                        io::copy(&mut fs::File::open(&legacy)?, &mut copy)?;
                        copy.sync_all()?;
                        drop(copy);
                        fs::rename(tmp, backup)?;
                        sync_directory(dir)?;
                    }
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
                        active: 2,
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
        tx.commit().map_err(io::Error::other)
    }
}

fn validate(s: &State) -> io::Result<()> {
    let mut ids = HashSet::new();
    if !(1..=5).contains(&s.settings.active)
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
