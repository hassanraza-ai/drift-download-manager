use http::HeaderMap;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use std::{
    env, io,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
};
use url::Url;

pub const MAX_ACTIVE_JOBS: usize = 50;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Status {
    Queued,
    Downloading,
    Pausing,
    Paused,
    Cancelling,
    Cancelled,
    NeedsRepair,
    Failed,
    Skipped,
    Unmerged,
    Completed,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Downloading => "Downloading",
            Self::Pausing => "Pausing",
            Self::Paused => "Paused",
            Self::Cancelling => "Cancelling",
            Self::Cancelled => "Cancelled",
            Self::NeedsRepair => "Needs repair",
            Self::Failed => "Failed",
            Self::Skipped => "Skipped",
            Self::Unmerged => "Completed (unmerged)",
            Self::Completed => "Completed",
        }
    }

    pub fn busy(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Downloading | Self::Pausing | Self::Cancelling
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Settings {
    #[serde(default)]
    pub portable_root: Option<PathBuf>,
    #[serde(default)]
    pub desktop: desktop::Desktop,
    #[serde(default)]
    pub automation: automation::Automation,
    pub folder: PathBuf,
    pub active: usize,
    pub connections: usize,
    #[serde(default = "clipboard_default")]
    pub watch_clipboard: bool,
}

pub fn clipboard_default() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Handoff {
    Waiting(i64),
    Review,
    Accepted,
}

/// A durable HTTP backoff. Source zero is the primary, then the ordered mirrors.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Retry {
    pub at: jiff::Timestamp,
    pub source: usize,
    pub attempt: u8,
    #[serde(default)]
    pub rate_limited: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Job {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<jiff::Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<jiff::Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<Retry>,
    /// The last HTTP transfer had no safe range support. A pause requires
    /// a new full request. Older profiles have no recorded fallback.
    #[serde(default)]
    pub single_stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<Handoff>,
    #[serde(default)]
    pub storage_paused: bool,
    #[serde(default)]
    pub options: JobOptions,
    pub id: String,
    pub url: String,
    pub folder: PathBuf,
    pub name: String,
    pub status: Status,
    pub received: u64,
    pub total: Option<u64>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub error: String,
    #[serde(skip)]
    pub rate: f64,
}

impl Job {
    fn source_index(&self) -> Option<usize> {
        let position = self.retry.map_or(0, |r| r.source);
        if self.options.mirror_order.is_empty() {
            Some(position)
        } else {
            self.options.mirror_order.get(position).copied()
        }
    }

    pub fn transfer_address(&self) -> Option<&str> {
        match self.source_index()? {
            0 => Some(&self.url),
            index => self.options.mirrors.get(index - 1).map(String::as_str),
        }
    }
    pub fn retry_notice(&self) -> Option<String> {
        let retry = self.retry?;
        let index = self.source_index()?;
        let source = if index == 0 {
            "Primary".to_string()
        } else {
            format!("Mirror {index}")
        };
        let attempt = u16::from(retry.attempt) + 1;
        match self.status {
            Status::Queued | Status::Paused => Some(format!(
                "{source} attempt {attempt} eligible at {}",
                retry.at
            )),
            Status::Downloading => Some(format!("{source} attempt {attempt}")),
            _ => None,
        }
    }
    pub fn range_notice(&self) -> Option<&'static str> {
        if self.options.network.ftp_ascii {
            return Some("FTP text conversion. Resume restarts from zero.");
        }
        self.single_stream
            .then_some("Single stream. Safe byte ranges unavailable. Resume restarts from zero.")
    }
    pub fn awaiting_browser(&self) -> bool {
        matches!(self.handoff, Some(Handoff::Waiting(_) | Handoff::Review))
    }
    pub fn stage(&self) -> PathBuf {
        self.folder.join(format!(".drift-{}.partial", self.id))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct State {
    pub settings: Settings,
    pub jobs: Vec<Job>,
}

#[derive(Clone, Copy)]
pub enum Action {
    FinishRecording,
    Pause,
    Resume,
    Cancel,
    Remove,
}

pub fn home() -> PathBuf {
    if let Some(root) = portable::root() {
        return root.to_owned();
    }
    #[cfg(target_os = "windows")]
    let value = env::var_os("USERPROFILE");
    #[cfg(not(target_os = "windows"))]
    let value = env::var_os("HOME");
    value.map_or_else(|| PathBuf::from("."), PathBuf::from)
}

pub fn data_dir() -> PathBuf {
    if let Some(root) = portable::root() {
        return root.to_owned();
    }
    #[cfg(target_os = "windows")]
    let base =
        env::var_os("LOCALAPPDATA").map_or_else(|| home().join("AppData/Local"), PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = home().join("Library/Application Support");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let base =
        env::var_os("XDG_DATA_HOME").map_or_else(|| home().join(".local/share"), PathBuf::from);
    base.join("Drift")
}

#[derive(Debug)]
pub enum Error {
    NoSpace,
    Paused,
    RangeMismatch,
    Transient(String, Option<std::time::Duration>),
    NeedsRepair(String),
    Message(String),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::NoSpace,
            _ => Self::Message(error.to_string()),
        }
    }
}

impl std::error::Error for Error {}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSpace => formatter.write_str(
                "Downloads paused. Free disk space or increase your storage quota to resume.",
            ),
            Self::Paused => formatter.write_str("Transfer paused"),
            Self::RangeMismatch => {
                formatter.write_str("The server returned an unexpected byte range.")
            }
            Self::Message(message) | Self::Transient(message, _) | Self::NeedsRepair(message) => {
                formatter.write_str(message)
            }
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

/// Explicit queue entries may use additional transports. HTTP redirects, browser
/// handoffs, clipboard suggestions and web crawls must keep using validate_url.
pub fn transfer_url(value: &str) -> Result<Url> {
    if let Ok(url) = validate_url(value) {
        return Ok(url);
    }
    let value = value.trim();
    if value.len() <= 8192
        && value.is_ascii()
        && !value
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        && let Ok(url) = Url::parse(value)
        && matches!(url.scheme(), "ftp" | "ftps" | "ftpes" | "sftp")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port() != Some(0)
        && url.query().is_none()
        && url.fragment().is_none()
        && !url.path().ends_with('/')
        && !url.path().is_empty()
        && !url.path().to_ascii_lowercase().contains(";type=")
        && !percent_decode_str(url.path()).any(|b| b.is_ascii_control())
    {
        return Ok(url);
    }
    Err(Error::Message(
        "Enter a direct HTTP, HTTPS, FTP, FTPS, FTPES or SFTP file URL without login details."
            .into(),
    ))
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
            |character| !matches!(*character, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'),
        )
        .map(|character| {
            if character.is_control() || "<>:\"/\\|?*".contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let normalized = icu_normalizer::ComposingNormalizer::new_nfc().normalize(&name);
    let name = normalized.trim_matches(['.', ' ']);
    if name.is_empty() {
        return "download".into();
    }
    // Truncation can expose a trailing space or a reserved stem that was
    // originally followed by spaces and more text. Check the resulting name.
    let (stem, original) = name.rsplit_once('.').unwrap_or((name, ""));
    let suffix = truncate(original, 39).trim_end_matches(' ');
    let suffix = if suffix.is_empty() && !original.is_empty() {
        "_"
    } else {
        suffix
    };
    let limit = 179 - suffix.len();
    let stem = truncate(stem, limit).trim_end_matches(['.', ' ']);
    let reserved = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let prefix = if matches!(
        reserved.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || reserved
        .strip_prefix("COM")
        .or_else(|| reserved.strip_prefix("LPT"))
        .is_some_and(|suffix| suffix.chars().count() == 1 && "0123456789¹²³".contains(suffix))
    {
        "_"
    } else {
        ""
    };
    let stem = truncate(stem, limit - prefix.len()).trim_end_matches(['.', ' ']);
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

pub fn check(stop: &AtomicBool) -> Result<()> {
    if stop.load(Relaxed) {
        Err(Error::Paused)
    } else {
        Ok(())
    }
}

pub fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}
pub mod batch;

#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Collision {
    #[default]
    Number,
    Skip,
    Replace,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct JobOptions {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub collision: Collision,
    pub stream: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_tracks: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    pub record_seconds: Option<u64>,
    pub record_kib: Option<u64>,
    pub max_height: Option<u64>,
    pub queue: Option<String>,
    pub category: Option<String>,
    pub priority: u8,
    pub explicit_folder: bool,
    pub checksum: Option<String>,
    pub name: Option<String>,
    pub connections: Option<usize>,
    pub mirrors: Vec<String>,
    pub fastest_mirror: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mirror_order: Vec<usize>,
    pub network: Network,
}

/// Runtime-only rate controls. Queue storage and IPC accept numeric caps only.
#[derive(Clone, Debug)]
pub struct LiveRates {
    pub queue: Option<(String, u64)>,
    pub global_kib: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub job_bps: std::sync::Arc<std::sync::atomic::AtomicU64>,
}
#[derive(Clone, Default, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Network {
    #[serde(skip)]
    pub live: Option<LiveRates>,
    #[serde(skip)]
    pub limits: automation::Limits,
    #[serde(skip)]
    pub rate_profiles: Vec<automation::RateProfile>,
    pub login: Option<String>,
    pub ftp_active: bool,
    pub ftp_ascii: bool,
    pub ssh_user: Option<String>,
    pub ssh_login: Option<String>,
    pub ssh_host_key: Option<String>,
    pub proxy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pac: Option<String>,
    pub proxy_login: Option<String>,
    pub no_proxy: Option<String>,
    pub connect_seconds: Option<u64>,
    pub stall_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept_language: Option<String>,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
    pub limit: u64,
}
/// Opt-in debug harness only. A normal debug or release build performs no
/// environment lookup. Only disposable portable profiles can trigger an exit.
#[inline(always)]
pub fn fault(_point: &'static str) {
    #[cfg(all(debug_assertions, feature = "crash-tests"))]
    fault_injection::hit(_point);
}

#[cfg(all(debug_assertions, feature = "crash-tests"))]
mod fault_injection {
    use std::sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    };
    static RULE: LazyLock<Option<(String, u64)>> = LazyLock::new(|| {
        if std::env::args_os().nth(1)?.to_str()? != "--portable" {
            return None;
        }
        let rule = std::env::var("DRIFT_FAULT").ok()?;
        let parts = rule.split(':').collect::<Vec<_>>();
        match parts.as_slice() {
            [point, "abort"] => Some((point.to_string(), 1)),
            [point, n, "abort"] => Some((point.to_string(), n.parse().ok()?)),
            _ => None,
        }
    });
    static COUNT: AtomicU64 = AtomicU64::new(0);
    pub(super) fn hit(point: &str) {
        if let Some((name, at)) = RULE.as_ref()
            && name == point
            && COUNT.fetch_add(1, Ordering::Relaxed) + 1 == *at
        {
            eprintln!("Drift test stop at {point}");
            // Terminate without running Rust destructors or writing core dumps.
            std::process::exit(86);
        }
    }
}

pub mod automation;
pub mod desktop;
pub mod languages;
pub mod portable;
pub mod shortcuts;
impl Job {
    pub fn queue(&self) -> &str {
        self.options.queue.as_deref().unwrap_or("Main")
    }
}

#[test]
fn normalized_download_names_are_single_safe_components() {
    assert_eq!(safe_name("Cafe\u{301}.pdf"), "Café.pdf");
    assert_eq!(safe_name("C\u{061c}ON\u{200e}IN$.txt"), "_CONIN$.txt");
    assert_eq!(safe_name("conout$"), "_conout$");
    assert_eq!(safe_name("abc\u{200f}\u{202e}txt.exe"), "abctxt.exe");
    let url = Url::parse("https://example.org/%2E%2E%2Fsecret%5Cname%3Astream").unwrap();
    assert_eq!(filename(&url, None), "_secret_name_stream");
    let long = safe_name(&format!("{}.mp4", "🎵".repeat(200)));
    assert!(long.len() <= 180 && long.ends_with(".mp4"));
    assert_eq!(safe_name(&long), long);
}

#[test]
fn truncation_rechecks_suffix_whitespace_and_reserved_names() {
    let bytes: &[u8] = &[
        67, 97, 102, 195, 169, 32, 230, 240, 159, 229, 240, 159, 152, 128, 46, 116, 101, 67, 97,
        102, 195, 169, 32, 230, 240, 159, 229, 173, 151, 32, 34, 229, 173, 151, 101, 240, 159, 229,
        173, 151, 32, 34, 229, 173, 151, 101, 108, 34, 32, 240, 112,
    ];
    let raw = String::from_utf8_lossy(bytes);
    for value in [
        raw.into_owned(),
        format!("data.{} tail", "x".repeat(38)),
        format!("data.{}z", " ".repeat(45)),
    ] {
        let name = safe_name(&value);
        assert!(!name.ends_with([' ', '.']));
        assert_eq!(safe_name(&name), name);
    }
    assert_eq!(
        safe_name(&format!("NUL{}x.pdf", " ".repeat(200))),
        "_NUL.pdf"
    );
}
