//! Desktop endpoint for native messaging.
use crate::{
    queue::{self, Queue},
    transfer::validate_url,
};
use drift_browser_host::{Reply, Request};
use drift_ipc::{
    local::{Listener, Stream},
    read_frame, write_frame,
};
use drift_platform::Launch;
use std::sync::mpsc::SyncSender;
use std::{
    collections::VecDeque,
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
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
        reviews: SyncSender<Launch>,
        repaint: impl Fn(bool) + Send + 'static,
    ) -> io::Result<Self> {
        let socket = drift_ipc::local::socket_path(directory, "browser.sock")?;
        let mut listener = Listener::bind(&socket)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::Builder::new()
            .name("drift-browser".into())
            .spawn(move || {
                let mut reservations = VecDeque::new();
                while !stopped.load(Relaxed) {
                    match listener.accept() {
                        Ok(stream) => {
                            if let Ok(Some(focus)) =
                                handle_request(stream, &queue, &mut reservations, &reviews)
                            {
                                repaint(focus);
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
    reservations: &mut VecDeque<Instant>,
    reviews: &SyncSender<Launch>,
) -> io::Result<Option<bool>> {
    drift_ipc::local::check_peer(&stream)?;
    stream.set_read_timeout(Some(IPC_TIMEOUT))?;
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;
    let mut focus = false;
    let reply = match read_frame(&mut stream) {
        Ok(Request::Open) => {
            focus = true;
            Reply {
                ok: true,
                ..Default::default()
            }
        }
        Ok(Request::Review {
            url,
            referer,
            user_agent,
        }) => {
            // Accept only one direct link and its own HTTPS origin. The
            // extension cannot select a login or start work through this verb.
            let valid = url.len() <= 8192
                && url.trim() == url
                && (1..=512).contains(&user_agent.len())
                && !user_agent.trim().is_empty()
                && user_agent.bytes().all(|b| (32..=126).contains(&b))
                && validate_url(&url).is_ok_and(|target| {
                    let path = target.path().to_ascii_lowercase();
                    target.scheme() == "https"
                        && target.fragment().is_none()
                        && !path.ends_with(".m3u8")
                        && !path.ends_with(".mpd")
                        && !crate::video::youtube_host(&target)
                        && referer == format!("{}/", target.origin().ascii_serialization())
                });
            focus = valid
                && reviews
                    .try_send(Launch::BrowserReview {
                        url,
                        referer,
                        user_agent,
                    })
                    .is_ok();
            Reply {
                ok: focus,
                ..Reply::default()
            }
        }
        Ok(Request::Progress) => {
            let active = queue
                .active_transfers()
                .into_iter()
                .map(
                    |(received, total, bytes_per_second)| drift_browser_host::Active {
                        received,
                        total,
                        bytes_per_second,
                    },
                )
                .collect();
            write_frame(
                &mut stream,
                &Reply {
                    ok: true,
                    active: Some(active),
                    ..Default::default()
                },
            )?;
            return Ok(None);
        }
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
        Ok(Request::Video { url }) if url.len() <= 8192 && !url.contains(['\r', '\n']) => {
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
        Ok(Request::Reserve { url, mime }) if url.len() <= 8192 && !url.contains(['\r', '\n']) => {
            let now = Instant::now();
            while reservations
                .front()
                .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1))
            {
                reservations.pop_front();
            }
            if reservations.len() >= 20 {
                Reply::default()
            } else {
                reservations.push_back(now);
                let id = validate_url(&url)
                    .and_then(|url| queue.reserve_browser_item(url, mime))
                    .ok();
                Reply {
                    ok: id.is_some(),
                    id,
                    ..Default::default()
                }
            }
        }
        Ok(Request::Finish { id, start }) => {
            let ok = queue.finish_browser_download(id, start).unwrap_or(false);
            Reply {
                ok,
                ..Default::default()
            }
        }
        _ => Reply::default(),
    };
    if let Err(error) = write_frame(&mut stream, &reply) {
        if let Some(id) = reply.id {
            let _ = queue.finish_browser_download(id, false);
        }
        return Err(error);
    }
    Ok(reply.ok.then_some(focus))
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_browser_host::send_to_desktop;
    use drift_ipc::MAX_MESSAGE;
    use std::fs;
    use std::io::{Cursor, Read, Write};
    use std::net::TcpListener;
    use url::Url;
    use uuid::Uuid;

    #[test]
    fn desktop_acknowledges_only_a_saved_queue_entry() {
        let root = std::env::temp_dir().join(Uuid::new_v4().simple().to_string());
        let queue = Queue::open(&root).unwrap();
        let download_folder = root.join("files");
        queue.configure(&download_folder, 1, 1, true).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (reviews, pending) = std::sync::mpsc::sync_channel(1);
        let bridge = Bridge::start(&root, queue.clone(), reviews, move |focus| {
            let _ = tx.send(focus);
        })
        .unwrap();
        let status = send_to_desktop(&root, &Request::Progress).unwrap();
        assert!(status.ok && status.active.unwrap().is_empty());
        assert!(send_to_desktop(&root, &Request::Open).unwrap().ok);
        assert!(rx.recv_timeout(IPC_TIMEOUT).unwrap());
        let review = |url: &str, referer: &str, agent: &str| {
            send_to_desktop(
                &root,
                &Request::Review {
                    url: url.into(),
                    referer: referer.into(),
                    user_agent: agent.into(),
                },
            )
            .unwrap()
            .ok
        };
        let site = "https://site.test/";
        let file = "https://site.test/file.pdf?version=1";
        for (link, origin, ua) in [
            (file, "https://site.test/private", "demo"),
            (file, "https://other.test/", "demo"),
            (file, site, "agent\r\nCookie: value"),
            ("http://site.test/file", "http://site.test/", "demo"),
            ("https://user:secret@site.test/file", site, "demo"),
            ("https://site.test/list.mpd", site, "demo"),
        ] {
            assert!(!review(link, origin, ua));
        }
        assert!(review(file, site, "demo"));
        assert!(rx.recv_timeout(IPC_TIMEOUT).unwrap());
        assert!(!review(file, site, "demo"));
        assert_eq!(
            pending.recv_timeout(IPC_TIMEOUT).unwrap(),
            Launch::BrowserReview {
                url: file.into(),
                referer: site.into(),
                user_agent: "demo".into()
            }
        );
        assert!(queue.snapshot().0.is_empty());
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
            mime: Some("application/zip".into()),
            url: url.to_string(),
        };
        let reply = send_to_desktop(&root, &reserve).unwrap();
        assert!(reply.ok);
        let id = reply.id.unwrap();
        let saved: serde_json::Value =
            serde_json::to_value(crate::transfer::Database::open(&root).unwrap().1).unwrap();
        assert_eq!(saved["jobs"][0]["url"], url.as_str());
        assert_eq!(saved["jobs"][0]["options"]["mime_type"], "application/zip");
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
