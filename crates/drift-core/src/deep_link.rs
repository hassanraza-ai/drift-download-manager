use crate::{Error, Result, validate_url};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(tag = "action", content = "url", rename_all = "snake_case")]
pub enum OpenRequest {
    Activate,
    Download(String),
    Site(String),
}

impl OpenRequest {
    pub fn parse(value: &str) -> Result<Self> {
        let link = Url::parse(value).map_err(|_| invalid())?;
        if link.scheme() != "drift"
            || !link.username().is_empty()
            || link.password().is_some()
            || link.port().is_some()
            || link.fragment().is_some()
            || !matches!(link.path(), "" | "/")
            || value.len() > 16 * 1024
        {
            return Err(invalid());
        }
        let mut target = None;
        let mut has_referer = false;
        for (key, value) in link.query_pairs() {
            match key.as_ref() {
                "url" if target.is_none() => target = Some(checked_url(&value)?),
                "referer" if !has_referer && link.host_str() == Some("add") => {
                    // The URL is for review, so the incoming app cannot attach a request header.
                    checked_url(&value)?;
                    has_referer = true;
                }
                _ => return Err(invalid()),
            }
        }
        let address = target.ok_or_else(invalid)?;
        match link.host_str() {
            Some("add") => Ok(Self::Download(address)),
            Some("grab") => Ok(Self::Site(address)),
            _ => Err(invalid()),
        }
    }

    pub fn validate(self) -> Result<Self> {
        match self {
            Self::Activate => Ok(self),
            Self::Download(url) => Ok(Self::Download(checked_url(&url)?)),
            Self::Site(url) => Ok(Self::Site(checked_url(&url)?)),
        }
    }
}

fn checked_url(value: &str) -> Result<String> {
    if value.len() > 8192 {
        return Err(invalid());
    }
    Ok(validate_url(value)?.into())
}

fn invalid() -> Error {
    Error::Message("The Drift link has an invalid action or address.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_links_accept_one_encoded_http_address_for_review() {
        let link =
            OpenRequest::parse("drift://add?url=https%3A%2F%2Fexample.test%2Ffile%3Fv%3Da%2520b")
                .unwrap();
        assert_eq!(
            link,
            OpenRequest::Download("https://example.test/file?v=a%20b".into())
        );
        assert!(OpenRequest::parse("drift://grab?url=http%3A%2F%2Fexample.test").is_ok());
        assert!(OpenRequest::parse("drift://add?url=file%3A%2F%2F%2Fetc%2Fpasswd").is_err());
        assert!(OpenRequest::parse("drift://add?url=https%3A%2F%2Fu%3Ap%40example.test").is_err());
        assert!(
            OpenRequest::parse(
                "drift://add?url=https%3A%2F%2Fexample.test&url=https%3A%2F%2Fexample.test"
            )
            .is_err()
        );
    }
}
