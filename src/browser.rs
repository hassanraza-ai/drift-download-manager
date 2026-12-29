//! Desktop endpoint for native messaging.
use crate::{
    queue::{self, Action, Queue},
    transfer::validate_url,
};
use drift_browser_host::{Reply, Request};
use drift_ipc::{
    local::{Listener, Stream},
    read_frame, write_frame,
};
use std::{
    collections::HashSet,
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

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
        let socket = drift_ipc::local::socket_path(directory, "browser.sock")?;
        let mut listener = Listener::bind(&socket)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::Builder::new()
            .name("drift-browser".into())
            .spawn(move || {
                let mut reservations = HashSet::new();
                while !stopped.load(Relaxed) {
                    match listener.accept() {
                        Ok(stream) => {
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
    mut stream: Stream,
    queue: &Queue,
    reservations: &mut HashSet<String>,
) -> io::Result<bool> {
    drift_ipc::local::check_peer(&stream)?;
    stream.set_read_timeout(Some(IPC_TIMEOUT))?;
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;
    let reply = match read_frame(&mut stream) {
        Ok(Request::Stream {
            url,
            later,
            max_height,
        }) if url.len() <= 8192 && !url.contains(['\r', '\n']) && validate_url(&url).is_ok() => {
            let options = queue::JobOptions {
                stream: true,
                max_height,
                ..Default::default()
            };
            let folder = queue.snapshot().1.folder;
            match queue.enqueue(&url, &folder, later, options) {
                Ok(_) => Reply {
                    ok: true,
                    ..Default::default()
                },
                Err(e) => Reply {
                    error: Some(e.to_string()),
                    ..Default::default()
                },
            }
        }
        Ok(Request::Batch { urls, later })
            if !urls.is_empty()
                && urls.len() <= 500
                && urls.iter().all(|u| {
                    u.len() <= 8192 && validate_url(u).is_ok() && !u.contains(['\n', '\r'])
                }) =>
        {
            let folder = queue.snapshot().1.folder;
            match queue.enqueue(&urls.join("\n"), &folder, later, Default::default()) {
                Ok(_) => Reply {
                    ok: true,
                    ..Default::default()
                },
                Err(e) => Reply {
                    error: Some(e.to_string()),
                    ..Default::default()
                },
            }
        }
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
    use drift_browser_host::send_to_desktop;
    use drift_ipc::MAX_MESSAGE;
    use std::io::{Cursor, Read, Write};
    use std::net::TcpListener;
    use std::{fs, time::Instant};
    use url::Url;
    use uuid::Uuid;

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
        let saved: serde_json::Value =
            serde_json::to_value(crate::transfer::Database::open(&root).unwrap().1).unwrap();
        assert_eq!(saved["jobs"][0]["url"], url.as_str());
        assert_eq!(
            saved["jobs"][0]["folder"],
            download_folder.canonicalize().unwrap().to_str().unwrap()
        );
        assert_eq!(saved["jobs"][0]["status"], "Paused");
        let invalid = Request::Batch {
            urls: vec!["https://example.org/".into(), "file:///etc/passwd".into()],
            later: true,
        };
        assert!(!send_to_desktop(&root, &invalid).unwrap().ok);
        assert_eq!(queue.snapshot().0.len(), 1);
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
        let batch = Request::Batch {
            urls: vec![
                "https://example.test/1".into(),
                "https://example.test/2".into(),
            ],
            later: true,
        };
        assert!(send_to_desktop(&root, &batch).unwrap().ok);
        let jobs = queue.snapshot().0;
        assert_eq!(jobs.len(), 3);
        assert!(jobs[1..].iter().all(|j| j.status == queue::Status::Paused));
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
