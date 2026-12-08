use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
    time::Duration,
};
use ureq::http::{HeaderMap, Response, header};
use url::Url;

const CHUNK: usize = 128 * 1024;
const MIN_SEGMENT: u64 = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub enum Error {
    Paused,
    RangeMismatch,
    Message(String),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Message(error.to_string())
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Paused => formatter.write_str("Transfer paused"),
            Self::RangeMismatch => {
                formatter.write_str("The server returned an unexpected byte range.")
            }
            Self::Message(message) => formatter.write_str(message),
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Validator(String, String);

pub struct Source {
    url: Url,
    pub name: String,
    pub size: Option<u64>,
    validator: Option<Validator>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Manifest {
    identity: (String, u64, Validator),
    count: usize,
}

#[derive(Deserialize, Serialize)]
struct Published {
    name: String,
    staged: String,
}

pub fn validate_url(value: &str) -> Result<Url> {
    let value = value.trim();
    if value.is_ascii()
        && !value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        && let Ok(url) = Url::parse(value)
        && matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() != Some(0)
    {
        return Ok(url);
    }
    Err(Error::Message(
        "Enter a direct HTTP or HTTPS URL with spaces and Unicode percent-encoded.".into(),
    ))
}

fn truncate(value: &str, limit: usize) -> &str {
    &value[..value.floor_char_boundary(limit.min(value.len()))]
}

pub fn safe_name(value: &str) -> String {
    let name: String = value
        .chars()
        .filter(
            |character| !matches!(*character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'),
        )
        .map(|character| {
            if character.is_control() || "<>:\"/\\|?*".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let name = name.trim_matches(['.', ' ']);
    if name.is_empty() {
        return "download".into();
    }
    let reserved = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let prefix = if matches!(reserved.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || reserved
            .strip_prefix("COM")
            .or_else(|| reserved.strip_prefix("LPT"))
            .is_some_and(|suffix| suffix.chars().count() == 1 && "0123456789¹²³".contains(suffix))
    {
        "_"
    } else {
        ""
    };
    let (stem, suffix) = name.rsplit_once('.').unwrap_or((name, ""));
    let suffix = truncate(suffix, 39);
    let stem = truncate(stem, 180 - suffix.len() - prefix.len() - 1).trim_end_matches(['.', ' ']);
    if suffix.is_empty() {
        format!("{prefix}{stem}")
    } else {
        format!("{prefix}{stem}.{suffix}")
    }
}

fn disposition_filename(value: &str) -> Option<String> {
    let (mut quoted, mut escaped) = (false, false);
    let mut plain = None;
    for parameter in value
        .split(|character| {
            if escaped {
                escaped = false;
            } else if quoted && character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = !quoted;
            } else if character == ';' && !quoted {
                return true;
            }
            false
        })
        .skip(1)
    {
        let Some((key, value)) = parameter.trim().split_once('=') else {
            continue;
        };
        let value = value.trim();
        if key.trim().eq_ignore_ascii_case("filename*")
            && let Some((encoding, rest)) = value.split_once('\'')
            && encoding.eq_ignore_ascii_case("utf-8")
            && let Some((_, encoded)) = rest.split_once('\'')
            && let Ok(decoded) = percent_decode_str(encoded).decode_utf8()
        {
            return Some(decoded.into_owned());
        }
        if key.trim().eq_ignore_ascii_case("filename") && plain.is_none() {
            plain = Some(
                value
                    .trim_matches('"')
                    .replace("\\\"", "\"")
                    .replace("\\\\", "\\"),
            );
        }
    }
    plain
}

pub fn filename(url: &Url, headers: Option<&HeaderMap>) -> String {
    if let Some(value) = headers.and_then(|headers| header_text(headers, "content-disposition"))
        && let Some(name) = disposition_filename(value)
    {
        return safe_name(name.rsplit(['/', '\\']).next().unwrap_or_default());
    }
    let part = url.path().rsplit('/').next().unwrap_or_default();
    safe_name(&percent_decode_str(part).decode_utf8_lossy())
}

pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    serde_json::from_reader(io::BufReader::new(File::open(path)?)).map_err(io::Error::other)
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = File::create(&temporary)?;
    serde_json::to_writer(&mut file, value).map_err(io::Error::other)?;
    file.sync_all()?;
    fs::rename(temporary, path)
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn discard_parts(stage: &Path) -> io::Result<()> {
    for entry in stage.read_dir()? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("part-") {
            fs::remove_file(entry.path())?;
        }
    }
    remove_if_exists(&stage.join("parts.json"))
}

pub fn check(stop: &AtomicBool) -> Result<()> {
    if stop.load(Relaxed) {
        Err(Error::Paused)
    } else {
        Ok(())
    }
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

fn strong_validator(headers: &HeaderMap) -> Option<Validator> {
    if let Some(etag) = header_text(headers, "etag")
        && let Some(inner) = etag
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
        && inner
            .bytes()
            .all(|byte| byte == b'!' || (0x23..=0x7e).contains(&byte))
    {
        return Some(Validator("ETag".into(), etag.into()));
    }
    let modified = header_text(headers, "last-modified")?;
    let date = httpdate::parse_http_date(header_text(headers, "date")?).ok()?;
    let modified_at = httpdate::parse_http_date(modified).ok()?;
    if date.duration_since(modified_at).ok()? >= Duration::from_secs(60) {
        Some(Validator("Last-Modified".into(), modified.into()))
    } else {
        None
    }
}

fn request(
    agent: &ureq::Agent,
    mut url: Url,
    range: Option<(u64, u64)>,
    validator: Option<&Validator>,
    stop: &AtomicBool,
) -> Result<(Url, Response<ureq::Body>)> {
    for _ in 0..=10 {
        check(stop)?;
        let mut request = agent
            .get(url.as_str())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(
                header::USER_AGENT,
                concat!("Drift/", env!("CARGO_PKG_VERSION")),
            );
        if let Some((start, end)) = range {
            request = request.header(header::RANGE, format!("bytes={start}-{end}"));
        }
        if let Some(Validator(_, value)) = validator {
            request = request.header(header::IF_RANGE, value);
        }
        let response = request
            .call()
            .map_err(|error| Error::Message(format!("HTTP request failed. {error}")))?;
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            return Ok((url, response));
        }
        let target =
            header_text(response.headers(), "location").and_then(|value| url.join(value).ok());
        url = target
            .and_then(|value| validate_url(value.as_str()).ok())
            .ok_or_else(|| Error::Message("The server redirected to an unsupported URL.".into()))?;
    }
    Err(Error::Message(
        "The server redirected too many times.".into(),
    ))
}

fn bounds(headers: &HeaderMap) -> Option<(u64, u64, u64)> {
    let (unit, value) = header_text(headers, "content-range")?.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (interval, total) = value.split_once('/')?;
    let (start, end) = interval.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn length(headers: &HeaderMap) -> Option<u64> {
    if headers.contains_key(header::TRANSFER_ENCODING) {
        return None;
    }
    header_text(headers, "content-length")?.parse().ok()
}

fn identity_encoding(headers: &HeaderMap) -> bool {
    header_text(headers, "content-encoding")
        .is_none_or(|value| value.eq_ignore_ascii_case("identity"))
}

fn stream(
    response: &mut Response<ureq::Body>,
    target: &mut File,
    mut remaining: Option<u64>,
    stopped: impl Fn() -> Result<()>,
    advance: impl Fn(u64),
) -> Result<()> {
    let mut reader = response.body_mut().as_reader();
    let mut buffer = vec![0; CHUNK];
    while remaining != Some(0) {
        stopped()?;
        let limit = remaining.unwrap_or(CHUNK as u64).min(CHUNK as u64) as usize;
        let read = reader
            .read(&mut buffer[..limit])
            .map_err(|error| Error::Message(format!("The connection was interrupted. {error}")))?;
        if read == 0 {
            if remaining.is_some() {
                return Err(Error::Message(
                    "The connection closed before the file was complete.".into(),
                ));
            }
            break;
        }
        target.write_all(&buffer[..read])?;
        advance(read as u64);
        if let Some(bytes) = &mut remaining {
            *bytes -= read as u64;
        }
    }
    target.sync_data()?;
    Ok(())
}

fn full(
    url: Url,
    mut response: Response<ureq::Body>,
    stage: &Path,
    stop: &AtomicBool,
    report: impl Fn(&Source, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Message(format!(
            "Server returned HTTP {}.",
            status.as_u16()
        )));
    }
    if status.as_u16() != 200 || !identity_encoding(response.headers()) {
        return Err(Error::Message(
            "The server returned an unsupported file response.".into(),
        ));
    }
    let headers = response.headers();
    let source = Source {
        name: filename(&url, Some(headers)),
        size: length(headers),
        url,
        validator: None,
    };
    discard_parts(stage)?;
    report(&source, 0);
    let target = stage.join("full");
    stream(
        &mut response,
        &mut File::create(&target)?,
        source.size,
        || check(stop),
        advance,
    )?;
    Ok(target)
}

struct Segment {
    part: PathBuf,
    start: u64,
    end: u64,
    size: u64,
}

fn ranged(
    agent: &ureq::Agent,
    source: &Source,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: impl Fn(&Source, u64),
    advance: &(impl Fn(u64) + Sync),
) -> Result<PathBuf> {
    let total = source.size.expect("validated range size");
    let validator = source.validator.as_ref().expect("validated range header");
    let manifest_path = stage.join("parts.json");
    let identity = (source.url.to_string(), total, validator.clone());
    let count = match read_json::<Manifest>(&manifest_path) {
        Ok(old) if old.identity == identity && (1..=8).contains(&old.count) => old.count,
        _ => {
            discard_parts(stage)?;
            let count = connections.min((total / MIN_SEGMENT).clamp(1, 8) as usize);
            write_json(&manifest_path, &Manifest { identity, count })?;
            count
        }
    };
    let width = total / count as u64;
    let remainder = total % count as u64;
    let boundary = |i: u64| width * i + remainder * i / count as u64;
    let mut segments = Vec::with_capacity(count);
    for index in 0..count as u64 {
        let (start, end) = (boundary(index), boundary(index + 1) - 1);
        let part = stage.join(format!("part-{index}"));
        let mut size = match part.metadata() {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        if size > end - start + 1 {
            fs::remove_file(&part)?;
            size = 0;
        }
        segments.push(Segment {
            part,
            start,
            end,
            size,
        });
    }
    report(source, segments.iter().map(|segment| segment.size).sum());

    let peer_stop = AtomicBool::new(false);
    for group in segments.chunks(connections) {
        thread::scope(|scope| {
            let workers: Vec<_> = group
                .iter()
                .map(|segment| {
                    scope.spawn(|| {
                        let stopped = || {
                            check(stop)?;
                            check(&peer_stop)
                        };
                        let fetch = || {
                            stopped()?;
                            if segment.size == segment.end - segment.start + 1 {
                                return Ok(());
                            }
                            let start = segment.start + segment.size;
                            let end = segment.end;
                            let (url, mut response) = request(
                                agent,
                                source.url.clone(),
                                Some((start, end)),
                                Some(validator),
                                stop,
                            )?;
                            let headers = response.headers();
                            let expected = end - start + 1;
                            if url != source.url
                                || response.status().as_u16() != 206
                                || bounds(headers) != Some((start, end, total))
                                || !identity_encoding(headers)
                                || length(headers).is_some_and(|bytes| bytes != expected)
                                || header_text(headers, &validator.0)
                                    .is_some_and(|value| value != validator.1)
                            {
                                return Err(Error::RangeMismatch);
                            }
                            let mut file = OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&segment.part)?;
                            stream(&mut response, &mut file, Some(expected), stopped, advance)
                        };
                        let result = fetch();
                        if result.is_err() {
                            peer_stop.store(true, Relaxed);
                        }
                        result
                    })
                })
                .collect();
            let mut error = None;
            for worker in workers {
                if let Err(failure) = worker.join().unwrap_or_else(|_| {
                    Err(Error::Message(
                        "A transfer worker stopped unexpectedly.".into(),
                    ))
                }) && (error.is_none()
                    || matches!(error, Some(Error::Paused))
                    || matches!(failure, Error::RangeMismatch))
                {
                    error = Some(failure);
                }
            }
            check(stop)?;
            error.map_or(Ok(()), Err)
        })?;
    }
    if count == 1 {
        return Ok(segments.remove(0).part);
    }

    let staged = stage.join("assembled");
    let mut target = File::create(&staged)?;
    let mut buffer = vec![0; CHUNK];
    for segment in segments {
        let mut file = File::open(segment.part)?;
        loop {
            check(stop)?;
            let size = file.read(&mut buffer)?;
            if size == 0 {
                break;
            }
            target.write_all(&buffer[..size])?;
        }
    }
    target.sync_all()?;
    Ok(staged)
}

pub fn prepare_stage(stage: &Path) -> Result<()> {
    let mut directory = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.recursive(true).create(stage)?;
    Ok(())
}

pub fn download(
    url: &str,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: impl Fn(&Source, u64),
    advance: impl Fn(u64) + Sync,
) -> Result<PathBuf> {
    check(stop)?;
    prepare_stage(stage)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_resolve(Some(TIMEOUT))
        .timeout_connect(Some(TIMEOUT))
        .timeout_recv_response(Some(TIMEOUT))
        .timeout_per_read(Some(TIMEOUT))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let original = validate_url(url)?;
    let (url, probe) = request(&agent, original.clone(), Some((0, 0)), None, stop)?;
    let status = probe.status().as_u16();
    if status == 200 {
        return full(url, probe, stage, stop, report, advance);
    }
    if status == 206 {
        let headers = probe.headers();
        if let Some((0, 0, size)) = bounds(headers)
            && size > 0
            && identity_encoding(headers)
            && let Some(validator) = strong_validator(headers)
        {
            let source = Source {
                name: filename(&url, Some(headers)),
                url,
                size: Some(size),
                validator: Some(validator),
            };
            drop(probe);
            remove_if_exists(&stage.join("full"))?;
            match ranged(&agent, &source, stage, connections, stop, &report, &advance) {
                Err(Error::RangeMismatch) => (),
                result => return result,
            }
        }
    } else if !matches!(status, 400 | 416 | 501) {
        return Err(Error::Message(format!("Server returned HTTP {status}.")));
    }
    let (url, response) = request(&agent, original, None, None, stop)?;
    full(url, response, stage, stop, report, advance)
}

pub fn publish(stage: &Path, file: &Path, folder: &Path, name: &str) -> Result<PathBuf> {
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let extension = if extension.is_empty() {
        String::new()
    } else {
        format!(".{extension}")
    };
    let staged = file
        .file_name()
        .expect("staged filename")
        .to_string_lossy()
        .into_owned();
    for index in 0..10_000 {
        let name = if index == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({index}){extension}")
        };
        let destination = folder.join(&name);
        write_json(
            &stage.join("publish.json"),
            &Published {
                name,
                staged: staged.clone(),
            },
        )?;
        match fs::hard_link(file, &destination) {
            Ok(()) => return Ok(destination),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(Error::Message(format!(
                    "Could not save the finished file. Choose a folder that supports hard links. {error}"
                )));
            }
        }
    }
    Err(Error::Message("Too many files share this name.".into()))
}

pub fn recover_published(stage: &Path, folder: &Path) -> Option<PathBuf> {
    let marker: Published = read_json(&stage.join("publish.json")).ok()?;
    let leaf = |value: &str| {
        Path::new(value)
            .file_name()
            .is_some_and(|name| name == value)
    };
    if !leaf(&marker.name) || !leaf(&marker.staged) {
        return None;
    }
    let destination = folder.join(marker.name);
    let staged = stage.join(marker.staged);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let left = destination.metadata().ok()?;
        let right = staged.metadata().ok()?;
        if left.dev() == right.dev() && left.ino() == right.ino() {
            return Some(destination);
        }
    }
    #[cfg(windows)]
    if same_file::is_same_file(&destination, staged).ok()? {
        return Some(destination);
    }
    None
}
