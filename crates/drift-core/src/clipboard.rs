use serde::{Deserialize, Serialize};
use url::{Host, Url};

pub const MAX_LINKS: u16 = 100;
const MAX_HOSTS: usize = 100;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Rules {
    pub minimum: u16,
    pub files_only: bool,
    pub allow: Vec<String>,
    pub ignore: Vec<String>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            minimum: 1,
            files_only: false,
            allow: Vec::new(),
            ignore: Vec::new(),
        }
    }
}

impl Rules {
    pub fn from_input(
        minimum: u16,
        files_only: bool,
        allow: &str,
        ignore: &str,
    ) -> Result<Self, String> {
        fn parse(input: &str) -> Result<Vec<String>, String> {
            let mut hosts = Vec::new();
            for part in input.split(|ch: char| ch.is_whitespace() || ch == ',') {
                if part.is_empty() {
                    continue;
                }
                let host = host_pattern(part).ok_or_else(|| {
                    format!("Enter a host or a pattern like *.example.com: {part}")
                })?;
                if !hosts.contains(&host) {
                    if hosts.len() == MAX_HOSTS {
                        return Err(format!("Enter at most {MAX_HOSTS} hosts per list."));
                    }
                    hosts.push(host);
                }
            }
            Ok(hosts)
        }

        let rules = Self {
            minimum,
            files_only,
            allow: parse(allow)?,
            ignore: parse(ignore)?,
        };
        rules.validate()?;
        Ok(rules)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_LINKS).contains(&self.minimum) {
            return Err(format!(
                "The minimum clipboard count must be 1–{MAX_LINKS}."
            ));
        }
        if [&self.allow, &self.ignore].into_iter().any(|hosts| {
            hosts.len() > MAX_HOSTS
                || hosts
                    .iter()
                    .any(|pattern| host_pattern(pattern).as_ref() != Some(pattern))
        }) {
            return Err("The clipboard host rules are invalid.".into());
        }
        Ok(())
    }

    pub fn filter(&self, clipboard: &str) -> Option<String> {
        let links: Vec<_> = clipboard
            .lines()
            .filter(|link| {
                Url::parse(link).ok().is_some_and(|url| {
                    url.host_str().is_some_and(|host| {
                        let host = host.trim_end_matches('.');
                        !self
                            .ignore
                            .iter()
                            .any(|pattern| matches_host(pattern, host))
                            && (self.allow.is_empty()
                                || self.allow.iter().any(|pattern| matches_host(pattern, host)))
                    }) && (!self.files_only || has_extension(&url))
                })
            })
            .collect();
        (!links.is_empty() && links.len() >= usize::from(self.minimum)).then(|| links.join("\n"))
    }

    pub fn ignore_host(&mut self, host: &str) -> Result<(), String> {
        let host = host_pattern(host).ok_or("The clipboard link has an invalid host.")?;
        if !self.ignore.contains(&host) {
            if self.ignore.len() == MAX_HOSTS {
                return Err(format!("Enter at most {MAX_HOSTS} ignored hosts."));
            }
            self.ignore.push(host);
        }
        Ok(())
    }
}

fn host_pattern(value: &str) -> Option<String> {
    let (prefix, value) = value
        .strip_prefix("*.")
        .map_or(("", value), |host| ("*.", host));
    if value.len() > 253
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || "/\\@?#%*".contains(ch))
    {
        return None;
    }
    match Host::parse(value).ok()? {
        Host::Domain(host) => {
            let host = host.trim_end_matches('.');
            let valid = host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            });
            valid.then(|| format!("{prefix}{host}"))
        }
        host if prefix.is_empty() => Some(host.to_string()),
        _ => None,
    }
}

fn matches_host(pattern: &str, host: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix("*.") {
        host.strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.'))
    } else {
        pattern == host
    }
}

fn has_extension(url: &Url) -> bool {
    url.path_segments()
        .and_then(|mut segments| segments.next_back())
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(stem, extension)| {
            !stem.is_empty()
                && !extension.is_empty()
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_allowed_file_links_and_ignores_domain_lookalikes() {
        let mut rules = Rules::from_input(2, true, "*.Example.COM, example.org", "").unwrap();
        rules.ignore_host("files.example.org").unwrap();
        rules.ignore_host("private.example.com").unwrap();
        let links = [
            "https://files.example.com/download.tar.gz",
            "https://example.org/second.zip",
            "https://looks-like-example.com/third.zip",
            "https://private.example.com/secret.zip",
            "https://example.org/download?name=file.zip",
            "https://example.org/.hidden",
        ];
        assert_eq!(rules.filter(&links.join("\n")), Some(links[..2].join("\n")));
        assert_eq!(rules.filter(&links[1..].join("\n")), None);
        assert!(Rules::from_input(1, false, "https://example.org", "").is_err());
    }
}
