//! A bounded, opt-in session belonging to one HTTPS login instance. Never
//! attached to the pooled HTTP client and never serialized back to the keyring.
use super::{Error, Url, header, invalid};
use cookie_store::Cookie;
use std::cell::RefCell;

const MAX_COOKIES: usize = 64;
const MAX_COOKIE: usize = 4096;
const MAX_HEADER: usize = 16 * 1024;

pub(super) struct Session {
    origin: url::Origin,
    values: RefCell<Vec<Cookie<'static>>>,
}

impl Session {
    pub(super) fn new(origin: &Url, seed: &str) -> Result<Self, Error> {
        if origin.scheme() != "https" {
            return Err(invalid());
        }
        let session = Self {
            origin: origin.origin(),
            values: RefCell::new(Vec::new()),
        };
        if !seed.is_empty() {
            for pair in seed.split(';') {
                let pair = pair.trim();
                if !session.update(origin, &format!("{pair}; Secure; Path=/")) {
                    return Err(invalid());
                }
            }
        }
        Ok(session)
    }

    fn update(&self, url: &Url, text: &str) -> bool {
        if url.origin() != self.origin
            || text.len() > MAX_COOKIE
            || !text.is_ascii()
            || text.chars().any(char::is_control)
        {
            return false;
        }
        let Ok(cookie) = Cookie::parse(text, url) else {
            return false;
        };
        if header::HeaderName::from_bytes(cookie.name().as_bytes()).is_err()
            || cookie
                .domain()
                .is_some_and(|d| !d.eq_ignore_ascii_case(url.host_str().unwrap_or_default()))
            || cookie.partitioned() == Some(true)
            || (cookie.name().starts_with("__Secure-") && cookie.secure() != Some(true))
            || (cookie.name().starts_with("__Host-")
                && (cookie.secure() != Some(true)
                    || cookie.domain().is_some()
                    || cookie.path() != Some("/")))
        {
            return false;
        }
        let mut values = self.values.borrow_mut();
        values.retain(|c| !c.is_expired());
        let existing = values
            .iter()
            .position(|c| c.name() == cookie.name() && c.path.as_ref() == cookie.path.as_ref());
        if cookie.is_expired() {
            if let Some(index) = existing {
                values.remove(index);
            }
            return true;
        }
        let size = |c: &Cookie<'_>| c.name().len() + c.value().len() + 3;
        let total = values.iter().map(size).sum::<usize>() + size(&cookie)
            - existing.map_or(0, |index| size(&values[index]));
        if total > MAX_HEADER || (existing.is_none() && values.len() >= MAX_COOKIES) {
            return false;
        }
        if let Some(index) = existing {
            values[index] = cookie.into_owned();
        } else {
            values.push(cookie.into_owned());
        }
        true
    }

    pub(super) fn receive(&self, url: &Url, headers: &header::HeaderMap) {
        for text in headers
            .get_all(header::SET_COOKIE)
            .iter()
            .take(MAX_COOKIES)
            .filter_map(|v| v.to_str().ok())
        {
            self.update(url, text);
        }
    }

    pub(super) fn header(&self, url: &Url) -> Option<String> {
        if url.origin() != self.origin {
            return None;
        }
        let values = self.values.borrow();
        let mut matching = values
            .iter()
            .filter(|c| !c.is_expired() && c.matches(url))
            .collect::<Vec<_>>();
        if matching.is_empty() {
            return None;
        }
        matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        Some(
            matching
                .into_iter()
                .map(|c| format!("{}={}", c.name(), c.value()))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_match_exact_origin_path_and_lifetime() {
        let url = Url::parse("https://private.example.org/jobs/file").unwrap();
        let a = Session::new(&url, "session=initial; language=en").unwrap();
        let b = Session::new(&url, "session=other").unwrap();
        assert!(a.update(&url, "session=renewed; Path=/; Secure; HttpOnly"));
        assert!(a.update(&url, "session=detail; Secure"));
        assert_eq!(
            a.header(&url).unwrap(),
            "session=detail; session=renewed; language=en"
        );
        let sibling = url.join("/jobsite").unwrap();
        assert_eq!(a.header(&sibling).unwrap(), "session=renewed; language=en");
        for address in [
            "https://private.example.org:8443/",
            "http://private.example.org/",
            "https://other.example.org/",
        ] {
            let other = Url::parse(address).unwrap();
            assert!(!a.update(&other, "session=unexpected; Path=/"));
            assert!(a.header(&other).is_none());
        }
        assert!(!a.update(&url, "shared=bad; Domain=example.org"));
        assert!(!a.update(&url, "__Host-bad=x; Path=/jobs; Secure"));
        assert!(!a.update(&url, "__Secure-bad=x"));
        assert!(!a.update(&url, "partition=x; Partitioned; Secure"));
        assert!(a.update(&url, "session=; Path=/jobs; Max-Age=0"));
        assert_eq!(a.header(&url).unwrap(), "session=renewed; language=en");
        assert_eq!(b.header(&url).unwrap(), "session=other");
    }

    #[test]
    fn cookie_limits_allow_replacement_and_deletion_at_capacity() {
        let url = Url::parse("https://files.test/").unwrap();
        let session = Session::new(&url, "").unwrap();
        for n in 0..MAX_COOKIES {
            assert!(session.update(&url, &format!("k{n}=v")));
        }
        assert!(!session.update(&url, "extra=v"));
        assert!(session.update(&url, "k1=changed"));
        assert!(session.update(&url, "k0=gone; Max-Age=0"));
        assert!(session.update(&url, "extra=v"));
        assert!(!session.update(&url, &format!("k1={}", "a".repeat(MAX_COOKIE))));
        assert!(!session.update(&url, "k1=bad\r\nSecret: value"));
        assert!(session.header(&url).unwrap().contains("k1=changed"));
    }
}
