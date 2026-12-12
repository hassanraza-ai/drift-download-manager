use drift_cli::Failure;
use drift_core::{checksum::Checksum, deep_link::OpenRequest};
use drift_engine::{AddOptions, EngineHandle};
use drift_ipc::commands::{Command, Reply};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) struct Profile {
    pub directory: PathBuf,
    pub endpoint: PathBuf,
    pub portable: bool,
}

impl Profile {
    pub(crate) fn new(directory: PathBuf, portable: bool) -> io::Result<Self> {
        #[cfg(unix)]
        let endpoint = if portable {
            transport::portable_endpoint(&directory)?
        } else {
            directory.clone()
        };
        #[cfg(not(unix))]
        let endpoint = directory.clone();
        Ok(Self {
            directory,
            endpoint,
            portable,
        })
    }

    pub(crate) fn open(&self, dispatch: bool) -> io::Result<EngineHandle> {
        match (self.portable, dispatch) {
            (true, _) => EngineHandle::open_portable(&self.directory, dispatch),
            (false, true) => EngineHandle::open(&self.directory),
            (false, false) => EngineHandle::open_idle(&self.directory),
        }
    }
}

pub(crate) fn client(profile: &Profile, command: Command) -> Result<Reply, Failure> {
    let directory = &profile.directory;
    if let Command::ListWebDav { address } | Command::ListFtp { address } = &command {
        let proxy = match drift_store::read_settings(directory) {
            Ok(settings) => settings.proxy,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(error) => return Err(Failure::unavailable(error.to_string())),
        };
        let listing = if matches!(command, Command::ListFtp { .. }) {
            drift_engine::list_ftp_directory(address, &proxy)
        } else {
            drift_http::webdav::list_blocking(address, &proxy)
        };
        return Ok(match listing {
            Ok(resources) => Reply {
                resources,
                ..Reply::default()
            },
            Err(error) => Reply::error(4, error.to_string()),
        });
    }
    if let Command::InspectSftpHost {
        address,
        fingerprint,
    } = &command
    {
        return Ok(
            match drift_engine::inspect_sftp_host(directory, address, fingerprint.as_deref()) {
                Ok(fingerprint) => Reply {
                    fingerprint: Some(fingerprint),
                    ..Reply::default()
                },
                Err(error) => Reply::error(4, error.to_string()),
            },
        );
    }
    #[cfg(any(unix, windows))]
    match transport::send(&profile.endpoint, &command) {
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
            | Command::SetSiteHeaders { .. }
            | Command::MoveToQueue { .. }
            | Command::SetJobSpeed { .. }
    ) {
        let engine = profile
            .open(false)
            .map_err(|error| Failure::unavailable(error.to_string()))?;
        return Ok(execute(&engine, command));
    }
    Err(Failure::unavailable(
        "Open the Drift desktop app before running this command.",
    ))
}

pub(crate) fn forward_open(directory: &Path, request: OpenRequest) -> std::io::Result<bool> {
    #[cfg(any(unix, windows))]
    match transport::send(directory, &Command::Open { request }) {
        Ok(reply) => match reply.error {
            Some(error) => Err(std::io::Error::other(error)),
            None => Ok(true),
        },
        Err(transport::SendError::Disconnected) => Ok(false),
        Err(transport::SendError::Failed(error)) => Err(error),
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (directory, request);
        Ok(false)
    }
}

pub(crate) fn execute(engine: &EngineHandle, command: Command) -> Reply {
    match command {
        Command::Open { request } => match engine.request_open(request) {
            Ok(()) => Reply::default(),
            Err(error) => Reply::error(4, error.to_string()),
        },
        Command::InspectSftpHost { .. } => Reply::error(2, "Use the SFTP host inspection client."),
        Command::SetSiteHeaders { address, headers } => {
            match engine.configure_site_headers(&address, headers.as_deref().map(String::as_str)) {
                Ok(()) => Reply::default(),
                Err(error) => Reply::error(4, error.to_string()),
            }
        }
        Command::ListWebDav { .. } | Command::ListFtp { .. } => {
            Reply::error(2, "Use the directory listing client.")
        }
        Command::Browser { .. } => Reply::error(2, "Expected a browser endpoint."),
        Command::Add {
            links,
            folder,
            queue,
            mirrors,
            later,
            checksum,
            video_height,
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
                    video_height,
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
        Command::MoveToQueue { ids, queue } => match engine.move_to_queue(&ids, &queue) {
            Ok(()) => Reply::default(),
            Err(error) => Reply::error(4, error.to_string()),
        },
        Command::SetJobSpeed { id, kib_per_second } => {
            match engine.set_job_speed(&id, kib_per_second) {
                Ok(()) => Reply::default(),
                Err(error) => Reply::error(4, error.to_string()),
            }
        }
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

#[cfg(any(unix, windows))]
pub(crate) use transport::Server;

#[cfg(windows)]
pub(crate) use transport::create_private_file;

#[cfg(any(unix, windows))]
#[derive(Clone, Copy)]
pub(crate) enum ServerMode {
    Desktop,
    Portable,
    Headless,
}

#[cfg(any(unix, windows))]
fn execute_via_ipc(engine: &EngineHandle, command: Command, mode: ServerMode) -> Reply {
    if matches!(mode, ServerMode::Headless) && matches!(command, Command::Open { .. }) {
        return Reply::error(5, "Stop drift serve before opening the desktop app.");
    }
    execute(engine, command)
}

#[cfg(windows)]
#[path = "windows_commands.rs"]
mod transport;

#[cfg(windows)]
pub(crate) fn forward_browser(
    directory: &Path,
    request: &drift_ipc::BrowserRequest,
) -> std::io::Result<Option<drift_ipc::BrowserReply>> {
    let command = Command::Browser {
        request: request.clone(),
    };
    match transport::send(directory, &command) {
        Ok(reply) => reply
            .browser
            .map(Some)
            .ok_or_else(|| std::io::Error::other("Invalid browser handoff response.")),
        Err(transport::SendError::Disconnected) => Ok(None),
        Err(transport::SendError::Failed(error)) => Err(error),
    }
}

#[cfg(unix)]
mod transport {
    use super::*;
    use crate::unix_peer::verify_peer;
    use drift_ipc::commands::{SOCKET, read_command_frame, write_command_frame};
    use std::{
        fs,
        hash::{DefaultHasher, Hash, Hasher},
        io,
        os::unix::{
            fs::{DirBuilderExt, MetadataExt, PermissionsExt},
            net::{UnixListener, UnixStream},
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

    pub(crate) fn portable_endpoint(directory: &Path) -> io::Result<PathBuf> {
        // A removable filesystem may not support sockets. Keep the local
        // socket in a short, private host path while the queue stays on disk.
        let uid = unsafe { libc::geteuid() };
        let parent = PathBuf::from(format!("/tmp/drift-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&parent) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let info = fs::symlink_metadata(&parent)?;
        if !info.is_dir() || info.uid() != uid || info.mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The portable Drift command directory is not private.",
            ));
        }
        let mut hash = DefaultHasher::new();
        directory.hash(&mut hash);
        let endpoint = parent.join(format!("{:016x}", hash.finish()));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&endpoint)?;
        Ok(endpoint)
    }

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
        pub(crate) fn start(
            directory: &Path,
            engine: EngineHandle,
            mode: ServerMode,
        ) -> io::Result<Self> {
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
                                        &execute_via_ipc(&engine, command, mode),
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
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use drift_core::Status;

    #[test]
    #[ignore = "run by the live CLI command test"]
    fn remove_download_as_client_process() {
        let directory = std::env::var_os("DRIFT_TEST_QUEUE_DIRECTORY").unwrap();
        let id = std::env::var("DRIFT_TEST_REMOVE_ID").unwrap();
        let removed = client(
            &Profile::new(directory.into(), false).unwrap(),
            Command::Act {
                ids: vec![id],
                action: drift_core::Action::Remove,
                all: false,
            },
        )
        .map_err(|error| error.to_string())
        .unwrap();
        assert!(removed.error.is_none(), "{:?}", removed.error);
    }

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
            &Profile::new(directory.clone(), false).unwrap(),
            Command::Add {
                links: vec!["https://example.test/file.zip".into()],
                folder: Some(directory.join("files")),
                queue: None,
                mirrors: Vec::new(),
                later: true,
                checksum: None,
                video_height: None,
            },
        )
        .map_err(|error| error.to_string())
        .unwrap();
        assert!(added.error.is_none());
        let saved = drift_store::read_queue_snapshot(directory).unwrap();
        assert_eq!(saved.jobs[0].status, Status::Paused);
        assert_eq!(saved.jobs[0].id, added.ids[0]);

        let engine = EngineHandle::open(directory).unwrap();
        let server = Server::start(directory, engine.clone(), ServerMode::Desktop).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "commands::tests::remove_download_as_client_process",
            ])
            .env("DRIFT_TEST_QUEUE_DIRECTORY", directory)
            .env("DRIFT_TEST_REMOVE_ID", &added.ids[0])
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{} {}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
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
