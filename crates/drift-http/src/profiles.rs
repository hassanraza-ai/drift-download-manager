use drift_core::{Error, Result, validate_url};
use http::{HeaderMap, HeaderName, HeaderValue, header};
use url::Url;
use zeroize::Zeroizing;

const SERVICE: &str = "io.github.hassanraza_ai.drift.site-headers";
const MAX_SECRET_BYTES: usize = 2048;
const MAX_HEADERS: usize = 16;

pub fn origin(address: &str) -> Result<String> {
    let url = validate_url(address.trim())?;
    if url.scheme() != "https" {
        return Err(Error::Message(
            "Saved request headers require an HTTPS address.".into(),
        ));
    }
    Ok(url.origin().ascii_serialization())
}

pub fn save(scope: &str, lines: &str) -> Result<()> {
    parse(lines)?;
    entry(scope)?
        .set_secret(lines.as_bytes())
        .map_err(crate::credentials::store_error)
}

pub fn remove(scope: &str) -> Result<()> {
    match entry(scope)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(crate::credentials::store_error(error)),
    }
}

pub(crate) fn load(scope: &str) -> Result<HeaderMap> {
    match entry(scope)?.get_secret() {
        Ok(secret) => {
            let secret = Zeroizing::new(secret);
            let lines = std::str::from_utf8(&secret).map_err(|_| {
                Error::Message("The saved request headers could not be read.".into())
            })?;
            parse(lines)
        }
        Err(keyring::Error::NoEntry) => Err(Error::Message(
            "The saved request headers are unavailable in this computer's credential store.".into(),
        )),
        Err(error) => Err(crate::credentials::store_error(error)),
    }
}

fn entry(scope: &str) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, scope).map_err(crate::credentials::store_error)
}

fn parse(lines: &str) -> Result<HeaderMap> {
    if lines.len() > MAX_SECRET_BYTES {
        return Err(Error::Message(
            "Saved request headers are limited to 2 KiB.".into(),
        ));
    }
    let bad_line = || Error::Message("Enter one valid HTTP header per line.".into());
    let mut headers = HeaderMap::new();
    for line in lines.lines().filter(|line| !line.trim().is_empty()) {
        if headers.len() == MAX_HEADERS {
            return Err(Error::Message(
                "Save at most sixteen request headers per site.".into(),
            ));
        }
        let (name, value) = line.split_once(':').ok_or_else(bad_line)?;
        let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| bad_line())?;
        let value = value.trim();
        if managed_by_engine(&name) {
            return Err(Error::Message(format!(
                "Drift sets the {name} header automatically."
            )));
        }
        if name == header::AUTHORIZATION
            && !value.strip_prefix("Bearer ").is_some_and(|token| {
                !token.is_empty()
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/=".contains(&byte))
            })
        {
            return Err(Error::Message(
                "Use a bearer token for the Authorization header.".into(),
            ));
        }
        if name == header::REFERER
            && !Url::parse(value).is_ok_and(|address| {
                matches!(address.scheme(), "https" | "http")
                    && address.username().is_empty()
                    && address.password().is_none()
                    && address.fragment().is_none()
            })
        {
            return Err(Error::Message(
                "Enter an HTTP or HTTPS Referer URL without credentials or a fragment.".into(),
            ));
        }
        let mut value = HeaderValue::from_str(value).map_err(|_| bad_line())?;
        value.set_sensitive(true);
        if headers.insert(name, value).is_some() {
            return Err(Error::Message("Use each request header name once.".into()));
        }
    }
    if headers.is_empty() {
        return Err(Error::Message("Enter at least one request header.".into()));
    }
    Ok(headers)
}

fn managed_by_engine(name: &HeaderName) -> bool {
    name.as_str().starts_with("if-")
        || name.as_str().starts_with("proxy-")
        || matches!(
            name.as_str(),
            "accept-encoding"
                | "connection"
                | "content-encoding"
                | "content-length"
                | "content-range"
                | "content-type"
                | "depth"
                | "expect"
                | "host"
                | "keep-alive"
                | "range"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_headers_are_sensitive_and_cannot_override_transfer_framing() {
        let headers =
            parse("Cookie: session=fake\nUser-Agent: fixture\nAuthorization: Bearer a.b").unwrap();
        assert!(headers[header::COOKIE].is_sensitive());
        assert!(headers[header::AUTHORIZATION].is_sensitive());
        assert_eq!(headers[header::USER_AGENT], "fixture");
        for malformed in [
            "Range: bytes=0-1",
            "Host: other.test",
            "Proxy-Authorization: Basic x",
            "User-Agent: first\nuser-agent: second",
            "X-Fixture: value\rCookie: bad",
            "Authorization: Basic x",
            "Referer: https://user@example.test/",
        ] {
            assert!(parse(malformed).is_err(), "{malformed}");
        }
        assert_eq!(
            origin("https://example.test/a?token=x").unwrap(),
            "https://example.test"
        );
        assert!(origin("http://example.test/").is_err());
    }
}
