use std::time::SystemTime;
use url::Url;

/// What probing established about the source's byte-range support.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RangeSupport {
    Yes,
    No,
    #[default]
    Unknown,
}

/// A validated HTTP ETag, retaining its wire spelling and case.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EntityTag {
    value: String,
    weak: bool,
}

impl EntityTag {
    /// Parse an ETag field value with ASCII or UTF-8 encoding.
    pub fn parse(value: &str) -> Option<Self> {
        let weak = value.starts_with("W/");
        let opaque = value.strip_prefix("W/").unwrap_or(value);
        let tag = opaque.strip_prefix('"')?.strip_suffix('"')?;
        let valid = tag
            .bytes()
            .all(|byte| matches!(byte, 0x21 | 0x23..=0x7e | 0x80..=0xff));
        valid.then(|| Self {
            value: value.to_owned(),
            weak,
        })
    }

    pub fn is_strong(&self) -> bool {
        !self.weak
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }
}

/// An observed representation validator. Dates and weak ETags can be recorded
/// for diagnostics but cannot authorize reuse under the default policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Validator {
    ETag(EntityTag),
    LastModified(SystemTime),
}

/// Representation metadata used to decide if previously fetched bytes still apply.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SourceIdentity {
    /// `None` means the length is unknown; `Some(0)` is a known empty entity.
    pub total: Option<u64>,
    pub validator: Option<Validator>,
}

impl SourceIdentity {
    /// Check for matching nonempty representations of the same resource.
    ///
    /// The caller must first establish that both observations concern the same
    /// resource, including relevant content negotiation and credential scope.
    /// An unrelated URL or mirror can legitimately reuse another resource's ETag.
    pub fn allows_resume_from_same_resource(&self, observed: &Self) -> bool {
        let Some(total) = self.total else {
            return false;
        };
        if total == 0 || observed.total != Some(total) {
            return false;
        }
        match (&self.validator, &observed.validator) {
            (Some(Validator::ETag(previous)), Some(Validator::ETag(current))) => {
                previous.is_strong() && previous == current
            }
            _ => false,
        }
    }
}

/// Representation metadata observed by a source probe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceInfo {
    pub identity: SourceIdentity,
    pub ranges: RangeSupport,
    /// A suggested name that must be sanitized before use as a path.
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub final_url: Url,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_strong_and_weak_entity_tags() {
        let strong = EntityTag::parse("\"v1\"").unwrap();
        assert!(strong.is_strong());
        assert_eq!(strong.as_str(), "\"v1\"");
        let weak = EntityTag::parse("W/\"v1\"").unwrap();
        assert!(!weak.is_strong());
        assert_eq!(weak.as_str(), "W/\"v1\"");
        assert_ne!(strong, weak);
        assert!(EntityTag::parse("\"\"").is_some());
        assert!(EntityTag::parse("\"café\"").is_some());
    }

    #[test]
    fn rejects_invalid_entity_tags() {
        for value in [
            "",
            "\"",
            "unquoted",
            "*",
            "w/\"v1\"",
            "W/ \"v1\"",
            "\"white space\"",
            "\"x\"y\"",
            "\"line\nfeed\"",
            "\"delete\x7f\"",
            "\"v1\", \"v2\"",
        ] {
            assert!(EntityTag::parse(value).is_none(), "{value:?}");
        }
    }

    #[test]
    fn resumes_only_with_matching_strong_tags_and_known_nonzero_size() {
        fn identity(total: Option<u64>, value: &str) -> SourceIdentity {
            SourceIdentity {
                total,
                validator: Some(Validator::ETag(EntityTag::parse(value).unwrap())),
            }
        }

        let saved = identity(Some(20), "\"v1\"");
        assert!(saved.allows_resume_from_same_resource(&identity(Some(20), "\"v1\"")));
        assert!(!saved.allows_resume_from_same_resource(&identity(Some(20), "\"V1\"")));
        assert!(!saved.allows_resume_from_same_resource(&identity(Some(20), "W/\"v1\"")));
        assert!(!saved.allows_resume_from_same_resource(&identity(Some(21), "\"v1\"")));
        assert!(!saved.allows_resume_from_same_resource(&identity(None, "\"v1\"")));
        for insufficient in [
            identity(None, "\"v1\""),
            identity(Some(0), "\"v1\""),
            identity(Some(20), "W/\"v1\""),
            SourceIdentity {
                total: Some(20),
                validator: Some(Validator::LastModified(SystemTime::UNIX_EPOCH)),
            },
            SourceIdentity {
                total: Some(20),
                validator: None,
            },
        ] {
            assert!(!insufficient.allows_resume_from_same_resource(&insufficient));
        }
    }
}
