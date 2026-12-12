mod archive;
mod css;
mod frontier;
mod links;
mod robots;
mod warc;

pub use archive::export_zip;
pub use drift_core::site::{Project, Report};
pub use warc::export_warc;

use drift_core::{CancellationToken, Error, Result, check, site::normalize_url};
use drift_http::{HttpResponse, identity_encoding, length, site::SiteClient};
use drift_store::{read_json, write_json};
use frontier::{DONE, FAILED, Page, SKIPPED};
use rusqlite::Connection;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
    time::{Duration, Instant},
};
use url::{Position, Url};

const MAX_HTML: u64 = 4 * 1024 * 1024;
const MAX_FILE: u64 = 2 * 1024 * 1024 * 1024;

pub fn start(directory: &Path, project: Project) -> Result<Report> {
    run_project(directory, Some(project), &CancellationToken::new(), |_| {})
}

fn create(directory: &Path, project: &Project) -> Result<()> {
    project.validate()?;
    let mut project_dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        project_dir.mode(0o700);
    }
    project_dir.create(directory)?;
    fs::create_dir(directory.join("files"))?;
    if project.record_warc {
        fs::create_dir(directory.join("records"))?;
    }
    Ok(write_json(&directory.join("project.json"), project)?)
}

pub fn status(directory: &Path) -> Result<Report> {
    load(directory)?;
    if !directory.join("frontier.sqlite").is_file() {
        return Ok(Report {
            pending: 1,
            ..Report::default()
        });
    }
    frontier::report(&frontier::open(directory)?)
}

pub fn resume(directory: &Path) -> Result<Report> {
    run_project(directory, None, &CancellationToken::new(), |_| {})
}

pub fn run_project(
    directory: &Path,
    project: Option<Project>,
    stop: &CancellationToken,
    progress: impl FnMut(Report),
) -> Result<Report> {
    if let Some(project) = project {
        create(directory, &project)?;
    }
    let directory = directory.canonicalize()?;
    let project = load(&directory)?;
    let start = project.validate()?;
    let files = directory.join("files");
    if !fs::symlink_metadata(&files)?.is_dir() {
        return Err(Error::Message(
            "The site project's files directory is unavailable.".into(),
        ));
    }
    let records = if project.record_warc {
        let path = directory.join("records");
        if !fs::symlink_metadata(&path)?.is_dir() {
            return Err(Error::Message(
                "The site project's capture directory is unavailable.".into(),
            ));
        }
        Some(path)
    } else {
        None
    };
    let _lock = project_lock(&directory)?;
    let filters = Filters::new(&project)?;
    let mut database = frontier::open(&directory)?;
    let transaction = database.transaction().map_err(frontier::database)?;
    frontier::insert(&transaction, start.as_str(), 0, project.max_pages)?;
    transaction.commit().map_err(frontier::database)?;
    frontier::retry_failed(&database)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let outcome = runtime.block_on(
        Crawl {
            client: SiteClient::new(
                &start,
                project.allow_local,
                Duration::from_millis(project.delay_ms),
                project.use_site_login,
            )?,
            project: &project,
            filters,
            start: &start,
            files: &files,
            records: records.as_deref(),
            stop,
        }
        .run(&mut database, progress),
    );
    let report = frontier::report(&database)?;
    write_json(&directory.join("report.json"), &report)?;
    match outcome {
        Ok(()) | Err(Error::Paused) => Ok(report),
        Err(error) => Err(error),
    }
}

fn project_lock(directory: &Path) -> Result<File> {
    for name in [
        "project.lock",
        "report.tmp",
        "frontier.sqlite",
        "frontier.sqlite-wal",
        "frontier.sqlite-shm",
    ] {
        if let Ok(metadata) = fs::symlink_metadata(directory.join(name))
            && !metadata.is_file()
        {
            return Err(Error::Message(
                "The site project contains an unexpected file type.".into(),
            ));
        }
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("project.lock"))?;
    lock.try_lock()
        .map_err(|_| Error::Message("The site project is already open.".into()))?;
    Ok(lock)
}

struct Filters {
    include: regex::RegexSet,
    exclude: regex::RegexSet,
}

impl Filters {
    fn new(project: &Project) -> Result<Self> {
        let compile = |patterns| {
            regex::RegexSetBuilder::new(patterns)
                .size_limit(1024 * 1024)
                .build()
                .map_err(|error| Error::Message(format!("Invalid site URL filter. {error}")))
        };
        Ok(Self {
            include: compile(&project.include)?,
            exclude: compile(&project.exclude)?,
        })
    }

    fn matches(&self, url: &Url) -> bool {
        let address = &url[Position::BeforePath..Position::AfterQuery];
        (self.include.is_empty() || self.include.is_match(address))
            && !self.exclude.is_match(address)
    }
}

fn load(directory: &Path) -> Result<Project> {
    Ok(read_json(&directory.join("project.json"))?)
}

struct Crawl<'a> {
    client: SiteClient,
    project: &'a Project,
    filters: Filters,
    start: &'a Url,
    files: &'a Path,
    records: Option<&'a Path>,
    stop: &'a CancellationToken,
}

impl Crawl<'_> {
    async fn run(
        &mut self,
        database: &mut Connection,
        mut progress: impl FnMut(Report),
    ) -> Result<()> {
        if frontier::next(database)?.is_none() {
            return Ok(());
        }
        let robots = self.robots(database).await?;
        if let Some(delay) = robots.crawl_delay() {
            self.client.increase_delay(delay);
        }
        let allowed = |url: &Url| {
            self.project.includes(self.start, url)
                && (url == self.start || self.filters.matches(url))
                && robots.is_allowed(&url[Position::BeforePath..Position::AfterQuery])
        };
        let report = frontier::report(database)?;
        let mut available = self.project.max_bytes.saturating_sub(report.bytes);
        progress(report);
        let mut last_report = Instant::now();
        while available > 0
            && let Some(page) = frontier::next(database)?
        {
            check(self.stop)?;
            if last_report.elapsed() >= Duration::from_millis(500) {
                progress(frontier::report(database)?);
                last_report = Instant::now();
            }
            let url = normalize_url(&page.address)?;
            if !allowed(&url) {
                frontier::finish(
                    database,
                    &page,
                    SKIPPED,
                    0,
                    Some("Outside the crawl rules."),
                )?;
                continue;
            }
            let result = self
                .fetch(database, &page, url, available.min(MAX_FILE), allowed)
                .await;
            match result {
                Ok(bytes) => available -= bytes,
                Err(Error::Paused) => return Err(Error::Paused),
                Err(error) => {
                    let should_stop = matches!(error, Error::HttpStatus(429) | Error::DiskFull);
                    frontier::finish(database, &page, FAILED, 0, Some(&error.to_string()))?;
                    if should_stop {
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    async fn robots(&self, database: &Connection) -> Result<robotxt::Robots> {
        let url = self
            .start
            .join("/robots.txt")
            .expect("absolute robots path");
        let key = url.to_string();
        let allow_cache = !self.project.use_site_login;
        if allow_cache && let Some(bytes) = robots::read(database, &key)? {
            return Ok(robotxt::Robots::parse(&bytes, "Drift"));
        }
        let (_, mut response) = self.client.fetch(url, |_| true, self.stop).await?;
        let bytes = match response.status().as_u16() {
            200 if identity_encoding(response.headers()) => {
                let mut bytes = Vec::new();
                stream(&mut response, &mut bytes, robots::MAX_BYTES, self.stop).await?;
                bytes
            }
            404 | 410 => Vec::new(),
            status => {
                return Err(Error::Message(format!(
                    "Could not read robots.txt (HTTP {status})."
                )));
            }
        };
        if allow_cache {
            robots::save(database, &key, &bytes, &response)?;
        }
        Ok(robotxt::Robots::parse(&bytes, "Drift"))
    }

    async fn fetch(
        &self,
        database: &mut Connection,
        page: &Page,
        original: Url,
        limit: u64,
        mut allowed: impl FnMut(&Url) -> bool,
    ) -> Result<u64> {
        let (url, mut response) = self
            .client
            .fetch(original.clone(), &mut allowed, self.stop)
            .await?;
        if response.status().as_u16() != 200 {
            return Err(Error::HttpStatus(response.status().as_u16()));
        }
        if !identity_encoding(response.headers()) {
            return Err(Error::Message(
                "The site returned an unsupported content encoding.".into(),
            ));
        }

        let mime = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim);
        let html = mime.is_some_and(|value| value.eq_ignore_ascii_case("text/html"));
        let css = mime.is_some_and(|value| value.eq_ignore_ascii_case("text/css"));
        if original != *self.start && !self.project.mime_allow.is_empty() {
            let allowed = mime.is_some_and(|mime| {
                self.project.mime_allow.iter().any(|rule| {
                    rule.eq_ignore_ascii_case(mime)
                        || rule.strip_suffix("/*").is_some_and(|family| {
                            mime.split_once('/')
                                .is_some_and(|(actual, _)| family.eq_ignore_ascii_case(actual))
                        })
                        || rule == "*/*"
                })
            });
            if !allowed {
                frontier::finish(
                    database,
                    page,
                    SKIPPED,
                    0,
                    Some("Outside the MIME filters."),
                )?;
                return Ok(0);
            }
        }
        let name = links::local_name(&original, self.start);
        let destination = self.files.join(&name);
        let record = self
            .records
            .map(|records| (records, warc::Record::new(&url, response.headers())));
        let temporary = destination.with_extension("part");
        let result = async {
            let mut destination_file = temp_file(&temporary)?;
            let transaction = database.transaction().map_err(frontier::database)?;
            if original == *self.start && !html {
                return Err(Error::Message(
                    "Start the site project with an HTML page.".into(),
                ));
            }
            let mut raw_record = None;
            let bytes = if html || css {
                let mut raw = Vec::new();
                stream(&mut response, &mut raw, limit.min(MAX_HTML), self.stop).await?;
                let mut map_link = |target: &Url, anchor| {
                    if target == &url {
                        return Ok(Some(links::local_href(&original, self.start)));
                    }
                    let depth = page.level + u8::from(anchor);
                    if depth <= self.project.levels
                        && allowed(target)
                        && frontier::insert(
                            &transaction,
                            target.as_str(),
                            depth,
                            self.project.max_pages,
                        )?
                    {
                        return Ok(Some(links::local_href(target, self.start)));
                    }
                    Ok(None)
                };
                let body = if html {
                    links::rewrite_html(&raw, &url, map_link)?
                } else {
                    links::rewrite_css(&String::from_utf8_lossy(&raw), &url, |target| {
                        map_link(target, false)
                    })?
                    .into_bytes()
                };
                if record.is_some() {
                    raw_record = Some(raw);
                }
                let stored =
                    body.len() as u64 + raw_record.as_ref().map_or(0, |raw| raw.len() as u64);
                if stored > limit {
                    return Err(size_limit());
                }
                destination_file.write_all(&body)?;
                body.len() as u64
            } else {
                stream(&mut response, &mut destination_file, limit, self.stop).await?
            };
            if let Some((records, record)) = record {
                record.save(records, &name, bytes, raw_record.as_deref())?;
            }
            let retained = bytes + raw_record.as_ref().map_or(0, |raw| raw.len() as u64);
            destination_file.sync_all()?;
            drop(destination_file);
            fs::rename(&temporary, &destination)?;
            #[cfg(unix)]
            File::open(self.files)?.sync_all()?;
            frontier::finish(&transaction, page, DONE, retained, None)?;
            transaction.commit().map_err(frontier::database)?;
            Ok(retained)
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result
    }
}

fn temp_file(path: &Path) -> Result<File> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
}

fn size_limit() -> Error {
    Error::Message("This resource exceeds the site project's size limit.".into())
}

async fn stream(
    response: &mut HttpResponse,
    writer: &mut impl Write,
    limit: u64,
    stop: &CancellationToken,
) -> Result<u64> {
    let expected = length(response.headers());
    if expected.is_some_and(|size| size > limit) {
        return Err(size_limit());
    }
    let mut written = 0_u64;
    while let Some(chunk) = response.chunk(stop).await? {
        written += chunk.len() as u64;
        if written > limit {
            return Err(size_limit());
        }
        writer.write_all(&chunk)?;
    }
    if expected.is_some_and(|size| size != written) {
        return Err(Error::RangeMismatch);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };

    #[test]
    fn site_mirror_rewrites_assets_and_does_not_refetch_saved_pages() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let root = format!("http://{address}");
        let dir = std::env::temp_dir().join(format!("drift-site-{}", uuid::Uuid::new_v4()));
        let index = br#"<link rel="stylesheet" href="/theme.css">
            <a href="/help#section">Help</a>
            <a href="/blocked">Blocked</a>
            <a href="https://example.com/">External</a>"#;
        let server = thread::spawn(move || {
            for (path, mime, body) in [
                (
                    "/robots.txt",
                    "text/plain",
                    b"User-agent: Drift\nDisallow: /blocked\n".as_slice(),
                ),
                ("/", "text/html", index.as_slice()),
                (
                    "/theme.css",
                    "text/css",
                    b"body { background-image: url(/dot.png) }",
                ),
                ("/dot.png", "image/png", b"pixels"),
                (
                    "/help",
                    "text/html",
                    b"<a href='/'>Home</a><h1 id='section'>Help</h1>",
                ),
            ] {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
                loop {
                    line.clear();
                    assert_ne!(stream.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                write!(stream.get_mut(), "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                stream.get_mut().write_all(body).unwrap();
            }
        });
        let mut project = Project::new(root.clone());
        project.allow_local = true;
        project.record_warc = true;
        project.delay_ms = 100;
        let report = start(&dir, project).unwrap();
        assert_eq!((report.saved, report.failed, report.pending), (4, 0, 0));
        server.join().unwrap();
        let database = frontier::open(&dir).unwrap();
        let robot_url = format!("{root}/robots.txt");
        assert_eq!(
            robots::read(&database, &robot_url).unwrap().as_deref(),
            Some(b"User-agent: Drift\nDisallow: /blocked\n".as_slice())
        );
        database
            .execute("UPDATE robots SET expires = 0", [])
            .unwrap();
        assert!(robots::read(&database, &robot_url).unwrap().is_none());
        drop(database);

        let saved = dir.join("files");
        let start_url = Url::parse(&root).unwrap();
        let css = links::local_name(&start_url.join("theme.css").unwrap(), &start_url);
        let help = links::local_name(&start_url.join("help").unwrap(), &start_url);
        let dot = links::local_name(&start_url.join("dot.png").unwrap(), &start_url);
        let html = fs::read_to_string(saved.join("index.html")).unwrap();
        assert!(html.contains(&format!("href=\"{help}#section\"")));
        assert!(html.contains(&format!("href=\"{root}/blocked\"")));
        assert!(html.contains("href=\"https://example.com/\""));
        assert!(html.contains(&format!("href=\"{css}\"")));
        assert!(fs::read_to_string(saved.join(&css)).unwrap().contains(&dot));
        assert_eq!(fs::read(saved.join(dot)).unwrap(), b"pixels");
        assert_eq!(resume(&dir).unwrap().saved, report.saved);
        let zip = dir.join("offline.zip");
        export_zip(&dir, &zip, &CancellationToken::new()).unwrap();
        let mut archive = zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap();
        assert_eq!(archive.len(), 4);
        let mut packed_index = String::new();
        use std::io::Read;
        archive
            .by_name("index.html")
            .unwrap()
            .read_to_string(&mut packed_index)
            .unwrap();
        assert_eq!(packed_index, html);
        let warc = dir.join("offline.warc");
        export_warc(&dir, &warc, &CancellationToken::new()).unwrap();
        let records = fs::read_to_string(warc).unwrap();
        assert_eq!(records.matches("WARC-Type: request\r\n").count(), 4);
        assert_eq!(records.matches("WARC-Type: response\r\n").count(), 4);
        assert!(records.contains(std::str::from_utf8(index).unwrap()));
        drop(archive);
        fs::remove_dir_all(dir).unwrap();
    }
}
