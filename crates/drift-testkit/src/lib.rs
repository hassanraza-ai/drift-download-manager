//! Loopback fault server. Raw TCP permits malformed and deliberately truncated HTTP responses.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};
pub fn payload() -> Arc<Vec<u8>> {
    static DATA: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
    DATA.get_or_init(|| {
        Arc::new(
            (0..6 * 1024 * 1024 + 71usize)
                .map(|index| ((index ^ (index >> 7)).wrapping_mul(131) & 0xff) as u8)
                .collect(),
        )
    })
    .clone()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Ranges,
    Ignore,
    Broken,
    Unknown,
    Truncated,
    ResetOnce,
    BusyOnce,
    ServerError,
    LimitedOnce,
    RateLimited,
    GzipRange,
    ShortRange,
    Changed,
    Unauthorized,
    Forbidden,
    NotFound,
    RangeIgnored,
    RedirectLoop,
    Stall,
}

#[derive(Clone)]
pub struct Source {
    pub data: Arc<Vec<u8>>,
    pub mode: Mode,
    pub etag: &'static str,
    pub modified: Option<&'static str>,
    pub delay: Duration,
}

pub type Requests = Arc<Mutex<Vec<(Option<(usize, usize)>, Option<String>)>>>;

/// Mock proxy modes only serve a fixed synthetic target. No traffic is forwarded.
#[derive(Clone, Copy, PartialEq)]
pub enum Transport {
    Direct,
    HttpProxy,
    Socks5,
}

pub struct Server {
    pub url: String,
    pub state: Arc<Mutex<Source>>,
    pub requests: Requests,
    /// Synthetic marker only. Never store actual header values.
    pub saw_private_header: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    listener: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub fn new(mode: Mode, delay: Duration) -> Self {
        Self::listen(TcpListener::bind("127.0.0.1:0").unwrap(), mode, delay)
    }

    pub fn listen(listener: TcpListener, mode: Mode, delay: Duration) -> Self {
        Self::with_transport(listener, mode, delay, Transport::Direct)
    }
    pub fn proxy(mode: Mode, transport: Transport) -> Self {
        Self::with_transport(
            TcpListener::bind("127.0.0.1:0").unwrap(),
            mode,
            Duration::ZERO,
            transport,
        )
    }

    fn with_transport(
        listener: TcpListener,
        mode: Mode,
        delay: Duration,
        transport: Transport,
    ) -> Self {
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(Mutex::new(Source {
            data: payload(),
            modified: None,
            mode,
            etag: "\"a\"",
            delay,
        }));
        let requests = Requests::default();
        let saw_private_header = Arc::new(AtomicBool::new(false));
        let marker = saw_private_header.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let (state_clone, requests_clone, stop_clone) =
            (state.clone(), requests.clone(), stop.clone());
        let listener = thread::spawn(move || {
            while !stop_clone.load(Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let state = state_clone.clone();
                        let requests = requests_clone.clone();
                        let marker = marker.clone();
                        thread::spawn(move || {
                            let _ = respond(stream, &state, &requests, &marker, transport);
                        });
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        });
        Self {
            url,
            state,
            stop,
            requests,
            listener: Some(listener),
            saw_private_header,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        self.listener.take().unwrap().join().unwrap();
    }
}

fn socks5(stream: &mut TcpStream) -> std::io::Result<()> {
    let mut hello = [0; 3];
    stream.read_exact(&mut hello)?;
    if hello != [5, 1, 0] {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    stream.write_all(&[5, 0])?;
    let mut prefix = [0; 5];
    stream.read_exact(&mut prefix)?;
    let host = b"files.invalid";
    if prefix != [5, 1, 0, 3, host.len() as u8] {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut target = [0; 15];
    stream.read_exact(&mut target)?;
    if target[..13] != *host || target[13..] != [0, 80] {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    stream.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
}

fn respond(
    mut stream: TcpStream,
    state: &Mutex<Source>,
    requests: &Requests,
    marker: &AtomicBool,
    transport: Transport,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    if transport == Transport::Socks5 {
        socks5(&mut stream)?;
    }
    let mut reader = BufReader::new(&stream);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let target = first.split_whitespace().nth(1);
    if (transport == Transport::HttpProxy && target != Some("http://files.invalid/file"))
        || (transport == Transport::Socks5 && target != Some("/file"))
    {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut range: Option<(usize, usize)> = None;
    let mut validator = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if (key.eq_ignore_ascii_case("referer") || key.eq_ignore_ascii_case("user-agent"))
                && value.contains("private-fixture")
            {
                marker.store(true, Relaxed);
            }
            if key.eq_ignore_ascii_case("if-range") {
                validator = Some(value.trim().to_owned());
            } else if key.eq_ignore_ascii_case("range") {
                range = value
                    .trim()
                    .strip_prefix("bytes=")
                    .and_then(|range| range.split_once('-'))
                    .and_then(|(start, end)| Some((start.parse().ok()?, end.parse().ok()?)));
            }
        }
    }
    requests.lock().unwrap().push((range, validator.clone()));
    if first.contains(" /redirect ") || first.contains(" /unsupported ") {
        let target = if first.contains(" /redirect ") {
            "/file"
        } else {
            "ftp://example.test/file"
        };
        return write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    let source = state.lock().unwrap().clone();
    let first_request = requests.lock().unwrap().len() == 1;
    let status = match source.mode {
        Mode::BusyOnce if first_request => Some(503),
        Mode::ServerError => Some(500),
        Mode::LimitedOnce if first_request => Some(429),
        Mode::RateLimited => Some(429),
        Mode::Unauthorized => Some(401),
        Mode::Forbidden => Some(403),
        Mode::NotFound => Some(404),
        Mode::RedirectLoop => {
            return write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        Mode::Stall => {
            thread::sleep(source.delay);
            None
        }
        _ => None,
    };
    if let Some(code) = status {
        let seconds = source.delay.as_secs();
        return write!(
            stream,
            "HTTP/1.1 {code} Test\r\nRetry-After: {seconds}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    let allowed = (matches!(
        source.mode,
        Mode::Ranges
            | Mode::Broken
            | Mode::ResetOnce
            | Mode::Changed
            | Mode::GzipRange
            | Mode::ShortRange
    ) || (source.mode == Mode::RangeIgnored && validator.is_none()))
        && validator
            .as_deref()
            .is_none_or(|value| value == source.etag);
    let mut body = source.data.as_slice();
    if let Some((start, mut end)) = range.filter(|_| allowed) {
        if source.mode == Mode::Broken && end > start {
            end -= 1;
        }
        if end >= body.len() {
            return write!(
                stream,
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
        write!(
            stream,
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\n",
            body.len()
        )?;
        body = &body[start..=end];
    } else {
        write!(stream, "HTTP/1.1 200 OK\r\n")?;
    }
    if let Some(modified) = source.modified {
        write!(stream, "Last-Modified: {modified}\r\n")?;
    }
    if source.mode == Mode::GzipRange && validator.is_some() {
        write!(stream, "Content-Encoding: gzip\r\n")?;
    }
    let short_range = source.mode == Mode::ShortRange && validator.is_some();
    if source.mode != Mode::Unknown && !short_range {
        write!(stream, "Content-Length: {}\r\n", body.len())?;
    }
    write!(
        stream,
        "Connection: close\r\nETag: {}\r\nContent-Disposition: attachment; filename=\"sample.bin\"\r\n\r\n",
        if source.mode == Mode::Changed && validator.is_some() {
            "\"changed\""
        } else {
            source.etag
        }
    )?;
    if source.mode == Mode::ResetOnce
        && validator.is_some()
        && requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, v)| v.is_some())
            .count()
            == 1
    {
        body = &body[..body.len().min(131072)];
    }
    if source.mode == Mode::Truncated || short_range {
        body = &body[..body.len().min(1234)];
    }
    for chunk in body.chunks(64 * 1024) {
        stream.write_all(chunk)?;
        if body.len() > 1 {
            thread::sleep(source.delay);
        }
    }
    Ok(())
}
