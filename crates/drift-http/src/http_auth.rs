use crate::credentials;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use digest_auth::{AlgorithmType, AuthContext, HttpMethod, WwwAuthenticateHeader};
use drift_core::{Error, Result};
use http::{HeaderMap, HeaderValue, Method, header};
use url::{Position, Url};
use zeroize::Zeroizing;

#[derive(Default)]
pub(crate) struct Challenges {
    basic: bool,
    digest: Option<WwwAuthenticateHeader>,
}

impl Challenges {
    pub fn parse(headers: &HeaderMap) -> Option<Self> {
        let mut found = Self::default();
        for value in headers.get_all(header::WWW_AUTHENTICATE) {
            let Ok(value) = value.to_str() else { continue };
            if value.len() > 16 * 1024 {
                continue;
            }
            for challenge in split_challenges(value) {
                let (scheme, body) = challenge
                    .split_once(char::is_whitespace)
                    .unwrap_or((challenge, ""));
                if scheme.eq_ignore_ascii_case("Basic") && !body.trim_start().starts_with('=') {
                    found.basic = true;
                }
                if scheme.eq_ignore_ascii_case("Digest")
                    && let Ok(digest) = WwwAuthenticateHeader::parse(body)
                    && found
                        .digest
                        .as_ref()
                        .is_none_or(|old| rank(&digest) > rank(old))
                {
                    found.digest = Some(digest);
                }
            }
        }
        (found.basic || found.digest.is_some()).then_some(found)
    }

    pub fn authorization(
        self,
        url: &Url,
        method: &Method,
        body: &[u8],
    ) -> Result<Option<HeaderValue>> {
        credentials::secret(url)?
            .map(|secret| self.header(&secret, url, method, body))
            .transpose()
    }

    fn header(
        mut self,
        secret: &[u8],
        url: &Url,
        method: &Method,
        body: &[u8],
    ) -> Result<HeaderValue> {
        let value = if let Some(challenge) = self.digest.as_mut() {
            let (username, password) = std::str::from_utf8(secret)
                .ok()
                .and_then(|login| login.split_once(':'))
                .ok_or_else(invalid_login)?;
            let address = &url[Position::BeforePath..Position::AfterQuery];
            let context = AuthContext::new_with_method(
                username,
                password,
                address,
                Some(body),
                HttpMethod(method.as_str().into()),
            );
            Zeroizing::new(
                challenge
                    .respond(&context)
                    .map_err(|_| invalid_login())?
                    .to_string(),
            )
        } else {
            let encoded = Zeroizing::new(STANDARD.encode(secret));
            Zeroizing::new(format!("Basic {}", &*encoded))
        };
        let mut header = HeaderValue::from_str(&value).map_err(|_| invalid_login())?;
        header.set_sensitive(true);
        Ok(header)
    }
}

fn rank(digest: &WwwAuthenticateHeader) -> u8 {
    match digest.algorithm.algo {
        AlgorithmType::MD5 => 0,
        AlgorithmType::SHA2_256 => 1,
        AlgorithmType::SHA2_512_256 => 2,
    }
}

fn split_challenges(value: &str) -> impl Iterator<Item = &str> {
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    let boundaries = value.char_indices().filter_map(move |(index, character)| {
        if escaped {
            escaped = false;
            return None;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => {
                let rest = value[index + 1..].trim_start();
                let token_end = rest
                    .find(|character: char| {
                        character.is_ascii_whitespace() || character == '=' || character == ','
                    })
                    .unwrap_or(rest.len());
                if token_end != 0 && !rest[token_end..].trim_start().starts_with('=') {
                    return Some(index);
                }
            }
            _ => {}
        }
        None
    });
    boundaries
        .chain(std::iter::once(value.len()))
        .map(move |end| {
            let challenge = value[start..end].trim();
            start = end + 1;
            challenge
        })
}

fn invalid_login() -> Error {
    Error::Message("The saved site login could not be used.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_prefers_sha256_and_includes_the_webdav_method_and_query() {
        let mut headers = HeaderMap::new();
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static(
            "Basic realm=\"legacy\", dIgEst realm=\"Files, Private\", nonce=\"origin\", qop=\"auth, auth-int\", algorithm=SHA-256",
        ));
        let uri = Url::parse("https://example.test/dav/?v=1#folder").unwrap();
        let challenges = Challenges::parse(&headers).unwrap();
        let value = challenges
            .header(
                b"fixture:pass",
                &uri,
                &Method::from_bytes(b"PROPFIND").unwrap(),
                b"<propfind/>",
            )
            .unwrap();
        assert!(value.is_sensitive());
        let answer = digest_auth::AuthorizationHeader::parse(value.to_str().unwrap()).unwrap();
        assert_eq!(answer.realm, "Files, Private");
        assert_eq!(answer.uri, "/dav/?v=1");
        assert_eq!(answer.algorithm.algo, AlgorithmType::SHA2_256);
        let response = answer.response.clone();
        let mut check = answer;
        check.digest(&AuthContext::new_with_method(
            "fixture",
            "pass",
            "/dav/?v=1",
            Some(b"<propfind/>".as_slice()),
            HttpMethod("PROPFIND".into()),
        ));
        assert_eq!(check.response, response);
    }

    #[test]
    fn basic_requires_an_actual_challenge() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(
                "Unknown realm=\"example,Basic realm=other\", basic = \"parameter\"",
            ),
        );
        assert!(Challenges::parse(&headers).is_none());
        headers.append(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Unknown realm=\"D\", bAsIc realm=\"site\""),
        );
        assert!(Challenges::parse(&headers).unwrap().basic);
    }
}
