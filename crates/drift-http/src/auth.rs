//! Only the opaque profile name is part of the queue. Secrets never implement Debug.
mod form;
pub use form::sign_in;
mod session;
pub mod ssh;
#[cfg(windows)]
mod winhttp;
use super::{Error, Url, header};
use digest_auth::{AuthContext, HttpMethod, WwwAuthenticateHeader};
use keyring::Entry;
use reqwest::{RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use session::Session;
use std::{cell::RefCell, io::Read};
use zeroize::{ZeroizeOnDrop, Zeroizing};

const SERVICE: &str = "io.github.hassanraza_ai.drift.https.v1";
const LIMIT: u64 = 16 * 1024;

fn error(s: &str) -> Error {
    Error::Message(s.into())
}
fn invalid() -> Error {
    error("Invalid login data. Check the method and required fields.")
}
fn missing() -> Error {
    error("Could not read the site login. Check the profile name and unlock the system keyring.")
}
pub fn validate_name(name: &str) -> Result<(), Error> {
    if !(1..=64).contains(&name.len())
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(error(
            "Use 1–64 letters, numbers, dots, underscores or hyphens for a login name.",
        ));
    }
    Ok(())
}
fn entry(name: &str) -> Result<Entry, Error> {
    service_entry(SERVICE, name)
}
fn service_entry(service: &str, name: &str) -> Result<Entry, Error> {
    if drift_core::portable::root().is_some() {
        return Err(error(
            "System site logins are unavailable in portable mode.",
        ));
    }
    validate_name(name)?;
    if !cfg!(any(target_os = "linux", target_os = "macos", windows)) {
        return Err(error("No supported keyring for this platform."));
    }
    Entry::new(service, name).map_err(|_| missing())
}

#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
#[serde(tag = "method", rename_all = "lowercase", deny_unknown_fields)]
enum Credential {
    Basic {
        username: String,
        password: String,
    },
    #[serde(rename = "proxy_basic")]
    ProxyBasic {
        username: String,
        password: String,
    },
    Ntlm {
        username: String,
        password: String,
    },
    Negotiate {
        username: String,
        password: String,
    },
    Digest {
        username: String,
        password: String,
    },
    Bearer {
        token: String,
    },
    Cookie {
        value: String,
        #[serde(default)]
        renew: bool,
    },
    Form {
        endpoint: String,
        username_field: String,
        password_field: String,
        value: String,
        expires: i64,
    },
    Headers {
        fields: Vec<Field>,
    },
}
#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    value: String,
}

// Do not allow a profile to change routing, request framing, validators,
// proxy authentication, HTTP methods or the range and encoding contracts.
fn fields_for_request(fields: &[Field]) -> Result<header::HeaderMap, Error> {
    if !(1..=12).contains(&fields.len()) {
        return Err(invalid());
    }
    let mut headers = header::HeaderMap::new();
    for field in fields {
        let name = header::HeaderName::from_bytes(field.name.as_bytes()).map_err(|_| invalid())?;
        let key = name.as_str();
        let permitted = matches!(
            key,
            "accept"
                | "accept-language"
                | "x-api-key"
                | "x-auth-token"
                | "x-access-token"
                | "x-requested-with"
        ) || key.starts_with("x-download-") && key.len() > 11;
        if !permitted
            || key.len() > 80
            || headers.contains_key(&name)
            || field.value.trim().is_empty()
            || field.value.len() > 4096
            || !field.value.is_ascii()
            || field.value.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let mut value = header::HeaderValue::from_str(&field.value).map_err(|_| invalid())?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    Ok(headers)
}

#[derive(Serialize, Deserialize)]
struct Saved {
    origin: String,
    credential: Credential,
}

// Never substitute the interactive user's account for a missing profile.
fn valid_user(username: &str, password: &str) -> bool {
    !username.trim().is_empty()
        && !password.is_empty()
        && !username
            .chars()
            .chain(password.chars())
            .any(char::is_control)
}

fn store(entry: &Entry, origin: &Url, reader: impl Read) -> Result<(), Error> {
    if origin.scheme() != "https"
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
    {
        return Err(error(
            "Specify an HTTPS origin without a path, query or login details.",
        ));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    reader
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid())?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid());
    }
    let credential: Credential = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let valid = match &credential {
        Credential::Ntlm { username, password } | Credential::Negotiate { username, password } => {
            if !cfg!(windows) {
                return Err(error("NTLM and Negotiate site logins require Windows."));
            }
            if !valid_user(username, password) {
                return Err(invalid());
            }
            true
        }
        Credential::Form { .. } => false,
        Credential::Headers { fields } => fields_for_request(fields).is_ok(),
        Credential::ProxyBasic { username, password }
        | Credential::Basic { username, password }
        | Credential::Digest { username, password } => {
            !username.is_empty()
                && !username.contains([':', '"', '\\'])
                && !password.is_empty()
                && !username
                    .chars()
                    .chain(password.chars())
                    .any(char::is_control)
        }
        Credential::Bearer { token } => {
            !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic())
        }
        Credential::Cookie { value, renew: true } => Session::new(origin, value).is_ok(),
        Credential::Cookie {
            value,
            renew: false,
        } => value.contains('=') && value.is_ascii() && !value.chars().any(char::is_control),
    };
    if !valid {
        return Err(invalid());
    }
    persist(entry, origin, credential)
}

fn persist(entry: &Entry, origin: &Url, credential: Credential) -> Result<(), Error> {
    let saved = Saved {
        origin: origin.origin().ascii_serialization(),
        credential,
    };
    let data = Zeroizing::new(serde_json::to_vec(&saved).map_err(|_| invalid())?);
    entry.set_secret(&data).map_err(|_| {
        error("Could not save login. Unlock the system keyring and check the secret size.")
    })
}

pub fn save(name: &str, origin: &Url, reader: impl Read) -> Result<(), Error> {
    store(&entry(name)?, origin, reader)
}
pub fn forget(name: &str) -> Result<(), Error> {
    entry(name)?
        .delete_credential()
        .map_err(|_| error("Could not remove this login from the system keyring."))
}

pub(super) struct Login {
    #[cfg(windows)]
    origin: url::Origin,
    session: Option<Session>,
    credential: Credential,
    prompt: RefCell<Option<WwwAuthenticateHeader>>,
}
impl Login {
    pub(super) fn load(name: &str, origin: &Url) -> Result<Self, Error> {
        Self::read(&entry(name)?, origin)
    }
    fn read(entry: &Entry, origin: &Url) -> Result<Self, Error> {
        let secret = Zeroizing::new(entry.get_secret().map_err(|_| missing())?);
        let saved: Saved = serde_json::from_slice(&secret).map_err(|_| invalid())?;
        if origin.scheme() != "https" || origin.origin().ascii_serialization() != saved.origin {
            return Err(error("The site login belongs to a different HTTPS origin."));
        }
        Ok(Self {
            #[cfg(windows)]
            origin: origin.origin(),
            session: match &saved.credential {
                Credential::Cookie { value, renew: true } => Some(Session::new(origin, value)?),
                _ => None,
            },
            credential: saved.credential,
            prompt: RefCell::new(None),
        })
    }
    fn with_proxy(&self, proxy: reqwest::Proxy) -> Result<reqwest::Proxy, Error> {
        match &self.credential {
            Credential::ProxyBasic { username, password } => {
                Ok(proxy.basic_auth(username, password))
            }
            _ => Err(error("Select a proxy_basic login for the HTTPS proxy.")),
        }
    }
    fn authorize(
        &self,
        request: RequestBuilder,
        url: &Url,
        method: &str,
    ) -> Result<RequestBuilder, Error> {
        let (name, value) = match &self.credential {
            Credential::Ntlm { .. } | Credential::Negotiate { .. } => {
                return Err(error("This action cannot use a Windows site login."));
            }
            Credential::Headers { fields } => {
                return Ok(request.headers(fields_for_request(fields)?));
            }
            Credential::ProxyBasic { .. } => {
                return Err(error("Proxy credentials cannot be used for site login."));
            }
            Credential::Basic { username, password } => {
                return Ok(request.basic_auth(username, Some(password)));
            }
            Credential::Bearer { token } => return Ok(request.bearer_auth(token)),
            Credential::Form { value, expires, .. } => {
                form::check_expiry(*expires)?;
                (header::COOKIE, value.to_owned())
            }
            Credential::Cookie { value, .. } => {
                let value = if let Some(session) = &self.session {
                    let Some(header) = session.header(url) else {
                        return Ok(request);
                    };
                    header
                } else {
                    value.to_owned()
                };
                (header::COOKIE, value)
            }
            Credential::Digest { username, password } => {
                let mut prompt = self.prompt.borrow_mut();
                let Some(prompt) = prompt.as_mut() else {
                    return Ok(request);
                };
                let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
                let context = AuthContext::new_with_method(
                    username.as_str(),
                    password.as_str(),
                    target,
                    None::<&[u8]>,
                    HttpMethod(method.into()),
                );
                let response = prompt
                    .respond(&context)
                    .map_err(|_| error("Unsupported Digest authentication challenge."))?;
                (header::AUTHORIZATION, response.to_string())
            }
        };
        let mut header = header::HeaderValue::from_str(&value).map_err(|_| invalid())?;
        header.set_sensitive(true);
        Ok(request.header(name, header))
    }
}

/// One exact origin for an offline project. Redirect and robots decisions
/// belong to the caller. The client never follows redirects on its own.
pub struct SiteClient {
    client: reqwest::Client,
    origin: url::Origin,
    login: Option<Login>,
}

impl SiteClient {
    pub fn new(
        origin: &Url,
        builder: reqwest::ClientBuilder,
        profile: Option<&str>,
    ) -> Result<Self, Error> {
        let client = builder
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| error("Could not initialize the site client."))?;
        let login = profile.map(|name| Login::load(name, origin)).transpose()?;
        Ok(Self {
            client,
            origin: origin.origin(),
            login,
        })
    }

    pub async fn get(&self, url: &Url, anonymous: bool) -> Result<Response, Error> {
        if url.origin() != self.origin || !url.username().is_empty() || url.password().is_some() {
            return Err(error("Outside the configured site origin."));
        }
        let request = self
            .client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity");
        let login = if anonymous { None } else { self.login.as_ref() };
        send(request, url, "GET", login, None)
            .await
            .map_err(Error::from)
    }
}

pub(super) fn proxy_login(
    name: &str,
    url: &str,
    proxy: reqwest::Proxy,
) -> Result<reqwest::Proxy, Error> {
    let origin = Url::parse(url).map_err(|_| invalid())?;
    Login::load(name, &origin)?.with_proxy(proxy)
}

pub(super) enum SendError {
    Request(reqwest::Error),
    Profile(Error),
}
impl From<Error> for SendError {
    fn from(value: Error) -> Self {
        Self::Profile(value)
    }
}
impl From<SendError> for Error {
    fn from(value: SendError) -> Self {
        match value {
            SendError::Profile(e) => e,
            SendError::Request(e) => {
                let desc = e.without_url().to_string();
                if desc.contains("certificate") {
                    Error::Message(desc)
                } else {
                    Error::Transient(desc, None)
                }
            }
        }
    }
}
impl SendError {
    pub fn retry_http1(&self) -> bool {
        use std::error::Error as _;
        let Self::Request(e) = self else { return false };
        let mut source = e.source();
        while let Some(cause) = source {
            if let Some(protocol) = cause.downcast_ref::<h2::Error>() {
                return matches!(
                    protocol.reason(),
                    Some(
                        h2::Reason::HTTP_1_1_REQUIRED
                            | h2::Reason::PROTOCOL_ERROR
                            | h2::Reason::INTERNAL_ERROR
                    )
                );
            }
            source = cause.source();
        }
        false
    }
}

pub(super) async fn send(
    req: RequestBuilder,
    url: &Url,
    method: &str,
    login: Option<&Login>,
    _network: Option<&drift_core::Network>,
) -> Result<Response, SendError> {
    let transport = SendError::Request;
    let Some(login) = login else {
        return req.send().await.map_err(transport);
    };
    #[cfg(windows)]
    if matches!(
        login.credential,
        Credential::Ntlm { .. } | Credential::Negotiate { .. }
    ) {
        let network =
            _network.ok_or_else(|| error("Windows logins are unavailable for offline sites."))?;
        let request = req.build().map_err(transport)?;
        return winhttp::send(request, login, network)
            .await
            .map_err(Into::into);
    }
    let retry = req.try_clone();
    let response = login
        .authorize(req, url, method)?
        .send()
        .await
        .map_err(transport)?;
    if let Some(session) = &login.session {
        session.receive(url, response.headers());
    }
    if response.status() != 401 || !matches!(login.credential, Credential::Digest { .. }) {
        return Ok(response);
    }
    let prompt = response
        .headers()
        .get_all(header::WWW_AUTHENTICATE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .find(|h| {
            h.split_whitespace()
                .next()
                .is_some_and(|v| v.eq_ignore_ascii_case("digest"))
        })
        .and_then(|v| digest_auth::parse(v).ok())
        .ok_or_else(|| error("Expected a Digest authentication challenge."))?;
    drop(response);
    login.prompt.replace(Some(prompt));
    login
        .authorize(retry.ok_or_else(invalid)?, url, method)?
        .send()
        .await
        .map_err(transport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Profile, RUNTIME, tests::mock};
    use drift_core::Network;
    use keyring::mock::MockCredential;
    use std::net::TcpListener;

    #[test]
    fn enterprise_login_never_uses_ambient_identity() {
        assert!(valid_user(r"EXAMPLE\name", "test"));
        assert!(valid_user("name@domain.test", "test"));
        for (user, password) in [
            ("", "test"),
            (" ", "test"),
            ("name", ""),
            ("x\0y", "p"),
            ("x", "p\n"),
        ] {
            assert!(!valid_user(user, password));
        }
        for method in ["negotiate", "ntlm"] {
            let input = format!(
                r#"{{"method":"{method}","username":"example@test.invalid","password":"dummy"}}"#
            );
            let entry = mock_entry();
            let origin = Url::parse("https://test.invalid/").unwrap();
            let result = store(&entry, &origin, input.as_bytes());
            if cfg!(windows) {
                result.unwrap();
                let other = Url::parse("https://other.invalid/").unwrap();
                assert!(Login::read(&entry, &other).is_err());
                let client = reqwest::Client::new();
                assert!(
                    Login::read(&entry, &origin)
                        .unwrap()
                        .authorize(client.get(origin.clone()), &origin, "GET")
                        .is_err()
                );
            } else {
                assert!(result.is_err());
            }
        }
    }

    fn mock_entry() -> Entry {
        Entry::new_with_credential(Box::new(MockCredential::default()))
    }

    #[test]
    fn credential_validation_origin_and_redaction() {
        let entry = mock_entry();
        let origin = Url::parse("https://files.test/").unwrap();
        let input = br#"{"method":"bearer","token":"synthetic-test-value"}"#;
        store(&entry, &origin, &input[..]).unwrap();
        let job = Network {
            login: Some("example".into()),
            ..Default::default()
        };
        assert!(
            !serde_json::to_string(&job)
                .unwrap()
                .contains("synthetic-test-value")
        );
        for addr in [
            "https://other.test/",
            "https://files.test:8443/",
            "http://files.test/",
        ] {
            let url = Url::parse(addr).unwrap();
            assert!(Login::read(&entry, &url).is_err());
        }
        let invalid = br#"{"method":"cookie","value":"synthetic-test-value=1\r\n"}"#;
        let err = store(&entry, &origin, &invalid[..]).unwrap_err();
        assert!(!err.to_string().contains("synthetic-test-value"));
        Login::read(&entry, &origin).unwrap();
        entry.delete_credential().unwrap();
        assert!(Login::read(&entry, &origin).is_err());
    }

    fn fixture(input: &str) -> Login {
        let entry = mock_entry();
        let origin = Url::parse("https://files.test/").unwrap();
        store(&entry, &origin, input.as_bytes()).unwrap();
        Login::read(&entry, &origin).unwrap()
    }

    #[test]
    fn login_roles_are_distinct_even_on_the_same_origin() {
        let make_proxy = || reqwest::Proxy::all("https://files.test/").unwrap();
        let user = fixture(r#"{"method":"basic","username":"test","password":"example"}"#);
        assert!(user.with_proxy(make_proxy()).is_err());
        let proxy = fixture(r#"{"method":"proxy_basic","username":"test","password":"example"}"#);
        assert!(proxy.with_proxy(make_proxy()).is_ok());
        let url = Url::parse("https://files.test/").unwrap();
        let request = reqwest::Client::new().get(url.clone());
        assert!(proxy.authorize(request, &url, "GET").is_err());
    }

    #[test]
    #[ignore = "requires tools/login_probe.py and its disposable HTTPS keyring"]
    fn site_session_on_private_tls_fixture() {
        let port = std::env::var("DRIFT_TEST_SESSION_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let url = Url::parse(&format!("https://127.0.0.1:{port}/site")).unwrap();
        let client =
            SiteClient::new(&url, reqwest::Client::builder(), Some("session-fixture")).unwrap();
        let page = RUNTIME.block_on(client.get(&url, false)).unwrap();
        assert_eq!(page.status(), 302);
        let robots = url.join("/robots.txt").unwrap();
        assert_eq!(
            RUNTIME
                .block_on(client.get(&robots, true))
                .unwrap()
                .status(),
            200
        );
        let detail = url.join("/members/content").unwrap();
        assert_eq!(
            RUNTIME
                .block_on(client.get(&detail, false))
                .unwrap()
                .status(),
            200
        );
    }

    #[test]
    fn site_client_keeps_robots_anonymous_and_returns_redirects_without_following() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/docs", listener.local_addr().unwrap())).unwrap();
        let mut client = SiteClient::new(&url, reqwest::Client::builder(), None).unwrap();
        // Install a synthetic credential in the mock client only.
        client.login = Some(fixture(r#"{"method":"cookie","value":"session=demo"}"#));
        let robots = mock(listener.try_clone().unwrap(), "200 OK".into());
        let policy = url.join("/robots.txt").unwrap();
        RUNTIME.block_on(client.get(&policy, true)).unwrap();
        assert!(!robots.join().unwrap().contains("session=demo"));
        let page = mock(
            listener,
            "302 Found\r\nLocation: https://outside.invalid/".into(),
        );
        let response = RUNTIME.block_on(client.get(&url, false)).unwrap();
        assert_eq!(response.status(), 302);
        assert!(page.join().unwrap().contains("cookie: session=demo"));
        let other = Url::parse("https://outside.invalid/file.css").unwrap();
        assert!(RUNTIME.block_on(client.get(&other, false)).is_err());
    }

    #[test]
    fn redirects_strip_authorization_and_cookies() {
        for (input, header) in [
            (
                r#"{"method":"headers","fields":[{"name":"X-Api-Key","value":"demo"}]}"#,
                "x-api-key: demo",
            ),
            (
                r#"{"method":"basic","username":"alice","password":"demo"}"#,
                "authorization: basic ",
            ),
            (
                r#"{"method":"bearer","token":"fake-token"}"#,
                "authorization: bearer fake-token",
            ),
            (
                r#"{"method":"cookie","value":"session=fake"}"#,
                "cookie: session=fake",
            ),
        ] {
            let first = TcpListener::bind("127.0.0.1:0").unwrap();
            let second = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = Url::parse(&format!("http://{}/file", first.local_addr().unwrap())).unwrap();
            let first = mock(
                first,
                format!(
                    "302 Found\r\nLocation: http://{}/other",
                    second.local_addr().unwrap()
                ),
            );
            let second = mock(second, "200 OK".into());
            let mut profile = Profile::new(url.clone(), &Network::default()).unwrap();
            // Synthetic fixture only. Loading a saved login for plaintext HTTP is forbidden.
            profile.login = Some(fixture(input));
            RUNTIME
                .block_on(profile.request(url, false, None, None))
                .unwrap();
            assert!(first.join().unwrap().contains(header));
            let redirected = second.join().unwrap();
            assert!(!redirected.contains("x-api-key:"));
            assert!(!redirected.contains("authorization:") && !redirected.contains("cookie:"));
        }
    }

    #[test]
    fn header_profiles_are_sensitive_bounded_and_cannot_override_transport() {
        let field = |key: &str, value: &str| Field {
            name: key.into(),
            value: value.into(),
        };
        let headers = fields_for_request(&[
            field("Accept-Language", "en"),
            field("X-Download-Key", "fixture-value"),
        ])
        .unwrap();
        assert!(headers["x-download-key"].is_sensitive());
        assert!(!format!("{headers:?}").contains("fixture-value"));
        for key in [
            "Host",
            "Range",
            "Accept-Encoding",
            "Authorization",
            "Cookie",
            "Content-Length",
            "Proxy-Authorization",
            "X-Forwarded-For",
            "X-HTTP-Method-Override",
            "X-Download-",
        ] {
            assert!(fields_for_request(&[field(key, "no")]).is_err());
        }
        assert!(
            fields_for_request(&[field("accept", "text/plain"), field("ACCEPT", "*/*")]).is_err()
        );
        assert!(fields_for_request(&[field("X-Api-Key", "bad\r\nvalue")]).is_err());
        assert!(fields_for_request(&[]).is_err());
        assert!(
            fields_for_request(
                &(0..13)
                    .map(|i| field(&format!("X-Download-{i}"), "no"))
                    .collect::<Vec<_>>()
            )
            .is_err()
        );
    }

    #[test]
    fn digest_challenge_is_cached_only_for_this_profile() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!(
            "http://{}/file?item=1",
            server.local_addr().unwrap()
        ))
        .unwrap();
        let mut profile = Profile::new(url.clone(), &Network::default()).unwrap();
        profile.login = Some(fixture(
            r#"{"method":"digest","username":"alice","password":"demo-password"}"#,
        ));
        let thread = std::thread::spawn(move || {
            let challenge=mock(server.try_clone().unwrap(),"401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"demo\", nonce=\"fixture\", qop=\"auth\", algorithm=SHA-256".into()).join().unwrap();
            assert!(!challenge.contains("authorization:"));
            for count in 1..=2 {
                let request = mock(server.try_clone().unwrap(), "200 OK".into())
                    .join()
                    .unwrap();
                assert!(
                    request.contains("authorization: digest ")
                        && request.contains("uri=\"/file?item=1\"")
                );
                assert!(request.contains(&format!("nc={count:08}")));
                assert!(!request.contains("demo-password"));
            }
        });
        for _ in 0..2 {
            RUNTIME
                .block_on(profile.request(url.clone(), false, None, None))
                .unwrap();
        }
        thread.join().unwrap();
    }
}
