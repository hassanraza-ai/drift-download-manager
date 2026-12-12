use crate::{
    HttpClient, HttpResponse,
    client::{configure_client, redirect_target},
};
use drift_core::{CancellationToken, Error, Result, validate_url};
use reqwest::{
    Client,
    dns::{Addrs, Name, Resolve, Resolving},
};
use std::{io, net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    net::lookup_host,
    sync::Mutex,
    time::{Instant, sleep_until},
};
use url::{Host, Origin, Url};

pub struct SiteClient {
    origin: Origin,
    local: bool,
    delay: Duration,
    next_request: Mutex<Instant>,
    client: HttpClient,
}

impl SiteClient {
    pub fn new(
        url: &Url,
        allow_local: bool,
        delay: Duration,
        use_site_login: bool,
    ) -> Result<Self> {
        let mut builder = Client::builder().no_proxy();
        if !allow_local {
            builder = builder.dns_resolver(Arc::new(PublicDns));
        }
        let client = configure_client(builder)?;
        Ok(Self {
            origin: url.origin(),
            local: allow_local,
            delay,
            next_request: Mutex::new(Instant::now()),
            client: HttpClient::with_client(
                client,
                Default::default(),
                None,
                use_site_login && url.scheme() == "https",
            ),
        })
    }

    pub fn increase_delay(&mut self, delay: Duration) {
        self.delay = self.delay.max(delay);
        if let Some(next) = Instant::now().checked_add(self.delay) {
            *self.next_request.get_mut() = next;
        }
    }

    pub async fn fetch(
        &self,
        mut url: Url,
        mut allowed: impl FnMut(&Url) -> bool,
        stop: &CancellationToken,
    ) -> Result<(Url, HttpResponse)> {
        for _ in 0..=10 {
            url = validate_url(url.as_str())?;
            url.set_fragment(None);
            if url.origin() != self.origin || !allowed(&url) {
                return Err(Error::Message(
                    "The site resource is outside the crawl rules.".into(),
                ));
            }
            if !self.local && !public_host(&url) {
                return Err(Error::Message(
                    "The site address is outside the public internet.".into(),
                ));
            }
            {
                let mut next = self.next_request.lock().await;
                tokio::select! {
                    _ = stop.cancelled() => return Err(Error::Paused),
                    _ = sleep_until(*next) => (),
                }
                *next = Instant::now().checked_add(self.delay).ok_or_else(|| {
                    Error::Message("The site declares an unsupported crawl delay.".into())
                })?;
            }
            let response = self
                .client
                .request_with_retry(&url, None, None, stop)
                .await?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok((url, response));
            }
            url = redirect_target(&url, response.headers())?;
        }
        Err(Error::Message("The site redirected too many times.".into()))
    }
}

struct PublicDns;

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let addresses: Vec<_> = lookup_host((name.as_str(), 0))
                .await?
                .filter(|address| public_ip(address.ip()))
                .collect();
            if addresses.is_empty() {
                return Err(io::Error::other("The site has no public IP address.").into());
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

fn public_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => public_ip(ip.into()),
        Some(Host::Ipv6(ip)) => public_ip(ip.into()),
        Some(Host::Domain(host)) => {
            let host = host.trim_end_matches('.');
            host.contains('.') && !host.ends_with(".localhost") && !host.ends_with(".local")
        }
        None => false,
    }
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => {
            matches!(ip.segments(), [0x2000..=0x3ffe, ..])
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..]
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crawler_dns_excludes_private_and_transition_addresses() {
        for value in [
            "127.0.0.1",
            "192.168.10.1",
            "100.64.1.2",
            "169.254.169.254",
            "0.0.0.0",
            "192.0.2.1",
            "::1",
            "::ffff:10.2.1.1",
            "fd00::12",
            "fe80::1",
            "2002:7f00:0001::1",
        ] {
            assert!(!public_ip(value.parse().unwrap()), "{value}");
        }
        for value in ["1.1.1.1", "2606:4700:4700::1111"] {
            assert!(public_ip(value.parse().unwrap()), "{value}");
        }
    }
}
