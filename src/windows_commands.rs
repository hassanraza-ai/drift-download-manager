use super::{Command, EngineHandle, Reply, execute};
use drift_ipc::commands::{MAX_MESSAGE, read_command_frame, write_command_frame};
use std::{
    ffi::c_void,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    mem::{size_of, size_of_val},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    path::Path,
    ptr,
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    runtime::{Builder, Runtime},
    sync::oneshot,
    time::{sleep, timeout},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_PIPE_BUSY, HANDLE, LocalFree,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::SECURITY_IDENTIFICATION,
    System::{
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

const TIMEOUT: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_millis(25);

pub(crate) enum SendError {
    Disconnected,
    Failed(io::Error),
}

pub(crate) fn send(directory: &Path, command: &Command) -> Result<Reply, SendError> {
    let endpoint = Endpoint::new(directory).map_err(SendError::Failed)?;
    let runtime = runtime().map_err(SendError::Failed)?;
    runtime.block_on(async {
        timeout(TIMEOUT, async {
            let mut pipe = loop {
                match ClientOptions::new()
                    .security_qos_flags(SECURITY_IDENTIFICATION)
                    .open(&endpoint.name)
                {
                    Ok(pipe) => break pipe,
                    Err(error) => match error.raw_os_error().map(|value| value as u32) {
                        Some(ERROR_FILE_NOT_FOUND) => return Err(SendError::Disconnected),
                        Some(ERROR_PIPE_BUSY) => sleep(POLL).await,
                        _ => return Err(SendError::Failed(error)),
                    },
                }
            };
            endpoint
                .verify_peer(pipe.as_raw_handle(), false)
                .map_err(SendError::Failed)?;
            write_message(&mut pipe, |frame| write_command_frame(frame, command))
                .await
                .map_err(SendError::Failed)?;
            let frame = read_message(&mut pipe).await.map_err(SendError::Failed)?;
            read_command_frame(&frame[..]).map_err(SendError::Failed)
        })
        .await
        .map_err(|_| {
            SendError::Failed(io::Error::new(
                io::ErrorKind::TimedOut,
                "Drift did not respond in time.",
            ))
        })?
    })
}

pub(crate) struct Server {
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
}

impl Server {
    pub(crate) fn start(directory: &Path, engine: EngineHandle) -> io::Result<Self> {
        let endpoint = Endpoint::new(directory)?;
        let runtime = runtime()?;
        let mut listening = {
            let _runtime = runtime.enter();
            endpoint.listen(true)?
        };
        let (stop, mut stopped) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("drift-cli-ipc".into())
            .spawn(move || {
                runtime.block_on(async {
                    let mut reservations = std::collections::HashSet::new();
                    loop {
                        let connected = tokio::select! {
                            biased;
                            _ = &mut stopped => break,
                            result = listening.connect() => result,
                        };
                        if connected.is_err() {
                            if listening.disconnect().is_err() {
                                break;
                            }
                            continue;
                        }
                        let Ok(next) = endpoint.listen(false) else {
                            break;
                        };
                        let mut pipe = std::mem::replace(&mut listening, next);
                        let _ = timeout(TIMEOUT, async {
                            endpoint.verify_peer(pipe.as_raw_handle(), true)?;
                            let frame = read_message(&mut pipe).await?;
                            let command = read_command_frame(&frame[..])?;
                            let reply = match command {
                                Command::Browser { request } => Reply {
                                    browser: Some(crate::browser::execute(
                                        request,
                                        &engine,
                                        &mut reservations,
                                    )),
                                    ..Reply::default()
                                },
                                command => execute(&engine, command),
                            };
                            write_message(&mut pipe, |frame| write_command_frame(frame, &reply))
                                .await
                        })
                        .await;
                        // Closing this server handle leaves its buffered reply available to the client.
                    }
                });
            })?;
        Ok(Self {
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Endpoint {
    name: String,
    sid: String,
}

impl Endpoint {
    fn new(directory: &Path) -> io::Result<Self> {
        // GetCurrentProcess returns a pseudo-handle that stays valid for this process.
        let sid = user_sid(unsafe { GetCurrentProcess() })?;
        let canonical = fs::canonicalize(directory).unwrap_or_else(|_| directory.to_owned());
        let mut namespace = DefaultHasher::new();
        canonical.hash(&mut namespace);
        let name = format!(r"\\.\pipe\drift-commands-{sid}-{:016x}", namespace.finish());
        Ok(Self { name, sid })
    }

    fn listen(&self, first: bool) -> io::Result<NamedPipeServer> {
        // Only the SID of the current account can open this pipe. Windows rejects remote clients.
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", self.sid)
            .encode_utf16()
            .chain([0])
            .collect();
        let mut descriptor = ptr::null_mut();
        // Windows allocates the descriptor and returns it through the output pointer.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let descriptor = LocalAllocation(descriptor);
        let mut security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        // CreateNamedPipeW copies the descriptor during this call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(
                    &self.name,
                    ptr::from_mut(&mut security).cast(),
                )
        }
    }

    fn verify_peer(&self, pipe: RawHandle, client: bool) -> io::Result<()> {
        let mut pid = 0;
        // The peer process ID comes from the pipe handle, independent of data in the request.
        let valid = unsafe {
            if client {
                GetNamedPipeClientProcessId(pipe, &mut pid)
            } else {
                GetNamedPipeServerProcessId(pipe, &mut pid)
            }
        };
        if valid == 0 {
            return Err(io::Error::last_os_error());
        }
        // This call returns a handle owned by the caller with permission to inspect its token.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        if self.sid != user_sid(process.as_raw_handle())? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Drift IPC requires the same user.",
            ));
        }
        Ok(())
    }
}

fn user_sid(process: HANDLE) -> io::Result<String> {
    let mut token = ptr::null_mut();
    // Request only permission to read the token. The caller owns the result.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut bytes = 0;
    // The zero-length buffer queries the required size for a TOKEN_USER and its SID.
    let queried = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut bytes,
        )
    };
    if queried == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(error);
        }
    }
    if (bytes as usize) < size_of::<TOKEN_USER>() {
        return Err(io::Error::other("Invalid Windows account token."));
    }
    // A word-aligned buffer meets TOKEN_USER alignment and contains space for the SID.
    let mut data = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    let capacity = size_of_val(data.as_slice()) as u32;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            capacity,
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let user = unsafe { &*data.as_ptr().cast::<TOKEN_USER>() };
    let mut text = ptr::null_mut();
    // The SID points into the live token buffer. Windows returns a NUL-terminated UTF-16 string.
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _allocation = LocalAllocation(text.cast());
    let len = (0..)
        .find(|offset| unsafe { *text.add(*offset) == 0 })
        .unwrap();
    Ok(String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(text, len)
    }))
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // These allocations come from Windows conversion APIs that require LocalFree.
        unsafe { LocalFree(self.0) };
    }
}

fn runtime() -> io::Result<Runtime> {
    Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
}

async fn read_message(source: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut prefix = [0; 4];
    source.read_exact(&mut prefix).await?;
    let len = u32::from_le_bytes(prefix) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Message exceeds the size limit",
        ));
    }
    let mut frame = vec![0; prefix.len() + len];
    frame[..prefix.len()].copy_from_slice(&prefix);
    source.read_exact(&mut frame[prefix.len()..]).await?;
    Ok(frame)
}

async fn write_message(
    destination: &mut (impl AsyncWrite + Unpin),
    encode: impl FnOnce(&mut Vec<u8>) -> io::Result<()>,
) -> io::Result<()> {
    let mut frame = Vec::new();
    encode(&mut frame)?;
    destination.write_all(&frame).await
}
