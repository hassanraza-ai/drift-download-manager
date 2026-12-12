use drift_core::{
    DownloadQueue, Job, MAIN_QUEUE_ID, MAX_CONNECTIONS_PER_FILE, Priority, Settings, Status,
    checksum::Checksum, main_queue_id,
};
use rusqlite::{Connection, OpenFlags, Row, Transaction, params, types::Type};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const DATABASE: &str = "drift.sqlite3";
const VERSION: u32 = 10;
const SETTINGS_SCHEMA: &str = "
    CREATE TABLE settings (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) STRICT;
";

const JOBS_SCHEMA: &str = "
    CREATE TABLE jobs (
        id TEXT PRIMARY KEY,
        url TEXT NOT NULL,
        folder TEXT NOT NULL,
        name TEXT NOT NULL,
        status TEXT NOT NULL CHECK (status IN (
            'queued', 'downloading', 'pausing', 'paused', 'cancelling',
            'cancelled', 'skipped', 'failed', 'completed'
        )),
        received INTEGER NOT NULL CHECK (received >= 0),
        total INTEGER CHECK (total >= 0),
        path TEXT NOT NULL,
        error TEXT NOT NULL,
        sort_order INTEGER NOT NULL,
        checksum_expected TEXT,
        checksum_actual TEXT,
        queue_id TEXT REFERENCES queues (id),
        priority INTEGER NOT NULL DEFAULT 0 CHECK (priority BETWEEN -1 AND 1),
        category TEXT NOT NULL DEFAULT 'Other',
        browser_reserved INTEGER NOT NULL DEFAULT 0 CHECK (browser_reserved IN (0, 1)),
        video_height INTEGER CHECK (video_height BETWEEN 144 AND 4320),
        speed_kib INTEGER CHECK (speed_kib BETWEEN 1 AND 1048576)
    ) STRICT;
    CREATE INDEX jobs_status ON jobs (status, sort_order);
    CREATE INDEX jobs_order ON jobs (sort_order);
    CREATE INDEX jobs_queue ON jobs (queue_id, status, sort_order);
";

const QUEUES_SCHEMA: &str = "
    CREATE TABLE queues (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL COLLATE NOCASE UNIQUE,
        folder TEXT,
        active INTEGER CHECK (active BETWEEN 1 AND 5)
    ) STRICT;
    INSERT INTO queues (id, name) VALUES ('main', 'Main');
";

const ADD_JOB_QUEUE: &str = "
    ALTER TABLE jobs ADD COLUMN queue_id TEXT REFERENCES queues (id);
    UPDATE jobs SET queue_id = 'main';
";

const RESERVATION_SCHEMA: &str = "ALTER TABLE jobs ADD COLUMN browser_reserved INTEGER NOT NULL DEFAULT 0 CHECK (browser_reserved IN (0, 1));";

const CATEGORY_SCHEMA: &str = "ALTER TABLE jobs ADD COLUMN category TEXT NOT NULL DEFAULT 'Other';";

const PRIORITY_SCHEMA: &str = "ALTER TABLE jobs ADD COLUMN priority INTEGER NOT NULL DEFAULT 0 CHECK (priority BETWEEN -1 AND 1);";

const SOURCES_SCHEMA: &str = "
    CREATE TABLE job_sources (
        job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
        url TEXT NOT NULL,
        rank INTEGER NOT NULL,
        PRIMARY KEY (job_id, url),
        UNIQUE (job_id, rank)
    ) STRICT;
";

#[derive(Clone, Deserialize)]
pub struct QueueState {
    pub settings: Settings,
    pub jobs: Vec<Job>,
    #[serde(default = "default_queues")]
    pub queues: Vec<DownloadQueue>,
}

fn default_queues() -> Vec<DownloadQueue> {
    vec![DownloadQueue::main()]
}

pub struct QueueStore {
    connection: Connection,
    saved: QueueState,
}

impl QueueStore {
    pub fn open(directory: &Path, defaults: Settings) -> io::Result<(Self, QueueState)> {
        let mut connection =
            Connection::open(directory.join(DATABASE)).map_err(io::Error::other)?;
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
            )
            .map_err(io::Error::other)?;
        let version: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(io::Error::other)?;
        let state = match version {
            0 => initialize(&mut connection, directory, defaults)?,
            1..=8 => {
                migrate(&mut connection, directory, version)?;
                read_state(&connection)?
            }
            VERSION => read_state(&connection)?,
            _ => {
                return Err(io::Error::other(format!(
                    "Unsupported download database version {version}."
                )));
            }
        };
        validate_state(&state)?;
        Ok((
            Self {
                connection,
                saved: state.clone(),
            },
            state,
        ))
    }

    pub fn save(&mut self, state: &QueueState) -> io::Result<()> {
        let transaction = self.connection.transaction().map_err(io::Error::other)?;
        if state.settings != self.saved.settings {
            save_settings(&transaction, &state.settings)?;
        }
        if state.queues != self.saved.queues {
            save_queues(&transaction, &state.queues)?;
        }
        let previous: HashMap<_, _> = self
            .saved
            .jobs
            .iter()
            .enumerate()
            .map(|(index, job)| (job.id.as_str(), (index, job)))
            .collect();
        let current: HashSet<_> = state.jobs.iter().map(|job| job.id.as_str()).collect();
        {
            let mut remove = transaction
                .prepare("DELETE FROM jobs WHERE id = ?1")
                .map_err(io::Error::other)?;
            for id in previous.keys().filter(|id| !current.contains(*id)) {
                remove.execute([*id]).map_err(io::Error::other)?;
            }
            save_jobs(
                &transaction,
                state.jobs.iter().enumerate().filter(|(index, job)| {
                    previous
                        .get(job.id.as_str())
                        .is_none_or(|(prior_index, prior)| {
                            prior_index != index || !same_job(prior, job)
                        })
                }),
            )?;
        }
        transaction.commit().map_err(io::Error::other)?;
        self.saved = state.clone();
        Ok(())
    }
}

fn initialize(
    connection: &mut Connection,
    directory: &Path,
    defaults: Settings,
) -> io::Result<QueueState> {
    let legacy = directory.join("queue.json");
    let state = match fs::read(&legacy) {
        Ok(contents) => {
            let state = serde_json::from_slice(&contents).map_err(|error| {
                io::Error::other(format!("Could not read the saved download queue. {error}"))
            })?;
            validate_state(&state)?;
            backup_json(directory, &contents)?;
            state
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => QueueState {
            settings: defaults,
            jobs: Vec::new(),
            queues: default_queues(),
        },
        Err(error) => return Err(error),
    };
    let transaction = connection.transaction().map_err(io::Error::other)?;
    transaction
        .execute_batch(SETTINGS_SCHEMA)
        .map_err(io::Error::other)?;
    transaction
        .execute_batch(QUEUES_SCHEMA)
        .map_err(io::Error::other)?;
    transaction
        .execute_batch(JOBS_SCHEMA)
        .map_err(io::Error::other)?;
    transaction
        .execute_batch(SOURCES_SCHEMA)
        .map_err(io::Error::other)?;
    save_queues(&transaction, &state.queues)?;
    save_settings(&transaction, &state.settings)?;
    save_jobs(&transaction, state.jobs.iter().enumerate())?;
    transaction
        .pragma_update(None, "user_version", VERSION)
        .map_err(io::Error::other)?;
    transaction.commit().map_err(io::Error::other)?;
    Ok(state)
}

fn migrate(connection: &mut Connection, directory: &Path, version: u32) -> io::Result<()> {
    let backup = directory.join(format!("drift.sqlite3.v{version}.bak"));
    if !backup.try_exists()? {
        let temporary = backup.with_extension("bak.tmp");
        connection
            .backup(rusqlite::MAIN_DB, &temporary, rusqlite::backup::NO_PROGRESS)
            .map_err(io::Error::other)?;
        OpenOptions::new()
            .write(true)
            .open(&temporary)?
            .sync_all()?;
        fs::rename(temporary, backup)?;
        crate::sync_directory(directory)?;
    }
    let transaction = connection.transaction().map_err(io::Error::other)?;
    if version == 1 {
        transaction
            .execute_batch(
                "ALTER TABLE jobs ADD COLUMN checksum_expected TEXT;
             ALTER TABLE jobs ADD COLUMN checksum_actual TEXT;",
            )
            .map_err(io::Error::other)?;
    }
    if version < 3 {
        transaction
            .execute_batch(QUEUES_SCHEMA)
            .map_err(io::Error::other)?;
        transaction
            .execute_batch(ADD_JOB_QUEUE)
            .map_err(io::Error::other)?;
    }
    if version < 4 {
        transaction
            .execute_batch(SOURCES_SCHEMA)
            .map_err(io::Error::other)?;
    }
    if version < 5 {
        transaction
            .execute_batch(PRIORITY_SCHEMA)
            .map_err(io::Error::other)?;
    }
    if version < 6 {
        transaction
            .execute_batch(CATEGORY_SCHEMA)
            .map_err(io::Error::other)?;
    }
    if version < 7 {
        transaction
            .execute_batch(RESERVATION_SCHEMA)
            .map_err(io::Error::other)?;
    }
    if version < 8 {
        // SQLite changes a CHECK constraint by rebuilding the table and its dependents.
        transaction
            .execute_batch(
                "DROP INDEX IF EXISTS jobs_queue;
                 DROP INDEX jobs_status;
                 DROP INDEX jobs_order;
                 ALTER TABLE jobs RENAME TO jobs_before_skip;
                 ALTER TABLE job_sources RENAME TO sources_before_skip;",
            )
            .map_err(io::Error::other)?;
        transaction
            .execute_batch(JOBS_SCHEMA)
            .map_err(io::Error::other)?;
        transaction
            .execute_batch(SOURCES_SCHEMA)
            .map_err(io::Error::other)?;
        transaction
            .execute_batch(
                "INSERT INTO jobs SELECT id, url, folder, name, status, received, total, path, error,
                    sort_order, checksum_expected, checksum_actual, queue_id, priority, category,
                    browser_reserved, NULL, NULL FROM jobs_before_skip;
                 INSERT INTO job_sources SELECT job_id, url, rank FROM sources_before_skip;
                 DROP TABLE sources_before_skip;
                 DROP TABLE jobs_before_skip;",
            )
            .map_err(io::Error::other)?;
    } else {
        if version < 9 {
            transaction
                .execute_batch("ALTER TABLE jobs ADD COLUMN video_height INTEGER CHECK (video_height BETWEEN 144 AND 4320);")
                .map_err(io::Error::other)?;
        }
        transaction
            .execute_batch("ALTER TABLE jobs ADD COLUMN speed_kib INTEGER CHECK (speed_kib BETWEEN 1 AND 1048576);")
            .map_err(io::Error::other)?;
    }
    transaction
        .pragma_update(None, "user_version", VERSION)
        .map_err(io::Error::other)?;
    transaction.commit().map_err(io::Error::other)
}

fn backup_json(directory: &Path, bytes: &[u8]) -> io::Result<()> {
    let backup = directory.join("queue.json.bak");
    if backup.try_exists()? {
        return Ok(());
    }
    let temporary = directory.join("queue.json.bak.tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, backup)?;
    #[cfg(unix)]
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

fn validate_state(state: &QueueState) -> io::Result<()> {
    let mut ids = HashSet::new();
    let queue_ids: HashSet<_> = state.queues.iter().map(|queue| queue.id.as_str()).collect();
    if !queue_ids.contains(MAIN_QUEUE_ID)
        || state.queues.len() != queue_ids.len()
        || state.settings.schedules.iter().any(|schedule| {
            schedule.target == drift_core::schedule::ScheduleTarget::Queue
                && !queue_ids.contains(schedule.queue_id.as_str())
        })
        || state
            .settings
            .categories
            .iter()
            .any(|rule| !queue_ids.contains(rule.queue_id.as_str()))
        || state.queues.iter().any(|queue| {
            queue
                .folder
                .as_ref()
                .is_some_and(|folder| !folder.is_absolute())
        })
        || !state.settings.connection_limits.is_valid()
        || !(1..=5).contains(&state.settings.active)
        || !(1..=MAX_CONNECTIONS_PER_FILE).contains(&state.settings.connections)
        || state.jobs.iter().any(|job| {
            !queue_ids.contains(job.queue_id.as_str())
                || job
                    .mirrors
                    .iter()
                    .any(|url| drift_core::validate_url(url).is_err())
                || !job.folder.is_absolute()
                || job.id.len() != 32
                || Uuid::parse_str(&job.id).is_err()
                || !ids.insert(job.id.as_str())
                || job
                    .checksum_expected
                    .as_deref()
                    .is_some_and(|value| value.parse::<Checksum>().is_err())
                || job
                    .video_height
                    .is_some_and(|height| drift_core::media::video_height(height.get()).is_err())
                || job
                    .speed_kib
                    .is_some_and(|rate| rate.get() > drift_core::bandwidth::MAX_KIB)
        })
    {
        return Err(io::Error::other(
            "The saved download queue has invalid settings or entries.",
        ));
    }
    Ok(())
}

fn save_settings(transaction: &Transaction<'_>, settings: &Settings) -> io::Result<()> {
    let value = serde_json::to_string(settings).map_err(io::Error::other)?;
    transaction
        .execute(
            "INSERT INTO settings (key, value) VALUES ('downloads', ?1)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [value],
        )
        .map_err(io::Error::other)?;
    Ok(())
}

fn save_queues(transaction: &Transaction<'_>, queues: &[DownloadQueue]) -> io::Result<()> {
    let mut save = transaction.prepare(
        "INSERT INTO queues (id, name, folder, active) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (id) DO UPDATE SET name = excluded.name, folder = excluded.folder, active = excluded.active"
    ).map_err(io::Error::other)?;
    for queue in queues {
        let folder = queue
            .folder
            .as_ref()
            .map(|path| {
                path.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Queue folder cannot be stored as UTF-8.",
                    )
                })
            })
            .transpose()?;
        let active = queue
            .active
            .map(i64::try_from)
            .transpose()
            .map_err(io::Error::other)?;
        save.execute(params![queue.id, queue.name, folder, active])
            .map_err(io::Error::other)?;
    }
    Ok(())
}

fn save_jobs<'a>(
    transaction: &Transaction<'_>,
    jobs: impl Iterator<Item = (usize, &'a Job)>,
) -> io::Result<()> {
    let mut insert = transaction.prepare(
        "INSERT INTO jobs (id, url, folder, name, status, received, total, path, error, sort_order, checksum_expected, checksum_actual, queue_id, priority, category, browser_reserved, video_height, speed_kib)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT (id) DO UPDATE SET
            url = excluded.url, folder = excluded.folder, name = excluded.name, status = excluded.status,
            received = excluded.received, total = excluded.total, path = excluded.path, error = excluded.error,
            sort_order = excluded.sort_order,
            checksum_expected = excluded.checksum_expected, checksum_actual = excluded.checksum_actual, queue_id = excluded.queue_id, priority = excluded.priority, category = excluded.category, browser_reserved = excluded.browser_reserved, video_height = excluded.video_height, speed_kib = excluded.speed_kib",
    ).map_err(io::Error::other)?;

    let mut clear_mirrors = transaction
        .prepare("DELETE FROM job_sources WHERE job_id = ?1")
        .map_err(io::Error::other)?;
    let mut save_mirror = transaction
        .prepare("INSERT INTO job_sources (job_id, url, rank) VALUES (?1, ?2, ?3)")
        .map_err(io::Error::other)?;

    for (index, job) in jobs {
        let folder = job.folder.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Download folder cannot be stored as UTF-8.",
            )
        })?;
        let received = i64::try_from(job.received).map_err(io::Error::other)?;
        let total = job
            .total
            .map(i64::try_from)
            .transpose()
            .map_err(io::Error::other)?;
        let index = i64::try_from(index).map_err(io::Error::other)?;
        insert
            .execute(params![
                job.id,
                job.url,
                folder,
                job.name,
                storage_status(job.status),
                received,
                total,
                job.path,
                job.error,
                index,
                job.checksum_expected,
                job.checksum_actual,
                job.queue_id,
                match job.priority {
                    Priority::Low => -1,
                    Priority::Normal => 0,
                    Priority::High => 1,
                },
                job.category,
                job.browser_reserved,
                job.video_height.map(std::num::NonZeroU16::get),
                job.speed_kib.map(std::num::NonZeroU64::get),
            ])
            .map_err(io::Error::other)?;
        clear_mirrors.execute([&job.id]).map_err(io::Error::other)?;
        for (rank, mirror) in job.mirrors.iter().enumerate() {
            let rank = i64::try_from(rank).map_err(io::Error::other)?;
            save_mirror
                .execute(params![job.id, mirror, rank])
                .map_err(io::Error::other)?;
        }
    }
    Ok(())
}

pub fn read_queue_snapshot(directory: &Path) -> io::Result<QueueState> {
    let connection = open_read_only(directory)?;
    let transaction = connection
        .unchecked_transaction()
        .map_err(io::Error::other)?;
    let state = read_state(&transaction)?;
    transaction.commit().map_err(io::Error::other)?;
    Ok(state)
}

pub fn read_settings(directory: &Path) -> io::Result<Settings> {
    read_settings_from(&open_read_only(directory)?)
}

fn open_read_only(directory: &Path) -> io::Result<Connection> {
    let path = directory.join(DATABASE);
    if !path.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The download queue does not exist.",
        ));
    }
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(io::Error::other)
}

fn read_settings_from(connection: &Connection) -> io::Result<Settings> {
    let settings: String = connection
        .query_row(
            "SELECT value FROM settings WHERE key = 'downloads'",
            [],
            |row| row.get(0),
        )
        .map_err(io::Error::other)?;
    serde_json::from_str(&settings).map_err(io::Error::other)
}

fn read_state(connection: &Connection) -> io::Result<QueueState> {
    let settings = read_settings_from(connection)?;
    let version: u32 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(io::Error::other)?;
    let queues = if version < 3 {
        default_queues()
    } else {
        let mut statement = connection
            .prepare("SELECT id, name, folder, active FROM queues ORDER BY id != 'main', name")
            .map_err(io::Error::other)?;
        statement
            .query_map([], |row| {
                Ok(DownloadQueue {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    folder: row.get::<_, Option<String>>(2)?.map(PathBuf::from),
                    active: row.get::<_, Option<u32>>(3)?.map(|count| count as usize),
                })
            })
            .map_err(io::Error::other)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(io::Error::other)?
    };
    let columns = match version {
        1 => "NULL, NULL, NULL, 0, 'Other', 0",
        2 => "checksum_expected, checksum_actual, NULL, 0, 'Other', 0",
        3 | 4 => "checksum_expected, checksum_actual, queue_id, 0, 'Other', 0",
        5 => "checksum_expected, checksum_actual, queue_id, priority, 'Other', 0",
        6 => "checksum_expected, checksum_actual, queue_id, priority, category, 0",
        7..=VERSION => {
            "checksum_expected, checksum_actual, queue_id, priority, category, browser_reserved"
        }
        _ => {
            return Err(io::Error::other(format!(
                "Unsupported download database version {version}."
            )));
        }
    };
    let height_column = if version >= 9 { "video_height" } else { "NULL" };
    let speed_column = if version >= 10 { "speed_kib" } else { "NULL" };
    let mut statement = connection
        .prepare(&format!(
            "SELECT id, url, folder, name, status, received, total, path, error, {columns}, {height_column}, {speed_column}
             FROM jobs ORDER BY sort_order, id",
        ))
        .map_err(io::Error::other)?;
    let mut jobs = statement
        .query_map([], decode_job)
        .map_err(io::Error::other)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(io::Error::other)?;
    if version >= 4 {
        let mut statement = connection
            .prepare("SELECT job_id, url FROM job_sources ORDER BY job_id, rank")
            .map_err(io::Error::other)?;
        let mut mirrors = HashMap::<String, Vec<String>>::new();
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(io::Error::other)?;
        for row in rows {
            let (id, url) = row.map_err(io::Error::other)?;
            mirrors.entry(id).or_default().push(url);
        }
        for job in &mut jobs {
            job.mirrors = mirrors.remove(&job.id).unwrap_or_default();
        }
    }
    Ok(QueueState {
        settings,
        jobs,
        queues,
    })
}

fn decode_job(row: &Row<'_>) -> rusqlite::Result<Job> {
    let status = match row.get_ref(4)?.as_str()? {
        "queued" => Status::Queued,
        "downloading" => Status::Downloading,
        "pausing" => Status::Pausing,
        "paused" => Status::Paused,
        "cancelling" => Status::Cancelling,
        "cancelled" => Status::Cancelled,
        "skipped" => Status::Skipped,
        "failed" => Status::Failed,
        "completed" => Status::Completed,
        _ => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                4,
                Type::Text,
                io::Error::new(io::ErrorKind::InvalidData, "Invalid download status").into(),
            ));
        }
    };
    Ok(Job {
        id: row.get(0)?,
        url: row.get(1)?,
        mirrors: Vec::new(),
        folder: PathBuf::from(row.get::<_, String>(2)?),
        queue_id: row
            .get::<_, Option<String>>(11)?
            .unwrap_or_else(main_queue_id),
        priority: match row.get::<_, i32>(12)? {
            -1 => Priority::Low,
            0 => Priority::Normal,
            1 => Priority::High,
            value => {
                return Err(rusqlite::Error::IntegralValueOutOfRange(
                    12,
                    i64::from(value),
                ));
            }
        },
        category: row.get(13)?,
        browser_reserved: row.get(14)?,
        recording: false,
        name: row.get(3)?,
        status,
        received: u64::try_from(row.get::<_, i64>(5)?)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(5, -1))?,
        total: row
            .get::<_, Option<i64>>(6)?
            .map(|bytes| {
                u64::try_from(bytes).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(6, bytes))
            })
            .transpose()?,
        path: row.get(7)?,
        error: row.get(8)?,
        checksum_expected: row.get(9)?,
        checksum_actual: row.get(10)?,
        video_height: row
            .get::<_, Option<u16>>(15)?
            .and_then(std::num::NonZeroU16::new),
        speed_kib: row
            .get::<_, Option<u64>>(16)?
            .and_then(std::num::NonZeroU64::new),
        rate: 0.0,
    })
}

fn storage_status(status: Status) -> &'static str {
    match status {
        Status::Queued => "queued",
        Status::Downloading => "downloading",
        Status::Pausing => "pausing",
        Status::Paused => "paused",
        Status::Cancelling => "cancelling",
        Status::Cancelled => "cancelled",
        Status::Skipped => "skipped",
        Status::Failed => "failed",
        Status::Completed => "completed",
    }
}

fn same_job(left: &Job, right: &Job) -> bool {
    left.url == right.url
        && left.mirrors == right.mirrors
        && left.queue_id == right.queue_id
        && left.priority == right.priority
        && left.category == right.category
        && left.browser_reserved == right.browser_reserved
        && left.video_height == right.video_height
        && left.speed_kib == right.speed_kib
        && left.folder == right.folder
        && left.name == right.name
        && left.status == right.status
        && left.received == right.received
        && left.total == right.total
        && left.path == right.path
        && left.error == right.error
        && left.checksum_expected == right.checksum_expected
        && left.checksum_actual == right.checksum_actual
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Directory(PathBuf);

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch() -> Directory {
        let directory =
            Directory(std::env::temp_dir().join(format!("drift-store-{}", Uuid::new_v4())));
        fs::create_dir(&directory.0).unwrap();
        directory
    }

    fn settings(directory: &Path) -> Settings {
        Settings {
            folder: directory.to_owned(),
            active: 3,
            connections: 7,
            connection_limits: Default::default(),
            proxy: Default::default(),
            bandwidth_limit: None,
            bandwidth_profiles: Vec::new(),
            collision_policy: Default::default(),
            categories: Vec::new(),
            schedules: Vec::new(),
            watch_clipboard: false,
            clipboard_rules: Default::default(),
            desktop_notifications: false,
            appearance: Default::default(),
            table_layouts: Default::default(),
        }
    }

    #[test]
    fn version_one_queue_is_backed_up_before_migration() {
        let directory = scratch();
        let settings = settings(&directory.0);

        let db = directory.0.join(DATABASE);
        let mut v1 = Connection::open(&db).unwrap();
        v1.execute_batch(SETTINGS_SCHEMA).unwrap();
        v1.execute_batch(JOBS_SCHEMA).unwrap();
        v1.execute_batch(
            "DROP INDEX jobs_queue;
             ALTER TABLE jobs DROP COLUMN queue_id;
             ALTER TABLE jobs DROP COLUMN priority;
             ALTER TABLE jobs DROP COLUMN category;
             ALTER TABLE jobs DROP COLUMN browser_reserved;
             ALTER TABLE jobs DROP COLUMN checksum_expected;
             ALTER TABLE jobs DROP COLUMN checksum_actual;
             PRAGMA user_version = 1;",
        )
        .unwrap();
        let tx = v1.transaction().unwrap();
        let mut legacy_settings = serde_json::to_value(&settings).unwrap();
        legacy_settings
            .as_object_mut()
            .unwrap()
            .remove("appearance");
        tx.execute(
            "INSERT INTO settings (key, value) VALUES ('downloads', ?1)",
            [legacy_settings.to_string()],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO jobs (id, url, folder, name, status, received, total, path, error, sort_order)
             VALUES (?1, 'https://example.test/file', ?2, 'file', 'paused', 1, 5, '', '', 0)",
            params![Uuid::new_v4().simple().to_string(), settings.folder.to_str().unwrap()],
        ).unwrap();
        tx.commit().unwrap();
        drop(v1);
        let before = read_queue_snapshot(&directory.0).unwrap();
        assert_eq!(before.queues, [DownloadQueue::main()]);
        assert_eq!(before.jobs[0].queue_id, MAIN_QUEUE_ID);

        let (mut store, mut state) = QueueStore::open(&directory.0, settings.clone()).unwrap();
        assert_eq!(state.settings, settings);
        assert_eq!(state.jobs[0].name, "file");
        assert!(state.jobs[0].checksum_expected.is_none());
        assert!(state.jobs[0].checksum_actual.is_none());
        state.jobs[0].checksum_expected = Some("crc32:3610a686".into());
        state.settings.appearance.theme = drift_core::appearance::Theme::Light;
        store.save(&state).unwrap();
        assert_eq!(
            read_settings(&directory.0).unwrap().appearance,
            state.settings.appearance
        );
        assert_eq!(
            read_queue_snapshot(&directory.0).unwrap().jobs[0]
                .checksum_expected
                .as_deref(),
            Some("crc32:3610a686"),
        );

        let backup = Connection::open(directory.0.join("drift.sqlite3.v1.bak")).unwrap();
        let old_version: u32 = backup
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let old_name: String = backup
            .query_row("SELECT name FROM jobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(old_version, 1);
        assert_eq!(old_name, "file");
    }

    #[test]
    fn adding_skipped_status_preserves_old_jobs_and_their_sources() {
        let directory = scratch();
        let settings = settings(&directory.0);
        let mirror = "https://mirror.example.test/file";
        let mut v7 = Connection::open(directory.0.join(DATABASE)).unwrap();
        for schema in [SETTINGS_SCHEMA, QUEUES_SCHEMA, SOURCES_SCHEMA] {
            v7.execute_batch(schema).unwrap();
        }
        v7.execute_batch(&JOBS_SCHEMA.replace("'skipped', ", ""))
            .unwrap();
        let tx = v7.transaction().unwrap();
        save_settings(&tx, &settings).unwrap();
        let id = Uuid::new_v4().simple().to_string();
        tx.execute(
            "INSERT INTO jobs (id, url, folder, name, status, received, total, path, error,
                sort_order, queue_id, priority, category, browser_reserved)
             VALUES (?1, 'https://example.test/file', ?2, 'file', 'paused', 0, 5, '', '', 0, 'main', 1, 'Other', 1)",
            params![id, settings.folder.to_str().unwrap()],
        ).unwrap();
        tx.execute(
            "INSERT INTO job_sources (job_id, url, rank) VALUES (?1, ?2, 0)",
            params![id, mirror],
        )
        .unwrap();
        tx.pragma_update(None, "user_version", 7).unwrap();
        tx.commit().unwrap();
        drop(v7);

        let (mut store, mut state) = QueueStore::open(&directory.0, settings).unwrap();
        assert_eq!(state.jobs[0].status, Status::Paused);
        assert_eq!(state.jobs[0].mirrors, [mirror]);
        assert_eq!(state.jobs[0].priority, Priority::High);
        assert!(state.jobs[0].browser_reserved);
        state.jobs[0].status = Status::Skipped;
        store.save(&state).unwrap();
        let saved = read_queue_snapshot(&directory.0).unwrap();
        assert_eq!(saved.jobs[0].status, Status::Skipped);
        assert_eq!(saved.jobs[0].mirrors, [mirror]);
    }
}
