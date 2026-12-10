//! Deterministic loopback fixtures for Drift's transfer integration tests.

use flate2::{Compression, write::GzEncoder};
use hyper::{
    Request, Response, StatusCode,
    body::{Body, Bytes, Frame, Incoming, SizeHint},
    header::{
        ACCEPT_RANGES, ALLOW, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
        HeaderMap, HeaderName, HeaderValue, IF_RANGE, LOCATION, RANGE, RETRY_AFTER,
        WWW_AUTHENTICATE,
    },
    server::conn::http1,
    service::service_fn,
};
use hyper_util::{rt::TokioIo, server::graceful::GracefulShutdown};
use std::{
    collections::HashMap,
    convert::Infallible,
    future::Future,
    io::{self, Write},
    net::{SocketAddr, TcpListener},
    num::NonZeroUsize,
    ops::Range,
    pin::Pin,
    sync::{Arc, Mutex, mpsc},
    task::{Context, Poll},
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{runtime::Builder, sync::oneshot, task::JoinSet, time::Sleep};

const PATH: &str = "/file.bin";
const CHUNK_SIZE: u64 = 64 * 1024;
const MAX_ENCODED_RANGE: u64 = 8 * 1024 * 1024;

/// Configuration for one deterministic object at `/file.bin`.
#[derive(Clone, Debug)]
pub struct FixtureConfig {
    pub size: u64,
    /// Quoted entity tag, optionally prefixed with `W/`.
    pub etag: String,
    pub disconnect: Option<Disconnect>,
}

impl FixtureConfig {
    pub fn new(size: u64) -> Self {
        Self {
            size,
            etag: "\"drift-testkit-v1\"".to_string(),
            disconnect: None,
        }
    }
}

/// End the selected GET early while advertising its full Content-Length.
#[derive(Clone, Copy, Debug)]
pub struct Disconnect {
    /// One-based arrival order including HEAD and other logged requests.
    pub request_number: NonZeroUsize,
    /// Response body bytes sent before disconnecting, relative to the range start.
    pub after_bytes: u64,
}

/// One scripted response adjustment, addressed by the fixture's request log.
#[derive(Clone, Debug)]
pub struct ScriptedFault {
    pub request_number: NonZeroUsize,
    pub action: Fault,
}

#[derive(Clone, Debug)]
pub enum Fault {
    /// Serve the full object even if a range was requested.
    IgnoreRange { omit_etag: bool },
    /// Ignore the Range and send the full object with chunked framing on GET.
    ChunkedFull,
    /// Keep the original Content-Range but send the specified number of bytes
    /// with clean chunked framing.
    ChunkedRange { body_length: u64 },
    /// Replace Content-Range on a 206 while still serving the requested bytes.
    ContentRange(&'static str),
    /// Change or omit the representation validator for this response alone.
    ReplaceEtag(Option<&'static str>),
    /// Return a 302 redirect to a relative or absolute location.
    Redirect { location: String },
    /// Return a 401 with a Basic challenge for the fixture realm.
    Unauthorized,
    /// Return a 429 with Retry-After set to whole seconds.
    TooManyRequests { retry_after_secs: u64 },
    /// Send headers normally and wait before emitting the first body bytes.
    DelayBody(Duration),
    /// Gzip the real bytes of a 206 but retain uncompressed range coordinates.
    /// Ranges over 8 MiB receive 500 to keep fixture memory bounded.
    EncodeRangeGzip,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestRecord {
    pub number: usize,
    pub method: String,
    pub path: String,
    pub range: Option<String>,
    pub if_range: Option<String>,
}

/// An HTTP/1.1 server bound to an ephemeral loopback port. A dedicated runtime
/// lets synchronous and asynchronous tests use the same fixture API.
pub struct Fixture {
    address: SocketAddr,
    state: Arc<State>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl Fixture {
    pub fn spawn(config: FixtureConfig) -> io::Result<Self> {
        Self::spawn_scripted(config, std::iter::empty())
    }

    /// Apply at most one adjustment per one-based request number (including
    /// HEAD). The separately configured disconnect also occupies its number.
    pub fn spawn_scripted(
        config: FixtureConfig,
        script: impl IntoIterator<Item = ScriptedFault>,
    ) -> io::Result<Self> {
        let etag = parse_etag(&config.etag)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid fixture ETag"))?;
        let faults = prepare_script(script, config.disconnect)?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let state = Arc::new(State {
            size: config.size,
            etag,
            disconnect: config.disconnect,
            faults,
            requests: Mutex::new(Vec::new()),
        });
        let (stop, stopped) = oneshot::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let server_state = Arc::clone(&state);
        let worker = thread::Builder::new()
            .name("drift-testkit-http".to_string())
            .spawn(move || {
                let runtime = match Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                runtime.block_on(async move {
                    match tokio::net::TcpListener::from_std(listener) {
                        Ok(listener) => {
                            let _ = ready.send(Ok(()));
                            serve(listener, server_state, stopped).await;
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error));
                        }
                    }
                });
            })?;
        let fixture = Self {
            address,
            state,
            stop: Some(stop),
            worker: Some(worker),
        };
        started
            .recv()
            .map_err(|error| io::Error::new(io::ErrorKind::BrokenPipe, error))??;
        Ok(fixture)
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn url(&self) -> String {
        format!("http://{}{PATH}", self.address)
    }

    pub fn requests(&self) -> Vec<RequestRecord> {
        self.state.requests.lock().unwrap().clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct State {
    size: u64,
    etag: HeaderValue,
    disconnect: Option<Disconnect>,
    faults: HashMap<usize, Fault>,
    requests: Mutex<Vec<RequestRecord>>,
}

fn prepare_script(
    script: impl IntoIterator<Item = ScriptedFault>,
    disconnect: Option<Disconnect>,
) -> io::Result<HashMap<usize, Fault>> {
    let mut faults = HashMap::new();
    for fault in script {
        let header_is_valid = match &fault.action {
            Fault::ContentRange(value) => HeaderValue::from_str(value).is_ok(),
            Fault::ReplaceEtag(Some(value)) => parse_etag(value).is_some(),
            Fault::Redirect { location } => HeaderValue::from_str(location).is_ok(),
            _ => true,
        };
        if !header_is_valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid fixture response header",
            ));
        }
        if disconnect.is_some_and(|item| item.request_number == fault.request_number)
            || faults
                .insert(fault.request_number.get(), fault.action)
                .is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "multiple fixture faults for one request",
            ));
        }
    }
    Ok(faults)
}

async fn serve(
    listener: tokio::net::TcpListener,
    state: Arc<State>,
    mut stopped: oneshot::Receiver<()>,
) {
    let graceful = GracefulShutdown::new();
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            _ = connections.join_next(), if !connections.is_empty() => {},
            incoming = listener.accept() => {
                let Ok((stream, _)) = incoming else {
                    break;
                };
                let state = Arc::clone(&state);
                let watcher = graceful.watcher();
                connections.spawn(async move {
                    let service = service_fn(|request| async {
                        Ok::<_, Infallible>(respond(request, &state))
                    });
                    let connection =
                        http1::Builder::new().serve_connection(TokioIo::new(stream), service);
                    let _ = watcher.watch(connection).await;
                });
            }
        }
    }
    drop(listener);
    // A stalled test client cannot keep the fixture alive indefinitely.
    let _ = tokio::time::timeout(Duration::from_millis(250), graceful.shutdown()).await;
    connections.shutdown().await;
}

fn respond(request: Request<Incoming>, state: &State) -> Response<PayloadBody> {
    let range = single_header(request.headers(), RANGE);
    let if_range = single_header(request.headers(), IF_RANGE);
    let number = {
        let mut log = state.requests.lock().unwrap();
        let number = log.len() + 1;
        log.push(RequestRecord {
            number,
            method: request.method().to_string(),
            path: request.uri().path().to_string(),
            range: range.map(str::to_string),
            if_range: if_range.map(str::to_string),
        });
        number
    };

    if request.uri().path() != PATH {
        return empty_response(StatusCode::NOT_FOUND);
    }
    let head = request.method() == hyper::Method::HEAD;
    if !head && request.method() != hyper::Method::GET {
        let mut response = empty_response(StatusCode::METHOD_NOT_ALLOWED);
        response
            .headers_mut()
            .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
        return response;
    }
    let fault = state.faults.get(&number);
    if let Some(response) = fault.and_then(status_fault) {
        return response;
    }

    let replacement;
    let etag = match fault {
        Some(Fault::IgnoreRange { omit_etag: true }) => None,
        Some(Fault::ReplaceEtag(tag)) => {
            replacement = tag.and_then(parse_etag);
            replacement.as_ref()
        }
        _ => Some(&state.etag),
    };

    let mut status = StatusCode::OK;
    let mut span = 0..state.size;
    let mut content_range = None;
    let chunked_full = !head && matches!(fault, Some(Fault::ChunkedFull));
    if !head
        && !chunked_full
        && !matches!(fault, Some(Fault::IgnoreRange { .. }))
        && if_range_matches(request.headers(), if_range, etag)
    {
        match range.and_then(|value| parse_range(value, state.size)) {
            Some(Ok(part)) => {
                status = StatusCode::PARTIAL_CONTENT;
                content_range = Some(format!(
                    "bytes {}-{}/{}",
                    part.start,
                    part.end - 1,
                    state.size,
                ));
                span = part;
            }
            Some(Err(())) => {
                status = StatusCode::RANGE_NOT_SATISFIABLE;
                content_range = Some(format!("bytes */{}", state.size));
                span = 0..0;
            }
            None => {}
        }
    }
    let mut chunked = chunked_full;
    if status == StatusCode::PARTIAL_CONTENT
        && let Some(Fault::ChunkedRange { body_length }) = fault
    {
        let Some(end) = span.start.checked_add(*body_length) else {
            return empty_response(StatusCode::INTERNAL_SERVER_ERROR);
        };
        span.end = end;
        chunked = true;
    }
    let mut length = span.end - span.start;
    let encoded =
        status == StatusCode::PARTIAL_CONTENT && matches!(fault, Some(Fault::EncodeRangeGzip));
    let mut body = if head {
        PayloadBody::new(0..0)
    } else if encoded {
        match encode_range(span) {
            Ok(body) => {
                length = body.end;
                body
            }
            Err(_) => return empty_response(StatusCode::INTERNAL_SERVER_ERROR),
        }
    } else {
        PayloadBody::new(span)
    };
    if let Some(Fault::DelayBody(delay)) = fault {
        body.timer = Some(Box::pin(tokio::time::sleep(*delay)));
    }
    body.chunked = chunked;
    if !head
        && let Some(disconnect) = state.disconnect
        && disconnect.request_number.get() == number
        && disconnect.after_bytes < length
    {
        body.end = body.cursor + disconnect.after_bytes;
        body.disconnect = true;
    }

    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(etag) = etag {
        headers.insert(ETAG, etag.clone());
    }
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    if !chunked {
        headers.insert(CONTENT_LENGTH, length.into());
    }
    if encoded {
        headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    let content_range = match fault {
        Some(Fault::ContentRange(value)) if status == StatusCode::PARTIAL_CONTENT => Some(*value),
        _ => content_range.as_deref(),
    };
    if let Some(value) = content_range {
        headers.insert(CONTENT_RANGE, HeaderValue::from_str(value).unwrap());
    }
    response
}

fn status_fault(fault: &Fault) -> Option<Response<PayloadBody>> {
    let (status, name, value) = match fault {
        Fault::Redirect { location } => (
            StatusCode::FOUND,
            LOCATION,
            HeaderValue::from_str(location).unwrap(),
        ),
        Fault::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"drift-testkit\""),
        ),
        Fault::TooManyRequests { retry_after_secs } => (
            StatusCode::TOO_MANY_REQUESTS,
            RETRY_AFTER,
            (*retry_after_secs).into(),
        ),
        _ => return None,
    };
    let mut response = empty_response(status);
    response.headers_mut().insert(name, value);
    Some(response)
}

fn encode_range(span: Range<u64>) -> io::Result<PayloadBody> {
    let count = span.end - span.start;
    if count > MAX_ENCODED_RANGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "fixture gzip range exceeds its size limit",
        ));
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&payload(span.start, count as usize))?;
    let encoded = Bytes::from(encoder.finish()?);
    let mut body = PayloadBody::new(0..encoded.len() as u64);
    body.encoded = Some(encoded);
    Ok(body)
}

fn empty_response(status: StatusCode) -> Response<PayloadBody> {
    let mut response = Response::new(PayloadBody::new(0..0));
    *response.status_mut() = status;
    response
}

fn single_header(headers: &HeaderMap, name: HeaderName) -> Option<&str> {
    let all = headers.get_all(name);
    let mut values = all.iter();
    let first = values.next()?;
    if values.next().is_some() {
        return None;
    }
    first.to_str().ok()
}

fn parse_etag(value: &str) -> Option<HeaderValue> {
    let opaque = value
        .strip_prefix("W/")
        .unwrap_or(value)
        .strip_prefix('"')?
        .strip_suffix('"')?;
    if opaque
        .bytes()
        .all(|byte| byte == b'!' || (b'#'..=b'~').contains(&byte) || byte >= 0x80)
    {
        return HeaderValue::from_str(value).ok();
    }
    None
}

fn if_range_matches(
    headers: &HeaderMap,
    if_range: Option<&str>,
    etag: Option<&HeaderValue>,
) -> bool {
    if !headers.contains_key(IF_RANGE) {
        return true;
    }
    if_range.zip(etag).is_some_and(|(value, etag)| {
        !value.starts_with("W/") && value.as_bytes() == etag.as_bytes()
    })
}

/// None means malformed or unsupported; Err means syntactically valid but unsatisfied.
fn parse_range(value: &str, size: u64) -> Option<Result<Range<u64>, ()>> {
    let (unit, range) = value.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (first, last) = range.split_once('-')?;
    if first.is_empty() {
        let suffix = parse_number(last)?;
        return Some(if size == 0 || suffix == 0 {
            Err(())
        } else {
            Ok(size.saturating_sub(suffix)..size)
        });
    }
    let start = parse_number(first)?;
    let end = if last.is_empty() {
        size
    } else {
        let last = parse_number(last)?;
        if last < start {
            return None;
        }
        last.saturating_add(1).min(size)
    };
    Some(if start < size {
        Ok(start..end)
    } else {
        Err(())
    })
}

fn parse_number(value: &str) -> Option<u64> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

/// Expected fixture bytes for any offset. The server generates these in
/// bounded chunks, so large logical objects do not need large allocations.
pub fn payload(offset: u64, length: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(length);
    let mut word_index = offset / 8;
    let mut skip = (offset % 8) as usize;
    while output.len() < length {
        let mut word = word_index.wrapping_add(0x9e3779b97f4a7c15);
        word = (word ^ (word >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        word = (word ^ (word >> 27)).wrapping_mul(0x94d049bb133111eb);
        let bytes = (word ^ (word >> 31)).to_le_bytes();
        let count = (length - output.len()).min(8 - skip);
        output.extend_from_slice(&bytes[skip..skip + count]);
        word_index += 1;
        skip = 0;
    }
    output
}

struct PayloadBody {
    cursor: u64,
    end: u64,
    disconnect: bool,
    chunked: bool,
    encoded: Option<Bytes>,
    timer: Option<Pin<Box<Sleep>>>,
}

impl PayloadBody {
    fn new(span: Range<u64>) -> Self {
        Self {
            cursor: span.start,
            end: span.end,
            disconnect: false,
            chunked: false,
            encoded: None,
            timer: None,
        }
    }
}

impl Body for PayloadBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if self.cursor < self.end {
            if let Some(timer) = self.timer.as_mut() {
                if timer.as_mut().poll(cx).is_pending() {
                    return Poll::Pending;
                }
                self.timer = None;
            }
            let count = (self.end - self.cursor).min(CHUNK_SIZE);
            let bytes = match &self.encoded {
                Some(encoded) => {
                    encoded.slice(self.cursor as usize..(self.cursor + count) as usize)
                }
                None => Bytes::from(payload(self.cursor, count as usize)),
            };
            self.cursor += count;
            return Poll::Ready(Some(Ok(Frame::data(bytes))));
        }
        if self.disconnect {
            // Yield once before returning the body error to let Hyper flush
            // the headers and the selected prefix.
            let flush = self
                .timer
                .get_or_insert_with(|| Box::pin(tokio::time::sleep(Duration::from_millis(1))));
            if flush.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.disconnect = false;
            return Poll::Ready(Some(Err(io::Error::from(io::ErrorKind::ConnectionReset))));
        }
        self.chunked = false;
        Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        self.cursor == self.end && !self.disconnect && !self.chunked
    }

    fn size_hint(&self) -> SizeHint {
        if self.disconnect || self.chunked {
            SizeHint::default()
        } else {
            SizeHint::with_exact(self.end - self.cursor)
        }
    }
}
