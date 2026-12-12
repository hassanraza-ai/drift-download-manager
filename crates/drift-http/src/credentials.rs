use drift_core::{Error, Result, validate_url};
use url::Url;
use zeroize::Zeroizing;

const SERVICE: &str = "io.github.hassanraza_ai.drift.site-login";
const MAX_SECRET_BYTES: usize = 2048;

pub fn save(address: &str, username: &str, password: &str) -> Result<()> {
    let address = secure_address(address)?;
    if username.is_empty()
        || username.contains(':')
        || username.chars().any(char::is_control)
        || password.chars().any(char::is_control)
        || username.len().saturating_add(password.len()) >= MAX_SECRET_BYTES
    {
        return Err(Error::Message(
            "Enter a valid username and password.".into(),
        ));
    }
    let login = Zeroizing::new(format!("{username}:{password}"));
    entry(&address)?
        .set_secret(login.as_bytes())
        .map_err(store_error)
}

pub fn remove(address: &str) -> Result<()> {
    match entry(&secure_address(address)?)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(store_error(error)),
    }
}

pub fn sftp_password(url: &Url) -> Result<Option<Zeroizing<String>>> {
    let address = drift_core::sftp::location(url)?;
    let Some(bytes) = secret(url)? else {
        return Ok(None);
    };
    let login = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Message("The saved SFTP login could not be read.".into()))?;
    Ok(login
        .split_once(':')
        .filter(|(username, _)| *username == address.username)
        .map(|(_, password)| Zeroizing::new(password.to_owned())))
}

pub(crate) fn secret(url: &Url) -> Result<Option<Zeroizing<Vec<u8>>>> {
    match entry(url)?.get_secret() {
        Ok(secret) => Ok(Some(Zeroizing::new(secret))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(store_error(error)),
    }
}

fn secure_address(address: &str) -> Result<Url> {
    if let Ok(url) = Url::parse(address.trim())
        && url.scheme() == "sftp"
        && url.has_host()
        && url.port() != Some(0)
        && url.username().is_empty()
        && url.password().is_none()
    {
        return Ok(url);
    }
    let address = validate_url(address)?;
    if address.scheme() != "https" {
        return Err(Error::Message(
            "Saved site logins require an HTTPS or SFTP address.".into(),
        ));
    }
    Ok(address)
}

fn entry(address: &Url) -> Result<keyring::Entry> {
    let scope = if address.scheme() == "sftp" {
        let host = address
            .host_str()
            .ok_or_else(|| Error::Message("The SFTP host is missing.".into()))?;
        format!(
            "sftp://{}:{}",
            host.to_ascii_lowercase(),
            address.port().unwrap_or(drift_core::sftp::DEFAULT_PORT)
        )
    } else {
        address.origin().ascii_serialization()
    };
    keyring::Entry::new(SERVICE, &scope).map_err(store_error)
}

pub(crate) fn store_error(_: keyring::Error) -> Error {
    Error::Message("Could not access the operating system's credential store.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_logins_require_a_secure_protocol() {
        assert!(secure_address("http://example.test/private").is_err());
        assert!(secure_address("https://example.test/private").is_ok());
        assert!(secure_address("sftp://example.test").is_ok());
    }
}
