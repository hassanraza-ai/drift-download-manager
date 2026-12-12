use drift_core::{
    CancellationToken, Error, Result, Validator, sftp::Location, validate_download_url,
};
use drift_http::{HttpClient, credentials, filename};
use drift_store::{SparseFile, home, prepare_stage};
use russh::{
    client::{self, Handle},
    keys::{
        HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
        agent::client::AgentClient, load_secret_key, parse_public_key_base64,
    },
};
use russh_sftp::client::SftpSession;
use std::{
    fs::{File, OpenOptions},
    future::Future,
    io::{BufRead, BufReader, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(15);
const BUFFER: usize = 128 * 1024;
type Session = Handle<HostVerifier>;

struct HostVerifier {
    expected: Vec<PublicKey>,
    observed: Arc<Mutex<Option<PublicKey>>>,
}

impl client::Handler for HostVerifier {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        received: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let key = received.public_key();
        let allowed = self
            .expected
            .iter()
            .any(|candidate| candidate.key_data() == key.key_data());
        *self.observed.lock().unwrap() = Some(key);
        Ok(allowed)
    }
}

fn known_hosts(directory: &Path) -> PathBuf {
    directory.join("sftp_known_hosts")
}

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

fn host_label(address: &Location<'_>) -> String {
    if address.port == drift_core::sftp::DEFAULT_PORT {
        address.host.to_owned()
    } else {
        format!("[{}]:{}", address.host, address.port)
    }
}

fn existing_keys(directory: &Path, address: &Location<'_>) -> Result<Vec<PublicKey>> {
    match File::open(known_hosts(directory)) {
        Ok(file) => read_pins(&file, address),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn read_pins(file: &File, address: &Location<'_>) -> Result<Vec<PublicKey>> {
    if file.metadata()?.len() > 1024 * 1024 {
        return Err(Error::Message(
            "The SFTP known-hosts file is too large.".into(),
        ));
    }
    let host = host_label(address);
    let mut pins = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        let mut fields = line.split_ascii_whitespace();
        if fields
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case(&host))
        {
            let key = fields
                .nth(1)
                .and_then(|data| parse_public_key_base64(data).ok())
                .ok_or_else(|| Error::Message("An SFTP host key entry is invalid.".into()))?;
            pins.push(key);
        }
    }
    Ok(pins)
}

async fn connect(
    address: &Location<'_>,
    expected: Vec<PublicKey>,
    observed: Arc<Mutex<Option<PublicKey>>>,
    stop: &CancellationToken,
) -> Result<Session> {
    let config = Arc::new(client::Config {
        inactivity_timeout: Some(TIMEOUT),
        ..client::Config::default()
    });
    net(
        stop,
        client::connect(
            config,
            (address.host, address.port),
            HostVerifier { expected, observed },
        ),
    )
    .await?
    .map_err(|_| Error::Transient("Could not establish the SSH connection.".into()))
}

async fn trusted_session(
    directory: &Path,
    address: &Location<'_>,
    stop: &CancellationToken,
) -> Result<Session> {
    let observed = Arc::new(Mutex::new(None));
    let keys = existing_keys(directory, address)?;
    let has_keys = !keys.is_empty();
    match connect(address, keys.clone(), observed.clone(), stop).await {
        Ok(session) => Ok(session),
        Err(Error::Paused) => Err(Error::Paused),
        Err(error) => match observed.lock().unwrap().as_ref() {
            Some(key) if keys.iter().any(|pin| pin.key_data() == key.key_data()) => Err(error),
            Some(key) if has_keys => Err(Error::Message(format!(
                "The SFTP server key differs from its saved key. Received {}.",
                fingerprint(key)
            ))),
            Some(key) => Err(Error::Message(format!(
                "The SFTP host key is unfamiliar. Verify {} and save it with drift sftp trust.",
                fingerprint(key)
            ))),
            None => Err(error),
        },
    }
}

pub fn inspect_host(
    directory: &Path,
    url: &str,
    trusted_fingerprint: Option<&str>,
) -> Result<String> {
    let url = validate_download_url(url)?;
    let address = drift_core::sftp::location(&url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let observed = Arc::new(Mutex::new(None));
    let stop = CancellationToken::new();
    let decision = runtime.block_on(connect(&address, Vec::new(), observed.clone(), &stop));
    let key = observed.lock().unwrap().take().ok_or_else(|| {
        decision
            .err()
            .unwrap_or_else(|| Error::Message("The SFTP server did not provide a host key.".into()))
    })?;
    let actual = fingerprint(&key);
    if let Some(expected) = trusted_fingerprint {
        if expected != actual {
            return Err(Error::Message(format!(
                "The SFTP server presented a different fingerprint. Received {actual}."
            )));
        }
        save_host(directory, &address, &key)?;
    }
    Ok(actual)
}

fn save_host(directory: &Path, address: &Location<'_>, key: &PublicKey) -> Result<()> {
    let path = known_hosts(directory);
    if let Some(parent) = path.parent() {
        prepare_stage(parent)?;
    }
    let mut options = OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&path)?;
    file.try_lock()
        .map_err(|_| Error::Message("The SFTP known-hosts file is in use.".into()))?;
    let keys = read_pins(&file, address)?;
    if keys.iter().any(|known| known.key_data() == key.key_data()) {
        return Ok(());
    }
    if !keys.is_empty() {
        return Err(Error::Message(
            "The saved SFTP host key has changed.".into(),
        ));
    }
    let host = host_label(address);
    let public_key = key
        .to_openssh()
        .map_err(|_| Error::Message("The SFTP host key could not be saved.".into()))?;
    writeln!(file, "{host} {public_key}")?;
    file.sync_all()?;
    Ok(())
}

async fn authenticate(
    session: &mut Session,
    address: &Location<'_>,
    url: &Url,
    stop: &CancellationToken,
) -> Result<()> {
    let key_url = url.clone();
    let login = net(
        stop,
        tokio::task::spawn_blocking(move || credentials::sftp_password(&key_url)),
    )
    .await?;
    if let Ok(Ok(Some(password))) = login {
        let auth = net(
            stop,
            session.authenticate_password(address.username.as_ref(), password.as_str()),
        )
        .await?;
        if auth.is_ok_and(|result| result.success()) {
            return Ok(());
        }
    }
    let hash = net(stop, session.best_supported_rsa_hash())
        .await?
        .ok()
        .flatten()
        .flatten()
        .or(Some(HashAlg::Sha256));
    #[cfg(unix)]
    let agent = net(stop, AgentClient::connect_env()).await?;
    #[cfg(windows)]
    let agent = net(
        stop,
        AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent"),
    )
    .await?;
    #[cfg(any(unix, windows))]
    if let Ok(mut agent) = agent
        && let Ok(keys) = net(stop, agent.request_identities()).await?
    {
        for identity in keys.into_iter().take(6) {
            let key = identity.public_key().into_owned();
            let result = net(
                stop,
                session.authenticate_publickey_with(
                    address.username.as_ref(),
                    key,
                    hash,
                    &mut agent,
                ),
            )
            .await?;
            if result.is_ok_and(|result| result.success()) {
                return Ok(());
            }
        }
    }

    for filename in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let path = home().join(".ssh").join(filename);
        if !path.is_file() {
            continue;
        }
        let Ok(key) = load_secret_key(path, None) else {
            continue;
        };
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        let result = net(
            stop,
            session.authenticate_publickey(address.username.as_ref(), key),
        )
        .await?;
        if result.is_ok_and(|result| result.success()) {
            return Ok(());
        }
    }
    Err(Error::Message(
        "SFTP authentication failed. Save a site password or load a key into your SSH agent."
            .into(),
    ))
}

pub(crate) async fn download(
    client: &HttpClient,
    directory: &Path,
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    progress: (impl Fn(&str, Option<u64>, u64), impl Fn(u64)),
) -> Result<PathBuf> {
    let address = drift_core::sftp::location(url)?;
    let host = url.host_str().expect("validated SFTP host");
    let limiter = Url::parse(&format!("ftp://{host}:{}/", address.port))
        .map_err(|_| Error::Message("The SFTP server address is invalid.".into()))?;
    let _permit = client.reserve_connection(&limiter, stop).await?;
    let mut session = trusted_session(directory, &address, stop).await?;
    authenticate(&mut session, &address, url, stop).await?;
    let channel = net(stop, session.channel_open_session())
        .await?
        .map_err(|_| Error::Transient("Could not open the SSH transfer channel.".into()))?;
    net(stop, channel.request_subsystem(true, "sftp"))
        .await?
        .map_err(|_| Error::Message("This server does not provide the SFTP subsystem.".into()))?;
    let sftp = net(stop, SftpSession::new(channel.into_stream()))
        .await?
        .map_err(|_| Error::Transient("SFTP negotiation failed.".into()))?;
    transfer_file(client, &sftp, url, stage, stop, progress).await
}

async fn transfer_file(
    client: &HttpClient,
    sftp: &SftpSession,
    url: &Url,
    stage: &Path,
    stop: &CancellationToken,
    progress: (impl Fn(&str, Option<u64>, u64), impl Fn(u64)),
) -> Result<PathBuf> {
    let (report, advance) = progress;
    let address = drift_core::sftp::location(url)?;
    prepare_stage(stage)?;
    let mut input = net(stop, sftp.open(address.path.as_ref()))
        .await?
        .map_err(|_| Error::Message("Could not open the remote SFTP file.".into()))?;
    let metadata = net(stop, input.metadata())
        .await?
        .map_err(|_| Error::Transient("Could not read the SFTP file metadata.".into()))?;
    if metadata.is_dir() {
        return Err(Error::Message(
            "Select an SFTP file instead of a directory.".into(),
        ));
    }
    let name = filename(url, None);
    let mut buffer = vec![0_u8; BUFFER];
    let output = if let Some(size) = metadata.size
        && let Some(modified) = metadata.mtime
    {
        let file = SparseFile::open(
            stage,
            (
                url.to_string(),
                size,
                Validator("sftp-mtime".into(), modified.to_string()),
            ),
        )?;
        report(&name, Some(size), file.received());
        // Stage the blocks using offset reads. The file handle remains anchored
        // to the same remote object even if its directory entry is replaced.
        let transfer: Result<()> = async {
            for range in file.missing(1) {
                if range.is_empty() {
                    continue;
                }
                net(stop, input.seek(SeekFrom::Start(range.start)))
                    .await?
                    .map_err(io_error)?;
                let mut sink = file.sink(range.clone())?;
                receive(
                    client,
                    &mut input,
                    &mut buffer,
                    Some(range.end - range.start),
                    stop,
                    |bytes| sink.write(bytes),
                    &advance,
                )
                .await?;
            }
            Ok(())
        }
        .await;
        file.checkpoint()?;
        if matches!(transfer, Err(Error::Paused)) {
            report(&name, Some(size), file.received());
        }
        transfer?;
        file.path()
    } else {
        let path = stage.join("sftp-output");
        let mut file = File::create(&path)?;
        report(&name, metadata.size, 0);
        receive(
            client,
            &mut input,
            &mut buffer,
            metadata.size,
            stop,
            |bytes| file.write_all(bytes),
            &advance,
        )
        .await?;
        file.sync_all()?;
        path
    };

    let after = net(stop, input.metadata())
        .await?
        .map_err(|_| Error::Transient("Could not confirm the SFTP file metadata.".into()))?;
    if after.size != metadata.size || after.mtime != metadata.mtime {
        return Err(Error::Message(
            "The SFTP file changed during the transfer.".into(),
        ));
    }
    net(stop, input.close()).await?.map_err(io_error)?;
    Ok(output)
}

async fn receive(
    client: &HttpClient,
    input: &mut russh_sftp::client::fs::File,
    buffer: &mut [u8],
    mut remaining: Option<u64>,
    stop: &CancellationToken,
    mut write: impl FnMut(&[u8]) -> std::io::Result<()>,
    advance: &impl Fn(u64),
) -> Result<()> {
    while remaining != Some(0) {
        let window = buffer
            .len()
            .min(usize::try_from(remaining.unwrap_or(u64::MAX)).unwrap_or(usize::MAX));
        let count = net(stop, input.read(&mut buffer[..window]))
            .await?
            .map_err(io_error)?;
        if count == 0 {
            return if remaining.is_none() {
                Ok(())
            } else {
                Err(Error::RangeMismatch)
            };
        }
        let mut offset = 0;
        while offset < count {
            let chunk = client.limit_chunk(count - offset, stop).await?;
            write(&buffer[offset..offset + chunk])?;
            offset += chunk;
            advance(chunk as u64);
        }
        if let Some(remaining) = &mut remaining {
            *remaining -= count as u64;
        }
    }
    Ok(())
}

fn io_error(_: std::io::Error) -> Error {
    Error::Transient("The SFTP connection was interrupted.".into())
}

async fn net<T>(stop: &CancellationToken, future: impl Future<Output = T>) -> Result<T> {
    tokio::select! {
        _ = stop.cancelled() => Err(Error::Paused),
        result = tokio::time::timeout(TIMEOUT, future) => {
            result.map_err(|_| Error::Transient("The SFTP server did not respond in time.".into()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_store::BLOCK_SIZE;
    use russh_sftp::{
        protocol::{
            Attrs, Data, FileAttributes, Handle, OpenFlags, SftpHandle, SftpString, Status,
            StatusCode,
        },
        server,
    };
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Remote {
        bytes: Vec<u8>,
        first_read: Arc<AtomicU64>,
    }

    impl server::Handler for Remote {
        type Error = StatusCode;

        fn unimplemented(&self) -> StatusCode {
            StatusCode::OpUnsupported
        }

        async fn open(
            &mut self,
            id: u32,
            path: SftpString,
            _flags: OpenFlags,
            _attrs: FileAttributes,
        ) -> std::result::Result<Handle, StatusCode> {
            assert_eq!(path.to_string(), "/file.bin");
            Ok(Handle {
                id,
                handle: "file".into(),
            })
        }

        async fn close(
            &mut self,
            _id: u32,
            _handle: SftpHandle,
        ) -> std::result::Result<Status, StatusCode> {
            Err(StatusCode::Ok)
        }

        async fn fstat(
            &mut self,
            id: u32,
            _handle: SftpHandle,
        ) -> std::result::Result<Attrs, StatusCode> {
            Ok(Attrs {
                id,
                attrs: FileAttributes {
                    size: Some(self.bytes.len() as u64),
                    permissions: Some(0o100_644),
                    mtime: Some(42),
                    atime: Some(42),
                    ..Default::default()
                },
            })
        }

        async fn read(
            &mut self,
            id: u32,
            _handle: SftpHandle,
            offset: u64,
            count: u32,
        ) -> std::result::Result<Data, StatusCode> {
            self.first_read.fetch_min(offset, Ordering::Relaxed);
            let offset = offset as usize;
            if offset >= self.bytes.len() {
                return Err(StatusCode::Eof);
            }
            let end = (offset + count as usize).min(self.bytes.len());
            Ok(Data {
                id,
                data: self.bytes[offset..end].to_vec(),
            })
        }
    }

    #[tokio::test]
    async fn sftp_offsets_resume_after_the_first_verified_block() {
        let data: Vec<u8> = (0..BLOCK_SIZE * 2 + 73).map(|n| (n % 251) as u8).collect();
        let stage = std::env::temp_dir().join(format!("drift-sftp-{}", uuid::Uuid::new_v4()));
        prepare_stage(&stage).unwrap();
        let url = Url::parse("sftp://fixture@example.test/file.bin").unwrap();
        {
            let original = SparseFile::open(
                &stage,
                (
                    url.to_string(),
                    data.len() as u64,
                    Validator("sftp-mtime".into(), "42".into()),
                ),
            )
            .unwrap();
            original
                .sink(0..BLOCK_SIZE)
                .unwrap()
                .write(&data[..BLOCK_SIZE as usize])
                .unwrap();
            original.checkpoint().unwrap();
        }
        let (wire, peer) = tokio::io::duplex(64 * 1024);
        let first = Arc::new(AtomicU64::new(u64::MAX));
        let bytes = data.clone();
        let first_read = first.clone();
        tokio::spawn(server::run(peer, Remote { bytes, first_read }));
        let session = SftpSession::new(wire).await.unwrap();
        let client = HttpClient::new(
            Default::default(),
            &drift_core::proxy::ProxySettings::Direct,
            None,
        )
        .unwrap();
        let result = transfer_file(
            &client,
            &session,
            &url,
            &stage,
            &CancellationToken::new(),
            (
                |_: &str, _, received| assert_eq!(received, BLOCK_SIZE),
                |_| {},
            ),
        )
        .await
        .unwrap();
        assert_eq!(first.load(Ordering::Relaxed), BLOCK_SIZE);
        assert_eq!(fs::read(result).unwrap(), data);
        fs::remove_dir_all(stage).unwrap();
    }
}
