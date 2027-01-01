//! Authenticated update checks for Linux portable builds and Windows MSI installs.
//! The trust anchor and optional feed come exclusively from the compiler.
use anyhow::{Context, Result, bail, ensure};
use drift_core::portable;
use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use url::Url;

const MAX_MANIFEST: u64 = 32768;
const MAX_BINARY: u64 = 512 << 20;
const CHANNEL: &str = "stable";
const KEY: Option<&str> = option_env!("DRIFT_UPDATE_KEY");
const FEED: Option<&str> = option_env!("DRIFT_UPDATE_FEED");
const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(windows)]
pub const HELP: &str = "drift update check | stage DIRECTORY [SIGNED_MANIFEST MSI]. Install with Update-Drift.ps1 after closing Drift.";
#[cfg(not(windows))]
pub const HELP: &str = "drift update check | apply [SIGNED_MANIFEST EXECUTABLE] | rollback";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    format: String,
    channel: String,
    target: String,
    version: String,
    previous_version: String,
    previous_sha256: String,
    size: u64,
    sha256: String,
    expires: u64,
    url: String,
    notes: String,
    min_os: String,
}

fn url(text: &str) -> Result<Url> {
    let url = Url::parse(text)?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "Expected HTTPS without user information or fragments."
    );
    Ok(url)
}

fn target() -> String {
    if cfg!(windows) {
        format!("windows-{}-msi", std::env::consts::ARCH)
    } else {
        format!("linux-{}-portable", std::env::consts::ARCH)
    }
}

fn key() -> Result<VerifyingKey> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(KEY.context("This build has no publisher key.")?, &mut bytes)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| anyhow::anyhow!("Invalid publisher key."))
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn manifest(bytes: &[u8], key: &VerifyingKey) -> Result<Release> {
    ensure!(
        bytes.len() as u64 <= MAX_MANIFEST && bytes.get(128) == Some(&b'\n'),
        "Invalid manifest envelope."
    );
    let signature = Signature::from_slice(&hex::decode(&bytes[..128])?)
        .map_err(|_| anyhow::anyhow!("Invalid signature encoding."))?;
    let payload = &bytes[129..];
    key.verify_strict(payload, &signature)
        .map_err(|_| anyhow::anyhow!("Invalid update signature."))?;
    let m: Release = serde_json::from_slice(payload)?;
    ensure!(
        m.format == "drift-release-v1" && m.channel == CHANNEL && m.target == target(),
        "Incompatible release."
    );
    ensure!(
        (1..=MAX_BINARY).contains(&m.size),
        "Invalid executable size."
    );
    for hash in [&m.previous_sha256, &m.sha256] {
        ensure!(
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "Invalid SHA-256."
        );
    }
    let old = Version::parse(&m.previous_version)?;
    let new = Version::parse(&m.version)?;
    ensure!(
        new.pre.is_empty()
            && new.build.is_empty()
            && new.cmp_precedence(&old).is_gt()
            && m.previous_sha256 != m.sha256,
        "Refusing downgrade or non-stable version."
    );
    url(&m.url)?;
    url(&m.notes)?;
    ensure!(
        !m.min_os.is_empty() && !m.min_os.contains(char::is_control),
        "Missing minimum OS."
    );
    Ok(m)
}

impl Release {
    fn eligible(&self, version: &str, time: u64) -> Result<bool> {
        ensure!(
            self.expires > time && self.expires - time <= 31 * 86400,
            "Expired or invalid release window."
        );
        if self.version == version {
            return Ok(false);
        }
        ensure!(
            self.previous_version == version,
            "This release does not upgrade the installed version."
        );
        Ok(true)
    }
}

fn fetch(location: &str, limit: u64) -> Result<impl Read> {
    let response = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(if limit == MAX_MANIFEST {
            30
        } else {
            900
        }))
        .build()?
        .get(url(location)?)
        .send()
        .map_err(|e| e.without_url())?;
    ensure!(
        response.status() == reqwest::StatusCode::OK
            && response.content_length().is_none_or(|n| n <= limit),
        "Update server returned an unexpected status or size."
    );
    Ok(response.take(limit + 1))
}

fn envelope(source: impl Read) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source.take(MAX_MANIFEST + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn remote() -> Result<Vec<u8>> {
    envelope(fetch(
        FEED.context("This build has no online update feed.")?,
        MAX_MANIFEST,
    )?)
}

fn installation() -> Result<PathBuf> {
    if cfg!(windows) {
        let exe = std::env::current_exe()?;
        let root =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Missing LocalAppData.")?);
        let installed = root.join("DriftApp/drift.exe");
        ensure!(
            portable::root().is_none()
                && installed.is_absolute()
                && installed.canonicalize()? == exe.canonicalize()?
                && exe.with_file_name("Update-Drift.ps1").is_file(),
            "Use the installer for this Windows build."
        );
        return Ok(exe);
    }
    ensure!(
        cfg!(target_os = "linux"),
        "Use your platform installer to update Drift."
    );
    let exe = std::env::current_exe()?;
    ensure!(
        portable::root() == Some(exe.with_file_name("data").as_path())
            && exe.with_file_name("drift.portable").is_file()
            && exe.file_name().is_some_and(|x| x == "drift"),
        "Use your package manager. This updater requires a Linux portable installation."
    );
    Ok(exe)
}

pub fn online() -> bool {
    KEY.is_some() && FEED.is_some() && installation().is_ok()
}

pub fn check() -> Result<String> {
    installation()?;
    let key = key()?;
    let m = manifest(&remote()?, &key)?;
    if !m.eligible(VERSION, now()?)? {
        return Ok(format!("Drift {VERSION} is current."));
    }
    let action = if cfg!(windows) {
        "Close Drift and run Update-Drift.ps1 from its installation folder."
    } else {
        "Close Drift and run drift update apply."
    };
    Ok(format!(
        "Drift {} available. Requires {}. {}\n{action}",
        m.version, m.min_os, m.notes
    ))
}

fn digest(file: &mut File) -> Result<String> {
    file.rewind()?;
    let mut hasher = Sha256::new();
    io::copy(&mut file.take(MAX_BINARY + 1), &mut hasher)?;
    ensure!(
        file.metadata()?.len() <= MAX_BINARY,
        "Executable too large."
    );
    Ok(hex::encode(hasher.finalize()))
}

fn verified_copy(
    dir: &Path,
    source: impl Read,
    expected: &str,
    size: Option<u64>,
) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(dir)?;
    let count = io::copy(&mut source.take(size.unwrap_or(MAX_BINARY) + 1), &mut file)?;
    ensure!(size.is_none_or(|n| n == count), "Wrong artifact size.");
    ensure!(
        digest(file.as_file_mut())? == expected,
        "Executable SHA-256 mismatch."
    );
    file.as_file().sync_all()?;
    Ok(file)
}

fn replace(exe: &Path, staged: NamedTempFile) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    staged.as_file().sync_all()?;
    staged.persist(exe)?;
    File::open(exe.parent().context("Missing installation folder.")?)?.sync_all()?;
    Ok(())
}

struct Install<'a> {
    exe: &'a Path,
    updates: &'a Path,
    version: &'a str,
    key: VerifyingKey,
}
impl Install<'_> {
    fn apply(&self, bytes: &[u8], local: Option<&Path>) -> Result<String> {
        let m = manifest(bytes, &self.key)?;
        ensure!(m.eligible(self.version, now()?)?, "Already up to date.");
        let backup = self.updates.join(&m.sha256);
        portable::check(&backup)?;
        fs::create_dir_all(&backup)?;
        let previous = verified_copy(&backup, File::open(self.exe)?, &m.previous_sha256, None)?;
        let input: Box<dyn Read> = match local {
            Some(path) => Box::new(File::open(path)?),
            None => Box::new(fetch(&m.url, m.size)?),
        };
        let dir = self.exe.parent().context("Missing installation folder.")?;
        let staged = verified_copy(dir, input, &m.sha256, Some(m.size))?;
        m.eligible(self.version, now()?)?;
        let mut marker = NamedTempFile::new_in(&backup)?;
        marker.write_all(bytes)?;
        marker.as_file().sync_all()?;
        previous.persist(backup.join("previous"))?;
        marker.persist(backup.join("last-good"))?;
        File::open(&backup)?.sync_all()?;
        File::open(self.updates)?.sync_all()?;
        replace(self.exe, staged)?;
        Ok(format!(
            "Installed Drift {}. Restart Drift to use it.",
            m.version
        ))
    }

    fn rollback(&self) -> Result<String> {
        // Expiry gates network updates. Offline rollback instead requires an
        // exact, signed pair of hashes and the corresponding installed version.
        let current = digest(&mut File::open(self.exe)?)?;
        let backup = self.updates.join(&current);
        portable::check(&backup)?;
        let bytes = envelope(File::open(backup.join("last-good"))?)?;
        let m = manifest(&bytes, &self.key)?;
        ensure!(
            m.version == self.version && current == m.sha256,
            "Installed version does not match the rollback record."
        );
        let previous = verified_copy(
            self.exe.parent().context("Missing installation folder.")?,
            File::open(backup.join("previous"))?,
            &m.previous_sha256,
            None,
        )?;
        replace(self.exe, previous)?;
        Ok(format!("Restored Drift {}.", m.previous_version))
    }
}

// The caller keeps the queue closed, checks the Authenticode publisher and
// invokes Windows Installer only after this process has exited. This code
// never executes an artifact or replaces a running executable.
fn stage_msi(install: &Install<'_>, bytes: &[u8], local: Option<&Path>) -> Result<String> {
    let m = manifest(bytes, &install.key)?;
    ensure!(m.eligible(install.version, now()?)?, "Already up to date.");
    ensure!(
        digest(&mut File::open(install.exe)?)? == m.previous_sha256,
        "Installed application does not match the signed upgrade."
    );
    let input: Box<dyn Read> = match local {
        Some(path) => Box::new(File::open(path)?),
        None => Box::new(fetch(&m.url, m.size)?),
    };
    let file = verified_copy(install.updates, input, &m.sha256, Some(m.size))?;
    m.eligible(install.version, now()?)?;
    file.persist_noclobber(install.updates.join("Drift.msi"))?;
    Ok(serde_json::json!({"version":m.version,"sha256":m.sha256,"expires":m.expires}).to_string())
}

pub fn run(args: &[String]) -> Result<String> {
    if matches!(args, [action] if action == "check") {
        return check();
    }
    let exe = installation()?;
    let key = key()?;
    if cfg!(windows) {
        let (folder, bytes, local) = match args {
            [action, dir] if action == "stage" => (dir, remote()?, None),
            [action, dir, path, msi] if action == "stage" => {
                (dir, envelope(File::open(path)?)?, Some(Path::new(msi)))
            }
            _ => bail!("{HELP}"),
        };
        let install = Install {
            exe: &exe,
            updates: Path::new(folder),
            version: VERSION,
            key,
        };
        return stage_msi(&install, &bytes, local);
    }
    let data = exe.with_file_name("data");
    let updates = data.join("updates");
    portable::check(&updates)?;
    fs::create_dir_all(&updates)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.join("queue.lock"))?;
    lock.try_lock().context("Close Drift before updating.")?;
    let install = Install {
        exe: &exe,
        updates: &updates,
        version: VERSION,
        key,
    };
    match args {
        [action] if action == "rollback" => install.rollback(),
        [action] if action == "apply" => install.apply(&remote()?, None),
        [action, path, artifact] if action == "apply" => {
            install.apply(&envelope(File::open(path)?)?, Some(Path::new(artifact)))
        }
        _ => bail!("{HELP}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{Value, json};
    fn fixture() -> Value {
        json!({
            "format":"drift-release-v1", "channel":"stable", "target":target(),
            "version":"1.2.0", "previous_version":"1.1.9",
            "sha256":"a".repeat(64), "previous_sha256":"b".repeat(64),
            "size": 123, "expires": 200, "url":"https://example.org/drift",
            "notes":"https://example.org/releases", "min_os":"Linux"
        })
    }

    fn signed(payload: &Value) -> (Vec<u8>, VerifyingKey) {
        let key = SigningKey::from_bytes(&[42; 32]);
        let body = serde_json::to_vec(payload).unwrap();
        let mut bytes = hex::encode(key.sign(&body).to_bytes()).into_bytes();
        bytes.push(b'\n');
        bytes.extend(body);
        (bytes, key.verifying_key())
    }

    #[test]
    fn verify_the_exact_bytes_before_using_fields() {
        let (mut bytes, key) = signed(&fixture());
        let release = manifest(&bytes, &key).unwrap();
        assert_eq!(release.size, 123);
        assert!(release.eligible("1.1.9", 199).unwrap());
        assert!(!release.eligible("1.2.0", 199).unwrap());
        assert!(release.eligible("1.1.9", 200).is_err());
        assert!(release.eligible("1.2.1", 199).is_err());
        assert!(release.eligible("1.1.8", 199).is_err());
        let other = SigningKey::from_bytes(&[1; 32]).verifying_key();
        assert!(manifest(&bytes, &other).is_err());
        for length in [0, 1, 128, 129, bytes.len() - 1] {
            assert!(manifest(&bytes[..length], &key).is_err());
        }
        bytes.push(b' ');
        assert!(manifest(&bytes, &key).is_err());
        assert!(manifest(&vec![0; MAX_MANIFEST as usize + 1], &key).is_err());
    }

    #[test]
    fn signed_incompatible_releases_are_refused() {
        for (field, value) in [
            ("channel", json!("nightly")),
            ("format", json!("other")),
            ("version", json!("1.1.9+repack")),
            ("version", json!("1.1.8")),
            ("version", json!("1.2.0-beta.1")),
            ("target", json!("other")),
            ("sha256", json!("b".repeat(64))),
            ("previous_sha256", json!("../")),
            ("size", json!(MAX_BINARY + 1)),
            ("size", json!(0)),
            ("url", json!("http://example.org/drift")),
            ("notes", json!("https://user:password@example.org/")),
            ("unknown", json!(true)),
        ] {
            let mut payload = fixture();
            payload[field] = value;
            let (bytes, key) = signed(&payload);
            assert!(manifest(&bytes, &key).is_err(), "{field}");
        }
    }
    #[test]
    fn no_bad_artifact_is_published() {
        let tmp = tempfile::tempdir().unwrap();
        let hash = hex::encode(Sha256::digest(b"good"));
        for bytes in [b"bad!".as_slice(), b"good!", b"go"] {
            assert!(verified_copy(tmp.path(), bytes, &hash, Some(4)).is_err());
            assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
        }
        let file = verified_copy(tmp.path(), &b"good"[..], &hash, Some(4)).unwrap();
        assert_eq!(fs::read(file.path()).unwrap(), b"good");
    }

    #[test]
    fn installer_staging_binds_both_files_and_never_replaces_an_existing_path() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("drift.exe");
        let input = tmp.path().join("input.msi");
        let output = tmp.path().join("Drift.msi");
        let mut payload = fixture();
        payload["expires"] = json!(now().unwrap() + 3600);
        payload["previous_sha256"] = json!(hex::encode(Sha256::digest(b"old")));
        payload["sha256"] = json!(hex::encode(Sha256::digest(b"new")));
        payload["size"] = json!(3);
        let (bytes, key) = signed(&payload);
        let install = Install {
            exe: &exe,
            updates: tmp.path(),
            version: "1.1.9",
            key,
        };
        let stage = || stage_msi(&install, &bytes, Some(&input));
        fs::write(&exe, b"changed").unwrap();
        fs::write(&input, b"new").unwrap();
        assert!(stage().is_err());
        fs::write(&exe, b"old").unwrap();
        fs::write(&input, b"bad").unwrap();
        assert!(stage().is_err());
        assert!(!output.exists());
        fs::write(&input, b"new").unwrap();
        let receipt: Value = serde_json::from_str(&stage().unwrap()).unwrap();
        for field in ["version", "sha256", "expires"] {
            assert_eq!(receipt[field], payload[field]);
        }
        assert_eq!(fs::read(&output).unwrap(), b"new");
        fs::write(&output, b"already here").unwrap();
        assert!(stage().is_err());
        assert_eq!(fs::read(&output).unwrap(), b"already here");
    }
}
