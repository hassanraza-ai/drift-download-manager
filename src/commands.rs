use drift_cli::Failure;
use drift_core::checksum::Checksum;
use drift_engine::{AddOptions, EngineHandle};
use drift_ipc::commands::{Command, Reply};
use std::path::Path;

pub(crate) fn client(directory: &Path, command: Command) -> Result<Reply, Failure> {
    #[cfg(unix)]
    match transport::send(directory, &command) {
        Ok(reply) => return Ok(reply),
        Err(transport::SendError::Disconnected) => {}
        Err(transport::SendError::Failed(error)) => {
            return Err(Failure::unavailable(error.to_string()));
        }
    }

    if matches!(
        command,
        Command::Add { later: true, .. }
            | Command::SaveQueue { .. }
            | Command::SaveCategory { .. }
            | Command::SaveSchedule { .. }
            | Command::RemoveSchedule { .. }
    ) {
        let engine = EngineHandle::open_idle(directory)
            .map_err(|error| Failure::unavailable(error.to_string()))?;
        return Ok(execute(&engine, command));
    }
    Err(Failure::unavailable(
        "Open the Drift desktop app before running this command.",
    ))
}

fn execute(engine: &EngineHandle, command: Command) -> Reply {
    match command {
        Command::Add {
            links,
            folder,
            queue,
            mirrors,
            later,
            checksum,
        } => {
            if links.iter().any(|link| link.contains(['\n', '\r'])) {
                return Reply::error(2, "Pass each download URL separately.");
            }
            let expected = match checksum.as_deref().map(str::parse::<Checksum>).transpose() {
                Ok(expected) => expected,
                Err(error) => return Reply::error(2, error.to_string()),
            };
            match engine.enqueue(
                &links.join("\n"),
                AddOptions {
                    folder: folder.as_deref(),
                    queue: queue.as_deref(),
                    checksum: expected,
                    later,
                    mirrors: &mirrors,
                },
            ) {
                Ok(ids) => Reply {
                    ids,
                    ..Reply::default()
                },
                Err(error) => Reply::error(4, error.to_string()),
            }
        }
        Command::SaveSchedule { request } => match engine.save_schedule(request) {
            Ok(()) => Reply::default(),
            Err(error) => Reply::error(4, error.to_string()),
        },
        Command::RemoveSchedule { name } => match engine.remove_schedule(&name) {
            Ok(()) => Reply::default(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Reply::error(3, error.to_string())
            }
            Err(error) => Reply::error(4, error.to_string()),
        },
        Command::SaveCategory { rule } => match engine.save_category(rule) {
            Ok(()) => Reply::default(),
            Err(error) => Reply::error(4, error.to_string()),
        },
        Command::SaveQueue {
            name,
            folder,
            active,
        } => match engine.save_queue(&name, folder.as_deref(), active) {
            Ok(queue) => Reply {
                ids: vec![queue.id],
                ..Reply::default()
            },
            Err(error) => Reply::error(4, error.to_string()),
        },
        Command::Act {
            mut ids,
            action,
            all,
        } => {
            let jobs = engine.snapshot().0;
            if all {
                ids = jobs
                    .into_iter()
                    .filter(|job| !job.browser_reserved)
                    .map(|job| job.id)
                    .collect();
            } else if ids.is_empty() || ids.iter().any(|id| !jobs.iter().any(|job| job.id == *id)) {
                return Reply::error(3, "One or more downloads could not be found.");
            }
            match engine.action(&ids, action) {
                Ok(()) => Reply::default(),
                Err(error) => Reply::error(4, error.to_string()),
            }
        }
    }
}

#[cfg(unix)]
pub(crate) use transport::Server;

#[cfg(unix)]
mod transport {
    use super::*;
    use drift_ipc::commands::{SOCKET, read_command_frame, write_command_frame};
    use std::{
        fs, io,
        os::{
            fd::AsRawFd,
            unix::{
                fs::PermissionsExt,
                net::{UnixListener, UnixStream},
            },
        },
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering::Relaxed},
        },
        thread::{self, JoinHandle},
        time::Duration,
    };

    const TIMEOUT: Duration = Duration::from_secs(4);
    const POLL: Duration = Duration::from_millis(25);

    pub(crate) enum SendError {
        Disconnected,
        Failed(io::Error),
    }

    pub(crate) fn send(directory: &Path, command: &Command) -> Result<Reply, SendError> {
        let mut stream = UnixStream::connect(directory.join(SOCKET)).map_err(|error| {
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) {
                SendError::Disconnected
            } else {
                SendError::Failed(error)
            }
        })?;
        verify_peer(&stream).map_err(SendError::Failed)?;
        set_timeout(&stream).map_err(SendError::Failed)?;
        write_command_frame(&mut stream, command).map_err(SendError::Failed)?;
        read_command_frame(&mut stream).map_err(SendError::Failed)
    }

    pub(crate) struct Server {
        stop: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }

    impl Server {
        pub(crate) fn start(directory: &Path, engine: EngineHandle) -> io::Result<Self> {
            let path = directory.join(SOCKET);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let listener = UnixListener::bind(&path)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            let stop = Arc::new(AtomicBool::new(false));
            let stopping = stop.clone();
            let worker = thread::Builder::new()
                .name("drift-cli-ipc".into())
                .spawn(move || {
                    while !stopping.load(Relaxed) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                if verify_peer(&stream)
                                    .and_then(|()| set_timeout(&stream))
                                    .is_err()
                                {
                                    continue;
                                }
                                if let Ok(command) = read_command_frame(&mut stream) {
                                    let _ = write_command_frame(
                                        &mut stream,
                                        &execute(&engine, command),
                                    );
                                }
                            }
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(POLL)
                            }
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    let _ = fs::remove_file(path);
                })?;
            Ok(Self {
                stop,
                worker: Some(worker),
            })
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Relaxed);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn set_timeout(stream: &UnixStream) -> io::Result<()> {
        // BSD sockets can inherit nonblocking mode from the listener.
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))
    }

    fn verify_peer(stream: &UnixStream) -> io::Result<()> {
        let user = peer_uid(stream)?;
        // geteuid reads the effective user ID of the current process.
        if user != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Drift commands require the same user.",
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
        let mut credentials = std::mem::MaybeUninit::<libc::ucred>::uninit();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // The kernel fills the ucred buffer for this connected socket.
        let result = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                credentials.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        if len as usize != std::mem::size_of::<libc::ucred>() {
            return Err(io::Error::other("Invalid peer credentials."));
        }
        Ok(unsafe { credentials.assume_init() }.uid)
    }

    #[cfg(not(target_os = "linux"))]
    fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
        let (mut user, mut group) = (0, 0);
        // getpeereid writes the effective credentials for the connected peer.
        if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut user, &mut group) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(user)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use drift_core::Status;

    #[test]
    fn deferred_download_survives_an_offline_add_and_a_live_command() {
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string()));
        let directory = &scratch.0;
        let added = client(
            directory,
            Command::Add {
                links: vec!["https://example.test/file.zip".into()],
                folder: Some(directory.join("files")),
                queue: None,
                mirrors: Vec::new(),
                later: true,
                checksum: None,
            },
        )
        .map_err(|error| error.to_string())
        .unwrap();
        assert!(added.error.is_none());
        let saved = drift_store::read_queue_snapshot(directory).unwrap();
        assert_eq!(saved.jobs[0].status, Status::Paused);
        assert_eq!(saved.jobs[0].id, added.ids[0]);

        let engine = EngineHandle::open(directory).unwrap();
        let server = Server::start(directory, engine.clone()).unwrap();
        let removed = client(
            directory,
            Command::Act {
                ids: added.ids,
                action: drift_core::Action::Remove,
                all: false,
            },
        )
        .map_err(|error| error.to_string())
        .unwrap();
        assert!(removed.error.is_none());
        assert!(
            drift_store::read_queue_snapshot(directory)
                .unwrap()
                .jobs
                .is_empty()
        );
        drop(server);
        engine.begin_close();
        assert!(engine.finish_close().unwrap());
    }
}
