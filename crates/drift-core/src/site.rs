use crate::{Error, Result, validate_url};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Deserialize, Serialize)]
pub struct Project {
    pub start: String,
    pub levels: u8,
    pub max_pages: u32,
    pub max_bytes: u64,
    pub delay_ms: u64,
    pub prefix: String,
    pub allow_local: bool,
}

impl Project {
    pub fn new(start: String) -> Self {
        Self {
            start,
            levels: 3,
            max_pages: 500,
            max_bytes: 2_000_000_000,
            delay_ms: 200,
            prefix: "/".into(),
            allow_local: false,
        }
    }

    pub fn validate(&self) -> Result<Url> {
        let start = normalize_url(&self.start)?;
        if !(1..=10_000).contains(&self.max_pages)
            || !(1..=20 * 1024 * 1024 * 1024).contains(&self.max_bytes)
            || self.levels > 16
            || !(100..=60_000).contains(&self.delay_ms)
            || !self.prefix.starts_with('/')
            || !self.includes(&start, &start)
        {
            return Err(Error::Message(
                "Check the site project limits and URL scope.".into(),
            ));
        }
        Ok(start)
    }

    pub fn includes(&self, start: &Url, url: &Url) -> bool {
        url.origin() == start.origin()
            && (url.path() == self.prefix
                || url
                    .path()
                    .strip_prefix(&self.prefix)
                    .is_some_and(|suffix| self.prefix.ends_with('/') || suffix.starts_with('/')))
    }
}

#[derive(Clone, Debug, Default, Serialize)]

pub struct Report {
    pub pending: u64,
    pub saved: u64,
    pub failed: u64,
    pub skipped: u64,
    pub bytes: u64,
}

pub fn normalize_url(address: &str) -> Result<Url> {
    let mut url = validate_url(address)?;
    url.set_fragment(None);
    Ok(url)
}
