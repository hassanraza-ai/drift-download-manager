use super::{Command, Queue, Reply, execute};
use drift_ipc::{read_bounded, write_bounded};
use std::{
    fs, io,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
const LIMIT: usize = 32 * 1024 * 1024;

fn configure(stream: &UnixStream) -> io::Result<()> {
    drift_ipc::local::check_peer(stream)?;
    let timeout = Some(Duration::from_secs(3));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)
}

pub fn forward(dir: &Path, cmd: &Command) -> io::Result<Option<Reply>> {
    match UnixStream::connect(drift_ipc::local::socket_path(dir, "engine.sock")?) {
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

pub struct Server {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Server {
    /// Start after the queue lock is held. Only the owner can clear a stale socket.
    pub fn start(dir: &Path, queue: Queue, notify: impl Fn() + Send + 'static) -> io::Result<Self> {
        let path = drift_ipc::local::socket_path(dir, "engine.sock")?;
        drift_ipc::local::remove_stale(&path)?;
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        if configure(&stream).is_err() {
                            continue;
                        }
                        if let Ok(cmd) = read_bounded(&mut stream, LIMIT) {
                            let reply = execute(&queue, cmd).unwrap_or_else(|e| Reply {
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
            path,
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
        let _ = fs::remove_file(&self.path);
    }
}
