use crate::{Error, Result};
use std::borrow::Cow;
use url::Url;

pub const DEFAULT_PORT: u16 = 22;

pub struct Location<'a> {
    pub host: &'a str,
    pub port: u16,
    pub username: Cow<'a, str>,
    pub path: Cow<'a, str>,
}

pub fn location(url: &Url) -> Result<Location<'_>> {
    if url.scheme() == "sftp"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.password().is_none()
        && url.port() != Some(0)
        && let Some(host) = url.host_str()
        && let Ok(username) = percent_encoding::percent_decode_str(url.username()).decode_utf8()
        && let Ok(path) = percent_encoding::percent_decode_str(url.path()).decode_utf8()
        && !username.is_empty()
        && username.len() <= 256
        && !username.chars().any(char::is_control)
        && path.starts_with('/')
        && !path.ends_with('/')
        && !path.chars().any(char::is_control)
    {
        return Ok(Location {
            host: host.trim_matches(['[', ']']),
            port: url.port().unwrap_or(DEFAULT_PORT),
            username,
            path,
        });
    }
    Err(Error::Message(
        "Enter an SFTP file URL such as sftp://user@example.com/path/file.zip.".into(),
    ))
}
