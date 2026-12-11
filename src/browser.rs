//! Linux native messaging host and same-user queue endpoint.

use drift_core::{Action, validate_url};
use drift_engine::EngineHandle as Queue;
use drift_store::data_dir;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use url::Url;

const MAX_MESSAGE: usize = 16 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(6);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Request {
    Ping,
    Check { url: String, size: Option<u64> },
    Reserve { url: String },
    Finish { id: String, start: bool },
    Video { url: String },
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Reply {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn read_frame<T: DeserializeOwned>(mut io: impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    io.read_exact(&mut length)?;
    let length = u32::from_ne_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Message exceeds the size limit",
        ));
    }
    let mut payload = vec![0; length];
    io.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(io::Error::other)
}

fn write_frame(mut io: impl Write, value: &impl Serialize) -> io::Result<()> {
    let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
    if payload.len() > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Message exceeds the size limit",
        ));
    }
    io.write_all(&(payload.len() as u32).to_ne_bytes())?;
    io.write_all(&payload)?;
    io.flush()
}

pub fn run_host() -> io::Result<()> {
    let reply = match read_frame(io::stdin().lock()) {
        Ok(Request::Ping) => Reply {
            ok: true,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            ..Reply::default()
        },
        Ok(Request::Check { url, size }) => Reply {
            ok: validate_url(&url).is_ok_and(|url| can_download(&url, size)),
            ..Reply::default()
        },
        Ok(request) => send_to_desktop(&data_dir(), &request).unwrap_or_default(),
        Err(_) => Reply::default(),
    };
    write_frame(io::stdout().lock(), &reply)
}

fn can_download(url: &Url, expected_size: Option<u64>) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(4)))
        .max_redirects(5)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let Ok(response) = agent
        .head(url.as_str())
        .header("accept-encoding", "identity")
        .call()
    else {
        return false;
    };
    if response.status() != 200 {
        return false;
    }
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

fn send_to_desktop(directory: &Path, request: &Request) -> io::Result<Reply> {
    let socket = directory.join("browser.sock");
    match UnixStream::connect(&socket) {
        Ok(stream) => return exchange(stream, request),
        Err(error) if !matches!(request, Request::Reserve { .. } | Request::Video { .. }) => {
            return Err(error);
        }
        Err(_) => (),
    }

    // Several browser downloads can arrive while the desktop is starting.
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(directory)?;
    let launch_lock = lock_file(directory.join("browser-launch.lock"))?;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut launched = false;
    loop {
        if let Ok(stream) = UnixStream::connect(&socket) {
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
                Command::new(std::env::current_exe()?)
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

fn exchange(mut stream: UnixStream, request: &Request) -> io::Result<Reply> {
    stream.set_read_timeout(Some(IPC_TIMEOUT))?;
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;
    write_frame(&mut stream, request)?;
    read_frame(stream)
}

pub struct Bridge {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Bridge {
    pub fn start(
        directory: &Path,
        queue: Queue,
        repaint: impl Fn() + Send + 'static,
    ) -> io::Result<Self> {
        let socket = directory.join("browser.sock");
        match fs::remove_file(&socket) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::Builder::new()
            .name("drift-browser".into())
            .spawn(move || {
                let mut reservations = HashSet::new();
                while !stopped.load(Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if handle_request(stream, &queue, &mut reservations).unwrap_or(false) {
                                repaint();
                            }
                        }
                        Err(error)
                            if error.kind() == io::ErrorKind::WouldBlock
                                || error.kind() == io::ErrorKind::Interrupted =>
                        {
                            thread::sleep(POLL_INTERVAL)
                        }
                        Err(_) => break,
                    }
                }
                let _ = fs::remove_file(socket);
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn handle_request(
    mut stream: UnixStream,
    queue: &Queue,
    reservations: &mut HashSet<String>,
) -> io::Result<bool> {
    stream.set_read_timeout(Some(IPC_TIMEOUT))?;
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;
    let reply = match read_frame(&mut stream) {
        Ok(Request::Video { url }) => {
            match validate_url(&url).and_then(|url| queue.add_browser_video(url)) {
                Ok(()) => Reply {
                    ok: true,
                    ..Reply::default()
                },
                Err(error) => Reply {
                    error: Some(error.to_string()),
                    ..Reply::default()
                },
            }
        }
        Ok(Request::Reserve { url }) => {
            let id = validate_url(&url)
                .and_then(|url| queue.reserve_browser_download(url))
                .ok();
            if let Some(id) = &id {
                reservations.insert(id.clone());
            }
            Reply {
                ok: id.is_some(),
                id,
                ..Reply::default()
            }
        }
        Ok(Request::Finish { id, start }) if reservations.contains(&id) => {
            let action = if start {
                Action::Resume
            } else {
                Action::Remove
            };
            let ok = queue.action(std::slice::from_ref(&id), action).is_ok();
            if ok {
                reservations.remove(&id);
            }
            Reply {
                ok,
                ..Reply::default()
            }
        }
        _ => Reply::default(),
    };
    write_frame(&mut stream, &reply)?;
    Ok(reply.ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::net::TcpListener;
    use uuid::Uuid;

    #[test]
    fn availability_check_requires_anonymous_file_response() {
        for (status, mime, size, expected) in [
            ("200 OK", "application/zip", 12, true),
            ("200 OK", "text/html; charset=utf-8", 12, false),
            ("200 OK", "application/zip", 7, false),
            ("403 Forbidden", "application/zip", 12, false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url =
                Url::parse(&format!("http://{}/file", listener.local_addr().unwrap())).unwrap();
            let worker = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(IPC_TIMEOUT)).unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                assert!(request.starts_with(b"HEAD /file HTTP/1.1\r\n"));
                write!(stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                ).unwrap();
            });
            assert_eq!(can_download(&url, Some(12)), expected);
            worker.join().unwrap();
        }
    }

    #[test]
    fn desktop_acknowledges_only_a_saved_queue_entry() {
        let root = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
        let queue = Queue::open(&root).unwrap();
        let download_folder = root.join("files");
        queue.configure(&download_folder, 1, 1, true).unwrap();
        let bridge = Bridge::start(&root, queue.clone(), || {}).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!(
            "http://{}/file.zip",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(IPC_TIMEOUT)).unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                )
                .unwrap();
        });
        let reserve = Request::Reserve {
            url: url.to_string(),
        };
        let reply = send_to_desktop(&root, &reserve).unwrap();
        assert!(reply.ok);
        let id = reply.id.unwrap();
        let saved: serde_json::Value = drift_store::read_json(&root.join("queue.json")).unwrap();
        assert_eq!(saved["jobs"][0]["url"], url.as_str());
        assert_eq!(
            saved["jobs"][0]["folder"],
            download_folder.to_str().unwrap()
        );
        assert_eq!(saved["jobs"][0]["status"], "Paused");
        let unwanted = send_to_desktop(&root, &reserve).unwrap().id.unwrap();
        assert!(
            send_to_desktop(
                &root,
                &Request::Finish {
                    id: unwanted,
                    start: false
                }
            )
            .unwrap()
            .ok
        );
        assert_eq!(queue.snapshot().0.len(), 1);
        assert!(
            send_to_desktop(&root, &Request::Finish { id, start: true })
                .unwrap()
                .ok
        );
        server.join().unwrap();
        let deadline = Instant::now() + IPC_TIMEOUT;
        while Instant::now() < deadline && !download_folder.join("file.zip").exists() {
            thread::sleep(POLL_INTERVAL);
        }
        assert_eq!(
            fs::read(download_folder.join("file.zip")).unwrap(),
            b"hello"
        );
        queue.begin_close();
        assert!(!send_to_desktop(&root, &reserve).unwrap().ok);
        drop(bridge);
        assert!(queue.finish_close().unwrap());
        drop(queue);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_messages_are_length_prefixed_and_bounded() {
        let mut buffer = Vec::new();
        write_frame(
            &mut buffer,
            &Reply {
                ok: true,
                ..Reply::default()
            },
        )
        .unwrap();
        let message: Reply = read_frame(Cursor::new(&buffer)).unwrap();
        assert!(message.ok);
        assert_eq!(
            read_frame::<Reply>(&buffer[..5]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(
            read_frame::<Reply>(&(MAX_MESSAGE as u32 + 1).to_ne_bytes()[..])
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
        );
    }
}
