//! One Tokio reactor and connection pool shared by the desktop and CLI.
use drift_core::{Error, Network, header_text, validate_url};
use reqwest::{Client, redirect::Policy};
pub use reqwest::{Response, Url, header};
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

fn build_client(network: &Network) -> Result<Client, Error> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(network.connect_seconds.unwrap_or(15)))
        .read_timeout(Duration::from_secs(network.stall_seconds.unwrap_or(30)))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        .user_agent(concat!("Drift/", env!("CARGO_PKG_VERSION")))
        .redirect(Policy::none());
    if let Some(proxy) = &network.proxy {
        let proxy = reqwest::Proxy::all(proxy)
            .map_err(|_| Error::Message("Invalid proxy URL.".into()))?
            .no_proxy(
                network
                    .no_proxy
                    .as_deref()
                    .and_then(reqwest::NoProxy::from_string),
            );
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|_| Error::Message("Could not initialize the HTTP client.".into()))
}

static CLIENT: LazyLock<Result<Client, Error>> =
    LazyLock::new(|| build_client(&Network::default()));
pub fn validate(network: &Network) -> Result<(), Error> {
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
    restrict_origin: bool,
    client: Client,
    origin: Url,
    network: Network,
    next: std::cell::Cell<std::time::Instant>,
}

impl Profile {
    pub fn new(origin: Url, network: &Network) -> Result<Self, Error> {
        validate(network)?;
        let client = if network.proxy.is_none()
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
        Ok(Self {
            client,
            restrict_origin: false,
            origin,
            network: network.clone(),
            next: std::cell::Cell::new(std::time::Instant::now()),
        })
    }

    // One shared pacing clock for all ranges in this transfer. Reserve before
    // waiting so concurrently ready chunks cannot consume the same allowance.
    pub async fn pace(&self, bytes: u64) {
        let rate = self.network.limit;
        if rate == 0 {
            return;
        }
        let now = std::time::Instant::now();
        let deadline = self.next.get().max(now - Duration::from_millis(50))
            + Duration::from_secs_f64(bytes as f64 / rate as f64);
        self.next.set(deadline);
        if deadline > now {
            tokio::time::sleep_until(deadline.into()).await;
        }
    }
}

static GLOBAL: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(16)));
static HOSTS: LazyLock<Mutex<HashMap<String, Weak<Semaphore>>>> = LazyLock::new(Default::default);

pub struct Exchange {
    pub response: Response,
    _host: OwnedSemaphorePermit,
    _global: OwnedSemaphorePermit,
}

fn host_limit(url: &Url) -> Arc<Semaphore> {
    let mut hosts = HOSTS.lock().unwrap();
    let origin = url.origin().ascii_serialization();
    if let Some(limit) = hosts.get(&origin).and_then(Weak::upgrade) {
        return limit;
    }
    hosts.retain(|_, v| v.strong_count() > 0);
    let limit = Arc::new(Semaphore::new(8));
    hosts.insert(origin, Arc::downgrade(&limit));
    limit
}

pub fn head(url: Url, timeout: Duration) -> Result<Exchange, Error> {
    RUNTIME.block_on(async {
        let profile = Profile::new(url.clone(), &Network::default())?;
        tokio::time::timeout(timeout, profile.request(url, true, None, None))
            .await
            .map_err(|_| Error::Message("Check timed out".into()))?
    })
}

impl Profile {
    pub fn same_origin_only(mut self) -> Self {
        self.restrict_origin = true;
        self
    }
    pub async fn request(
        &self,
        mut url: Url,
        head: bool,
        range: Option<(u64, u64)>,
        validator: Option<&str>,
    ) -> Result<Exchange, Error> {
        let client = &self.client;
        let mut same_origin = url.origin() == self.origin.origin();
        for _ in 0..=10 {
            if self.restrict_origin && !same_origin {
                return Err(Error::Message("Redirect outside the media origin.".into()));
            }
            let host = host_limit(&url).acquire_owned().await.unwrap();
            let global = GLOBAL.clone().acquire_owned().await.unwrap();
            let mut req = if head {
                client.head(url.clone())
            } else {
                client.get(url.clone())
            }
            .header(header::ACCEPT_ENCODING, "identity");
            if same_origin {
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
            let response = req.send().await.map_err(|e| {
                let desc = e.without_url().to_string();
                if desc.contains("certificate") {
                    Error::Message(desc)
                } else {
                    Error::Transient(desc, None)
                }
            })?;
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
                401 | 403 | 404 | 407 | 410 => {
                    return Err(Error::Message(format!(
                        "HTTP {code}. Check authorization or refresh the download address."
                    )));
                }
                _ => {
                    return Ok(Exchange {
                        response,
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

    fn mock(listener: TcpListener, response: String) -> std::thread::JoinHandle<String> {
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
        );
        let req = second.join().unwrap();
        assert!(!req.contains("referer:") && !req.contains("my-agent"));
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
