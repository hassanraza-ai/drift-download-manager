use crate::{
    bandwidth::{Bandwidth, TransferBandwidth},
    connection_limit::{ConnectionLimit, Permit},
    header_text,
    http_auth::Challenges,
};
use drift_core::{
    CancellationToken, ConnectionLimits, Error, Result, Validator, check, proxy::ProxySettings,
    validate_url,
};
use http::{HeaderMap, Method, StatusCode, header};
use reqwest::{Client, ClientBuilder, NoProxy, Proxy, redirect::Policy};
use std::{
    collections::{BTreeMap, HashMap},
    num::NonZeroU64,
    sync::{Arc, Mutex, RwLock, Weak},
    time::{Duration, SystemTime},
};
use tokio::sync::OnceCell;
use url::{Origin, Url};

const TIMEOUT: Duration = Duration::from_secs(10);
const PROPFIND_BODY: &str =
    "<propfind xmlns=\"DAV:\"><prop><resourcetype/><getcontentlength/></prop></propfind>";
const MAX_RETRIES: u32 = 3;
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);

pub struct HttpClient {
    client: Arc<RwLock<Client>>,
    site_logins: bool,
    header_profiles: Arc<RwLock<HashMap<Origin, Arc<HeaderProfile>>>>,
    connections: Arc<ConnectionLimit>,
    hosts: Arc<Mutex<Hosts>>,
    bandwidth: TransferBandwidth,
}

struct HeaderProfile {
    key: String,
    headers: OnceCell<HeaderMap>,
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[tokio::test]
    async fn saved_headers_are_exactly_origin_scoped() {
        let client =
            HttpClient::new(ConnectionLimits::default(), &ProxySettings::Direct, None).unwrap();
        let origin = Url::parse("https://example.test").unwrap().origin();
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, "test=session".parse().unwrap());
        client.header_profiles.write().unwrap().insert(
            origin,
            Arc::new(HeaderProfile {
                key: "fixture".into(),
                headers: OnceCell::new_with(Some(headers)),
            }),
        );
        let stop = CancellationToken::new();
        let same = Url::parse("https://example.test:443/download").unwrap();
        assert_eq!(
            client.request_headers(&same, &stop).await.unwrap()[header::COOKIE],
            "test=session"
        );
        for address in [
            "http://example.test/download",
            "https://example.test:8443/download",
            "https://sub.example.test/download",
            "https://different.test/download",
        ] {
            let url = Url::parse(address).unwrap();
            assert!(
                client
                    .request_headers(&url, &stop)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

struct Hosts {
    limit: usize,
    active: HashMap<Origin, Weak<ConnectionLimit>>,
}

impl HttpClient {
    pub fn new(
        limits: ConnectionLimits,
        settings: &ProxySettings,
        bandwidth_limit: Option<NonZeroU64>,
    ) -> Result<Self> {
        Ok(Self::with_client(
            Self::build_client(settings)?,
            limits,
            bandwidth_limit,
            true,
        ))
    }

    pub(crate) fn with_client(
        client: Client,
        limits: ConnectionLimits,
        bandwidth_limit: Option<NonZeroU64>,
        site_logins: bool,
    ) -> Self {
        Self {
            client: Arc::new(RwLock::new(client)),
            site_logins,
            header_profiles: Arc::new(RwLock::new(HashMap::new())),
            bandwidth: TransferBandwidth {
                global: Arc::new(Bandwidth::new(bandwidth_limit)),
                job: None,
            },
            connections: Arc::new(ConnectionLimit::new(limits.global)),
            hosts: Arc::new(Mutex::new(Hosts {
                limit: limits.per_host,
                active: HashMap::new(),
            })),
        }
    }

    pub fn for_download(&self, limit: Option<NonZeroU64>) -> Self {
        Self {
            client: self.client.clone(),
            site_logins: self.site_logins,
            header_profiles: self.header_profiles.clone(),
            connections: self.connections.clone(),
            hosts: self.hosts.clone(),
            bandwidth: TransferBandwidth {
                global: self.bandwidth.global.clone(),
                job: limit.map(|rate| Arc::new(Bandwidth::new(Some(rate)))),
            },
        }
    }

    pub fn build_client(settings: &ProxySettings) -> Result<Client> {
        configure_client(configure_proxy(Client::builder(), settings)?)
    }

    pub fn replace_client(&self, client: Client) {
        *self.client.write().unwrap() = client;
    }

    pub fn set_connection_limits(&self, limits: ConnectionLimits) {
        let mut hosts = self.hosts.lock().unwrap();
        hosts.limit = limits.per_host;
        for host in hosts.active.values().filter_map(Weak::upgrade) {
            host.set(limits.per_host);
        }
        self.connections.set(limits.global);
    }

    pub fn set_bandwidth_limit(&self, limit: Option<NonZeroU64>) {
        self.bandwidth.global.set(limit);
    }

    pub fn set_header_profiles(&self, sites: &BTreeMap<String, String>) {
        *self.header_profiles.write().unwrap() = sites
            .iter()
            .filter_map(|(address, key)| {
                let url = Url::parse(address).ok()?;
                (url.scheme() == "https").then(|| {
                    (
                        url.origin(),
                        Arc::new(HeaderProfile {
                            key: key.clone(),
                            headers: OnceCell::new(),
                        }),
                    )
                })
            })
            .collect();
    }

    async fn request_headers(&self, url: &Url, stop: &CancellationToken) -> Result<HeaderMap> {
        let profile = self
            .header_profiles
            .read()
            .unwrap()
            .get(&url.origin())
            .cloned();
        let Some(profile) = profile else {
            return Ok(HeaderMap::new());
        };
        let headers = profile.headers.get_or_try_init(|| async {
            let key = profile.key.clone();
            tokio::task::spawn_blocking(move || crate::profiles::load(&key))
                .await
                .map_err(|_| Error::Message("Could not read the saved request headers.".into()))?
        });
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err(Error::Paused),
            result = headers => result.cloned(),
        }
    }

    pub async fn request(
        &self,
        url: Url,
        range: Option<(u64, u64)>,
        validator: Option<&Validator>,
        stop: &CancellationToken,
    ) -> Result<(Url, HttpResponse)> {
        self.follow(url, range, validator, stop, false).await
    }

    pub async fn request_same_origin(
        &self,
        url: Url,
        range: Option<(u64, u64)>,
        stop: &CancellationToken,
    ) -> Result<(Url, HttpResponse)> {
        self.follow(url, range, None, stop, true).await
    }

    async fn follow(
        &self,
        mut url: Url,
        range: Option<(u64, u64)>,
        mut validator: Option<&Validator>,
        stop: &CancellationToken,
        same_origin: bool,
    ) -> Result<(Url, HttpResponse)> {
        for _ in 0..=10 {
            let response = self
                .request_with_retry(&url, range, validator, stop)
                .await?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok((url, response));
            }
            let target = redirect_target(&url, response.headers())?;
            if target.origin() != url.origin() {
                if same_origin {
                    return Err(Error::Message(
                        "The media server redirected to a different origin.".into(),
                    ));
                }
                validator = None;
            }
            url = target;
        }
        Err(Error::Message(
            "The server redirected too many times.".into(),
        ))
    }

    pub async fn head(
        &self,
        mut url: Url,
        stop: &CancellationToken,
    ) -> Result<(Url, HttpResponse)> {
        for _ in 0..=10 {
            let response = self.send(Method::HEAD, &url, None, None, stop).await?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok((url, response));
            }
            url = redirect_target(&url, response.headers())?;
        }
        Err(Error::Message(
            "The server redirected too many times.".into(),
        ))
    }

    pub(crate) async fn propfind(
        &self,
        mut url: Url,
        stop: &CancellationToken,
    ) -> Result<(Url, HttpResponse)> {
        for _ in 0..=5 {
            let response = self
                .send(
                    Method::from_bytes(b"PROPFIND").expect("valid WebDAV method"),
                    &url,
                    None,
                    None,
                    stop,
                )
                .await?;
            if !matches!(response.status().as_u16(), 301 | 302 | 307 | 308) {
                return Ok((url, response));
            }
            let next = redirect_target(&url, response.headers())?;
            if url.origin() != next.origin() {
                return Err(Error::Message(
                    "The WebDAV server redirected to a different origin.".into(),
                ));
            }
            url = next;
        }
        Err(Error::Message(
            "The WebDAV server redirected too many times.".into(),
        ))
    }

    pub(crate) async fn request_with_retry(
        &self,
        url: &Url,
        range: Option<(u64, u64)>,
        validator: Option<&Validator>,
        stop: &CancellationToken,
    ) -> Result<HttpResponse> {
        for attempt in 0.. {
            match self.send(Method::GET, url, range, validator, stop).await {
                Ok(response) if retryable_status(response.status()) && attempt < MAX_RETRIES => {
                    let delay = retry_after(response.headers());
                    drop(response);
                    retry_wait(stop, attempt, delay).await?;
                }
                Err(Error::Transient(_)) if attempt < MAX_RETRIES => {
                    retry_wait(stop, attempt, None).await?;
                }
                result => return result,
            }
        }
        unreachable!()
    }

    pub async fn reserve_connection(
        &self,
        url: &Url,
        stop: &CancellationToken,
    ) -> Result<ConnectionPermits> {
        check(stop)?;
        let limit = {
            let mut hosts = self.hosts.lock().unwrap();
            hosts.active.retain(|_, entry| entry.strong_count() != 0);
            let host_limit = hosts.limit;
            let entry = hosts.active.entry(url.origin()).or_default();
            entry.upgrade().unwrap_or_else(|| {
                let limit = Arc::new(ConnectionLimit::new(host_limit));
                *entry = Arc::downgrade(&limit);
                limit
            })
        };
        let host = limit.acquire(stop).await?;
        let connection = self.connections.acquire(stop).await?;
        Ok(ConnectionPermits {
            _host: host,
            _connection: connection,
        })
    }

    pub async fn limit_chunk(&self, bytes: usize, stop: &CancellationToken) -> Result<usize> {
        self.bandwidth.take(bytes, stop).await
    }

    async fn send(
        &self,
        method: Method,
        url: &Url,
        range: Option<(u64, u64)>,
        validator: Option<&Validator>,
        stop: &CancellationToken,
    ) -> Result<HttpResponse> {
        let headers = self.request_headers(url, stop).await?;
        let explicit_auth = headers.contains_key(header::AUTHORIZATION);
        let default_user_agent = !headers.contains_key(header::USER_AGENT);
        let permits = self.reserve_connection(url, stop).await?;
        let webdav = method.as_str() == "PROPFIND";
        let mut request = self
            .client
            .read()
            .unwrap()
            .request(method.clone(), url.clone())
            .headers(headers)
            .header(header::ACCEPT_ENCODING, "identity");
        if default_user_agent {
            request = request.header(
                header::USER_AGENT,
                concat!("Drift/", env!("CARGO_PKG_VERSION")),
            );
        }
        if webdav {
            request = request
                .header("Depth", "1")
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(PROPFIND_BODY);
        }
        if let Some((start, end)) = range {
            request = request.header(header::RANGE, format!("bytes={start}-{end}"));
        }
        if let Some(Validator(_, value)) = validator {
            request = request.header(header::IF_RANGE, value);
        }
        let retry = if self.site_logins && url.scheme() == "https" && !explicit_auth {
            request.try_clone()
        } else {
            None
        };
        let mut response = send_request(request, stop).await?;
        if response.status() == StatusCode::UNAUTHORIZED
            && let Some(retry) = retry
            && let Some(challenges) = Challenges::parse(response.headers())
        {
            let url = url.clone();
            let body = if webdav {
                PROPFIND_BODY.as_bytes()
            } else {
                b""
            };
            let secret = tokio::select! {
                _ = stop.cancelled() => return Err(Error::Paused),
                found = tokio::task::spawn_blocking(move || challenges.authorization(&url, &method, body)) => found,
            };
            if let Ok(Ok(Some(value))) = secret {
                drop(response);
                response = send_request(retry.header(header::AUTHORIZATION, value), stop).await?;
            }
        }
        Ok(HttpResponse {
            response,
            buffered: bytes::Bytes::new(),
            bandwidth: self.bandwidth.clone(),
            _permits: permits,
        })
    }
}

pub struct ConnectionPermits {
    _host: Permit,
    _connection: Permit,
}

pub struct HttpResponse {
    response: reqwest::Response,
    buffered: bytes::Bytes,
    bandwidth: TransferBandwidth,
    _permits: ConnectionPermits,
}

impl HttpResponse {
    pub fn status(&self) -> StatusCode {
        self.response.status()
    }

    pub fn headers(&self) -> &HeaderMap {
        self.response.headers()
    }

    pub async fn chunk(&mut self, stop: &CancellationToken) -> Result<Option<bytes::Bytes>> {
        while self.buffered.is_empty() {
            let incoming = tokio::select! {
                biased;
                _ = stop.cancelled() => return Err(Error::Paused),
                result = self.response.chunk() => result.map_err(|error| {
                    Error::Transient(format!("The connection was interrupted. {}", error.without_url()))
                })?,
            };
            let Some(chunk) = incoming else {
                return Ok(None);
            };
            self.buffered = chunk;
        }
        let count = self.bandwidth.take(self.buffered.len(), stop).await?;
        Ok(Some(self.buffered.split_to(count)))
    }
}

pub(crate) fn configure_client(builder: ClientBuilder) -> Result<Client> {
    builder
        .redirect(Policy::none())
        .referer(false)
        .retry(reqwest::retry::never())
        .connect_timeout(TIMEOUT)
        .read_timeout(TIMEOUT)
        .build()
        .map_err(|error| {
            Error::Message(format!(
                "Could not initialize HTTP. {}",
                error.without_url()
            ))
        })
}

async fn send_request(
    request: reqwest::RequestBuilder,
    stop: &CancellationToken,
) -> Result<reqwest::Response> {
    tokio::select! {
        biased;
        _ = stop.cancelled() => Err(Error::Paused),
        result = request.send() => result.map_err(classify_request_error),
    }
}

fn classify_request_error(error: reqwest::Error) -> Error {
    let permanent = error.is_builder() || error.is_redirect();
    let message = format!("HTTP request failed. {}", error.without_url());
    if permanent {
        Error::Message(message)
    } else {
        Error::Transient(message)
    }
}

pub(crate) fn redirect_target(url: &Url, headers: &HeaderMap) -> Result<Url> {
    header_text(headers, "location")
        .and_then(|target| url.join(target).ok())
        .and_then(|target| validate_url(target.as_str()).ok())
        .ok_or_else(|| Error::Message("The server redirected to an unsupported URL.".into()))
}

fn retryable_status(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = header_text(headers, "retry-after")?;
    value
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
        .or_else(|| {
            let date = httpdate::parse_http_date(value).ok()?;
            Some(date.duration_since(SystemTime::now()).unwrap_or_default())
        })
}

pub async fn retry_wait(
    stop: &CancellationToken,
    attempt: u32,
    server: Option<Duration>,
) -> Result<()> {
    let jitter = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos()
        % 89;
    let backoff = Duration::from_millis(125 * (1_u64 << attempt.min(7)) + u64::from(jitter));
    let delay = server.unwrap_or(backoff).min(MAX_RETRY_WAIT);
    tokio::select! {
        biased;
        _ = stop.cancelled() => Err(Error::Paused),
        _ = tokio::time::sleep(delay) => Ok(()),
    }
}

fn configure_proxy(builder: ClientBuilder, settings: &ProxySettings) -> Result<ClientBuilder> {
    settings.validate()?;
    match settings {
        ProxySettings::System => Ok(builder),
        ProxySettings::Direct => Ok(builder.no_proxy()),
        ProxySettings::Manual { address, bypass } => {
            let proxy = Proxy::all(address.trim())
                .map_err(|error| {
                    Error::Message(format!(
                        "Could not configure the proxy. {}",
                        error.without_url()
                    ))
                })?
                .no_proxy(NoProxy::from_string(bypass));
            Ok(builder.proxy(proxy))
        }
    }
}

// The native host handles a single message in its own process, so its
// availability check gets a standalone runtime and a short total deadline.
pub fn anonymous_download_available(
    url: &Url,
    expected_size: Option<u64>,
    settings: &ProxySettings,
) -> bool {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    runtime.block_on(async {
        let Ok(builder) = configure_proxy(Client::builder(), settings) else {
            return false;
        };
        let Ok(client) = builder
            .timeout(Duration::from_secs(4))
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() > 5 || validate_url(attempt.url().as_str()).is_err() {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .referer(false)
            .build()
        else {
            return false;
        };
        let Ok(response) = client
            .head(url.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
        else {
            return false;
        };
        if response.status() != 200 {
            return false;
        }
        let headers = response.headers();
        let media_type = headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim);
        if media_type.is_some_and(|value| {
            value.eq_ignore_ascii_case("text/html")
                || value.eq_ignore_ascii_case("application/xhtml+xml")
        }) {
            return false;
        }
        let size = headers
            .get("content-length")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        expected_size
            .zip(size)
            .is_none_or(|(expected, actual)| expected == actual)
    })
}
