use crate::{Error, Result, validate_url};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Deserialize, Serialize)]
pub struct Project {
    pub start: String,
    pub levels: u8,
    pub max_pages: u32,
    pub max_bytes: u64,
    pub delay_ms: u64,
    pub prefix: String,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub mime_allow: Vec<String>,
    pub allow_local: bool,
    #[serde(default)]
    pub record_warc: bool,
    #[serde(default)]
    pub use_site_login: bool,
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
            include: Vec::new(),
            exclude: Vec::new(),
            mime_allow: Vec::new(),
            allow_local: false,
            record_warc: false,
            use_site_login: false,
        }
    }

    pub fn validate(&self) -> Result<Url> {
        let start = normalize_url(&self.start)?;
        if self.use_site_login && start.scheme() != "https" {
            return Err(Error::Message(
                "Saved site logins require an HTTPS crawl address.".into(),
            ));
        }
        if !(1..=10_000).contains(&self.max_pages)
            || !(1..=20 * 1024 * 1024 * 1024).contains(&self.max_bytes)
            || self.levels > 16
            || !(100..=60_000).contains(&self.delay_ms)
            || !self.prefix.starts_with('/')
            || [&self.include, &self.exclude, &self.mime_allow]
                .into_iter()
                .any(|items| {
                    items.len() > 32 || items.iter().any(|item| item.is_empty() || item.len() > 256)
                })
            || self.mime_allow.iter().any(|mime| {
                !mime.split_once('/').is_some_and(|(family, subtype)| {
                    !family.is_empty()
                        && !subtype.is_empty()
                        && mime
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"*/+.-".contains(&byte))
                })
            })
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

#[derive(Clone, Debug, Serialize)]
pub struct FailedResource {
    pub address: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub pending: u64,
    pub saved: u64,
    pub failed: u64,
    pub skipped: u64,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<FailedResource>,
}

pub fn normalize_url(address: &str) -> Result<Url> {
    let mut url = validate_url(address)?;
    url.set_fragment(None);
    Ok(url)
}
