//! Single-request native messaging host. No desktop or database dependencies.
use drift_core::{data_dir, validate_url};
use drift_ipc::{local::Stream, read_frame, write_frame};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use url::Url;

const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(6);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Hello,
    Open,
    Review {
        url: String,
        referer: String,
        user_agent: String,
    },
    Progress,
    Stream {
        url: String,
        later: bool,
        max_height: Option<u64>,
    },
    Batch {
        urls: Vec<String>,
        later: bool,
    },
    Check {
        url: String,
        size: Option<u64>,
    },
    Reserve {
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        mime: Option<String>,
    },
    Finish {
        id: String,
        start: bool,
    },
    Video {
        url: String,
    },
}

/// Only anonymous counters leave the desktop. Never expose names or addresses.
#[derive(Debug, Deserialize, Serialize)]
pub struct Active {
    pub received: u64,
    pub total: Option<u64>,
    pub bytes_per_second: u64,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<Vec<Active>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_capture: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proto: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caps: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The host runs before the desktop or SQLite opens, including after a
/// reboot. An empty directory is an atomic opt-out marker for this profile.
/// Never remove a file or descend into a directory to undo the opt-out.
pub fn automatic_capture(profile: &Path, change: Option<bool>) -> io::Result<bool> {
    let marker = profile.join("browser-capture.disabled");
    let enabled = match fs::symlink_metadata(&marker) {
        Ok(metadata) if metadata.is_dir() => false,
        Ok(_) => return Err(io::Error::other("Unexpected browser capture marker")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(e) => return Err(e),
    };
    let Some(next) = change.filter(|&requested| requested != enabled) else {
        return Ok(enabled);
    };
    if next {
        fs::remove_dir(marker)?;
    } else {
        let mut directory = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.recursive(true).create(profile)?;
        fs::create_dir(marker)?;
    }
    Ok(next)
}

pub fn run_host() -> io::Result<()> {
    let reply = match read_frame(io::stdin().lock()) {
        Ok(Request::Hello) => Reply {
            ok: true,
            proto: Some(2),
            automatic_capture: Some(automatic_capture(&data_dir(), None).unwrap_or(false)),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            caps: [
                "check",
                "reserve",
                "finish",
                "batch",
                "video",
                "stream",
                "progress",
                "open",
                "review",
                "reserve_mime",
            ]
            .map(String::from)
            .to_vec(),
            ..Default::default()
        },
        Ok(Request::Ping) => Reply {
            ok: true,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            ..Reply::default()
        },
        Ok(Request::Check { .. } | Request::Reserve { .. })
            if !automatic_capture(&data_dir(), None).unwrap_or(false) =>
        {
            Reply::default()
        }
        Ok(Request::Check { url, size }) => Reply {
            ok: url.len() <= 8192
                && !url.contains(['\r', '\n'])
                && validate_url(&url).is_ok_and(|url| can_download(&url, size)),
            ..Reply::default()
        },
        Ok(request) => send_to_desktop(&data_dir(), &request).unwrap_or_default(),
        Err(_) => Reply::default(),
    };
    write_frame(io::stdout().lock(), &reply)
}

fn can_download(url: &Url, expected_size: Option<u64>) -> bool {
    let Ok(exchange) = drift_http::probe_download(url.clone(), Duration::from_secs(4)) else {
        return false;
    };
    let response = exchange.response;
    let headers = response.headers();
    let media_type = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    if media_type.is_some_and(|value| {
        value.eq_ignore_ascii_case("text/html")
            || value.eq_ignore_ascii_case("application/xhtml+xml")
    }) {
        return false;
    }
    let size = headers
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    let size = match response.status().as_u16() {
        200 if !headers.contains_key("content-range") => size,
        206 if size.is_none_or(|n| n == 1) => {
            let Some(total) = headers
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("bytes 0-0/"))
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|&n| n > 0)
            else {
                return false;
            };
            Some(total)
        }
        _ => return false,
    };
    expected_size
        .zip(size)
        .is_none_or(|(expected, actual)| expected == actual)
}

fn lock_file(path: PathBuf) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

pub fn send_to_desktop(directory: &Path, request: &Request) -> io::Result<Reply> {
    let socket = drift_ipc::local::socket_path(directory, "browser.sock")?;
    match Stream::connect(&socket) {
        Ok(stream) => return exchange(stream, request),
        Err(error)
            if !matches!(
                request,
                Request::Open
                    | Request::Review { .. }
                    | Request::Reserve { .. }
                    | Request::Video { .. }
                    | Request::Batch { .. }
                    | Request::Stream { .. }
            ) =>
        {
            return Err(error);
        }
        Err(_) => (),
    }

    // Several browser downloads can arrive while the desktop is starting.
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(true).create(directory)?;
    let launch_lock = lock_file(directory.join("browser-launch.lock"))?;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut launched = false;
    loop {
        if let Ok(stream) = Stream::connect(&socket) {
            return exchange(stream, request);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Drift did not open",
            ));
        }
        if !launched && launch_lock.try_lock().is_ok() {
            launched = true;
            let queue_lock = lock_file(directory.join("queue.lock"))?;
            if queue_lock.try_lock().is_ok() {
                queue_lock.unlock()?;
                Command::new(
                    std::env::current_exe()?
                        .with_file_name(format!("drift{}", std::env::consts::EXE_SUFFIX)),
                )
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            }
            // Retain the launch lock until this host's request finishes.
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn exchange(mut stream: Stream, request: &Request) -> io::Result<Reply> {
    drift_ipc::local::check_peer(&stream)?;
    // A manual batch waits for folder creation and SQLite commit. Keep the
    // automatic capture path short so the browser can retain its own copy.
    let timeout = if matches!(request, Request::Batch { .. }) {
        Duration::from_secs(20)
    } else {
        IPC_TIMEOUT
    };
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;
    write_frame(&mut stream, request)?;
    read_frame(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    #[test]
    fn profile_capture_is_opt_out_and_preserves_unexpected_files() {
        let root = std::env::temp_dir().join(format!("drift-capture-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let profile = root.join("profile");
        let marker = profile.join("browser-capture.disabled");
        assert!(automatic_capture(&profile, None).unwrap());
        assert!(!profile.exists());
        for _ in 0..2 {
            assert!(!automatic_capture(&profile, Some(false)).unwrap());
            assert!(!automatic_capture(&profile, None).unwrap());
            assert!(automatic_capture(&root, None).unwrap());
        }
        fs::write(marker.join("unrelated"), b"keep").unwrap();
        assert!(automatic_capture(&profile, Some(true)).is_err());
        fs::remove_file(marker.join("unrelated")).unwrap();
        assert!(automatic_capture(&profile, Some(true)).unwrap());
        assert!(automatic_capture(&profile, Some(true)).unwrap());
        fs::write(&marker, b"keep").unwrap();
        assert!(automatic_capture(&profile, Some(true)).is_err());
        assert_eq!(fs::read(&marker).unwrap(), b"keep");
        fs::remove_file(marker).unwrap();
        fs::remove_dir(profile).unwrap();
        fs::remove_dir(root).unwrap();
    }

    fn check_fixture(replies: &[String]) -> bool {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/file", listener.local_addr().unwrap())).unwrap();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                for (index, reply) in replies.iter().enumerate() {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream.set_read_timeout(Some(IPC_TIMEOUT)).unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        stream.read_exact(&mut byte).unwrap();
                        request.push(byte[0]);
                    }
                    if index == 0 {
                        assert!(request.starts_with(b"HEAD /file HTTP/1.1\r\n"));
                    } else {
                        assert!(request.starts_with(b"GET /file HTTP/1.1\r\n"));
                        assert!(
                            String::from_utf8(request)
                                .unwrap()
                                .to_ascii_lowercase()
                                .contains("\r\nrange: bytes=0-0\r\n")
                        );
                    }
                    write!(stream, "HTTP/1.1 {reply}\r\nConnection: close\r\n\r\n").unwrap();
                }
            });
            let allowed = can_download(&url, Some(12));
            // Wake the listener if the host unexpectedly skipped a request.
            if !server.is_finished() {
                let _ = std::net::TcpStream::connect(listener.local_addr().unwrap());
            }
            server.join().unwrap();
            allowed
        })
    }

    #[test]
    fn availability_check_requires_anonymous_file_response() {
        for (status, mime, size, expected) in [
            ("200 OK", "application/zip", 12, true),
            ("200 OK", "text/html; charset=utf-8", 12, false),
            ("200 OK", "application/zip", 7, false),
            ("403 Forbidden", "application/zip", 12, false),
            ("401 Unauthorized", "application/zip", 12, false),
        ] {
            let reply = format!("{status}\r\nContent-Type: {mime}\r\nContent-Length: {size}");
            assert_eq!(check_fixture(&[reply]), expected);
        }
    }

    #[test]
    fn unsupported_head_checks_the_total_and_rejects_login_pages() {
        for (status, headers, allowed) in [
            (
                "405 Method Not Allowed",
                "206 Partial Content\r\nContent-Range: bytes 0-0/12\r\nContent-Length: 1",
                true,
            ),
            ("501 Not Implemented", "200 OK\r\nContent-Length: 12", true),
            (
                "405 Method Not Allowed",
                "206 Partial Content\r\nContent-Range: bytes 0-0/13",
                false,
            ),
            (
                "405 Method Not Allowed",
                "206 Partial Content\r\nContent-Range: bytes 1-1/12",
                false,
            ),
            (
                "405 Method Not Allowed",
                "206 Partial Content\r\nContent-Length: 1",
                false,
            ),
            (
                "405 Method Not Allowed",
                "200 OK\r\nContent-Type: text/html",
                false,
            ),
            ("405 Method Not Allowed", "403 Forbidden", false),
        ] {
            assert_eq!(
                check_fixture(&[status.into(), headers.into()]),
                allowed,
                "{headers}"
            );
        }
    }
}
