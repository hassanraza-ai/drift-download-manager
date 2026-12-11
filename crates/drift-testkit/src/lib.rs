//! Loopback HTTP fixtures for exercising Drift through its real queue and transfer APIs.

use futures_util::stream;
use http_body_util::{BodyExt, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    Request, Response, StatusCode,
    body::{Bytes, Frame, Incoming},
    header,
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use std::{
    convert::Infallible,
    io,
    net::TcpListener,
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
    thread,
    time::Duration,
};
use tokio::sync::oneshot;

pub fn payload() -> Arc<Vec<u8>> {
    static DATA: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
    DATA.get_or_init(|| Arc::new((0..6 * 1024 * 1024 + 71usize).map(payload_byte).collect()))
        .clone()
}

pub fn payload_byte(index: usize) -> u8 {
    ((index ^ (index >> 7)).wrapping_mul(131) & 0xff) as u8
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Ranges,
    Ignore,
    Broken,
    Unknown,
    Truncated,
    ResetOnce,
    ChangeOnFirstSegment,
    SlowFirstRange,
    Generated(usize),
    EncodedRanges,
    StatusOnce(StatusCode, Option<&'static str>),
    Status(StatusCode, Option<&'static str>),
}

#[derive(Clone)]
pub struct Source {
    pub data: Arc<Vec<u8>>,
    pub mode: Mode,
    pub etag: &'static str,
    pub delay: Duration,
}

pub type Requests = Arc<Mutex<Vec<(Option<(usize, usize)>, Option<String>)>>>;

pub struct Server {
    pub url: String,
    pub state: Arc<Mutex<Source>>,
    pub requests: Requests,
    shutdown: Option<oneshot::Sender<()>>,
    listener: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn new(mode: Mode, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(Mutex::new(Source {
            data: match mode {
                Mode::Generated(_) => Arc::default(),
                _ => payload(),
            },
            mode,
            etag: "\"a\"",
            delay,
        }));
        let requests = Requests::default();
        let (stop, mut stopped) = oneshot::channel();
        let (server_state, server_requests) = (state.clone(), requests.clone());
        let listener = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    loop {
                        let (stream, _) = tokio::select! {
                            _ = &mut stopped => break,
                            accepted = listener.accept() => accepted.unwrap(),
                        };
                        let state = server_state.clone();
                        let requests = server_requests.clone();
                        tokio::spawn(async move {
                            let service = service_fn(|request| {
                                let response = respond(request, &state, &requests);
                                async { Ok::<_, Infallible>(response) }
                            });
                            let _ = http1::Builder::new()
                                .keep_alive(false)
                                .serve_connection(TokioIo::new(stream), service)
                                .await;
                        });
                    }
                });
        });
        Self {
            url,
            state,
            requests,
            shutdown: Some(stop),
            listener: Some(listener),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.shutdown.take().unwrap().send(());
        self.listener.take().unwrap().join().unwrap();
    }
}

type ResponseBody = UnsyncBoxBody<Bytes, io::Error>;

fn respond(
    request: Request<Incoming>,
    state: &Mutex<Source>,
    requests: &Requests,
) -> Response<ResponseBody> {
    let headers = request.headers();
    let range: Option<(usize, usize)> = headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|value| value.split_once('-'))
        .and_then(|(start, end)| Some((start.parse().ok()?, end.parse().ok()?)));
    let validator = headers
        .get(header::IF_RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    requests.lock().unwrap().push((range, validator.clone()));

    let mut reply = Response::builder();
    if let Some((status, target)) = match request.uri().path() {
        "/redirect" => Some((StatusCode::FOUND, "/temporary")),
        "/temporary" => Some((StatusCode::TEMPORARY_REDIRECT, "/file")),
        "/loop" => Some((StatusCode::TEMPORARY_REDIRECT, "/loop")),
        "/unsupported" => Some((StatusCode::FOUND, "ftp://example.test/file")),
        _ => None,
    } {
        return reply
            .status(status)
            .header(header::LOCATION, target)
            .body(empty())
            .unwrap();
    }

    let mut source = {
        let mut active = state.lock().unwrap();
        if active.mode == Mode::ChangeOnFirstSegment && validator.is_some() {
            active.mode = Mode::Ranges;
            active.etag = "\"b\"";
            active.data = Arc::new(b"The replacement file".to_vec());
        }
        let source = active.clone();
        if source.mode == Mode::ResetOnce && validator.is_some() {
            active.mode = Mode::Ranges;
        }
        if matches!(source.mode, Mode::StatusOnce(_, _)) {
            active.mode = Mode::Ranges;
        }
        source
    };
    if source.mode == Mode::SlowFirstRange
        && !(range.is_some_and(|(start, _)| start == 0) && validator.is_some())
    {
        source.delay = Duration::ZERO;
    }
    if let Mode::Status(status, retry_after) | Mode::StatusOnce(status, retry_after) = source.mode {
        reply = reply.status(status);
        if let Some(retry_after) = retry_after {
            reply = reply.header(header::RETRY_AFTER, retry_after);
        }
        return reply.body(empty()).unwrap();
    }
    let total = match source.mode {
        Mode::Generated(total) => total,
        _ => source.data.len(),
    };
    let mut body = 0..total;
    let ranges = matches!(
        source.mode,
        Mode::Ranges
            | Mode::Broken
            | Mode::ResetOnce
            | Mode::ChangeOnFirstSegment
            | Mode::SlowFirstRange
            | Mode::EncodedRanges
            | Mode::Generated(_)
    ) && validator
        .as_deref()
        .is_none_or(|value| value == source.etag);
    if let Some((start, mut end)) = range.filter(|_| ranges) {
        if source.mode == Mode::Broken && end > start {
            end -= 1;
        }
        if end >= body.len() || start > end {
            return reply
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .body(empty())
                .unwrap();
        }
        reply = reply.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{}", body.len()),
        );
        if source.mode == Mode::EncodedRanges && validator.is_some() {
            reply = reply.header(header::CONTENT_ENCODING, "gzip");
        }
        body = start..end + 1;
    }

    if source.mode != Mode::Unknown {
        reply = reply.header(header::CONTENT_LENGTH, body.len());
    }
    let reset = match source.mode {
        Mode::Truncated => Some(1234),
        Mode::ResetOnce if validator.is_some() => Some(64 * 1024),
        _ => None,
    };
    reply
        .header(header::ETAG, source.etag)
        .header(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"sample.bin\"",
        )
        .body(payload_body(source, body, reset))
        .unwrap()
}

fn empty() -> ResponseBody {
    StreamBody::new(stream::empty()).boxed_unsync()
}

fn payload_body(source: Source, body: Range<usize>, reset: Option<usize>) -> ResponseBody {
    let delay = if body.len() > 1 {
        source.delay
    } else {
        Duration::ZERO
    };
    let reset_at = reset
        .filter(|limit| *limit < body.len())
        .map(|limit| body.start + limit);
    let end = reset_at.unwrap_or(body.end);

    let body = stream::unfold(
        (Some(body.start), source),
        move |(offset, source)| async move {
            let offset = offset?;
            if offset == end {
                return reset_at.map(|_| {
                    let error =
                        io::Error::new(io::ErrorKind::ConnectionReset, "Injected body reset");
                    (Err(error), (None, source))
                });
            }
            let next = (offset + 64 * 1024).min(end);
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let bytes = match source.mode {
                Mode::Generated(_) => {
                    Bytes::from((offset..next).map(payload_byte).collect::<Vec<_>>())
                }
                _ => Bytes::copy_from_slice(&source.data[offset..next]),
            };
            Some((Ok(Frame::data(bytes)), (Some(next), source)))
        },
    );
    StreamBody::new(body).boxed_unsync()
}
