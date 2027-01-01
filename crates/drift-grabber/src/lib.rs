//! Resumable, offline documentation projects.
mod assets;
pub use assets::MAX_FILE;
mod export;
mod layout;
mod network;
mod parallel;
pub mod review;
mod rewrite;
mod robots;
use anyhow::{Context, Result, bail, ensure};
use network::{Fetch, Public, Response};
use regex::RegexSet;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    pub name: String,
    pub start_urls: Vec<String>,
    pub output_dir: PathBuf,
    pub levels: u32,
    pub max_pages: u32,
    pub max_bytes: u64,
    pub max_file_bytes: usize,
    pub path_prefix: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stylesheet_origin: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub page_origins: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_profile: Option<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub mime_allow: Vec<String>,
    pub delay_ms: u64,
    #[serde(skip_serializing_if = "sequential")]
    pub concurrency: usize,
    pub rewrite_links: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub warn_external: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preserve_paths: bool,
    pub respect_robots: bool,
    pub same_host: bool,
    pub zip: bool,
    pub warc: bool,
}
fn sequential(n: &usize) -> bool {
    *n == 1
}
impl Default for Project {
    fn default() -> Self {
        Self {
            name: "Documentation".into(),
            start_urls: vec![],
            output_dir: PathBuf::new(),
            levels: 5,
            max_pages: 5000,
            max_bytes: 2_000_000_000,
            max_file_bytes: 32 * 1024 * 1024,
            path_prefix: "/".into(),
            stylesheet_origin: String::new(),
            page_origins: vec![],
            auth_profile: None,
            include: vec![],
            exclude: vec![],
            mime_allow: vec![],
            delay_ms: 500,
            concurrency: 1,
            rewrite_links: true,
            warn_external: false,
            preserve_paths: false,
            respect_robots: true,
            same_host: true,
            zip: false,
            warc: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub done: u32,
    pub failed: u32,
    pub skipped: u32,
    pub pending: u32,
    pub bytes: u64,
    pub last_error: Option<String>,
}

struct Rules {
    root: Url,
    styles: Option<Url>,
    pages: Vec<Url>,
    include: RegexSet,
    exclude: RegexSet,
}
impl Rules {
    fn new(p: &Project) -> Result<Self> {
        ensure!(p.respect_robots, "Public projects must respect robots.txt");
        ensure!(
            p.page_origins.is_empty() == p.same_host && p.page_origins.len() <= 8,
            "For multiple sites, turn off same_host and specify 1–8 extra HTTPS page origins"
        );
        ensure!(
            !p.output_dir.as_os_str().is_empty(),
            "Choose an output directory"
        );
        ensure!(
            (1..=50000).contains(&p.max_pages)
                && p.start_urls.len() <= p.max_pages as usize
                && p.levels <= 64,
            "Invalid page or depth limit"
        );
        ensure!(
            (1..=20 * 1024 * 1024 * 1024).contains(&p.max_bytes)
                && (1..=MAX_FILE).contains(&p.max_file_bytes),
            "Invalid byte budget"
        );
        ensure!(
            (200..=60000).contains(&p.delay_ms) && p.path_prefix.starts_with('/'),
            "Choose a 200–60000 ms delay and an absolute prefix"
        );
        ensure!(
            (1..=8).contains(&p.concurrency),
            "Choose 1–8 concurrent requests"
        );
        ensure!(
            !p.warn_external || p.rewrite_links,
            "External link warnings require offline link rewriting"
        );
        let root = drift_core::validate_url(p.start_urls.first().context("Missing start URL")?)?;
        if let Some(name) = &p.auth_profile {
            ensure!(root.scheme() == "https", "A saved login requires HTTPS.");
            drift_http::auth::validate_name(name)?;
        }
        let additional = |raw: &str| -> Result<Url> {
            let url = drift_core::validate_url(raw)?;
            ensure!(
                url.scheme() == "https"
                    && url.port().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.origin() != root.origin()
                    && !raw.contains('*'),
                "Use a separate exact HTTPS origin without a path, query, fragment or custom port"
            );
            Ok(url)
        };
        let styles = (!p.stylesheet_origin.is_empty())
            .then(|| additional(&p.stylesheet_origin))
            .transpose()?;
        let mut pages = Vec::<Url>::new();
        for raw in &p.page_origins {
            let page = additional(raw)?;
            ensure!(
                !pages
                    .iter()
                    .chain(styles.iter())
                    .any(|other| other.origin() == page.origin()),
                "Page and stylesheet origins must be distinct"
            );
            pages.push(page);
        }
        let rules = Self {
            pages,
            styles,
            root,
            include: RegexSet::new(&p.include)?,
            exclude: RegexSet::new(&p.exclude)?,
        };
        for seed in &p.start_urls {
            ensure!(
                rules.page(p, &drift_core::validate_url(seed)?),
                "Start URL outside project scope"
            );
        }
        Ok(rules)
    }
    fn page(&self, p: &Project, url: &Url) -> bool {
        self.page_origin(url) && self.scope(p, url)
    }
    fn page_origin(&self, url: &Url) -> bool {
        let origin = url.origin();
        origin == self.root.origin() || self.pages.iter().any(|page| page.origin() == origin)
    }
    fn scope(&self, p: &Project, url: &Url) -> bool {
        let permitted = if self.page_origin(url) {
            url.path().starts_with(&p.path_prefix)
        } else {
            self.styles
                .as_ref()
                .is_some_and(|style| style.origin() == url.origin())
                && url.path().to_ascii_lowercase().ends_with(".css")
        };
        permitted
            && url.username().is_empty()
            && url.password().is_none()
            && url.as_str().len() <= 8192
            && !self.exclude.is_match(url.as_str())
    }
    fn follows(&self, p: &Project, url: &Url) -> bool {
        self.scope(p, url) && (self.include.is_empty() || self.include.is_match(url.as_str()))
    }
}

fn regular_or_absent(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(m) => ensure!(
            m.is_file() && !layout::redirected(&m),
            "Expected regular project file"
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn check_project_files(dir: &Path) -> Result<()> {
    for suffix in ["", "-journal", "-shm", "-wal"] {
        regular_or_absent(&dir.join(format!("project.sqlite{suffix}")))?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    StartOrResume,
    Start,
    Resume,
}

#[cfg(test)]
fn project_db(p: &Project) -> Result<(File, Connection)> {
    open_project(p, OpenMode::StartOrResume)
}

fn open_project(p: &Project, mode: OpenMode) -> Result<(File, Connection)> {
    let dir = &p.output_dir;
    drift_core::portable::check(dir)?;
    let db = dir.join("project.sqlite");
    if mode == OpenMode::Resume {
        ensure!(db.try_exists()?, "No saved project to resume");
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(dir)?;
    layout::check_directory(dir).context("Choose a real project directory")?;
    let lock_path = dir.join(".drift.lock");
    regular_or_absent(&lock_path)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    lock.try_lock().context("This project is already running")?;
    check_project_files(dir)?;
    // Check again under the exclusive project lock before any SQL writes.
    let exists = db.try_exists()?;
    ensure!(
        mode != OpenMode::Start || !exists,
        "Project already exists. Use --resume or choose an empty directory"
    );
    ensure!(
        mode != OpenMode::Resume || exists,
        "No saved project to resume"
    );
    if !exists {
        for item in dir.read_dir()? {
            ensure!(
                item?.file_name() == ".drift.lock",
                "Choose an empty project directory"
            );
        }
    }
    let mut conn = if exists {
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?
    } else {
        Connection::open(db)?
    };
    let tx = conn.transaction()?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS config(project TEXT NOT NULL,robots TEXT,expires INTEGER, retry INTEGER);
        CREATE TABLE IF NOT EXISTS pages(url TEXT PRIMARY KEY,depth INTEGER NOT NULL,state TEXT NOT NULL,
        base TEXT,mime TEXT,body BLOB,sha TEXT,stamp TEXT,reason TEXT);
        CREATE INDEX IF NOT EXISTS frontier ON pages(state,depth);
        CREATE TABLE IF NOT EXISTS robot_policies(origin TEXT PRIMARY KEY, rules TEXT NOT NULL, expires INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS contents(sha TEXT PRIMARY KEY, payload BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS assets(sha TEXT PRIMARY KEY, size INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS asset_chunks(sha TEXT NOT NULL,part INTEGER NOT NULL,payload BLOB NOT NULL,
            PRIMARY KEY(sha,part)) WITHOUT ROWID;")?;
    let config = serde_json::to_string(p)?;
    if let Some(old) = tx
        .query_row("SELECT project FROM config", [], |r| r.get::<_, String>(0))
        .optional()?
    {
        ensure!(
            old == config,
            "Resume with the original project settings or use a new folder"
        );
        tx.execute(
            "UPDATE pages SET state='pending' WHERE state IN ('fetching','failed')",
            [],
        )?;
    } else {
        ensure!(
            mode != OpenMode::Resume,
            "The project has no saved configuration"
        );
        tx.execute("INSERT INTO config(project) VALUES(?)", [config])?;
        for seed in &p.start_urls {
            let mut seed = Url::parse(seed)?;
            seed.set_fragment(None);
            tx.execute(
                "INSERT OR IGNORE INTO pages(url,depth,state) VALUES(?,0,'pending')",
                [seed.as_str()],
            )?;
        }
    }
    tx.commit()?;
    Ok((lock, conn))
}

fn progress(db: &Connection) -> Result<Progress> {
    // Read-only progress can be requested before opening an older project.
    let exists = |table| {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
            [table],
            |r| r.get::<_, bool>(0),
        )
    };
    let mut sizes = String::from("length(body)");
    let mut join = String::new();
    if exists("contents")? {
        sizes.push_str(",length(contents.payload)");
        join.push_str(" LEFT JOIN contents USING (sha)");
    }
    if exists("assets")? {
        sizes.push_str(",assets.size");
        join.push_str(" LEFT JOIN assets USING (sha)");
    }
    let sql = format!("SELECT count(*) FILTER (WHERE state='done'),count(*) FILTER (WHERE state='failed'),
        count(*) FILTER (WHERE state='skipped'),count(*) FILTER (WHERE state IN ('pending','fetching')),
        coalesce(sum(coalesce({sizes},0)),0),
        (SELECT reason FROM pages WHERE state='failed' ORDER BY rowid DESC LIMIT 1)
        FROM pages{join}");
    Ok(db.query_row(&sql, [], |r| {
        Ok(Progress {
            done: r.get(0)?,
            failed: r.get(1)?,
            skipped: r.get(2)?,
            pending: r.get(3)?,
            bytes: r.get::<_, i64>(4)?.unsigned_abs(),
            last_error: r.get(5)?,
        })
    })?)
}
fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

struct Policy {
    rules: String,
    expires: i64,
}
impl Policy {
    // Leave time for a request waiting on the project pacing clock.
    fn fresh(&self) -> bool {
        self.expires > now() + 61
    }
}

struct Session<'a> {
    p: &'a Project,
    rules: Rules,
    transport: &'a dyn Fetch,
    stop: &'a AtomicBool,
    next: Instant,
    robots: HashMap<url::Origin, Policy>,
    ready: HashMap<Url, Result<Response>>,
    delay: Duration,
}
impl Session<'_> {
    fn request(
        &mut self,
        db: &Connection,
        url: &Url,
        limit: usize,
        robots: bool,
    ) -> Result<Response> {
        while Instant::now() < self.next && !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(
                (self.next.saturating_duration_since(Instant::now()))
                    .min(Duration::from_millis(50)),
            );
        }
        ensure!(!self.stop.load(Ordering::Relaxed), "Paused");
        self.next = Instant::now() + self.delay;
        let response = if robots {
            self.transport.robots(url, limit)?
        } else {
            self.transport.get(url, limit)?
        };
        Self::check_delay(db, &response)?;
        Ok(response)
    }

    fn check_delay(db: &Connection, response: &Response) -> Result<()> {
        if matches!(response.code, 429 | 503) {
            let retry =
                now().saturating_add(response.retry.unwrap_or(60).clamp(1, i64::MAX as u64) as i64);
            db.execute("UPDATE config SET retry=?", [retry])?;
            bail!("Site requested a delay. Resume after Unix time {retry}.");
        }
        Ok(())
    }

    fn load_robots(&mut self, db: &Connection, target: &Url) -> Result<()> {
        let origin = target.origin();
        if self.robots.get(&origin).is_some_and(Policy::fresh) {
            return Ok(());
        }
        let key = origin.ascii_serialization();
        let cached = db
            .query_row(
                "SELECT rules,expires FROM robot_policies WHERE origin=? AND expires>?",
                params![key, now() + 61],
                |r| {
                    Ok(Policy {
                        rules: r.get(0)?,
                        expires: r.get(1)?,
                    })
                },
            )
            .optional()?;
        if let Some(rules) = cached {
            self.robots.insert(origin, rules);
            return Ok(());
        }
        let mut url = target.join("/robots.txt")?;
        let mut visited = std::collections::HashSet::new();
        let response = loop {
            ensure!(
                visited.len() <= 5 && visited.insert(url.clone()),
                "Too many robots.txt redirects"
            );
            let response = self.request(db, &url, 512 * 1024, true)?;
            if !matches!(response.code, 301 | 302 | 303 | 307 | 308) {
                break response;
            }
            let location = response
                .location
                .context("Missing robots.txt redirect target")?;
            url = url.join(&location)?;
            url.set_fragment(None);
            ensure!(
                url.origin() == origin
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.as_str().len() <= 8192,
                "Refusing unsafe robots.txt redirect"
            );
        };
        let robots = match response.code {
            200 => String::from_utf8(response.bytes)?,
            404 | 410 => String::new(),
            _ => bail!(
                "Cannot establish robots.txt permission (HTTP {})",
                response.code
            ),
        };
        let expires = now() + 86400;
        db.execute(
            "INSERT OR REPLACE INTO robot_policies(origin,rules,expires) VALUES(?,?,?)",
            params![key, robots, expires],
        )?;
        self.robots.insert(
            origin,
            Policy {
                rules: robots,
                expires,
            },
        );
        Ok(())
    }

    fn fetch(
        &mut self,
        db: &Connection,
        mut url: Url,
        limit: usize,
    ) -> Result<Option<(Url, Response)>> {
        let origin = url.origin();
        for hop in 0..=10 {
            if url.origin() != origin || !self.rules.scope(self.p, &url) {
                return Ok(None);
            }
            self.load_robots(db, &url)?;
            if !robots::allows(&self.robots[&origin].rules, &url) {
                self.ready.remove(&url);
                return Ok(None);
            }
            let response = if hop == 0
                && let Some(result) = self.ready.remove(&url)
            {
                result?
            } else {
                self.request(db, &url, limit, false)?
            };
            match response.code {
                301 | 302 | 303 | 307 | 308 if hop < 10 => {
                    url = url.join(
                        response
                            .location
                            .as_deref()
                            .context("Missing redirect target")?,
                    )?;
                    url.set_fragment(None);
                }
                200 => {
                    if !self.rules.page_origin(&url) && response.mime != "text/css" {
                        return Ok(None);
                    }
                    if !self.p.mime_allow.is_empty()
                        && !self.p.mime_allow.iter().any(|m| {
                            m == &response.mime
                                || m.strip_suffix('*')
                                    .is_some_and(|prefix| response.mime.starts_with(prefix))
                        })
                    {
                        return Ok(None);
                    }
                    ensure!(response.size() <= limit, "File exceeds budget");
                    return Ok(Some((url, response)));
                }
                code => bail!("HTTP {code}"),
            }
        }
        bail!("Too many redirects")
    }

    fn crawl(&mut self, db: &mut Connection, notify: &impl Fn(&Progress)) -> Result<Progress> {
        let mut state = progress(db)?;
        notify(&state);
        if state.pending > 0 {
            let retry = db.query_row("SELECT coalesce(retry,0) FROM config", [], |r| {
                r.get::<_, i64>(0)
            })?;
            ensure!(retry <= now(), "Retry after Unix time {retry}");
            self.load_robots(db, &self.rules.root.clone())?;
        }
        while state.pending > 0 && !self.stop.load(Ordering::Relaxed) {
            let (url, depth) = db.query_row(
                "SELECT url,depth FROM pages WHERE state='pending' ORDER BY depth,rowid LIMIT 1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)),
            )?;
            let remaining = self.p.max_bytes.saturating_sub(state.bytes);
            if remaining == 0 {
                db.execute("UPDATE pages SET state='skipped',reason='Project byte limit' WHERE state='pending'",[])?;
                break;
            }
            if self.p.concurrency > 1 && self.ready.is_empty() {
                self.prefetch(db, depth, remaining)?;
                if self.stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            let limit = remaining.min(self.p.max_file_bytes as u64) as usize;
            db.execute(
                "UPDATE pages SET state='fetching',reason=NULL WHERE url=?",
                [&url],
            )?;
            let result = self.fetch(db, Url::parse(&url)?, limit);
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let tx = db.transaction()?;
            match result {
                Ok(Some((base, mut response))) => {
                    let Some(digest) = response.store(&tx, self.stop)? else {
                        // Dropping the transaction discards partial chunks.
                        break;
                    };
                    tx.execute("UPDATE pages SET state='done',base=?,mime=?,body=NULL,sha=?,stamp=? WHERE url=?",
                        params![base.as_str(),response.mime,digest,format!("{:.0}", jiff::Timestamp::now()),url])?;
                    let before = state.done + state.failed + state.skipped + state.pending;
                    let mut count = before;
                    if depth < self.p.levels
                        && count < self.p.max_pages
                        && assets::document(&response.mime)
                    {
                        let (_, links) = rewrite::rewrite(
                            base,
                            &response.mime,
                            &response.bytes,
                            &HashMap::new(),
                        );
                        for child in links {
                            if self.rules.follows(self.p, &child) {
                                count+=tx.execute("INSERT OR IGNORE INTO pages(url,depth,state) VALUES(?,?,'pending')",params![child.as_str(),depth+1])? as u32;
                                if count >= self.p.max_pages {
                                    break;
                                }
                            }
                        }
                    }
                    state.done += 1;
                    state.pending += count - before;
                    state.bytes += response.size() as u64;
                }
                Ok(None) => {
                    state.skipped += 1;
                    tx.execute("UPDATE pages SET state='skipped',reason='Scope, robots or MIME policy' WHERE url=?",[&url])?;
                }
                Err(error) => {
                    if tx.query_row("SELECT coalesce(retry,0) FROM config", [], |r| {
                        r.get::<_, i64>(0)
                    })? > now()
                    {
                        return Err(error);
                    }
                    state.failed += 1;
                    state.last_error = Some(error.to_string());
                    tx.execute(
                        "UPDATE pages SET state='failed',reason=? WHERE url=?",
                        params![error.to_string(), url],
                    )?;
                }
            }
            tx.commit()?;
            // Avoid rescanning every prior body and frontier row per request.
            // The initial and final snapshots still come directly from SQLite.
            state.pending -= 1;
            notify(&state);
        }
        let state = progress(db)?;
        if !self.stop.load(Ordering::Relaxed) {
            export::write(self.p, db, &state, self.stop)?;
        }
        Ok(state)
    }
}

/// Initialize a paused project without DNS, HTTP or keyring access.
pub fn prepare(p: &Project) -> Result<()> {
    Rules::new(p)?;
    drop(open_project(p, OpenMode::Start)?);
    Ok(())
}

/// Snapshot aggregate counts without resetting a running or interrupted frontier.
pub fn read_progress(dir: &Path) -> Result<Progress> {
    let path = dir.join("project.sqlite");
    regular_or_absent(&path)?;
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    progress(&conn)
}

pub fn run(p: &Project, stop: &AtomicBool, notify: impl Fn(&Progress)) -> Result<Progress> {
    run_with_mode(p, OpenMode::StartOrResume, stop, notify)
}

pub fn run_with_mode(
    p: &Project,
    mode: OpenMode,
    stop: &AtomicBool,
    notify: impl Fn(&Progress),
) -> Result<Progress> {
    let rules = Rules::new(p)?;
    let (_lock, mut db) = open_project(p, mode)?;
    if progress(&db)?.pending == 0 {
        let result = progress(&db)?;
        export::write(p, &db, &result, stop)?;
        return Ok(result);
    }
    let mut client = Public::new(&rules.root, p.auth_profile.as_deref(), &p.output_dir, stop)?;
    for extra in rules.pages.iter().chain(rules.styles.iter()) {
        client.add_origin(extra, None)?;
    }
    Session {
        p,
        rules,
        transport: &client,
        stop,
        next: Instant::now(),
        robots: HashMap::new(),
        ready: HashMap::new(),
        delay: Duration::from_millis(p.delay_ms),
    }
    .crawl(&mut db, &notify)
}

#[cfg(test)]
mod tests;

/// Read settings without modifying the selected project or starting requests.
pub fn load(dir: &Path) -> Result<Project> {
    let path = dir.join("project.sqlite");
    regular_or_absent(&path)?;
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let config = conn.query_row("SELECT project FROM config", [], |r| r.get::<_, String>(0))?;
    let p: Project = serde_json::from_str(&config)?;
    ensure!(
        dir.canonicalize()? == p.output_dir.canonicalize()?,
        "Project directory has changed"
    );
    Rules::new(&p)?;
    Ok(p)
}
