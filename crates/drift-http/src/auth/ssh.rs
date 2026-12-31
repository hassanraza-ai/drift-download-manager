//! Passwords for pinned SFTP servers. A separate service prevents an HTTP
//! login name from accidentally selecting a credential for another protocol.
use super::*;
use drift_core::Network;

const SSH_SERVICE: &str = "io.github.hassanraza_ai.drift.sftp.v1";

#[derive(PartialEq, Serialize, Deserialize)]
pub struct Scope {
    host: String,
    port: u16,
    user: String,
    fingerprint: String,
}

impl Scope {
    pub fn new(url: &Url, network: &Network) -> Result<Self, Error> {
        let user = network.ssh_user.as_deref().unwrap_or_default();
        let pin = network.ssh_host_key.as_deref().unwrap_or_default();
        let key = pin.strip_prefix("SHA256:").unwrap_or(pin);
        let key = key.strip_suffix('=').unwrap_or(key);
        if url.scheme() != "sftp"
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port() == Some(0)
            || user.is_empty()
            || user.len() > 128
            || !user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || key.len() != 43
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
        {
            return Err(error(
                "SFTP requires --ssh-user and a verified SHA256 host fingerprint via --ssh-host-key.",
            ));
        }
        Ok(Self {
            host: url.host_str().unwrap().to_ascii_lowercase(),
            port: url.port().unwrap_or(22),
            user: user.to_owned(),
            fingerprint: format!("SHA256:{key}"),
        })
    }
    fn store(self, entry: &Entry, reader: impl Read) -> Result<(), Error> {
        let mut password = Zeroizing::new(String::new());
        reader
            .take(4097)
            .read_to_string(&mut password)
            .map_err(|_| invalid())?;
        if password.len() > 4096 {
            return Err(invalid());
        }
        if password.ends_with('\n') {
            password.pop();
            if password.ends_with('\r') {
                password.pop();
            }
        }
        if password.is_empty() || password.chars().any(char::is_control) {
            return Err(invalid());
        }
        let data =
            Zeroizing::new(serde_json::to_vec(&(self, password.as_str())).map_err(|_| invalid())?);
        entry.set_secret(&data).map_err(|_|error("Could not save the SFTP login. Unlock the system keyring and check the secret size."))
    }
    fn read(&self, entry: &Entry) -> Result<Zeroizing<String>, Error> {
        let bytes = Zeroizing::new(entry.get_secret().map_err(|_| missing())?);
        let (scope, secret): (Scope, String) =
            serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let password = Zeroizing::new(secret);
        if *self != scope {
            return Err(error(
                "This SFTP login requires its original server, port, username and host key.",
            ));
        }
        Ok(password)
    }
    pub fn load(&self, name: &str) -> Result<Zeroizing<String>, Error> {
        self.read(&service_entry(SSH_SERVICE, name)?)
    }
}

pub fn save(
    name: &str,
    origin: &str,
    user: &str,
    pin: &str,
    reader: impl Read,
) -> Result<(), Error> {
    if !origin.ends_with('/') || origin.len() > 8190 {
        return Err(error("Enter an SFTP server URL ending in /."));
    }
    let address = drift_core::transfer_url(&format!("{origin}x"))?;
    if address.path() != "/x" {
        return Err(error("Use the server root for an SFTP login."));
    }
    let network = Network {
        ssh_user: Some(user.into()),
        ssh_host_key: Some(pin.into()),
        ..Default::default()
    };
    Scope::new(&address, &network)?.store(&service_entry(SSH_SERVICE, name)?, reader)
}
pub fn forget(name: &str) -> Result<(), Error> {
    service_entry(SSH_SERVICE, name)?
        .delete_credential()
        .map_err(|_| error("Could not remove the SFTP login."))
}

#[test]
fn sftp_password_requires_the_original_account_endpoint_and_pin() {
    let entry = Entry::new_with_credential(Box::new(keyring::mock::MockCredential::default()));
    let scope = |address: &str, user: &str, pin: &str| {
        Scope::new(
            &Url::parse(address).unwrap(),
            &Network {
                ssh_user: Some(user.into()),
                ssh_host_key: Some(pin.into()),
                ..Default::default()
            },
        )
        .unwrap()
    };
    let origin = "sftp://host.test/";
    let key = "A".repeat(43);
    scope(origin, "tester", &key)
        .store(&entry, &b"fixture pass\r\n"[..])
        .unwrap();
    for wrong in [
        scope("sftp://another.test/", "tester", &key),
        scope("sftp://host.test:2022/", "tester", &key),
        scope(origin, "other", &key),
        scope(origin, "tester", &"B".repeat(43)),
    ] {
        assert!(wrong.read(&entry).is_err());
    }
    let matched = scope(
        "sftp://host.test:22/file",
        "tester",
        &format!("SHA256:{key}"),
    );
    assert!(matched.read(&entry).unwrap().as_str() == "fixture pass");
}
