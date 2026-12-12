use aws_lc_rs::{
    digest::{Context, SHA256},
    signature::{ED25519, UnparsedPublicKey},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use drift_cli::Failure;
use drift_ipc::desktop::UpdateStatus;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread,
    time::Duration,
};
use url::Url;

const MAX_DOCUMENT: usize = 128 * 1024;
const MAX_LIFETIME: u64 = 31 * 86_400;

mod download;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    manifest: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u8,
    channel: String,
    version: String,
    issued_at: u64,
    expires_at: u64,
    notes: String,
    artifacts: Vec<Artifact>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    platform: String,
    architecture: String,
    url: String,
    bytes: u64,
    sha256: String,
}

pub(crate) fn run(mut args: impl Iterator<Item = OsString>) -> Result<(), Failure> {
    let usage = || Failure::usage("Use drift update check, download FILE, or verify FILE.");
    let operation = args.next().ok_or_else(usage)?;
    let package_path = match operation.to_str() {
        Some("check") if args.next().is_none() => None,
        Some("download" | "verify") => Some(
            args.next()
                .filter(|_| args.next().is_none())
                .ok_or_else(usage)?,
        ),
        _ => return Err(usage()),
    };
    let unavailable = |error: io::Error| Failure::unavailable(error.to_string());
    let (manifest, current) = current_manifest().map_err(unavailable)?;
    let target = platform_artifact(&manifest, &current).map_err(unavailable)?;
    if let Some(file) = package_path {
        let artifact = target.ok_or_else(|| {
            Failure::unavailable("No newer update is available for this platform.")
        })?;
        if operation == "download" {
            let runtime = runtime().map_err(unavailable)?;
            runtime
                .block_on(download::package(
                    Path::new(&file),
                    artifact,
                    manifest.expires_at,
                ))
                .map_err(unavailable)?;
            println!("Downloaded and verified Drift {}.", manifest.version);
        } else {
            verify_file(Path::new(&file), artifact).map_err(unavailable)?;
            println!("Verified Drift {}.", manifest.version);
        }
    } else if let Some(artifact) = target {
        println!(
            "{}",
            serde_json::json!({
                "schema": 1,
                "current": current.to_string(),
                "version": manifest.version,
                "notes": manifest.notes,
                "artifact": artifact,
            })
        );
    } else {
        println!(
            "{}",
            serde_json::json!({"schema": 1, "current": current.to_string(), "artifact": null})
        );
    }
    Ok(())
}

pub(crate) struct UpdateChecks {
    status: Arc<Mutex<UpdateStatus>>,
    requests: Option<SyncSender<UpdateRequest>>,
}

enum UpdateRequest {
    Check,
    Download(PathBuf, String),
}

impl UpdateChecks {
    pub(crate) fn start(repaint: impl Fn() + Send + 'static) -> Self {
        let status = Arc::new(Mutex::new(UpdateStatus::Idle));
        let (requests, inbox) = mpsc::sync_channel(1);
        let state = status.clone();
        let configured = option_env!("DRIFT_UPDATE_FEED").is_some()
            && option_env!("DRIFT_UPDATE_PUBLIC_KEY").is_some();
        if !configured {
            *status.lock().unwrap() = UpdateStatus::Disabled;
            return Self {
                status,
                requests: None,
            };
        }
        if thread::Builder::new()
            .name("drift-update-check".into())
            .spawn(move || {
                let jitter = (uuid::Uuid::new_v4().as_u128() % 45) as u64;
                let mut interval = Duration::from_secs(15 + jitter);
                loop {
                    let request = match inbox.recv_timeout(interval) {
                        Ok(request) => request,
                        Err(RecvTimeoutError::Timeout) => UpdateRequest::Check,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    *state.lock().unwrap() = match &request {
                        UpdateRequest::Check => UpdateStatus::Checking,
                        UpdateRequest::Download(_, _) => UpdateStatus::Downloading,
                    };
                    repaint();
                    let result = match request {
                        UpdateRequest::Check => check_available(),
                        UpdateRequest::Download(file, version) => fetch_package(file, &version),
                    };
                    *state.lock().unwrap() = match result {
                        Ok(status) => status,
                        Err(error) => UpdateStatus::Unavailable(error.to_string()),
                    };
                    repaint();
                    interval = Duration::from_secs(86_400);
                }
            })
            .is_err()
        {
            *status.lock().unwrap() =
                UpdateStatus::Unavailable("Could not start the update service.".into());
            return Self {
                status,
                requests: None,
            };
        }
        Self {
            status,
            requests: Some(requests),
        }
    }

    pub(crate) fn status(&self) -> UpdateStatus {
        self.status.lock().unwrap().clone()
    }

    pub(crate) fn check(&self) {
        if let Some(requests) = &self.requests {
            let _ = requests.try_send(UpdateRequest::Check);
        }
    }

    pub(crate) fn download(&self, file: PathBuf) -> Result<(), String> {
        let mut status = self.status.lock().unwrap();
        let UpdateStatus::Available { version, .. } = &*status else {
            return Err("Check for an available update first.".into());
        };
        if !file.is_absolute() || file.file_name().is_none() {
            return Err("Choose an absolute path for the update package.".into());
        }
        self.requests
            .as_ref()
            .ok_or("The update service is unavailable.")?
            .try_send(UpdateRequest::Download(file, version.clone()))
            .map_err(|_| "The update service is processing a request.".to_owned())?;
        *status = UpdateStatus::Downloading;
        Ok(())
    }
}

fn fetch_package(file: PathBuf, expected_version: &str) -> io::Result<UpdateStatus> {
    let (manifest, current) = current_manifest()?;
    if expected_version != manifest.version {
        return Err(invalid(
            "The available update changed. Check again to review the new version.",
        ));
    }
    let artifact = platform_artifact(&manifest, &current)?
        .ok_or_else(|| invalid("No newer update is available for this platform."))?;
    runtime()?.block_on(download::package(&file, artifact, manifest.expires_at))?;
    Ok(UpdateStatus::Downloaded {
        version: manifest.version,
        file,
    })
}

fn check_available() -> io::Result<UpdateStatus> {
    let (manifest, current) = current_manifest()?;
    if platform_artifact(&manifest, &current)?.is_some() {
        Ok(UpdateStatus::Available {
            version: manifest.version,
            notes: manifest.notes,
        })
    } else {
        Ok(UpdateStatus::Current)
    }
}

fn current_manifest() -> io::Result<(Manifest, Version)> {
    let (Some(feed), Some(key)) = (
        option_env!("DRIFT_UPDATE_FEED"),
        option_env!("DRIFT_UPDATE_PUBLIC_KEY"),
    ) else {
        return Err(invalid(
            "This build does not have a configured update feed.",
        ));
    };
    let address = https(feed)?;
    let key = STANDARD
        .decode(key)
        .map_err(|_| invalid("The update public key is invalid."))?;
    if key.len() != 32 {
        return Err(invalid("The update public key is invalid."));
    }
    let bytes = runtime()?.block_on(fetch(address))?;
    let now = drift_core::schedule::unix_seconds();
    let manifest = verify_manifest(&bytes, &key, "stable", now)?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).expect("valid Cargo package version");
    Ok((manifest, current))
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn platform_artifact<'a>(
    manifest: &'a Manifest,
    current: &Version,
) -> io::Result<Option<&'a Artifact>> {
    select_artifact(
        manifest,
        current,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

async fn fetch(address: Url) -> io::Result<Vec<u8>> {
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .user_agent(concat!("Drift/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| invalid("Could not initialize the update connection."))?
        .get(address)
        .send()
        .await
        .map_err(|_| invalid("Could not contact the update feed."))?;
    if !response.status().is_success() {
        return Err(invalid("The update feed is unavailable."));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DOCUMENT as u64)
    {
        return Err(invalid("The update document is too large."));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| invalid("Could not read the update feed."))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_DOCUMENT {
            return Err(invalid("The update document is too large."));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn verify_manifest(bytes: &[u8], key: &[u8], channel: &str, now: u64) -> io::Result<Manifest> {
    let malformed = || invalid("The signed update manifest is invalid.");
    let envelope: Envelope = serde_json::from_slice(bytes).map_err(|_| malformed())?;
    let signed = STANDARD
        .decode(envelope.manifest)
        .map_err(|_| malformed())?;
    let signature = STANDARD
        .decode(envelope.signature)
        .map_err(|_| malformed())?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&signed, &signature)
        .map_err(|_| invalid("The update signature could not be verified."))?;
    let manifest: Manifest = serde_json::from_slice(&signed).map_err(|_| malformed())?;
    if manifest.schema != 1
        || manifest.channel != channel
        || manifest.issued_at > now.saturating_add(300)
        || manifest.expires_at < now
        || !matches!(
            manifest.expires_at.checked_sub(manifest.issued_at),
            Some(1..=MAX_LIFETIME)
        )
        || manifest.artifacts.is_empty()
        || manifest.artifacts.len() > 24
    {
        return Err(malformed());
    }
    https(&manifest.notes).map_err(|_| malformed())?;
    for artifact in &manifest.artifacts {
        https(&artifact.url).map_err(|_| malformed())?;
        if artifact.bytes == 0
            || artifact.sha256.len() != 64
            || !artifact.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(malformed());
        }
    }
    Ok(manifest)
}

fn select_artifact<'a>(
    manifest: &'a Manifest,
    current: &Version,
    platform: &str,
    architecture: &str,
) -> io::Result<Option<&'a Artifact>> {
    let version =
        Version::parse(&manifest.version).map_err(|_| invalid("The update version is invalid."))?;
    if !version.pre.is_empty() || version.cmp_precedence(current).is_le() {
        return Ok(None);
    }
    let mut matching = manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.platform == platform && artifact.architecture == architecture);
    let first = matching.next();
    if matching.next().is_some() {
        return Err(invalid(
            "The update lists multiple packages for this platform.",
        ));
    }
    Ok(first)
}

fn verify_file(path: &Path, artifact: &Artifact) -> io::Result<()> {
    if !path.metadata()?.is_file() {
        return Err(invalid("Choose a regular update package file."));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != artifact.bytes {
        return Err(invalid(
            "The package length differs from the signed manifest.",
        ));
    }
    let mut file = file.take(artifact.bytes.saturating_add(1));
    let mut buffer = vec![0_u8; 128 * 1024];
    let mut context = Context::new(&SHA256);
    let mut length = 0_u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        context.update(&buffer[..read]);
        length += read as u64;
    }
    verify_digest(context, length, artifact)
}

fn verify_digest(context: Context, length: u64, artifact: &Artifact) -> io::Result<()> {
    let mut digest = String::with_capacity(64);
    for byte in context.finish().as_ref() {
        use std::fmt::Write as _;
        write!(digest, "{byte:02x}").expect("writing to a String succeeds");
    }
    if length != artifact.bytes || !digest.eq_ignore_ascii_case(&artifact.sha256) {
        return Err(invalid(
            "The package checksum differs from the signed manifest.",
        ));
    }
    Ok(())
}

fn https(address: &str) -> io::Result<Url> {
    let address = drift_core::validate_url(address).map_err(io::Error::other)?;
    if address.scheme() == "https" && address.fragment().is_none() {
        return Ok(address);
    }
    Err(invalid("Update URLs must use HTTPS."))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests;
