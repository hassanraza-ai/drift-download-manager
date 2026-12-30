//! Same-user local IPC with a short socket fallback for long home directories.
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
};

pub fn socket_path(profile: &Path, name: &str) -> io::Result<PathBuf> {
    let path = profile.join(name);
    if path.as_os_str().len() < 100 {
        return Ok(path);
    }
    if let Some(base) = drift_core::portable::root() {
        if let Ok(relative) = path.strip_prefix(std::env::current_dir()?)
            && relative.as_os_str().len() < 100
            && path.starts_with(base)
        {
            return Ok(relative.to_owned());
        }
        return Err(io::Error::other(
            "Use a shorter portable profile path for local sockets.",
        ));
    }
    let uid = unsafe { libc::geteuid() };
    let digest = Sha256::digest(profile.as_os_str().as_encoded_bytes());
    let hash = u128::from_le_bytes(digest[..16].try_into().unwrap());
    let dir = PathBuf::from(format!("/tmp/drift-{uid}-{hash:032x}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(dir.join(name))
}

pub fn remove_stale(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(m) if m.file_type().is_socket() && m.uid() == unsafe { libc::geteuid() } => {
            fs::remove_file(path)
        }
        Ok(_) => Err(io::ErrorKind::PermissionDenied.into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn check_peer(stream: &UnixStream) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "linux")]
        let uid = {
            let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            // SAFETY: cred is initialized only on a complete successful SO_PEERCRED read.
            unsafe {
                if libc::getsockopt(
                    stream.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_PEERCRED,
                    cred.as_mut_ptr().cast(),
                    &mut len,
                ) != 0
                    || len as usize != std::mem::size_of::<libc::ucred>()
                {
                    return Err(io::Error::last_os_error());
                }
                cred.assume_init().uid
            }
        };
        #[cfg(target_os = "macos")]
        let uid = {
            let (mut uid, mut gid) = (0, 0);
            // SAFETY: both outputs are valid uid_t and gid_t pointers.
            if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
                return Err(io::Error::last_os_error());
            }
            uid
        };
        if uid != unsafe { libc::geteuid() } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

#[test]
fn long_profile_paths_are_short_and_distinct() {
    let root = PathBuf::from("a".repeat(140));
    let path = socket_path(&root, "engine.sock").unwrap();
    let second = socket_path(&root.join("b"), "engine.sock").unwrap();
    assert_ne!(path, second);
    assert!(path.as_os_str().len() < 100);
    assert_eq!(path, socket_path(&root, "engine.sock").unwrap());
}

pub use std::os::unix::net::UnixStream as Stream;

pub struct Listener {
    socket: std::os::unix::net::UnixListener,
    path: PathBuf,
}
impl Listener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        remove_stale(path)?;
        let socket = std::os::unix::net::UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            path: path.into(),
        })
    }

    pub fn accept(&mut self) -> io::Result<Stream> {
        let (stream, _) = self.socket.accept()?;
        // BSD sockets can inherit O_NONBLOCK from the listening socket.
        // Both local protocols use bounded blocking reads on accepted peers.
        stream.set_nonblocking(false)?;
        Ok(stream)
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = remove_stale(&self.path);
    }
}

/// Fail closed if the target volume cannot enforce owner-only permissions.
pub fn private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    if file.metadata()?.mode() & 0o077 != 0 {
        return Err(std::io::Error::other("Token file is not private."));
    }
    Ok(file)
}

#[test]
fn local_clients_may_write_after_accept() {
    use std::io::{Read, Write};
    use std::time::Duration;
    let dir = std::env::temp_dir().join(format!("drift-late-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = socket_path(&dir, "test.sock").unwrap();
    let mut listener = Listener::bind(&path).unwrap();
    let mut client = Stream::connect(&path).unwrap();
    let mut peer = listener.accept().unwrap();
    check_peer(&peer).unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        client.write_all(b"ok").unwrap();
    });
    let mut bytes = [0; 2];
    peer.read_exact(&mut bytes).unwrap();
    writer.join().unwrap();
    assert_eq!(&bytes, b"ok");
    drop(listener);
    fs::remove_dir(dir).unwrap();
}
