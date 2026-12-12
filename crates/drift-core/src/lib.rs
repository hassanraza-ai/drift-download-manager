pub mod appearance;
pub mod bandwidth;
pub mod batch;
pub mod checksum;
pub mod clipboard;
pub mod deep_link;
pub mod media;
pub mod proxy;
pub mod queue_file;
pub mod schedule;
pub mod sftp;
pub mod site;
pub mod table;
pub mod youtube;

use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf};
pub use tokio_util::sync::CancellationToken;
use url::Url;

pub const MAX_CONNECTIONS_PER_FILE: usize = 32;
pub const MAX_CONNECTIONS_PER_HOST: usize = 32;
pub const MAX_GLOBAL_CONNECTIONS: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ConnectionLimits {
    pub global: usize,
    pub per_host: usize,
}

impl ConnectionLimits {
    pub fn is_valid(self) -> bool {
        (1..=MAX_GLOBAL_CONNECTIONS).contains(&self.global)
            && (1..=MAX_CONNECTIONS_PER_HOST).contains(&self.per_host)
    }
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self {
            global: 16,
            per_host: 8,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Status {
    Queued,
    Downloading,
    Pausing,
    Paused,
    Cancelling,
    Cancelled,
    Skipped,
    Failed,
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
            Self::Skipped => "Skipped",
            Self::Failed => "Failed",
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionPolicy {
    #[default]
    Rename,
    Overwrite,
    Skip,
}

impl CollisionPolicy {
    pub const VALUES: [Self; 3] = [Self::Rename, Self::Overwrite, Self::Skip];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rename => "Keep both",
            Self::Overwrite => "Replace existing file",
            Self::Skip => "Skip download",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Settings {
    pub folder: PathBuf,
    pub active: usize,
    pub connections: usize,
    #[serde(default)]
    pub connection_limits: ConnectionLimits,
    #[serde(default)]
    pub proxy: proxy::ProxySettings,
    #[serde(default)]
    pub bandwidth_limit: Option<std::num::NonZeroU64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bandwidth_profiles: Vec<bandwidth::BandwidthProfile>,
    #[serde(default)]
    pub collision_policy: CollisionPolicy,
    #[serde(default)]
    pub categories: Vec<CategoryRule>,
    #[serde(default)]
    pub schedules: Vec<schedule::Schedule>,
    #[serde(default = "clipboard_default")]
    pub watch_clipboard: bool,
    #[serde(default)]
    pub clipboard_rules: clipboard::Rules,
    #[serde(default)]
    pub desktop_notifications: bool,
    #[serde(default)]
    pub appearance: appearance::Appearance,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub table_layouts: std::collections::BTreeMap<String, table::Layout>,
}

impl Settings {
    pub fn bandwidth_at(&self, now: u64) -> Option<std::num::NonZeroU64> {
        bandwidth::effective_limit(&self.bandwidth_profiles, self.bandwidth_limit, now)
    }
}

pub fn clipboard_default() -> bool {
    true
}

pub const MAIN_QUEUE_ID: &str = "main";

pub fn main_queue_id() -> String {
    MAIN_QUEUE_ID.to_owned()
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DownloadQueue {
    pub id: String,
    pub name: String,
    pub folder: Option<PathBuf>,
    pub active: Option<usize>,
}

impl DownloadQueue {
    pub fn main() -> Self {
        Self {
            id: main_queue_id(),
            name: "Main".to_owned(),
            folder: None,
            active: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CategoryRule {
    pub name: String,
    pub extensions: Vec<String>,
    pub queue_id: String,
    pub folder: Option<PathBuf>,
}

impl CategoryRule {
    pub fn matches_filename(&self, filename: &str) -> bool {
        filename.rsplit_once('.').is_some_and(|(_, extension)| {
            self.extensions
                .iter()
                .any(|value| value.eq_ignore_ascii_case(extension))
        })
    }
}

pub fn other_category() -> String {
    "Other".to_owned()
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

impl Priority {
    pub const VALUES: [Self; 3] = [Self::Low, Self::Normal, Self::High];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Normal => "Normal",
            Self::High => "High",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Job {
    pub id: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<String>,
    pub folder: PathBuf,
    #[serde(default = "main_queue_id")]
    pub queue_id: String,
    #[serde(default)]
    pub priority: Priority,
    #[serde(default = "other_category")]
    pub category: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub browser_reserved: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub recording: bool,
    pub name: String,
    pub status: Status,
    pub received: u64,
    pub total: Option<u64>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum_expected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum_actual: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_height: Option<std::num::NonZeroU16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_kib: Option<std::num::NonZeroU64>,
    #[serde(skip)]
    pub rate: f64,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Job {
    pub fn can_change_speed(&self) -> bool {
        !self.browser_reserved
            && matches!(
                self.status,
                Status::Queued
                    | Status::Paused
                    | Status::Failed
                    | Status::Skipped
                    | Status::Cancelled
            )
    }

    pub fn can_refresh_address(&self) -> bool {
        matches!(self.status, Status::Paused | Status::Failed)
            && !self.browser_reserved
            && validate_url(&self.url).is_ok_and(|url| {
                let path = url.path().to_ascii_lowercase();
                !youtube::youtube_host(&url) && !path.ends_with(".mpd") && !path.ends_with(".m3u8")
            })
    }

    pub fn stage(&self) -> PathBuf {
        self.folder.join(format!(".drift-{}.partial", self.id))
    }
}

#[derive(Clone, Debug)]
pub struct EngineSnapshot {
    pub queues: Vec<DownloadQueue>,
    pub jobs: Vec<Job>,
    pub settings: Settings,
    pub save_error: String,
    pub storage_error: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Pause,
    Resume,
    SaveRecording,
    Cancel,
    Remove,
    SetPriority(Priority),
}

#[derive(Debug)]
pub enum Error {
    Paused,
    RangeMismatch,
    HttpStatus(u16),
    DiskFull,
    Transient(String),
    Message(String),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::StorageFull {
            Self::DiskFull
        } else {
            Self::Message(error.to_string())
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Paused => formatter.write_str("Transfer paused"),
            Self::RangeMismatch => {
                formatter.write_str("The server returned an unexpected byte range.")
            }
            Self::DiskFull => formatter.write_str(
                "The download disk is full. Free some space, then resume your downloads.",
            ),
            Self::HttpStatus(status) => write!(formatter, "Server returned HTTP {status}."),
            Self::Transient(message) | Self::Message(message) => formatter.write_str(message),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl std::error::Error for Error {}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Validator(pub String, pub String);

pub struct SourceInfo {
    pub url: Url,
    pub name: String,
    pub size: Option<u64>,
    pub validator: Option<Validator>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WebDavResource {
    pub url: String,
    pub name: String,
    pub collection: bool,
    pub size: Option<u64>,
}

pub fn validate_url(value: &str) -> Result<Url> {
    parsed_url(value)
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or_else(|| {
            Error::Message(
                "Enter a direct HTTP or HTTPS URL with spaces and Unicode percent-encoded.".into(),
            )
        })
}

pub fn validate_download_url(value: &str) -> Result<Url> {
    let url = parsed_url(value).ok_or_else(|| {
        Error::Message(
            "Enter a direct HTTP, HTTPS, FTP, FTPS, or SFTP URL with spaces and Unicode percent-encoded."
                .into(),
        )
    })?;
    if FtpScheme::from_url(&url).is_some() {
        ftp_path(&url)?;
    } else if url.scheme() == "sftp" {
        sftp::location(&url)?;
    }
    Ok(url)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FtpScheme {
    Plain,
    ImplicitTls,
    ExplicitTls,
}

impl FtpScheme {
    pub fn from_url(url: &Url) -> Option<Self> {
        match url.scheme() {
            "ftp" => Some(Self::Plain),
            "ftps" => Some(Self::ImplicitTls),
            "ftpes" => Some(Self::ExplicitTls),
            _ => None,
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::ImplicitTls => 990,
            Self::Plain | Self::ExplicitTls => 21,
        }
    }
}

pub fn ftp_directory_path(url: &Url) -> Result<std::borrow::Cow<'_, str>> {
    if FtpScheme::from_url(url).is_some()
        && url.has_host()
        && ftp_username(url).is_ok()
        && url.port() != Some(0)
        && url.query().is_none()
        && let Ok(path) =
            percent_encoding::percent_decode_str(url.path().strip_prefix('/').unwrap_or(url.path()))
                .decode_utf8()
        && !path.chars().any(char::is_control)
    {
        return Ok(path);
    }
    Err(Error::Message(
        "Enter an FTP or FTPS directory address without a password.".into(),
    ))
}

pub fn ftp_path(url: &Url) -> Result<std::borrow::Cow<'_, str>> {
    if ftp_username(url).is_ok()
        && url.query().is_none()
        && let Some(path) = url.path().strip_prefix('/')
        && let Ok(path) = percent_encoding::percent_decode_str(path).decode_utf8()
        && !path.is_empty()
        && !path.ends_with('/')
        && !path.chars().any(char::is_control)
    {
        return Ok(path);
    }
    Err(Error::Message(
        "Enter an FTP or FTPS file URL without a password.".into(),
    ))
}

pub fn ftp_username(url: &Url) -> Result<Option<std::borrow::Cow<'_, str>>> {
    let invalid = || Error::Message("FTP logins require a valid username in an FTPS URL.".into());
    let scheme = FtpScheme::from_url(url).ok_or_else(invalid)?;
    if url.password().is_some() {
        return Err(invalid());
    }
    if url.username().is_empty() {
        return Ok(None);
    }
    let user = percent_encoding::percent_decode_str(url.username())
        .decode_utf8()
        .map_err(|_| invalid())?;
    if scheme == FtpScheme::Plain
        || user.len() > 256
        || user.contains(':')
        || user.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    Ok(Some(user))
}

#[cfg(test)]
#[test]
fn ftp_urls_require_a_file_and_reject_control_characters_and_credentials() {
    let url = validate_download_url("ftp://example.test/pub/file%20name.zip").unwrap();
    assert_eq!(ftp_path(&url).unwrap(), "pub/file name.zip");
    assert!(validate_url(url.as_str()).is_err());
    for bad in [
        "ftp://someone:secret@example.test/pub/file.zip",
        "ftp://someone@example.test/pub/file.zip",
        "ftps://someone:secret@example.test/pub/file.zip",
        "ftpes://some%0aone@example.test/pub/file.zip",
        "ftp://example.test/pub/",
        "ftp://example.test/pub/file%0d%0aNOOP.zip",
        "ftp://example.test/pub/file.zip?token=secret",
    ] {
        assert!(validate_download_url(bad).is_err(), "{bad}");
    }
    let authenticated =
        validate_download_url("ftpes://first%20last@example.test/pub/file.zip").unwrap();
    assert_eq!(
        ftp_username(&authenticated).unwrap().as_deref(),
        Some("first last")
    );
}

fn parsed_url(value: &str) -> Option<Url> {
    let value = value.trim();
    if value.is_ascii()
        && !value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        && let Ok(url) = Url::parse(value)
        && (matches!(url.scheme(), "http" | "https" | "sftp")
            || FtpScheme::from_url(&url).is_some())
        && url.has_host()
        && (matches!(url.scheme(), "sftp" | "ftps" | "ftpes") || url.username().is_empty())
        && url.password().is_none()
        && url.port() != Some(0)
    {
        return Some(url);
    }
    None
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

pub fn check(stop: &CancellationToken) -> Result<()> {
    if stop.is_cancelled() {
        Err(Error::Paused)
    } else {
        Ok(())
    }
}
