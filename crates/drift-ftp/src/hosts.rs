//! First-use verification for an explicitly selected SFTP endpoint. No user
//! authentication, agent access, or SFTP channel is involved in discovery.
use super::*;
use russh::{
    client,
    keys::{HashAlg, PublicKey, PublicKeyOrCertificate},
};
use std::{
    io::{Read, Write},
    sync::Arc,
};
use tokio::sync::oneshot;

const LIMIT: u64 = 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Endpoint {
    host: String,
    port: u16,
}

impl Endpoint {
    pub fn parse(file: &str) -> Result<Self> {
        Self::from_url(&drift_core::transfer_url(file)?)
    }

    pub fn batch<'a>(files: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        let mut iter = files.into_iter().filter(|file| !file.trim().is_empty());
        let first = Self::parse(
            iter.next()
                .ok_or_else(|| message("Enter an SFTP file URL."))?,
        )?;
        for file in iter {
            if Self::parse(file)? != first {
                return Err(message("Check one SFTP host and port at a time."));
            }
        }
        Ok(first)
    }

    pub(super) fn from_url(url: &Url) -> Result<Self> {
        let host = url
            .host_str()
            .unwrap_or_default()
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        if url.scheme() != "sftp"
            || host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".:_-".contains(&b))
        {
            return Err(message(
                "Choose an SFTP file with a plain hostname or IP address.",
            ));
        }
        Ok(Self {
            host,
            port: url.port().unwrap_or(22),
        })
    }

    pub fn label(&self) -> String {
        if self.port == 22 {
            self.host.clone()
        } else {
            format!("[{}]:{}", self.host, self.port)
        }
    }

    pub fn saved(&self) -> Result<Option<String>> {
        self.lookup(&drift_core::data_dir()).map(|(_, pin)| pin)
    }

    fn lookup(&self, dir: &Path) -> Result<(String, Option<String>)> {
        let mut text = String::new();
        match drift_store::read_private(&dir.join("known_hosts")) {
            Ok(file) => {
                file.take(LIMIT + 1).read_to_string(&mut text)?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok((text, None)),
            Err(err) => return Err(err.into()),
        }
        if text.len() as u64 > LIMIT {
            return Err(message("Drift known_hosts is too large."));
        }
        let mut saved = None;
        let invalid = || message("Invalid or duplicate entry in Drift known_hosts.");
        for entry in text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            let (name, key) = entry.split_once(' ').ok_or_else(invalid)?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".:_-[]".contains(&b))
            {
                return Err(invalid());
            }
            let key = PublicKey::from_openssh(key).map_err(|_| invalid())?;
            if name.eq_ignore_ascii_case(&self.label())
                && saved.replace(fingerprint(&key)).is_some()
            {
                return Err(invalid());
            }
        }
        Ok((text, saved))
    }

    pub fn check(&self) -> Result<Review> {
        let key = RUNTIME.block_on(async {
            timeout(Duration::from_secs(12), async {
                let (tx, rx) = oneshot::channel();
                let session = client::connect(
                    Arc::new(client::Config::default()),
                    (self.host.as_str(), self.port),
                    Inspect(Some(tx)),
                )
                .await
                .map_err(|_| message("Could not verify the SSH handshake."))?;
                let key = rx
                    .await
                    .map_err(|_| message("Server did not provide a host key."))?;
                let _ = session
                    .disconnect(russh::Disconnect::ByApplication, "", "")
                    .await;
                Ok::<_, Error>(key)
            })
            .await
            .map_err(|_| message("SSH host check timed out."))?
        })?;
        Review::new(self.clone(), key, &drift_core::data_dir())
    }
}

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub struct Review {
    endpoint: Endpoint,
    key: PublicKey,
    known: bool,
}
impl Review {
    fn new(endpoint: Endpoint, key: PublicKey, dir: &Path) -> Result<Self> {
        let (_, saved) = endpoint.lookup(dir)?;
        if saved.as_ref().is_some_and(|pin| *pin != fingerprint(&key)) {
            return Err(message(
                "SSH host key changed. Stop and verify the change with the server administrator.",
            ));
        }
        Ok(Self {
            endpoint,
            key,
            known: saved.is_some(),
        })
    }
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.key)
    }
    pub fn known(&self) -> bool {
        self.known
    }
    pub fn remember(&self) -> Result<()> {
        self.save(&drift_core::data_dir())
    }
    fn save(&self, dir: &Path) -> Result<()> {
        prepare_stage(dir)?;
        let lock = drift_store::open_payload(&dir.join("known_hosts.lock"))?;
        lock.try_lock()
            .map_err(|_| message("Another host check is saving. Try again."))?;
        let (mut text, saved) = self.endpoint.lookup(dir)?;
        if let Some(saved) = saved {
            if saved != self.fingerprint() {
                return Err(message("Conflicting SSH host key. Check the server again."));
            }
            return Ok(());
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n')
        }
        let public = self
            .key
            .to_openssh()
            .map_err(|_| message("Unsupported SSH host key."))?;
        text.push_str(&format!("{} {public}\n", self.endpoint.label()));
        if text.len() as u64 > LIMIT {
            return Err(message("Drift known_hosts is full."));
        }
        drift_store::atomic_write(&dir.join("known_hosts"), |file| {
            file.write_all(text.as_bytes())
        })?;
        Ok(())
    }
}

// This handler can only exchange keys. The authenticated connection always
// uses the separate Pinned handler and compares a persisted SHA-256 digest.
struct Inspect(Option<oneshot::Sender<PublicKey>>);
impl client::Handler for Inspect {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        Ok(match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                self.0.take().is_some_and(|tx| tx.send(key.clone()).is_ok())
            }
            _ => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn public(seed: u8) -> PublicKey {
        PublicKey::new(
            russh::keys::ssh_key::public::KeyData::Ed25519(
                russh::keys::ssh_key::public::Ed25519PublicKey([seed; 32]),
            ),
            "",
        )
    }

    #[test]
    fn only_one_plain_host_and_port_can_be_reviewed() {
        let host = Endpoint::batch(["sftp://Host/a", "sftp://host:22/b"]).unwrap();
        assert_eq!(host.label(), "host");
        assert_eq!(
            Endpoint::parse("sftp://[::1]:2222/f").unwrap().label(),
            "[::1]:2222"
        );
        for other in [
            "sftp://host:23/b",
            "sftp://a,b/f",
            "sftp://*.host/b",
            "sftp://user@host/f",
            "https://host/b",
            "sftp://host/b?x",
        ] {
            assert!(Endpoint::batch(["sftp://host/a", other]).is_err());
        }
    }

    #[test]
    fn never_overwrite_changed_or_ambiguous_keys() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let host = Endpoint::parse("sftp://files.test/a").unwrap();
        let other = Endpoint::parse("sftp://files.test:2222/a").unwrap();
        let first = Review::new(host.clone(), public(1), dir).unwrap();
        let stale = Review::new(host.clone(), public(2), dir).unwrap();
        assert!(!first.known());
        first.save(dir).unwrap();
        assert!(stale.save(dir).is_err());
        assert!(Review::new(host.clone(), public(2), dir).is_err());
        assert!(Review::new(host.clone(), public(1), dir).unwrap().known());
        assert!(other.lookup(dir).unwrap().1.is_none());
        Review::new(other, public(2), dir)
            .unwrap()
            .save(dir)
            .unwrap();
        let path = dir.join("known_hosts");
        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(body.lines().count(), 2);
        std::fs::write(&path, body.repeat(2)).unwrap();
        assert!(host.lookup(dir).is_err());
        std::fs::write(&path, "malformed").unwrap();
        assert!(first.save(dir).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "malformed");
    }
}
