use super::{Command, Queue, Reply, execute};
use drift_ipc::local::{Listener, Stream};
use drift_ipc::{read_bounded, write_bounded};
use std::{
    io,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
const LIMIT: usize = 32 * 1024 * 1024;

fn configure(stream: &Stream) -> io::Result<()> {
    drift_ipc::local::check_peer(stream)?;
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)
}

pub fn forward(dir: &Path, cmd: &Command) -> io::Result<Option<Reply>> {
    match Stream::connect(drift_ipc::local::socket_path(dir, "engine.sock")?) {
        Ok(mut stream) => {
            configure(&stream)?;
            write_bounded(&mut stream, cmd, LIMIT)?;
            read_bounded(stream, LIMIT).map(Some)
        }
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// A successful response acknowledges presentation to the desktop, never a queued download.
pub fn forward_launch(dir: &Path, uri: Option<&str>) -> io::Result<bool> {
    match forward(dir, &Command::Launch(uri.map(str::to_owned)))? {
        None => Ok(false),
        Some(reply) => match reply.error {
            None => Ok(true),
            Some((_, message)) => Err(io::Error::other(message)),
        },
    }
}

pub struct Server {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    /// Start after the queue lock is held. Only the owner can clear a stale socket.
    pub fn start(dir: &Path, queue: Queue, notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        Self::start_desktop(dir, queue, notify, |_| {
            Err(io::Error::other(
                "Drift is busy running a foreground command.",
            ))
        })
    }

    pub fn start_desktop(
        dir: &Path,
        queue: Queue,
        notify: impl Fn() + Send + 'static,
        launch: impl Fn(Option<String>) -> io::Result<()> + Send + 'static,
    ) -> io::Result<Self> {
        let path = drift_ipc::local::socket_path(dir, "engine.sock")?;
        let mut listener = Listener::bind(&path)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok(mut stream) => {
                        if configure(&stream).is_err() {
                            continue;
                        }
                        if let Ok(cmd) = read_bounded(&mut stream, LIMIT) {
                            let reply = match cmd {
                                Command::Launch(uri) => launch(uri)
                                    .map(|()| Reply::default())
                                    .map_err(super::unavailable),
                                other => execute(&queue, other),
                            }
                            .unwrap_or_else(|e| Reply {
                                error: Some(e),
                                ..Default::default()
                            });
                            notify();
                            let _ = write_bounded(stream, &reply, LIMIT);
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(40))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
