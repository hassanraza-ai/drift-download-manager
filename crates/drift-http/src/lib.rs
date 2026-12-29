//! One Tokio reactor and connection pool shared by the desktop and CLI.
use drift_core::{Error, header_text, validate_url};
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

static CLIENT: LazyLock<Result<Client, reqwest::Error>> = LazyLock::new(|| {
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        .user_agent(concat!("Drift/", env!("CARGO_PKG_VERSION")))
        .redirect(Policy::none())
        .build()
});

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
        tokio::time::timeout(timeout, request(url, true, None, None))
            .await
            .map_err(|_| Error::Message("Check timed out".into()))?
    })
}

pub async fn request(
    mut url: Url,
    head: bool,
    range: Option<(u64, u64)>,
    validator: Option<&str>,
) -> Result<Exchange, Error> {
    let client = CLIENT
        .as_ref()
        .map_err(|_| Error::Message("Could not initialize the HTTP client".into()))?;
    for _ in 0..=10 {
        let host = host_limit(&url).acquire_owned().await.unwrap();
        let global = GLOBAL.clone().acquire_owned().await.unwrap();
        let mut req = if head {
            client.head(url.clone())
        } else {
            client.get(url.clone())
        }
        .header(header::ACCEPT_ENCODING, "identity");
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
