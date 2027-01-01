//! Isolated client for each explicitly configured public origin. DNS is resolved once and pinned, with no
//! implicit system proxies, redirects, cookies, or credential forwarding.
use anyhow::{Context, Result, ensure};
use drift_http::{RUNTIME, auth::SiteClient};
use reqwest::{
    Client,
    dns::{Addrs, Name, Resolve, Resolving},
};
use std::{
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::Arc,
    time::Duration,
};
use url::Url;

pub struct Response {
    pub code: u16,
    pub mime: String,
    pub location: Option<String>,
    pub retry: Option<u64>,
    pub bytes: Vec<u8>,
    pub(super) spool: Option<super::assets::Spool>,
}
pub type Pending<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response>> + 'a>>;
pub trait Fetch {
    fn pending<'a>(&'a self, url: &'a Url, limit: usize) -> Pending<'a> {
        Box::pin(async move { self.get(url, limit) })
    }
    fn get(&self, url: &Url, limit: usize) -> Result<Response>;
    fn robots(&self, url: &Url, limit: usize) -> Result<Response> {
        self.get(url, limit)
    }
}
pub struct Public<'a> {
    dir: &'a std::path::Path,
    stop: &'a std::sync::atomic::AtomicBool,
    clients: std::collections::HashMap<url::Origin, SiteClient>,
}

fn allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && (18..=19).contains(&b)))
        }
        IpAddr::V6(v) => {
            // Only global unicast. Exclude transition and special-use blocks.
            let [a, b, ..] = v.segments();
            (0x2000..=0x3fff).contains(&a)
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && a != 0x2002
                && (a & 0xfff0) != 0x3ff0
        }
    }
}

// Install a closed resolver instead of an override with a system DNS fallback.
// New connections must use the original, fully validated answer set.
struct Pinned {
    host: String,
    addresses: Vec<SocketAddr>,
}
impl Pinned {
    fn new(host: &str, addresses: Vec<SocketAddr>) -> Result<Self> {
        ensure!(
            !addresses.is_empty() && addresses.iter().all(|addr| allowed(addr.ip())),
            "Refusing a non-public destination"
        );
        Ok(Self {
            host: host.to_owned(),
            addresses,
        })
    }
}
impl Resolve for Pinned {
    fn resolve(&self, name: Name) -> Resolving {
        if !name.as_str().eq_ignore_ascii_case(&self.host) {
            return Box::pin(async { Err("Out-of-scope host".into()) });
        }
        let iter: Addrs = Box::new(self.addresses.clone().into_iter());
        Box::pin(async move { Ok(iter) })
    }
}

impl<'a> Public<'a> {
    pub fn new(
        seed: &Url,
        profile: Option<&str>,
        dir: &'a std::path::Path,
        stop: &'a std::sync::atomic::AtomicBool,
    ) -> Result<Self> {
        let mut public = Self {
            dir,
            stop,
            clients: Default::default(),
        };
        public.add_origin(seed, profile)?;
        Ok(public)
    }

    pub fn add_origin(&mut self, seed: &Url, profile: Option<&str>) -> Result<()> {
        let host = seed
            .host_str()
            .context("Missing host")?
            .trim_matches(['[', ']']);
        let port = seed
            .port_or_known_default()
            .context("Expected HTTP or HTTPS")?;
        ensure!(
            matches!(port, 80 | 443),
            "Only public web ports are supported"
        );
        let resolver = Pinned::new(host, (host, port).to_socket_addrs()?.collect())?;
        let client = Client::builder()
            .dns_resolver(Arc::new(resolver))
            .user_agent("Drift/0.4 (+https://github.com/hassanraza-ai/drift-download-manager)")
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60));
        self.clients
            .insert(seed.origin(), SiteClient::new(seed, client, profile)?);
        Ok(())
    }
}
impl Fetch for Public<'_> {
    fn pending<'a>(&'a self, url: &'a Url, limit: usize) -> Pending<'a> {
        Box::pin(self.fetch(url, limit, false))
    }
    fn get(&self, url: &Url, limit: usize) -> Result<Response> {
        RUNTIME.block_on(self.fetch(url, limit, false))
    }
    fn robots(&self, url: &Url, limit: usize) -> Result<Response> {
        RUNTIME.block_on(self.fetch(url, limit, true))
    }
}
impl Public<'_> {
    async fn fetch(&self, url: &Url, limit: usize, anonymous: bool) -> Result<Response> {
        let deadline = if limit > 64 * 1024 * 1024 { 3600 } else { 60 };
        let cancelled = async {
            while !self.stop.load(std::sync::atomic::Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(deadline),self.download(url,limit,anonymous)) => result?,
            _ = cancelled => anyhow::bail!("Paused"),
        }
    }

    async fn download(&self, url: &Url, limit: usize, anonymous: bool) -> Result<Response> {
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "Out-of-scope request"
        );
        let mut response = self
            .clients
            .get(&url.origin())
            .context("Out-of-scope origin")?
            .get(url, anonymous)
            .await?;
        let header = |key: &str| response.headers().get(key)?.to_str().ok();
        let mime = header("content-type")
            .unwrap_or("application/octet-stream")
            .split(';')
            .next()
            .unwrap()
            .trim()
            .to_ascii_lowercase();
        let location = header("location").map(String::from);
        let retry = header("retry-after").and_then(|s| {
            s.parse::<u64>().ok().or_else(|| {
                httpdate::parse_http_date(s)
                    .ok()?
                    .duration_since(std::time::SystemTime::now())
                    .ok()
                    .map(|d| d.as_secs() + 1)
            })
        });
        let code = response.status().as_u16();
        let mut data = Response {
            code,
            mime,
            location,
            retry,
            bytes: Vec::new(),
            spool: None,
        };
        if code == 200 {
            ensure!(
                header("content-encoding").is_none_or(|v| v.eq_ignore_ascii_case("identity")),
                "Encoded content is not supported"
            );
            ensure!(
                response
                    .content_length()
                    .is_none_or(|n| n <= data.budget(limit) as u64),
                "File exceeds budget"
            );
            while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
                data.append(self.dir, limit, &chunk)?;
            }
        }
        Ok(data)
    }
}

#[test]
fn private_and_transition_addresses_are_refused() {
    for ip in [
        "0.0.0.0",
        "127.0.0.1",
        "169.254.169.254",
        "192.168.1.1",
        "172.17.0.1",
        "100.64.1.1",
        "::1",
        "::ffff:127.0.0.1",
        "fe80::1",
        "fd00::1",
        "2002:7f00:1::",
        "2001:db8::1",
        "224.0.0.1",
    ] {
        assert!(!allowed(ip.parse().unwrap()), "{ip}");
    }
    for url in [
        "http://127.1/",
        "http://[::1]/",
        "http://169.254.169.254/",
        "http://0x7f000001/",
    ] {
        assert!(
            Public::new(
                &Url::parse(url).unwrap(),
                None,
                std::path::Path::new("."),
                &std::sync::atomic::AtomicBool::new(false)
            )
            .is_err()
        );
    }
    assert!(allowed("1.1.1.1".parse().unwrap()));
}

#[test]
fn dns_answers_are_validated_together_and_reused() {
    let host = "site.example";
    let public = ["1.1.1.1:443", "[2606:4700:4700::1111]:443"].map(|a| a.parse().unwrap());
    assert!(Pinned::new(host, vec![]).is_err());
    for ip in [
        "127.0.0.1:443",
        "169.254.169.254:443",
        "[::1]:443",
        "[::ffff:10.0.0.1]:443",
    ] {
        let local = ip.parse().unwrap();
        for mixed in [vec![public[0], local], vec![local, public[1]]] {
            assert!(Pinned::new(host, mixed).is_err());
        }
    }
    let mut answers = public.to_vec();
    let resolver = Pinned::new(host, answers.clone()).unwrap();
    answers.fill("127.0.0.1:443".parse().unwrap());
    assert!(Pinned::new(host, answers).is_err());
    for request in [host, "SITE.EXAMPLE", host] {
        let addresses = RUNTIME
            .block_on(resolver.resolve(request.parse().unwrap()))
            .unwrap();
        assert_eq!(addresses.collect::<Vec<_>>(), public);
    }
    assert!(
        RUNTIME
            .block_on(resolver.resolve("cdn.example".parse().unwrap()))
            .is_err()
    );
}
