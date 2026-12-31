//! Isolated client for each explicitly configured public origin. DNS is resolved once and pinned, with no
//! implicit system proxies, redirects, cookies, or credential forwarding.
use anyhow::{Context, Result, ensure};
use reqwest::{blocking::Client, redirect::Policy};
use std::{
    io::Read,
    net::{IpAddr, ToSocketAddrs},
    time::Duration,
};
use url::Url;

pub struct Response {
    pub code: u16,
    pub mime: String,
    pub location: Option<String>,
    pub retry: Option<u64>,
    pub bytes: Vec<u8>,
}
pub trait Fetch {
    fn get(&self, url: &Url, limit: usize) -> Result<Response>;
}
pub struct Public {
    clients: std::collections::HashMap<url::Origin, Client>,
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

impl Public {
    pub fn new(seed: &Url) -> Result<Self> {
        let mut public = Self {
            clients: Default::default(),
        };
        public.add_origin(seed)?;
        Ok(public)
    }

    pub fn add_origin(&mut self, seed: &Url) -> Result<()> {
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
        let addresses = (host, port).to_socket_addrs()?.collect::<Vec<_>>();
        ensure!(
            !addresses.is_empty() && addresses.iter().all(|addr| allowed(addr.ip())),
            "Refusing a non-public destination"
        );
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .resolve_to_addrs(host, &addresses)
            .user_agent("Drift/0.4 (+https://github.com/hassanraza-ai/drift-download-manager)")
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()?;
        self.clients.insert(seed.origin(), client);
        Ok(())
    }
}
impl Fetch for Public {
    fn get(&self, url: &Url, limit: usize) -> Result<Response> {
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "Out-of-scope request"
        );
        let response = self
            .clients
            .get(&url.origin())
            .context("Out-of-scope origin")?
            .get(url.clone())
            .header("Accept-Encoding", "identity")
            .send()
            .map_err(|e| e.without_url())?;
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
        let mut bytes = Vec::new();
        if code == 200 {
            ensure!(
                header("content-encoding").is_none_or(|v| v.eq_ignore_ascii_case("identity")),
                "Encoded content is not supported"
            );
            ensure!(
                response.content_length().is_none_or(|n| n <= limit as u64),
                "File exceeds budget"
            );
            response.take(limit as u64 + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= limit, "File exceeds budget");
        }
        Ok(Response {
            code,
            mime,
            location,
            retry,
            bytes,
        })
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
        assert!(Public::new(&Url::parse(url).unwrap()).is_err());
    }
    assert!(allowed("1.1.1.1".parse().unwrap()));
}
