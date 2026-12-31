//! Opt-in web preview. A dedicated TLS listener exposes only a projection of
//! existing jobs and three queue actions. It never delegates arbitrary paths.
mod auth;
use super::{
    BodyExt, Bytes, Full, Incoming, Infallible, Limited, Reply, Request, Semaphore, State, TokioIo,
    TokioTimer, error, http1, json, reply, response, service_fn, timeout, unavailable, usage,
};
use std::{
    fs, io,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};

pub(crate) fn enroll() -> crate::Result<()> {
    auth::enroll(&drift_engine::queue::data_dir()).map_err(unavailable)
}

#[derive(Default)]
pub(super) struct Options {
    pub enabled: bool,
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    pub host: Option<String>,
    pub port: Option<u16>,
}

struct Dashboard {
    host: String,
    origin: String,
    auth: Mutex<auth::Auth>,
}
pub(super) struct Server {
    listener: TcpListener,
    tls: TlsAcceptor,
    dashboard: Arc<Dashboard>,
}
impl Options {
    pub(super) fn open(self, dir: &Path) -> crate::Result<Option<Server>> {
        if !self.enabled {
            if self.host.is_some()
                || self.port.is_some()
                || self.key.is_some()
                || self.cert.is_some()
            {
                return Err(usage("Web options require --remote."));
            }
            return Ok(None);
        }
        let (Some(cert), Some(key)) = (self.cert, self.key) else {
            return Err(usage(
                "--remote requires --tls-cert FILE and --tls-key FILE.",
            ));
        };
        let name = self
            .host
            .unwrap_or_else(|| "127.0.0.1".into())
            .to_ascii_lowercase();
        if name.len() > 253
            || name.split('.').any(|part| {
                part.is_empty()
                    || part.len() > 63
                    || part.starts_with('-')
                    || part.ends_with('-')
                    || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(usage("Use a DNS name or 127.0.0.1 for --web-host."));
        }
        auth::private(&key).map_err(unavailable)?;
        let certs = CertificateDer::pem_slice_iter(&fs::read(cert).map_err(unavailable)?)
            .collect::<Result<Vec<_>, _>>()
            .map_err(unavailable)?;
        let private = PrivateKeyDer::from_pem_file(key)
            .map_err(|_| unavailable("Cannot read TLS private key."))?;
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, private)
            .map_err(unavailable)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, self.port.unwrap_or(0)))
            .map_err(unavailable)?;
        listener.set_nonblocking(true).map_err(unavailable)?;
        let port = listener.local_addr().map_err(unavailable)?.port();
        let host = if port == 443 {
            name
        } else {
            format!("{name}:{port}")
        };
        let dashboard = Arc::new(Dashboard {
            origin: format!("https://{host}"),
            host,
            auth: Mutex::new(auth::Auth::load(dir).map_err(unavailable)?),
        });
        Ok(Some(Server {
            listener,
            tls: TlsAcceptor::from(Arc::new(config)),
            dashboard,
        }))
    }
}
impl Server {
    pub(super) fn origin(&self) -> &str {
        &self.dashboard.origin
    }
    pub(super) async fn listen(self, state: Arc<State>) -> io::Result<()> {
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        let slots = Arc::new(Semaphore::new(16));
        loop {
            let (socket, peer) = listener.accept().await?;
            if !peer.ip().is_loopback() {
                continue;
            }
            let Ok(slot) = slots.clone().try_acquire_owned() else {
                continue;
            };
            let tls = self.tls.clone();
            let dashboard = self.dashboard.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let _slot = slot;
                let Ok(Ok(stream)) = timeout(Duration::from_secs(5), tls.accept(socket)).await
                else {
                    return;
                };
                let service = service_fn(move |request| {
                    let dashboard = dashboard.clone();
                    let state = state.clone();
                    async move {
                        let mut reply = dashboard.handle(state, request).await;
                        let h = reply.headers_mut();
                        h.insert("content-security-policy","default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'; connect-src 'self'; script-src 'self'; style-src 'self'".parse().unwrap());
                        h.insert("referrer-policy", "same-origin".parse().unwrap());
                        h.insert(
                            "cross-origin-resource-policy",
                            "same-origin".parse().unwrap(),
                        );
                        h.insert("cross-origin-opener-policy", "same-origin".parse().unwrap());
                        h.insert("x-frame-options", "DENY".parse().unwrap());
                        Ok::<_, Infallible>(reply)
                    }
                });
                let connection = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(5))
                    .max_buf_size(16384)
                    .keep_alive(false)
                    .serve_connection(TokioIo::new(stream), service);
                let _ = timeout(Duration::from_secs(15), connection).await;
            });
        }
    }
}
fn one<'a>(h: &'a hyper::HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = h.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}
fn asset(kind: &'static str, bytes: &'static [u8]) -> Reply {
    response(
        200,
        kind,
        Full::new(Bytes::from_static(bytes)).boxed_unsync(),
    )
}
fn session(cookie: &str, csrf: &str) -> Reply {
    let mut reply = reply(200, json!({"csrf":csrf}));
    let expiry = if cookie.is_empty() { "; Max-Age=0" } else { "" };
    reply.headers_mut().insert(
        "set-cookie",
        format!("__Host-Drift={cookie}; Path=/; HttpOnly; Secure; SameSite=Strict{expiry}")
            .parse()
            .unwrap(),
    );
    reply
}

impl Dashboard {
    async fn handle(self: Arc<Self>, state: Arc<State>, request: Request<Incoming>) -> Reply {
        if !state.allowed() {
            return error(429);
        }
        let h = request.headers();
        if request.uri().authority().is_some()
            || request.uri().query().is_some()
            || one(h, "host") != Some(&self.host)
            || h.contains_key("authorization")
        {
            return error(403);
        }
        let path = request.uri().path();
        if request.method() == "GET" {
            return match path {
                "/" => asset("text/html; charset=utf-8", include_bytes!("web/index.html")),
                "/app.js" => asset(
                    "text/javascript; charset=utf-8",
                    include_bytes!("web/app.js"),
                ),
                "/style.css" => asset("text/css; charset=utf-8", include_bytes!("web/style.css")),
                _ => error(404),
            };
        }
        // All dynamic requests, including reads, require a same-origin JSON
        // POST. No CORS, form submissions, bearer tokens or ambient cookies alone.
        if request.method() != "POST"
            || one(h, "origin") != Some(&self.origin)
            || one(h, "content-type") != Some("application/json")
            || (h.contains_key("sec-fetch-site") && one(h, "sec-fetch-site") != Some("same-origin"))
        {
            return error(403);
        }
        if path == "/login" {
            let Ok(Ok(body)) = timeout(
                Duration::from_secs(5),
                Limited::new(request.into_body(), 1024).collect(),
            )
            .await
            else {
                return error(400);
            };
            let Ok(input) = serde_json::from_slice(&body.to_bytes()) else {
                return error(400);
            };
            return tokio::task::spawn_blocking(move || {
                match self.auth.lock().unwrap().login(input) {
                    Ok((cookie, csrf)) => session(&cookie, &csrf),
                    Err(status) => error(status),
                }
            })
            .await
            .unwrap_or_else(|_| error(500));
        }
        let mut cookies = one(h, "cookie")
            .unwrap_or_default()
            .split(';')
            .filter_map(|s| s.trim().strip_prefix("__Host-Drift="));
        let (Some(cookie), None, Some(csrf)) =
            (cookies.next(), cookies.next(), one(h, "x-drift-csrf"))
        else {
            return error(401);
        };
        let cookie = cookie.to_owned();
        let csrf = csrf.to_owned();
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            if !self
                .auth
                .lock()
                .unwrap()
                .authorize(&cookie, &csrf, path == "/logout")
            {
                return error(401);
            }
            match path.as_str() {
                "/logout" => session("", ""),
                "/jobs" => super::route(&state.queue, "GET", "/v1/jobs", &[]),
                _ => {
                    let parts = path.split('/').collect::<Vec<_>>();
                    if let ["", "jobs", id, "pause" | "resume" | "retry"] = parts.as_slice()
                        && uuid::Uuid::parse_str(id).is_ok()
                    {
                        super::route(&state.queue, "POST", &format!("/v1{path}"), &[])
                    } else {
                        error(404)
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| error(500))
    }
}
