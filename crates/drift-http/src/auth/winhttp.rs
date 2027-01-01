//! One synchronous WinHTTP request per worker. WinHTTP owns the connection
//! and its authentication exchange. No tokens are parsed or cached by Drift.
use super::{Credential, Error, Login, Url, enterprise_user, error, invalid};
use bytes::Bytes;
use drift_core::Network;
use http_body::{Body, Frame};
use reqwest::{Request, Response, ResponseBuilderExt};
use std::{
    ffi::c_void,
    io,
    pin::Pin,
    ptr::{null, null_mut},
    task::{Context, Poll},
};
use tokio::sync::{mpsc, oneshot};
use windows_sys::Win32::Networking::WinHttp::*;
use zeroize::Zeroizing;

struct Identity {
    scheme: u32,
    name: Zeroizing<Vec<u16>>,
    password: Zeroizing<Vec<u16>>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

impl Identity {
    fn for_request(login: &Login, request: &Request, network: &Network) -> Result<Self, Error> {
        let url = request.url();
        if url.origin() != login.origin
            || url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(request.method().as_str(), "GET" | "HEAD" | "PROPFIND")
        {
            return Err(invalid());
        }
        if network.pac.is_some()
            || network.proxy.is_some()
            || network.proxy_login.is_some()
            || network.no_proxy.is_some()
        {
            return Err(error(
                "Windows site logins require Windows proxy settings. Remove custom proxy settings to continue.",
            ));
        }
        let (scheme, name, password) = match &login.credential {
            Credential::Ntlm { username, password } => {
                (WINHTTP_AUTH_SCHEME_NTLM, username, password)
            }
            Credential::Negotiate { username, password } => {
                (WINHTTP_AUTH_SCHEME_NEGOTIATE, username, password)
            }
            _ => return Err(invalid()),
        };
        if !enterprise_user(name, password) {
            return Err(invalid());
        }
        Ok(Self {
            scheme,
            name: Zeroizing::new(wide(name)),
            password: Zeroizing::new(wide(password)),
        })
    }
}

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: each successful WinHTTP open is uniquely owned on this thread.
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

fn failed() -> Error {
    let code = io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or_default();
    error(&format!("Windows HTTPS request failed (WinHTTP {code})."))
}

fn check(success: i32) -> Result<(), Error> {
    if success == 0 { Err(failed()) } else { Ok(()) }
}

impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, Error> {
        if raw.is_null() {
            Err(failed())
        } else {
            Ok(Self(raw))
        }
    }

    fn option(&self, option: u32, value: u32) -> Result<(), Error> {
        // SAFETY: only DWORD options are supplied, on a live synchronous handle.
        check(unsafe { WinHttpSetOption(self.0, option, (&raw const value).cast(), 4) })
    }

    fn headers(&self) -> Result<String, Error> {
        let mut buffer = vec![0u16; 64 * 1024];
        let mut bytes = (buffer.len() * 2) as u32;
        // SAFETY: WinHTTP takes a byte count and writes UTF-16 within that bound.
        check(unsafe {
            WinHttpQueryHeaders(
                self.0,
                WINHTTP_QUERY_RAW_HEADERS_CRLF,
                null(),
                buffer.as_mut_ptr().cast(),
                &mut bytes,
                null_mut(),
            )
        })?;
        String::from_utf16(&buffer[..bytes as usize / 2]).map_err(|_| invalid())
    }

    fn exchange(&self, body: &[u8]) -> Result<String, Error> {
        let size = u32::try_from(body.len()).map_err(|_| invalid())?;
        let data = if size == 0 {
            null()
        } else {
            body.as_ptr().cast()
        };
        // SAFETY: synchronous request. The caller keeps the body for the
        // whole exchange including any authentication replay.
        unsafe {
            check(WinHttpSendRequest(self.0, null(), 0, data, size, size, 0))?;
            check(WinHttpReceiveResponse(self.0, null_mut()))?;
        }
        self.headers()
    }

    fn authenticate(&self, identity: &Identity) -> Result<(), Error> {
        let (mut available, mut first, mut target) = (0, 0, 0);
        // SAFETY: the outputs are writable DWORDs and the credential buffers
        // remain live and NUL-terminated through the synchronous exchange.
        unsafe {
            check(WinHttpQueryAuthSchemes(
                self.0,
                &mut available,
                &mut first,
                &mut target,
            ))?;
            if target != WINHTTP_AUTH_TARGET_SERVER || available & identity.scheme == 0 {
                return Err(error(
                    "The site did not offer the selected Windows authentication method.",
                ));
            }
            check(WinHttpSetCredentials(
                self.0,
                target,
                identity.scheme,
                identity.name.as_ptr(),
                identity.password.as_ptr(),
                null_mut(),
            ))
        }
    }
}

fn response_head(raw: &str, url: &Url) -> Result<http::Response<()>, Error> {
    let mut lines = raw.split("\r\n");
    let status = lines
        .next()
        .and_then(|s| s.split_ascii_whitespace().nth(1))
        .and_then(|s| s.parse::<http::StatusCode>().ok())
        .ok_or_else(invalid)?;
    let mut head = http::Response::builder().url(url.clone()).status(status);
    for line in lines.take_while(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        let key = http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
        // The native stack already consumed framing and authentication.
        if !matches!(
            key.as_str(),
            "www-authenticate"
                | "proxy-authenticate"
                | "authentication-info"
                | "set-cookie"
                | "transfer-encoding"
                | "connection"
        ) {
            head = head.header(key, value.trim());
        }
    }
    head.body(()).map_err(|_| invalid())
}

type Chunk = Result<Frame<Bytes>, io::Error>;
struct Stream {
    input: mpsc::Receiver<Chunk>,
    remaining: Option<u64>,
}
impl Body for Stream {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Chunk>> {
        let result = self.input.poll_recv(cx);
        if let (Some(left), Poll::Ready(frame)) = (self.remaining, &result) {
            match frame {
                Some(Ok(data)) => {
                    let size = data.data_ref().map_or(0, |part| part.len() as u64);
                    if size > left {
                        self.remaining = None;
                        return Poll::Ready(Some(Err(io::Error::other("Exceeded Content-Length"))));
                    }
                    self.remaining = Some(left - size);
                }
                None if left > 0 => {
                    self.remaining = None;
                    return Poll::Ready(Some(Err(io::ErrorKind::UnexpectedEof.into())));
                }
                Some(Err(_)) => self.remaining = None,
                _ => (),
            }
        }
        result
    }
    fn size_hint(&self) -> http_body::SizeHint {
        self.remaining
            .map(http_body::SizeHint::with_exact)
            .unwrap_or_default()
    }
}

fn stream_response(
    head: http::Response<()>,
    input: mpsc::Receiver<Chunk>,
    no_body: bool,
) -> Result<Response, Error> {
    let remaining = if no_body || matches!(head.status().as_u16(), 204 | 304) {
        Some(0)
    } else {
        let mut values = head.headers().get_all(http::header::CONTENT_LENGTH).iter();
        let first = values
            .next()
            .map(|v| {
                v.to_str()
                    .ok()
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(invalid)
            })
            .transpose()?;
        if values.next().is_some() {
            return Err(invalid());
        }
        first
    };
    Ok(Response::from(head.map(|()| {
        reqwest::Body::wrap(Stream { input, remaining })
    })))
}

struct Transfer {
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

fn prepare(req: &Request, connect: i32, stall: i32) -> Result<Transfer, Error> {
    let url = req.url();
    let host = wide(url.host_str().ok_or_else(invalid)?);
    let path = wide(&url[url::Position::BeforePath..url::Position::AfterQuery]);
    let verb = wide(req.method().as_str());
    let agent = wide(concat!("Drift/", env!("CARGO_PKG_VERSION")));
    // SAFETY: handles are synchronous and held in request-before-parent
    // drop order. Input buffers are terminated and stay live for each call.
    let transfer = unsafe {
        let session = Handle::new(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        check(WinHttpSetTimeouts(
            session.0, connect, connect, stall, stall,
        ))?;
        let connection = Handle::new(WinHttpConnect(
            session.0,
            host.as_ptr(),
            url.port().unwrap_or(443),
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            verb.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE | WINHTTP_FLAG_ESCAPE_DISABLE_QUERY,
        ))?;
        request.option(
            WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES,
        )?;
        request.option(
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
        )?;
        for (key, value) in req.headers() {
            if !matches!(
                key.as_str(),
                "range"
                    | "if-range"
                    | "accept"
                    | "accept-encoding"
                    | "accept-language"
                    | "referer"
                    | "user-agent"
                    | "depth"
                    | "content-type"
            ) {
                return Err(invalid());
            }
            let line = wide(&format!(
                "{}: {}",
                key,
                value.to_str().map_err(|_| invalid())?
            ));
            check(WinHttpAddRequestHeaders(
                request.0,
                line.as_ptr(),
                (line.len() - 1) as u32,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            ))?;
        }
        Transfer {
            request,
            _connection: connection,
            _session: session,
        }
    };
    Ok(transfer)
}

fn start(
    req: &Request,
    identity: &Identity,
    connect: i32,
    stall: i32,
) -> Result<(Response, Transfer, mpsc::Sender<Chunk>), Error> {
    let url = req.url();
    let transfer = prepare(req, connect, stall)?;
    let body = match req.body() {
        Some(body) => body.as_bytes().ok_or_else(invalid)?,
        None => &[],
    };
    let mut head = response_head(&transfer.request.exchange(body)?, url)?;
    if head.status() == http::StatusCode::UNAUTHORIZED {
        transfer.request.authenticate(identity)?;
        head = response_head(&transfer.request.exchange(body)?, url)?;
    }
    let (chunks, rx) = mpsc::channel(2);
    let response = stream_response(head, rx, req.method() == http::Method::HEAD)?;
    Ok((response, transfer, chunks))
}

pub(super) async fn send(
    req: Request,
    login: &Login,
    network: &Network,
) -> Result<Response, Error> {
    let identity = Identity::for_request(login, &req, network)?;
    let connect = (network.connect_seconds.unwrap_or(15) * 1000) as i32;
    let stall = (network.stall_seconds.unwrap_or(30) * 1000) as i32;
    let (tx, rx) = oneshot::channel();
    tokio::task::spawn_blocking(move || {
        let (response, transfer, chunks) = match start(&req, &identity, connect, stall) {
            Ok(parts) => parts,
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        drop(identity);
        if tx.send(Ok(response)).is_err() || req.method() == http::Method::HEAD {
            return;
        }
        while !chunks.is_closed() {
            let mut buffer = vec![0; 64 * 1024];
            let mut read = 0;
            // SAFETY: this worker alone owns the synchronous request. WinHTTP
            // may fill at most the byte count supplied by this allocation.
            let ok = unsafe {
                WinHttpReadData(
                    transfer.request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut read,
                )
            };
            if ok == 0 {
                let _ = chunks.blocking_send(Err(io::Error::last_os_error()));
                return;
            }
            if read == 0 {
                return;
            }
            buffer.truncate(read as usize);
            if chunks
                .blocking_send(Ok(Frame::data(Bytes::from(buffer))))
                .is_err()
            {
                return;
            }
        }
    });
    rx.await
        .map_err(|_| error("Windows HTTP worker stopped."))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_profile_is_scoped_to_an_https_origin_and_the_requested_scheme() {
        let origin = Url::parse("https://files.invalid/").unwrap();
        let mut login = Login {
            origin: origin.origin(),
            credential: Credential::Ntlm {
                username: r"EXAMPLE\test".into(),
                password: "synthetic".into(),
            },
            session: None,
            prompt: Default::default(),
        };
        let request = |address| Request::new(http::Method::GET, Url::parse(address).unwrap());
        let network = Network::default();
        let req = request("https://files.invalid/file");
        let ident = Identity::for_request(&login, &req, &network).unwrap();
        assert_eq!(ident.scheme, WINHTTP_AUTH_SCHEME_NTLM);
        assert_eq!(ident.name.last(), Some(&0));
        login.credential = Credential::Negotiate {
            username: "name@corp.invalid".into(),
            password: "synthetic".into(),
        };
        assert_eq!(
            Identity::for_request(&login, &req, &network)
                .unwrap()
                .scheme,
            WINHTTP_AUTH_SCHEME_NEGOTIATE
        );
        for url in [
            "https://other.invalid/",
            "https://files.invalid:8443/",
            "http://files.invalid/",
            "https://u@files.invalid/",
        ] {
            assert!(Identity::for_request(&login, &request(url), &network).is_err());
        }
        let custom = Network {
            proxy: Some("http://proxy.invalid".into()),
            ..Default::default()
        };
        assert!(Identity::for_request(&login, &req, &custom).is_err());
    }

    #[test]
    fn winhttp_accepts_scoped_options_and_headers_before_sending() {
        let url = Url::parse("https://files.invalid/a%20b?x=1").unwrap();
        for method in ["HEAD", "GET", "PROPFIND"] {
            let mut req = Request::new(method.parse().unwrap(), url.clone());
            req.headers_mut()
                .insert("accept-encoding", "identity".parse().unwrap());
            req.headers_mut()
                .insert("range", "bytes=3-4".parse().unwrap());
            let _handles = prepare(&req, 1000, 1000).unwrap();
            req.headers_mut()
                .insert("authorization", "test".parse().unwrap());
            assert!(prepare(&req, 1000, 1000).is_err());
        }
    }

    #[test]
    fn native_response_preserves_range_and_redirect_state_without_session_headers() {
        let url = Url::parse("https://files.invalid/file%20name?x=1").unwrap();
        let head = response_head("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-4/5\r\nContent-Length: 2\r\nSet-Cookie: session=example\r\nWWW-Authenticate: Negotiate\r\n\r\n", &url).unwrap();
        let (tx, rx) = mpsc::channel(1);
        tx.try_send(Ok(Frame::data(Bytes::from_static(b"h"))))
            .unwrap();
        drop(tx);
        let response = stream_response(head, rx, false).unwrap();
        assert_eq!(response.content_length(), Some(2));
        assert_eq!(response.url(), &url);
        assert_eq!(response.status(), 206);
        assert_eq!(response.headers()["content-range"], "bytes 3-4/5");
        assert_eq!(response.headers()["content-length"], "2");
        assert!(!response.headers().contains_key("set-cookie"));
        assert!(!response.headers().contains_key("www-authenticate"));
        assert!(crate::RUNTIME.block_on(response.bytes()).is_err());
        let head = response_head("HTTP/1.1 302 Found\r\nLocation: /next\r\n\r\n", &url).unwrap();
        assert_eq!(head.status(), 302);
        assert_eq!(head.headers()["location"], "/next");
        assert!(response_head("invalid\r\n", &url).is_err());
    }
}
