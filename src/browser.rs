//! Native messaging host and same-user queue handoff.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
use crate::commands::forward_browser as forward;
use drift_core::{Action, validate_url};
use drift_engine::{AddOptions, EngineHandle as Queue};
use drift_http::anonymous_download_available as can_download;
use drift_ipc::{
    BrowserReply as Reply, BrowserRequest as Request, read_browser_frame as read_frame,
    write_browser_frame as write_frame,
};
use drift_store::data_dir;
#[cfg(unix)]
pub(crate) use unix::Bridge;
#[cfg(unix)]
use unix::forward;

use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[cfg(any(unix, test))]
const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(6);
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const MAX_BATCH_LINKS: usize = 100;

pub fn run_host() -> io::Result<()> {
    let reply = match read_frame(io::stdin().lock()) {
        Ok(Request::Ping) => Reply {
            ok: true,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            capabilities: vec!["batch".into(), "hls".into(), "dash".into()],
            ..Reply::default()
        },
        Ok(Request::Check { url, size }) => Reply {
            ok: validate_url(&url).is_ok_and(|url| {
                let proxy = match drift_store::read_settings(&data_dir()) {
                    Ok(settings) => settings.proxy,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Default::default(),
                    Err(_) => return false,
                };
                can_download(&url, size, &proxy)
            }),
            ..Reply::default()
        },
        Ok(request) => send_to_desktop(&data_dir(), &request).unwrap_or_default(),
        Err(_) => Reply::default(),
    };
    write_frame(io::stdout().lock(), &reply)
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
    if let Some(reply) = forward(directory, request)? {
        return Ok(reply);
    }
    if !matches!(
        request,
        Request::Reserve { .. } | Request::Batch { .. } | Request::Video { .. }
    ) {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "Drift is closed",
        ));
    }

    // Several browser downloads can arrive while the desktop is starting.
    let mut folder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        folder.mode(0o700);
    }
    folder.recursive(true).create(directory)?;
    let launch_lock = lock_file(directory.join("browser-launch.lock"))?;
    let deadline = Instant::now() + START_TIMEOUT;
    let mut launched = false;
    loop {
        if let Some(reply) = forward(directory, request)? {
            return Ok(reply);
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

pub(crate) fn execute(
    request: Request,
    queue: &Queue,
    reservations: &mut HashSet<String>,
) -> Reply {
    match request {
        Request::Video { url } => {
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
        Request::Reserve { url } => {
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
        Request::Batch { urls } => {
            let result = if urls.is_empty() || urls.len() > MAX_BATCH_LINKS {
                Err(drift_core::Error::Message(
                    "Select between 1 and 100 links.".into(),
                ))
            } else if urls.iter().any(|url| url.contains(['\r', '\n'])) {
                Err(drift_core::Error::Message(
                    "A selected link is invalid.".into(),
                ))
            } else {
                urls.iter()
                    .try_for_each(|url| validate_url(url).map(|_| ()))
                    .and_then(|()| queue.enqueue(&urls.join("\n"), AddOptions::default()))
            };
            match result {
                Ok(_) => Reply {
                    ok: true,
                    ..Reply::default()
                },
                Err(error) => Reply {
                    error: Some(error.to_string()),
                    ..Reply::default()
                },
            }
        }
        Request::Finish { id, start } if reservations.contains(&id) => {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use url::Url;
    use uuid::Uuid;

    fn start_bridge(directory: &Path, queue: Queue) -> impl Drop {
        #[cfg(unix)]
        return Bridge::start(directory, queue, || {}).unwrap();
        #[cfg(windows)]
        return crate::commands::Server::start(
            directory,
            queue,
            crate::commands::ServerMode::Desktop,
        )
        .unwrap();
    }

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
            assert_eq!(
                can_download(&url, Some(12), &drift_core::proxy::ProxySettings::Direct),
                expected
            );
            worker.join().unwrap();
        }
    }

    #[test]
    fn desktop_acknowledges_only_a_saved_queue_entry() {
        let root = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
        let queue = Queue::open(&root).unwrap();
        let download_folder = root.join("files");
        queue
            .configure(drift_core::Settings {
                folder: download_folder.clone(),
                active: 1,
                connections: 1,
                connection_limits: Default::default(),
                proxy: Default::default(),
                bandwidth_limit: None,
                bandwidth_profiles: Vec::new(),
                collision_policy: Default::default(),
                categories: Vec::new(),
                schedules: Vec::new(),
                watch_clipboard: true,
            })
            .unwrap();
        let bridge = start_bridge(&root, queue.clone());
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
        let saved = drift_store::read_queue_snapshot(&root).unwrap();
        assert_eq!(saved.jobs[0].url, url.as_str());
        assert_eq!(
            saved.jobs[0].folder,
            download_folder.canonicalize().unwrap()
        );
        assert_eq!(saved.jobs[0].status, drift_core::Status::Paused);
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
    fn page_batch_validates_every_link_before_saving_jobs() {
        let root = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
        let queue = Queue::open_idle(&root).unwrap();
        let (_, mut settings, _) = queue.snapshot();
        settings.folder = root.join("files");
        queue.configure(settings).unwrap();
        let bridge = start_bridge(&root, queue.clone());
        let first = "https://example.test/first.zip";
        let second = "https://example.test/second.zip";
        for invalid in [
            vec![String::from(first), "file:///etc/passwd".into()],
            vec![format!("{first}\n{second}")],
            vec![String::from(first); MAX_BATCH_LINKS + 1],
        ] {
            assert!(
                !send_to_desktop(&root, &Request::Batch { urls: invalid })
                    .unwrap()
                    .ok
            );
        }
        assert!(queue.snapshot().0.is_empty());
        let request = Request::Batch {
            urls: vec![first.into(), second.into()],
        };
        assert!(send_to_desktop(&root, &request).unwrap().ok);
        let saved = drift_store::read_queue_snapshot(&root).unwrap();
        assert_eq!(
            saved
                .jobs
                .iter()
                .map(|job| job.url.as_str())
                .collect::<Vec<_>>(),
            [first, second]
        );
        drop(bridge);
        drop(queue);
        fs::remove_dir_all(root).unwrap();
    }
}
