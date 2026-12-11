use super::*;
use crate::unix_peer::verify_peer;
use std::{
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::JoinHandle,
};

pub(super) fn forward(directory: &Path, request: &Request) -> io::Result<Option<Reply>> {
    match UnixStream::connect(directory.join("browser.sock")) {
        Ok(stream) => exchange(stream, request).map(Some),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn exchange(mut stream: UnixStream, request: &Request) -> io::Result<Reply> {
    verify_peer(&stream)?;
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
    verify_peer(&stream)?;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(IPC_TIMEOUT))?;
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;
    let request = read_frame(&mut stream)?;
    let reply = execute(request, queue, reservations);
    write_frame(&mut stream, &reply)?;
    Ok(reply.ok)
}
