//! One Tokio reactor and connection pool shared by the desktop and CLI.
pub mod auth;
pub mod pac;
use drift_core::automation::Limits;
use drift_core::{Error, Network, header_text, validate_url};
use reqwest::{Client, redirect::Policy};
pub use reqwest::{Response, Url, Version, header};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, SystemTime},
};
use tokio::{
    runtime::Runtime,
    sync::{OwnedSemaphorePermit, Semaphore},
};

pub static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(
            std::thread::available_parallelism()
                .map_or(2, usize::from)
                .min(8),
        )
        .enable_all()
        .build()
        .expect("start async runtime")
});

// Leave both address families available to hyper's Happy Eyeballs connector.
// A family-specific local_address would suppress its fallback attempt.
fn client_builder(network: &Network) -> Result<reqwest::ClientBuilder, Error> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(network.connect_seconds.unwrap_or(15)))
        .read_timeout(Duration::from_secs(network.stall_seconds.unwrap_or(30)))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        .user_agent(concat!("Drift/", env!("CARGO_PKG_VERSION")))
        .redirect(Policy::none());
    if let Some(policy) = &network.pac {
        builder = builder.no_proxy().proxy(pac::proxy(policy)?);
    } else if let Some(proxy) = &network.proxy {
        let mut transport = reqwest::Proxy::all(proxy)
            .map_err(|_| Error::Message("Invalid proxy URL.".into()))?
            .no_proxy(
                network
                    .no_proxy
                    .as_deref()
                    .and_then(reqwest::NoProxy::from_string),
            );
        if let Some(name) = &network.proxy_login {
            transport = auth::proxy_login(name, proxy, transport)?;
        }
        builder = builder.proxy(transport);
    }
    Ok(builder)
}

fn build_client(network: &Network) -> Result<Client, Error> {
    client_builder(network)?
        .build()
        .map_err(|_| Error::Message("Could not initialize the HTTP client.".into()))
}

static CLIENT: LazyLock<Result<Client, Error>> =
    LazyLock::new(|| build_client(&Network::default()));
pub fn validate(network: &Network) -> Result<(), Error> {
    if let Some(policy) = &network.pac {
        if network.proxy.is_some() || network.proxy_login.is_some() || network.no_proxy.is_some() {
            return Err(Error::Message(
                "Choose either a PAC policy or manual proxy settings.".into(),
            ));
        }
        pac::validate(policy)?;
    }
    if let Some(name) = &network.login {
        auth::validate_name(name)?;
    }
    if let Some(name) = &network.proxy_login {
        auth::validate_name(name)?;
        if !network
            .proxy
            .as_deref()
            .is_some_and(|value| Url::parse(value).is_ok_and(|u| u.scheme() == "https"))
        {
            return Err(Error::Message(
                "A proxy login requires an explicit HTTPS proxy URL.".into(),
            ));
        }
    }
    if let Some(proxy) = &network.proxy {
        let valid = Url::parse(proxy).is_ok_and(|p| {
            matches!(
                p.scheme(),
                "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
            ) && p.has_host()
                && p.username().is_empty()
                && p.password().is_none()
                && p.port() != Some(0)
                && matches!(p.path(), "" | "/")
                && p.query().is_none()
                && p.fragment().is_none()
        });
        if !valid {
            return Err(Error::Message(
                "Enter a proxy URL without embedded credentials.".into(),
            ));
        }
    } else if network.no_proxy.is_some() {
        return Err(Error::Message(
            "Proxy exceptions require a proxy URL.".into(),
        ));
    }
    if [network.connect_seconds, network.stall_seconds]
        .into_iter()
        .flatten()
        .any(|v| !(1..=3600).contains(&v))
    {
        return Err(Error::Message("Timeout must be 1–3600 seconds.".into()));
    }
    if network.limit != 0 && !(1024..=1 << 30).contains(&network.limit) {
        return Err(Error::Message(
            "Use a rate of 1 KiB/s to 1 GiB/s or zero.".into(),
        ));
    }
    for value in [&network.accept, &network.accept_language]
        .into_iter()
        .flatten()
    {
        if value.trim().is_empty()
            || value.len() > 512
            || !value.is_ascii()
            || value.chars().any(char::is_control)
            || header::HeaderValue::from_str(value).is_err()
        {
            return Err(Error::Message(
                "Invalid Accept or Accept-Language header.".into(),
            ));
        }
    }
    if let Some(s) = &network.referer {
        let url = validate_url(s)?;
        if url.query().is_some() || url.fragment().is_some() {
            return Err(Error::Message(
                "Remove query and fragment from the referrer.".into(),
            ));
        }
    }
    if let Some(s) = &network.user_agent
        && (s.is_empty() || s.len() > 512 || header::HeaderValue::from_str(s).is_err())
    {
        return Err(Error::Message("Invalid user agent.".into()));
    }
    Ok(())
}

pub struct Profile {
    login: Option<auth::Login>,
    group: Arc<Group>,
    restrict_origin: bool,
    client: Client,
    http1: std::cell::OnceCell<Client>,
    origin: Url,
    network: Network,
    next: std::cell::Cell<std::time::Instant>,
    rate_minute: std::cell::Cell<Option<(i64, u64, u64)>>,
}

impl Profile {
    pub fn new(origin: Url, network: &Network) -> Result<Self, Error> {
        validate(network)?;
        network.limits.validate().map_err(Error::Message)?;
        let client = if network.proxy.is_none()
            && network.pac.is_none()
            && network.connect_seconds.is_none()
            && network.stall_seconds.is_none()
        {
            CLIENT
                .as_ref()
                .map_err(|e| Error::Message(e.to_string()))?
                .clone()
        } else {
            build_client(network)?
        };
        let login = network
            .login
            .as_deref()
            .map(|name| auth::Login::load(name, &origin))
            .transpose()?;
        Ok(Self {
            login,
            client,
            http1: Default::default(),
            group: match &network.live {
                Some(live) => Group::shared(
                    Limits {
                        global_kib: 0,
                        ..network.limits
                    },
                    Arc::as_ptr(&live.global_kib) as usize,
                ),
                None => Group::shared(network.limits, 0),
            },
            restrict_origin: false,
            origin,
            network: network.clone(),
            rate_minute: Default::default(),
            next: std::cell::Cell::new(std::time::Instant::now()),
        })
    }

    // One shared pacing clock for all ranges in this transfer. Reserve before
    // waiting so concurrently ready chunks cannot consume the same allowance.
    pub async fn pace(&self, origin: &Url, mut bytes: u64) {
        use std::sync::atomic::Ordering::Relaxed;
        while bytes > 0 {
            let mut limits = self.network.limits;
            let mut job = self.network.limit;
            if let Some(live) = &self.network.live {
                limits.global_kib = live.global_kib.load(Relaxed);
                job = live.job_bps.load(Relaxed);
            }
            if !self.network.rate_profiles.is_empty() {
                let now = drift_core::automation::now();
                let minute = now.as_second().div_euclid(60);
                let base = limits.global_kib;
                limits.global_kib = match self.rate_minute.get() {
                    Some((m, b, rate)) if m == minute && b == base => rate,
                    _ => {
                        let rate = drift_core::automation::scheduled_rate(
                            &self.network.rate_profiles,
                            now,
                            base,
                        );
                        self.rate_minute.set(Some((minute, base, rate)));
                        rate
                    }
                };
            }
            limits.global_kib = tighter(limits.global_kib, SESSION_KIB.load(Relaxed));
            // Keep outstanding reservations short enough for live rate changes.
            let mut portion = bytes;
            if limits.global_kib != 0 {
                portion = portion
                    .min((limits.global_kib * 1024 / limits.global_connections as u64).max(1));
            }
            if let Some((_, rate)) = self.network.live.as_ref().and_then(|r| r.queue.as_ref()) {
                portion = portion.min((rate * 1024 / limits.global_connections as u64).max(1));
            }
            if job != 0 {
                portion = portion.min((job / 32).max(1));
            }
            self.pace_chunk(origin, portion, limits, job).await;
            bytes -= portion;
        }
    }

    async fn pace_chunk(&self, origin: &Url, bytes: u64, limits: Limits, job: u64) {
        let queue = self.network.live.as_ref().and_then(|r| r.queue.as_ref());
        if job == 0 && limits.global_kib == 0 && limits.host_kib == 0 && queue.is_none() {
            return;
        }
        let now = std::time::Instant::now();
        let mut deadline = now;
        if job != 0 {
            let mut next = self.next.get();
            deadline = reserve(&mut next, now, bytes, job);
            self.next.set(next);
        }
        if limits.global_kib != 0 || limits.host_kib != 0 || queue.is_some() {
            let mut clocks = self.group.clocks.lock().unwrap();
            if limits.global_kib != clocks.global_kib {
                clocks.global = now;
                clocks.global_kib = limits.global_kib;
            }
            if limits.global_kib != 0 {
                deadline = deadline.max(reserve(
                    &mut clocks.global,
                    now,
                    bytes,
                    limits.global_kib * 1024,
                ));
            }
            if let Some((name, rate)) = queue {
                deadline = deadline.max(clocks.reserve_queue(name, now, bytes, *rate));
            }
            if limits.host_kib != 0 {
                clocks
                    .hosts
                    .retain(|_, t| *t + Duration::from_millis(50) > now);
                let next = clocks.hosts.entry(budget_key(origin)).or_insert(now);
                deadline = deadline.max(reserve(next, now, bytes, limits.host_kib * 1024));
            }
        }
        if deadline > now {
            tokio::time::sleep_until(deadline.into()).await;
        }
    }
}

fn reserve(
    next: &mut std::time::Instant,
    now: std::time::Instant,
    bytes: u64,
    rate: u64,
) -> std::time::Instant {
    // A short credit window absorbs timer rounding instead of treating
    // every late wakeup as lost throughput. Never accumulate idle credit.
    let floor = now.checked_sub(Duration::from_millis(50)).unwrap_or(now);
    *next = (*next).max(floor) + Duration::from_secs_f64(bytes as f64 / rate as f64);
    *next
}

struct Clocks {
    global_kib: u64,
    global: std::time::Instant,
    hosts: HashMap<String, std::time::Instant>,
    queues: HashMap<String, std::time::Instant>,
}
impl Clocks {
    fn reserve_queue(
        &mut self,
        name: &str,
        now: std::time::Instant,
        bytes: u64,
        kib: u64,
    ) -> std::time::Instant {
        self.queues
            .retain(|_, t| *t + Duration::from_millis(50) > now);
        let next = self.queues.entry(name.to_owned()).or_insert(now);
        reserve(next, now, bytes, kib * 1024)
    }
}
struct Group {
    limits: Limits,
    global: Arc<Semaphore>,
    hosts: Mutex<HashMap<String, Weak<Semaphore>>>,
    clocks: Mutex<Clocks>,
}
impl Group {
    fn shared(limits: Limits, owner: usize) -> Arc<Self> {
        let key = (limits, owner);
        type Groups = Mutex<HashMap<(Limits, usize), Weak<Group>>>;
        static GROUPS: LazyLock<Groups> = LazyLock::new(Default::default);
        let mut groups = GROUPS.lock().unwrap();
        if let Some(group) = groups.get(&key).and_then(Weak::upgrade) {
            return group;
        }
        groups.retain(|_, g| g.strong_count() > 0);
        let group = Arc::new(Self {
            limits,
            global: Arc::new(Semaphore::new(limits.global_connections)),
            hosts: Default::default(),
            clocks: Mutex::new(Clocks {
                global_kib: limits.global_kib,
                global: std::time::Instant::now(),
                hosts: Default::default(),
                queues: Default::default(),
            }),
        });
        groups.insert(key, Arc::downgrade(&group));
        group
    }
    fn host_limit(&self, url: &Url) -> Arc<Semaphore> {
        let mut hosts = self.hosts.lock().unwrap();
        let origin = budget_key(url);
        if let Some(limit) = hosts.get(&origin).and_then(Weak::upgrade) {
            return limit;
        }
        hosts.retain(|_, v| v.strong_count() > 0);
        let limit = Arc::new(Semaphore::new(self.limits.host_connections));
        hosts.insert(origin, Arc::downgrade(&limit));
        limit
    }
}

fn budget_key(url: &Url) -> String {
    format!(
        "{}://{}:{}",
        url.scheme(),
        url.host_str().unwrap_or_default(),
        url.port_or_known_default().unwrap_or(match url.scheme() {
            "sftp" => 22,
            "ftps" => 990,
            "ftpes" => 21,
            _ => 0,
        })
    )
}

pub struct Exchange {
    pub response: Response,
    _group: Arc<Group>,
    _host: OwnedSemaphorePermit,
    _global: OwnedSemaphorePermit,
}

/// Check an anonymous download under one deadline. Only request a byte when
/// the origin explicitly does not implement HEAD. Never retry a login refusal.
pub fn probe_download(url: Url, timeout: Duration) -> Result<Exchange, Error> {
    RUNTIME.block_on(async {
        let profile = Profile::new(url.clone(), &Network::default())?;
        tokio::time::timeout(timeout, async {
            let head = profile.inspect().await?;
            match head.response.status().as_u16() {
                405 | 501 => {
                    drop(head);
                    profile.request(url, false, Some((0, 0)), None).await
                }
                200 => Ok(head),
                _ => Err(Error::Message("No anonymous download available.".into())),
            }
        })
        .await
        .map_err(|_| Error::Message("Check timed out".into()))?
    })
}

impl Profile {
    pub async fn permits(&self, url: &Url) -> (OwnedSemaphorePermit, OwnedSemaphorePermit) {
        let host = self.group.host_limit(url).acquire_owned().await.unwrap();
        let global = self.group.global.clone().acquire_owned().await.unwrap();
        (host, global)
    }
    /// Read a single WebDAV collection. No automatic redirect or credential forwarding.
    pub async fn propfind(&self) -> Result<Vec<u8>, Error> {
        use reqwest::Method;
        validate_url(self.origin.as_str())?;
        let _permits = self.permits(&self.origin).await;
        let req=self.client.request(Method::from_bytes(b"PROPFIND").unwrap(),self.origin.clone())
            .header("Depth","1")
            .header(header::CONTENT_TYPE,"application/xml; charset=utf-8")
            .body(r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:"><prop><resourcetype/><getcontentlength/><getlastmodified/><getetag/></prop></propfind>"#)
            ;
        let mut response = auth::send(
            req,
            &self.origin,
            "PROPFIND",
            self.login.as_ref(),
            Some(&self.network),
        )
        .await?;
        if response.status().as_u16() != 207 {
            return Err(Error::Message(format!(
                "WebDAV returned status {}.",
                response.status().as_u16()
            )));
        }
        let mut body = Vec::new();
        while let Some(bytes) = response
            .chunk()
            .await
            .map_err(|_| Error::Message("Incomplete WebDAV listing.".into()))?
        {
            if body.len() + bytes.len() > 4 * 1024 * 1024 {
                return Err(Error::Message("WebDAV listing exceeds 4 MiB.".into()));
            }
            body.extend_from_slice(&bytes);
        }
        Ok(body)
    }
    pub fn prefer_http1(&self) -> Result<(), Error> {
        if self.http1.get().is_none() {
            let client = client_builder(&self.network)?
                .http1_only()
                .build()
                .map_err(|_| {
                    Error::Message("Could not initialize the HTTP/1.1 fallback.".into())
                })?;
            let _ = self.http1.set(client);
        }
        Ok(())
    }
    pub fn same_origin_only(mut self) -> Self {
        self.restrict_origin = true;
        self
    }
    pub async fn request(
        &self,
        url: Url,
        head: bool,
        range: Option<(u64, u64)>,
        validator: Option<&str>,
    ) -> Result<Exchange, Error> {
        self.exchange(url, head, range, validator, false).await
    }

    /// Return the final HEAD status without turning HTTP failures into retries.
    pub async fn inspect(&self) -> Result<Exchange, Error> {
        self.exchange(self.origin.clone(), true, None, None, true)
            .await
    }

    async fn exchange(
        &self,
        mut url: Url,
        head: bool,
        range: Option<(u64, u64)>,
        validator: Option<&str>,
        inspect: bool,
    ) -> Result<Exchange, Error> {
        let mut same_origin = url.origin() == self.origin.origin();
        for _ in 0..=10 {
            if self.restrict_origin && !same_origin {
                return Err(Error::Message("Redirect outside the media origin.".into()));
            }
            let (host, global) = self.permits(&url).await;
            // Retry only an idempotent GET or HEAD rejected at the protocol
            // layer, once per request. The profile keeps its TLS policy, proxy
            // and origin restrictions. Other downloads keep negotiating h2.
            let response = loop {
                let negotiating = self.http1.get().is_none();
                let client = self.http1.get().unwrap_or(&self.client);
                let mut req = if head {
                    client.head(url.clone())
                } else {
                    client.get(url.clone())
                }
                .header(header::ACCEPT_ENCODING, "identity");
                if same_origin {
                    if let Some(accept) = &self.network.accept {
                        req = req.header(header::ACCEPT, accept);
                    }
                    if let Some(language) = &self.network.accept_language {
                        req = req.header(header::ACCEPT_LANGUAGE, language);
                    }
                    if let Some(ua) = &self.network.user_agent {
                        req = req.header(header::USER_AGENT, ua);
                    }
                    if let Some(referer) = &self.network.referer {
                        req = req.header(header::REFERER, referer);
                    }
                }
                if let Some((start, end)) = range {
                    req = req.header(header::RANGE, format!("bytes={start}-{end}"));
                }
                if let Some(v) = validator {
                    req = req.header(header::IF_RANGE, v);
                }
                let login = if same_origin {
                    self.login.as_ref()
                } else {
                    None
                };
                match auth::send(
                    req,
                    &url,
                    if head { "HEAD" } else { "GET" },
                    login,
                    Some(&self.network),
                )
                .await
                {
                    Ok(response) => break response,
                    Err(e) if negotiating && e.retry_http1() => self.prefer_http1()?,
                    Err(e) => return Err(e.into()),
                }
            };
            let code = response.status().as_u16();
            match code {
                301 | 302 | 303 | 307 | 308 => {
                    url = header_text(response.headers(), "location")
                        .and_then(|s| url.join(s).ok())
                        .and_then(|u| validate_url(u.as_str()).ok())
                        .filter(|u| url.scheme() != "https" || u.scheme() == "https")
                        .ok_or_else(|| {
                            Error::Message("The server redirected to an unsupported URL.".into())
                        })?;
                    same_origin &= url.origin() == self.origin.origin();
                }
                _ if inspect => {
                    return Ok(Exchange {
                        response,
                        _group: self.group.clone(),
                        _host: host,
                        _global: global,
                    });
                }
                408 | 429 | 500 | 502..=504 => {
                    let delay = header_text(response.headers(), "retry-after")
                        .and_then(|s| {
                            s.parse::<u64>().ok().map(Duration::from_secs).or_else(|| {
                                httpdate::parse_http_date(s)
                                    .ok()?
                                    .duration_since(SystemTime::now())
                                    .ok()
                            })
                        })
                        .or_else(|| (code == 429).then_some(Duration::from_secs(30)));
                    return Err(Error::Transient(format!("HTTP {code}"), delay));
                }
                407 => {
                    return Err(Error::Message(
                        "HTTP 407. Check the HTTPS proxy login.".into(),
                    ));
                }
                401 | 403 | 404 | 410 => {
                    return Err(Error::Message(format!(
                        "HTTP {code}. Check authorization or refresh the download address."
                    )));
                }
                _ => {
                    return Ok(Exchange {
                        response,
                        _group: self.group.clone(),
                        _host: host,
                        _global: global,
                    });
                }
            }
        }
        Err(Error::Message(
            "The server redirected too many times.".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn proxy_and_header_validation() {
        for (proxy, allowed) in [
            (None, false),
            (Some("http://proxy.test"), false),
            (Some("socks5://proxy.test"), false),
            (Some("https://proxy.test:8443"), true),
        ] {
            let profile = Network {
                proxy: proxy.map(String::from),
                proxy_login: Some("corporate".into()),
                ..Default::default()
            };
            assert_eq!(validate(&profile).is_ok(), allowed);
        }
        for invalid in [
            "http://user:pw@example.org",
            "ftp://localhost",
            "http://proxy:0",
            "http://proxy/path",
        ] {
            assert!(
                validate(&Network {
                    proxy: Some(invalid.into()),
                    ..Default::default()
                })
                .is_err()
            );
        }
        assert!(
            validate(&Network {
                user_agent: Some("ok\r\nInjected: header".into()),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate(&Network {
                limit: 512,
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate(&Network {
                connect_seconds: Some(0),
                ..Default::default()
            })
            .is_err()
        );
    }

    pub(super) fn mock(listener: TcpListener, response: String) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut req = String::new();
            for line in BufReader::new(&stream).lines() {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                req.push_str(&line);
                req.push('\n');
            }
            write!(
                stream,
                "HTTP/1.1 {response}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            )
            .unwrap();
            req.to_lowercase()
        })
    }

    #[test]
    fn dual_stack_falls_back_in_both_directions_and_keeps_range() {
        for (listen, unavailable) in [("127.0.0.1:0", "::1"), ("[::1]:0", "127.0.0.1")] {
            let listener = TcpListener::bind(listen).unwrap();
            let addr = listener.local_addr().unwrap();
            let port = addr.port();
            let url = Url::parse(&format!("http://dual.test:{port}/data")).unwrap();
            let worker = mock(listener, "206 Partial Content".into());
            let network = Network::default();
            let mut profile = Profile::new(url.clone(), &network).unwrap();
            profile.client = client_builder(&network)
                .unwrap()
                .no_proxy()
                .resolve_to_addrs(
                    "dual.test",
                    &[
                        std::net::SocketAddr::new(unavailable.parse().unwrap(), port),
                        addr,
                    ],
                )
                .build()
                .unwrap();
            RUNTIME.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    profile.request(url, false, Some((0, 7)), None),
                )
                .await
                .unwrap()
                .unwrap();
            });
            let headers = worker.join().unwrap();
            assert!(headers.contains(&format!("host: dual.test:{port}")));
            assert!(headers.contains("range: bytes=0-7"));
        }
    }

    #[test]
    fn cross_origin_redirect_drops_profile_headers() {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/a", a.local_addr().unwrap())).unwrap();
        let redirect = format!(
            "302 Found\r\nLocation: http://{}/b",
            b.local_addr().unwrap()
        );
        let first = mock(a, redirect);
        let second = mock(b, "200 OK".into());
        let network = Network {
            referer: Some("https://private.test/page".into()),
            user_agent: Some("my-agent".into()),
            accept: Some("application/zip".into()),
            accept_language: Some("en-GB".into()),
            ..Default::default()
        };
        RUNTIME.block_on(async {
            Profile::new(url.clone(), &network)
                .unwrap()
                .request(url, false, None, None)
                .await
                .unwrap();
        });
        let req = first.join().unwrap();
        assert!(
            req.contains("referer: https://private.test/page")
                && req.contains("user-agent: my-agent")
                && req.contains("accept: application/zip")
                && req.contains("accept-language: en-gb")
        );
        let req = second.join().unwrap();
        assert!(!req.contains("referer:") && !req.contains("my-agent"));
        assert!(!req.contains("application/zip") && !req.contains("accept-language:"));
    }

    #[test]
    fn socks5h_sends_hostname_and_validated_range_to_local_fixture() {
        use std::io::Read;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("socks5h://{}", listener.local_addr().unwrap());
        // Terminate both protocols here. No network connection to the target.
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut greeting = [0; 3];
            socket.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            socket.write_all(&[5, 0]).unwrap();
            let mut header = [0; 5];
            socket.read_exact(&mut header).unwrap();
            assert_eq!(&header[..4], &[5, 1, 0, 3]);
            let mut target = vec![0; header[4] as usize + 2];
            socket.read_exact(&mut target).unwrap();
            assert_eq!(target, b"origin.invalid\x00\x50");
            socket
                .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
                .unwrap();
            let headers = BufReader::new(&socket)
                .lines()
                .map(|line| line.unwrap())
                .take_while(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .to_lowercase();
            write!(socket,"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 2-4/6\r\nConnection: close\r\nContent-Length: 3\r\n\r\ncde").unwrap();
            headers
        });
        let url = Url::parse("http://origin.invalid/file").unwrap();
        RUNTIME.block_on(async {
            let profile = Profile::new(
                url.clone(),
                &Network {
                    proxy: Some(proxy),
                    ..Default::default()
                },
            )
            .unwrap();
            let exchange = profile
                .request(url, false, Some((2, 4)), Some("\"demo\""))
                .await
                .unwrap();
            assert_eq!(exchange.response.status().as_u16(), 206);
            assert_eq!(&exchange.response.bytes().await.unwrap()[..], b"cde");
        });
        let headers = worker.join().unwrap();
        assert!(headers.starts_with("get /file "));
        assert!(headers.contains("range: bytes=2-4") && headers.contains("if-range: \"demo\""));
    }

    #[test]
    fn configured_proxy_receives_absolute_target() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let worker = mock(listener, "200 OK".into());
        let url = Url::parse("http://origin.invalid/f").unwrap();
        RUNTIME.block_on(async {
            Profile::new(
                url.clone(),
                &Network {
                    proxy: Some(proxy),
                    ..Default::default()
                },
            )
            .unwrap()
            .request(url, false, None, None)
            .await
            .unwrap();
        });
        assert!(
            worker
                .join()
                .unwrap()
                .starts_with("get http://origin.invalid/f ")
        );
    }
}

#[cfg(test)]
mod governor_tests {
    use super::*;

    #[test]
    fn simultaneous_jobs_share_origin_and_global_permits() {
        let limits = Limits {
            global_connections: 48,
            host_connections: 32,
            ..Default::default()
        };
        let same = Url::parse("https://example.test/a").unwrap();
        let other = Url::parse("https://example.test:8443/a").unwrap();
        let jobs = (0..10)
            .map(|_| Group::shared(limits, 0))
            .collect::<Vec<_>>();
        let mut permits = vec![];
        for i in 0..32 {
            let group = &jobs[i % 10];
            permits.push(group.host_limit(&same).try_acquire_owned().unwrap());
            permits.push(group.global.clone().try_acquire_owned().unwrap());
        }
        assert!(jobs[0].host_limit(&same).try_acquire_owned().is_err());
        for i in 0..16 {
            let group = &jobs[i % 10];
            permits.push(group.host_limit(&other).try_acquire_owned().unwrap());
            permits.push(group.global.clone().try_acquire_owned().unwrap());
        }
        assert!(jobs[8].global.clone().try_acquire_owned().is_err());
        drop(permits);
        assert_eq!(jobs[7].host_limit(&same).available_permits(), 32);
        assert_eq!(jobs[8].global.available_permits(), 48);
    }

    #[test]
    fn queue_clock_is_shared_by_name_and_independent_of_other_queues() {
        let first = Group::shared(Limits::default(), 91);
        let second = Group::shared(Limits::default(), 91);
        let now = std::time::Instant::now();
        let schedule = |group: &Group, name| {
            group
                .clocks
                .lock()
                .unwrap()
                .reserve_queue(name, now, 512 * 1024, 1024)
                - now
        };
        assert_eq!(schedule(&first, "Work"), Duration::from_millis(500));
        assert_eq!(schedule(&second, "Media"), Duration::from_millis(500));
        assert_eq!(schedule(&second, "Work"), Duration::from_secs(1));
    }

    #[test]
    fn pacing_preserves_credit_across_timer_rounding() {
        for rate in [100 * 1024u64, 1024 * 1024, 10 * 1024 * 1024] {
            let start = std::time::Instant::now();
            let mut clock = start;
            let mut now = start;
            let mut bytes = 0;
            while bytes < rate * 3 {
                let n = 8192.min(rate * 3 - bytes);
                let deadline = reserve(&mut clock, now, n, rate);
                if deadline > now {
                    now = deadline + Duration::from_millis(1);
                }
                bytes += n;
            }
            assert!((now.duration_since(start).as_secs_f64() - 3.0).abs() < 0.01);
        }
    }
}

// A process-local cap for the desktop. It can only tighten the configured limit.
static SESSION_KIB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn session_cap(kib: u64) {
    SESSION_KIB.store(kib.min(1 << 20), std::sync::atomic::Ordering::Relaxed);
}

fn tighter(a: u64, b: u64) -> u64 {
    if a == 0 || b == 0 { a.max(b) } else { a.min(b) }
}

#[test]
fn temporary_cap_never_overrides_a_lower_scheduled_limit() {
    for (a, b, c) in [
        (0, 0, 0),
        (12, 0, 12),
        (0, 25, 25),
        (12, 25, 12),
        (25, 12, 12),
    ] {
        assert_eq!(tighter(a, b), c);
    }
}
