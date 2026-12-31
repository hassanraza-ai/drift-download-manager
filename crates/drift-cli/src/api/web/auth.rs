//! Single-user enrollment. Only a generated 192-bit password is supported.
//! The private verifier holds its digest, the TOTP seed and a durable counter.
use data_encoding::BASE32_NOPAD;
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const AUTH: &str = "web-auth";
const PAIR: &str = "web-pair.json";
const IDLE: Duration = Duration::from_secs(900);
const MAX_AGE: Duration = Duration::from_secs(8 * 3600);
const WINDOW: Duration = Duration::from_secs(60);

fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("Cannot generate web credentials."))?;
    Ok(bytes)
}

pub(super) fn enroll(dir: &Path) -> io::Result<()> {
    let pair = dir.join(PAIR);
    let path = dir.join(AUTH);
    drift_engine::queue::portable::check(&pair)?;
    drift_engine::queue::portable::check(&path)?;
    std::fs::create_dir_all(dir)?;
    if path.try_exists()? || pair.try_exists()? {
        return Err(io::Error::other(
            "Enrollment files already exist. See the web key rotation instructions.",
        ));
    }
    let password = BASE32_NOPAD.encode(&random::<24>()?);
    let seed = random::<32>()?;
    let mut file = drift_ipc::local::private_file(&pair)?;
    let enrollment = serde_json::json!({"password":password,"totp_secret":BASE32_NOPAD.encode(&seed),"algorithm":"SHA256","digits":6,"period":30});
    writeln!(file, "{enrollment}")?;
    file.sync_all()?;
    let mut verifier = drift_ipc::local::private_file(&path)?;
    verifier.write_all(digest::digest(&digest::SHA256, password.as_bytes()).as_ref())?;
    verifier.write_all(&seed)?;
    verifier.write_all(&0u64.to_be_bytes())?;
    verifier.sync_all()?;
    println!(
        "Save the password and enroll the authenticator from {}. Remove that file before starting the web server.",
        pair.display()
    );
    Ok(())
}

pub(super) fn private(path: &Path) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > 65536 {
        return Err(io::Error::other("Expected a small regular private file."));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::other(
                "Web credentials and private keys must be owner-only.",
            ));
        }
    }
    Ok(())
}

// RFC 6238, SHA-256. The counter is shared by all sessions on this profile.
fn code(seed: &hmac::Key, counter: u64) -> String {
    let tag = hmac::sign(seed, &counter.to_be_bytes());
    let bytes = tag.as_ref();
    let offset = (bytes[31] & 15) as usize;
    let number = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) & 0x7fff_ffff;
    format!("{:06}", number % 1_000_000)
}

struct Session {
    cookie: String,
    csrf: String,
    created: Instant,
    used: Instant,
}

pub(super) struct Auth {
    digest: [u8; 32],
    seed: hmac::Key,
    last: u64,
    file: File,
    attempts: std::collections::VecDeque<Instant>,
    session: Option<Session>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Login {
    password: String,
    code: String,
}

impl Auth {
    pub(super) fn load(dir: &Path) -> io::Result<Self> {
        let path = dir.join(AUTH);
        drift_engine::queue::portable::check(&path)?;
        if dir.join(PAIR).try_exists()? {
            return Err(io::Error::other(
                "Finish enrollment and remove web-pair.json first.",
            ));
        }
        private(&path)?;
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        let mut buf = [0; 72];
        if file.metadata()?.len() != 72 {
            return Err(io::Error::other("Invalid web enrollment."));
        }
        file.read_exact(&mut buf)?;
        Ok(Self {
            digest: buf[..32].try_into().unwrap(),
            seed: hmac::Key::new(hmac::HMAC_SHA256, &buf[32..64]),
            last: u64::from_be_bytes(buf[64..].try_into().unwrap()),
            file,
            attempts: Default::default(),
            session: None,
        })
    }

    pub(super) fn login(&mut self, input: Login) -> Result<(String, String), u16> {
        let now = Instant::now();
        self.attempts.retain(|t| now.duration_since(*t) < WINDOW);
        if self.attempts.len() >= 5 {
            return Err(429);
        }
        self.attempts.push_back(now);
        let counter = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| 503u16)?
            .as_secs()
            / 30;
        let hash = digest::digest(&digest::SHA256, input.password.as_bytes());
        let mut valid = None;
        for step in counter.saturating_sub(1)..=counter + 1 {
            if bool::from(
                code(&self.seed, step)
                    .as_bytes()
                    .ct_eq(input.code.as_bytes()),
            ) && step > self.last
            {
                valid = Some(step);
            }
        }
        if !bool::from(self.digest.ct_eq(hash.as_ref())) {
            return Err(401);
        }
        let step = valid.ok_or(401u16)?;
        let cookie = BASE32_NOPAD.encode(&random::<32>().map_err(|_| 503u16)?);
        let csrf = BASE32_NOPAD.encode(&random::<32>().map_err(|_| 503u16)?);
        self.file
            .seek(SeekFrom::Start(64))
            .and_then(|_| self.file.write_all(&step.to_be_bytes()))
            .and_then(|_| self.file.sync_all())
            .map_err(|_| 503u16)?;
        self.last = step;
        self.session = Some(Session {
            cookie: cookie.clone(),
            csrf: csrf.clone(),
            created: now,
            used: now,
        });
        Ok((cookie, csrf))
    }

    pub(super) fn authorize(&mut self, cookie: &str, csrf: &str, logout: bool) -> bool {
        self.authorize_at(cookie, csrf, logout, Instant::now())
    }
    fn authorize_at(&mut self, cookie: &str, csrf: &str, logout: bool, now: Instant) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        if now.duration_since(session.created) >= MAX_AGE
            || now.duration_since(session.used) >= IDLE
        {
            self.session = None;
            return false;
        }
        if !bool::from(
            session.cookie.as_bytes().ct_eq(cookie.as_bytes())
                & session.csrf.as_bytes().ct_eq(csrf.as_bytes()),
        ) {
            return false;
        }
        session.used = now;
        if logout {
            self.session = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_requires_both_secrets_and_expires() {
        let dir = std::env::temp_dir().join(format!("drift-web-{}", uuid::Uuid::new_v4()));
        enroll(&dir).unwrap();
        assert!(Auth::load(&dir).is_err());
        std::fs::remove_file(dir.join(PAIR)).unwrap();
        let mut auth = Auth::load(&dir).unwrap();
        let now = Instant::now();
        let session = || Session {
            cookie: "cookie".into(),
            csrf: "token".into(),
            created: now,
            used: now,
        };
        auth.session = Some(session());
        assert!(!auth.authorize("cookie", "other", true));
        assert!(!auth.authorize("other", "token", true));
        assert!(auth.authorize("cookie", "token", false));
        assert!(!auth.authorize_at("cookie", "token", false, Instant::now() + IDLE));
        assert!(auth.session.is_none());
        auth.session = Some(Session {
            used: now + MAX_AGE,
            ..session()
        });
        assert!(!auth.authorize_at("cookie", "token", false, now + MAX_AGE));
        auth.session = Some(session());
        assert!(auth.authorize("cookie", "token", true));
        assert!(!auth.authorize("cookie", "token", false));
        drop(auth);
        std::fs::remove_file(dir.join(AUTH)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn rfc6238_sha256_six_digits() {
        let key = hmac::Key::new(hmac::HMAC_SHA256, b"12345678901234567890123456789012");
        assert_eq!(code(&key, 59 / 30), "119246");
        assert_eq!(code(&key, 1111111109 / 30), "084774");
        assert_eq!(code(&key, 20000000000 / 30), "737706");
    }
}
