//! A local-only Windows named pipe per profile and service. The first instance
//! must own the name. Clients check the owner before sending any request.
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    fs,
    io::{self, Read, Write},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions},
    runtime::{Builder, Runtime},
    time::timeout,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_PIPE_BUSY, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SE_KERNEL_OBJECT,
        },
        EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

pub fn socket_path(profile: &Path, name: &str) -> io::Result<PathBuf> {
    // A missing profile has no running server. Normalize it consistently after
    // creation, including long-path prefixes supplied by Windows.
    fs::create_dir_all(profile)?;
    let digest = Sha256::digest(profile.canonicalize()?.as_os_str().as_encoded_bytes());
    let key = u128::from_le_bytes(digest[..16].try_into().unwrap());
    Ok(PathBuf::from(format!(r"\\.\pipe\drift-{key:032x}-{name}")))
}

fn runtime() -> io::Result<Arc<Runtime>> {
    Builder::new_current_thread()
        .enable_all()
        .build()
        .map(Arc::new)
}

fn with_user<T>(f: impl FnOnce(*mut std::ffi::c_void) -> io::Result<T>) -> io::Result<T> {
    // SAFETY: all handles are valid for the call, the token buffer is aligned
    // for TOKEN_USER and includes room for a maximum-length SID. The returned
    // owner SID is borrowed from the descriptor until LocalFree.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut user = [0usize; 64];
        let mut length = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of_val(&user) as u32,
            &mut length,
        );
        let error = io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(error);
        }
        f((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

fn check_owner(pipe: &NamedPipeClient) -> io::Result<()> {
    // SAFETY: the SID references live token storage and the pipe stays open
    // until the security information has been copied and checked.
    with_user(|sid| unsafe {
        let mut descriptor = null_mut();
        let mut owner = null_mut();
        let code = GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        let matches = !owner.is_null() && EqualSid(owner, sid) != 0;
        LocalFree(descriptor);
        if !matches {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    })
}

fn user_acl() -> io::Result<Vec<u16>> {
    // SAFETY: ConvertSidToStringSidW returns a NUL-terminated string owned
    // by the caller. Keep the token alive until the conversion completes.
    with_user(|sid| unsafe {
        let mut wide = null_mut();
        if ConvertSidToStringSidW(sid, &mut wide) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut len = 0;
        while *wide.add(len) != 0 {
            len += 1;
        }
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(wide, len));
        LocalFree(wide.cast());
        Ok(format!("O:{name}D:P(A;;GA;;;{name})\0")
            .encode_utf16()
            .collect())
    })
}

fn create(path: &Path, first: bool) -> io::Result<NamedPipeServer> {
    // Protected DACL granting access to the owner only. No inherited permissions.
    let acl = user_acl()?;
    let mut descriptor = null_mut();
    // SAFETY: the SDDL buffer is NUL terminated. CreateNamedPipe copies the
    // supplied descriptor before we release it with LocalFree.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let pipe = ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(path, (&raw mut attrs).cast());
        LocalFree(descriptor);
        pipe
    }
}

pub struct Listener {
    path: PathBuf,
    next: NamedPipeServer,
    rt: Arc<Runtime>,
}

impl Listener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        let rt = runtime()?;
        let next = rt.block_on(async { create(path, true) })?;
        Ok(Self {
            path: path.into(),
            next,
            rt,
        })
    }
    pub fn accept(&mut self) -> io::Result<Stream> {
        self.rt.block_on(async {
            timeout(Duration::from_millis(30), self.next.connect())
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))??;
            let new = create(&self.path, false)?;
            let pipe = std::mem::replace(&mut self.next, new);
            Ok(Stream::new(self.rt.clone(), Endpoint::Server(pipe)))
        })
    }
}

enum Endpoint {
    Client(NamedPipeClient),
    Server(NamedPipeServer),
}

pub struct Stream {
    pipe: Endpoint,
    rt: Arc<Runtime>,
    read: Cell<Duration>,
    write: Cell<Duration>,
    responded: bool,
}
impl Stream {
    fn new(rt: Arc<Runtime>, pipe: Endpoint) -> Self {
        Self {
            pipe,
            rt,
            read: Cell::new(Duration::from_secs(3)),
            write: Cell::new(Duration::from_secs(3)),
            responded: false,
        }
    }
    pub fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        let rt = runtime()?;
        let client = rt.block_on(async {
            timeout(Duration::from_secs(2), async {
                loop {
                    match ClientOptions::new().open(path.as_ref()) {
                        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                        other => return other,
                    }
                }
            })
            .await?
        })?;
        Ok(Self::new(rt, Endpoint::Client(client)))
    }
    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.read.set(t.ok_or(io::ErrorKind::InvalidInput)?);
        Ok(())
    }
    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.write.set(t.ok_or(io::ErrorKind::InvalidInput)?);
        Ok(())
    }
}

pub fn check_peer(stream: &Stream) -> io::Result<()> {
    match &stream.pipe {
        Endpoint::Client(c) => check_owner(c),
        Endpoint::Server(_) => Ok(()), // enforced by the kernel DACL
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.rt.block_on(async {
            timeout(self.read.get(), async {
                match &mut self.pipe {
                    Endpoint::Client(p) => p.read(buf).await,
                    Endpoint::Server(p) => p.read(buf).await,
                }
            })
            .await?
        })
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.responded = true;
        self.rt.block_on(async {
            timeout(self.write.get(), async {
                match &mut self.pipe {
                    Endpoint::Client(p) => p.write(buf).await,
                    Endpoint::Server(p) => p.write(buf).await,
                }
            })
            .await?
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        self.rt.block_on(async {
            timeout(self.write.get(), async {
                match &mut self.pipe {
                    Endpoint::Client(p) => p.flush().await,
                    Endpoint::Server(p) => p.flush().await,
                }
            })
            .await?
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Do not tear down the pipe with a pending final write. Each client
        // closes immediately after reading its single framed response.
        if self.responded && matches!(self.pipe, Endpoint::Server(_)) {
            let _ = self.read(&mut [0]);
        }
    }
}

/// Create a new local credential file with an explicit, protected user DACL.
pub fn private_file(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::Win32::{
        Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, GetVolumeInformationByHandleW,
        },
        System::SystemServices::FILE_PERSISTENT_ACLS,
    };
    let mut name = path.as_os_str().encode_wide().collect::<Vec<_>>();
    if name.contains(&0) {
        return Err(io::Error::other("Invalid token path."));
    }
    name.push(0);
    let acl = user_acl()?;
    let mut descriptor = null_mut();
    // SAFETY: both wide strings are terminated and alive throughout the calls.
    // CreateFileW copies the security descriptor. Transfer the handle to File once.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let handle = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            0,
            &attributes,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        let result = if handle == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(fs::File::from_raw_handle(handle))
        };
        LocalFree(descriptor);
        let file = result?;
        let mut flags = 0;
        if GetVolumeInformationByHandleW(
            handle,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        ) == 0
            || flags & FILE_PERSISTENT_ACLS == 0
        {
            return Err(io::Error::other(
                "Token storage requires a filesystem supporting Windows ACLs.",
            ));
        }
        Ok(file)
    }
}
