pub(crate) mod browse;

use drift_core::{
    CancellationToken, Error, FtpScheme, Result, Validator, ftp_path, proxy::ProxySettings,
};
use drift_http::{HttpClient, credentials, filename, retry_wait};
use drift_store::{SparseFile, prepare_stage};
use rustls_platform_verifier::BuilderVerifierExt;
use std::{
    borrow::Cow,
    fs::{File, OpenOptions},
    future::Future,
    io::{self, Seek, SeekFrom, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use suppaftp::{
    FtpError, Mode, Status,
    tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream, AsyncRustlsStream, TransferStream},
    tokio_rustls::{TlsConnector, rustls},
    types::{FileType, FtpResult},
};
use tokio::{io::AsyncReadExt, net::TcpStream, time::timeout};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(10);
type DownloadStream = TransferStream<AsyncRustlsStream>;

pub(crate) async fn download(
    client: &HttpClient,
    url: &Url,
    stage: &Path,
    proxy: &ProxySettings,
    stop: &CancellationToken,
    progress: (impl Fn(&str, Option<u64>, u64), impl Fn(u64)),
    scheme: FtpScheme,
) -> Result<PathBuf> {
    require_direct(proxy)?;
    let source = FtpSource::new(url, scheme, platform_tls)?;
    prepare_stage(stage)?;
    let mut resume = true;
    for attempt in 0..=2 {
        let result = download_once(
            client,
            &source,
            stage,
            stop,
            (&progress.0, &progress.1),
            resume,
        )
        .await;
        match result {
            Err(Error::RangeMismatch) if resume && attempt < 2 => resume = false,
            Err(Error::Transient(_)) if attempt < 2 => retry_wait(stop, attempt, None).await?,
            Err(Error::RangeMismatch) => {
                return Err(Error::Message(
                    "The FTP server returned a different file size than expected.".into(),
                ));
            }
            result => return result,
        }
    }
    unreachable!()
}

fn require_direct(proxy: &ProxySettings) -> Result<()> {
    if matches!(proxy, ProxySettings::Manual { .. })
        || matches!(proxy, ProxySettings::System)
            && [
                "ftp_proxy",
                "FTP_PROXY",
                "ftps_proxy",
                "FTPS_PROXY",
                "all_proxy",
                "ALL_PROXY",
            ]
            .into_iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    {
        return Err(Error::Message(
            "Select Direct in proxy settings to download from an FTP server.".into(),
        ));
    }
    Ok(())
}

struct FtpSource<'a> {
    url: &'a Url,
    address: Url,
    path: Cow<'a, str>,
    scheme: FtpScheme,
    tls: Option<TlsConnector>,
}

impl<'a> FtpSource<'a> {
    fn new(
        url: &'a Url,
        scheme: FtpScheme,
        make_tls: impl FnOnce() -> Result<TlsConnector>,
    ) -> Result<Self> {
        Self::with_path(url, ftp_path(url)?, scheme, make_tls)
    }

    fn with_path(
        url: &'a Url,
        path: Cow<'a, str>,
        scheme: FtpScheme,
        make_tls: impl FnOnce() -> Result<TlsConnector>,
    ) -> Result<Self> {
        let host = url.host_str().expect("validated FTP host");
        let port = url.port().unwrap_or_else(|| scheme.default_port());
        // FTPS URLs have opaque URL origins. Use the actual FTP endpoint for connection limits.
        let address = Url::parse(&format!("ftp://{host}:{port}/"))
            .map_err(|_| Error::Message("The FTP server address is invalid.".into()))?;
        let tls = (scheme != FtpScheme::Plain).then(make_tls).transpose()?;
        Ok(Self {
            url,
            address,
            path,
            scheme,
            tls,
        })
    }

    async fn login(&self, ftp: &mut AsyncRustlsFtpStream, stop: &CancellationToken) -> Result<()> {
        let user = drift_core::ftp_username(self.url)?;
        let password = if let Some(user) = user.as_deref() {
            let url = self.url.clone();
            let user = user.to_owned();
            let password = net(
                stop,
                tokio::task::spawn_blocking(move || credentials::transfer_password(&url, &user)),
            )
            .await?
            .map_err(|_| Error::Message("The saved FTPS login could not be read.".into()))??;
            Some(password.ok_or_else(|| {
                Error::Message("Save the FTPS username and password under Site login.".into())
            })?)
        } else {
            None
        };
        let username = user.as_deref().unwrap_or("anonymous");
        let password = password.as_deref().map_or("anonymous@", String::as_str);
        net(stop, ftp.login(username, password))
            .await?
            .map_err(|error| protocol_error("login", error))?;
        if self.scheme == FtpScheme::ImplicitTls {
            for command in ["PBSZ 0", "PROT P"] {
                net(stop, ftp.custom_command(command, &[Status::CommandOk]))
                    .await?
                    .map_err(|error| protocol_error("data channel protection", error))?;
            }
        }
        Ok(())
    }

    async fn connect(&self, stop: &CancellationToken) -> Result<(AsyncRustlsFtpStream, bool)> {
        let host = self
            .address
            .host_str()
            .expect("validated FTP endpoint")
            .trim_matches(['[', ']']);
        let port = self.address.port_or_known_default().expect("FTP port");
        let socket = net(stop, TcpStream::connect((host, port)))
            .await?
            .map_err(network_error)?;
        let peer = socket.peer_addr().map_err(network_error)?.ip();
        let ftp = match self.scheme {
            FtpScheme::Plain => {
                net(stop, AsyncRustlsFtpStream::connect_with_stream(socket)).await?
            }
            FtpScheme::ExplicitTls => {
                let ftp = net(stop, AsyncRustlsFtpStream::connect_with_stream(socket))
                    .await?
                    .map_err(|error| protocol_error("connection", error))?;
                let tls = self.tls.clone().expect("explicit TLS connector");
                net(stop, ftp.into_secure(AsyncRustlsConnector::from(tls), host)).await?
            }
            FtpScheme::ImplicitTls => {
                let tls = self.tls.clone().expect("implicit TLS connector");
                net(
                    stop,
                    AsyncRustlsFtpStream::connect_secure_implicit_with_stream(
                        socket,
                        AsyncRustlsConnector::from(tls),
                        host,
                    ),
                )
                .await?
            }
        }
        .map_err(|error| protocol_error("connection", error))?;
        let ftp = ftp.passive_stream_builder(move |passive| {
            // Use the server's control address for data, even if PASV advertises another host.
            Box::pin(async move {
                TcpStream::connect(SocketAddr::new(peer, passive.port()))
                    .await
                    .map_err(FtpError::ConnectionError)
            })
        });
        Ok((ftp, peer.is_ipv4()))
    }
}

fn platform_tls() -> Result<TlsConnector> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(BuilderVerifierExt::with_platform_verifier)
        .map_err(|_| {
            Error::Message("Could not initialize the system certificate verifier.".into())
        })?
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn download_once(
    client: &HttpClient,
    source: &FtpSource<'_>,
    stage: &Path,
    stop: &CancellationToken,
    progress: (&impl Fn(&str, Option<u64>, u64), &impl Fn(u64)),
    resume: bool,
) -> Result<PathBuf> {
    let (report, advance) = progress;
    let (url, path) = (source.url, source.path.as_ref());
    let _connection = client.reserve_connection(&source.address, stop).await?;
    let (mut ftp, ipv4) = source.connect(stop).await?;
    source.login(&mut ftp, stop).await?;
    net(stop, ftp.transfer_type(FileType::Binary))
        .await?
        .map_err(|error| protocol_error("binary mode", error))?;
    let size = metadata("file size", net(stop, ftp.size(path)).await?)?.map(|size| size as u64);
    let modified = if resume && size.is_some_and(|size| size > 0) {
        metadata("modification time", net(stop, ftp.mdtm(path)).await?)?
            .map(|time| time.to_string())
    } else {
        None
    };
    let sparse = size
        .zip(modified.as_ref())
        .map(|(size, modified)| {
            SparseFile::open(
                stage,
                (
                    url.to_string(),
                    size,
                    Validator("MDTM".into(), modified.clone()),
                ),
            )
        })
        .transpose()?;
    let mut start = sparse
        .as_ref()
        .and_then(|file| file.missing(1).first().map(|range| range.start))
        .unwrap_or(0);
    let data = match retrieve(&mut ftp, path, ipv4, start, stop).await {
        Err(Error::Message(_)) if start > 0 => {
            start = 0;
            retrieve(&mut ftp, path, ipv4, start, stop).await?
        }
        result => result?,
    };
    let name = filename(url, None);
    report(&name, size, start);
    let remaining = size.map(|size| size - start);
    if let Some(sparse) = sparse {
        if start == 0 {
            let mut sink = sparse.sink(0..size.expect("size of FTP checkpoint"))?;
            let result = receive(
                client,
                data,
                remaining,
                stop,
                |bytes| sink.write(bytes),
                advance,
            )
            .await;
            sparse.checkpoint()?;
            if matches!(result, Err(Error::Paused)) {
                report(&name, size, sparse.received());
            }
            result?;
        } else {
            // Keep the previous checkpoint until the resumed response has the right length
            // and the source metadata still matches. An interrupted attempt reuses the prior prefix.
            let mut file = OpenOptions::new().write(true).open(sparse.path())?;
            file.seek(SeekFrom::Start(start))?;
            let transfer = receive(
                client,
                data,
                remaining,
                stop,
                |bytes| file.write_all(bytes),
                advance,
            )
            .await;
            if matches!(transfer, Err(Error::Paused)) {
                report(&name, size, start);
            }
            transfer?;
            let final_size =
                metadata("file size", net(stop, ftp.size(path)).await?)?.map(|size| size as u64);
            let final_modified = metadata("modification time", net(stop, ftp.mdtm(path)).await?)?
                .map(|time| time.to_string());
            if final_size != size || final_modified != modified {
                return Err(Error::RangeMismatch);
            }
            file.sync_data()?;
        }
        Ok(sparse.path())
    } else {
        let destination = stage.join("full");
        let mut file = File::create(&destination)?;
        receive(
            client,
            data,
            remaining,
            stop,
            |bytes| file.write_all(bytes),
            advance,
        )
        .await?;
        file.sync_data()?;
        Ok(destination)
    }
}

async fn retrieve(
    ftp: &mut AsyncRustlsFtpStream,
    path: &str,
    ipv4: bool,
    start: u64,
    stop: &CancellationToken,
) -> Result<DownloadStream> {
    let offset = usize::try_from(start)
        .map_err(|_| Error::Message("FTP resume offset is too large.".into()))?;
    ftp.set_mode(Mode::ExtendedPassive);
    net(stop, ftp.resume_transfer(offset))
        .await?
        .map_err(|error| protocol_error("resume", error))?;
    let data = net(stop, ftp.retr_as_stream(path)).await?;
    let data = match data {
        Err(FtpError::UnexpectedResponse(response))
            if ipv4 && matches!(response.status.code(), 500 | 501 | 502 | 504 | 522) =>
        {
            ftp.set_mode(Mode::Passive);
            net(stop, ftp.resume_transfer(offset))
                .await?
                .map_err(|error| protocol_error("resume", error))?;
            net(stop, ftp.retr_as_stream(path)).await?
        }
        result => result,
    };
    data.map_err(|error| protocol_error("download request", error))
}

async fn receive(
    client: &HttpClient,
    mut data: DownloadStream,
    mut remaining: Option<u64>,
    stop: &CancellationToken,
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
    advance: &impl Fn(u64),
) -> Result<()> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = net(stop, data.read(&mut buffer))
            .await?
            .map_err(network_error)?;
        if read == 0 {
            break;
        }
        if let Some(remaining) = &mut remaining {
            *remaining = remaining
                .checked_sub(read as u64)
                .ok_or(Error::RangeMismatch)?;
        }
        let mut chunk = &buffer[..read];
        while !chunk.is_empty() {
            let count = client.limit_chunk(chunk.len(), stop).await?;
            write(&chunk[..count])?;
            advance(count as u64);
            chunk = &chunk[count..];
        }
    }
    net(stop, data.finish())
        .await?
        .map_err(|error| protocol_error("transfer completion", error))?;
    if remaining.is_some_and(|bytes| bytes != 0) {
        return Err(Error::RangeMismatch);
    }
    Ok(())
}

fn metadata<T>(action: &str, reply: FtpResult<T>) -> Result<Option<T>> {
    match reply {
        Ok(value) => Ok(Some(value)),
        Err(FtpError::UnexpectedResponse(_) | FtpError::BadResponse) => Ok(None),
        Err(error) => Err(protocol_error(action, error)),
    }
}

async fn net<T>(stop: &CancellationToken, future: impl Future<Output = T>) -> Result<T> {
    tokio::select! {
        biased;
        _ = stop.cancelled() => Err(Error::Paused),
        reply = timeout(TIMEOUT, future) => reply.map_err(|_| Error::Transient("The FTP server timed out.".into())),
    }
}

fn network_error(error: io::Error) -> Error {
    Error::Transient(format!("FTP connection failed. {error}"))
}

fn protocol_error(action: &str, error: FtpError) -> Error {
    match error {
        FtpError::ConnectionError(error) => network_error(error),
        FtpError::SecureError(_) => {
            Error::Message("Could not establish a trusted FTPS connection.".into())
        }
        FtpError::UnexpectedResponse(response) => {
            let code = response.status.code();
            let message = format!("FTP {action} returned status {code}.");
            if (400..500).contains(&code) {
                Error::Transient(message)
            } else {
                Error::Message(message)
            }
        }
        _ => Error::Message(format!("FTP {action} failed.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drift_core::{ConnectionLimits, validate_download_url};
    use rcgen::generate_simple_self_signed;
    use suppaftp::tokio_rustls::TlsAcceptor;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    #[tokio::test]
    async fn ftps_transfers_control_and_payload_over_tls() {
        let cert = generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let certificate = cert.cert.der().clone();
        let key = rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.clone()], key.into())
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let mut roots = rustls::RootCertStore::empty();
        roots.add(certificate).unwrap();
        let client_tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let client_tls = TlsConnector::from(Arc::new(client_tls));
        let payload = b"this FTP payload was encrypted";
        for (scheme, address_scheme) in [
            (FtpScheme::ExplicitTls, "ftpes"),
            (FtpScheme::ImplicitTls, "ftps"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let acceptor = acceptor.clone();
            let url = validate_download_url(&format!(
                "{address_scheme}://{}/file.bin",
                listener.local_addr().unwrap()
            ))
            .unwrap();
            let server = tokio::spawn(async move {
                let (mut control, _) = listener.accept().await.unwrap();
                if scheme == FtpScheme::ExplicitTls {
                    control.write_all(b"220 ready\r\n").await.unwrap();
                    let mut reader = BufReader::new(control);
                    let mut command = String::new();
                    reader.read_line(&mut command).await.unwrap();
                    assert_eq!(command.trim_end(), "AUTH TLS");
                    control = reader.into_inner();
                    control.write_all(b"234 start TLS\r\n").await.unwrap();
                }
                let mut control = acceptor.accept(control).await.unwrap();
                if scheme == FtpScheme::ImplicitTls {
                    control.write_all(b"220 ready\r\n").await.unwrap();
                }
                let mut control = BufReader::new(control);
                let mut command = String::new();
                let mut data = None;
                let mut protected = false;
                while control.read_line(&mut command).await.unwrap() != 0 {
                    let reply = match command.trim_end() {
                        "PBSZ 0" | "TYPE I" => "200 ok".into(),
                        "PROT P" => {
                            protected = true;
                            "200 protected".into()
                        }
                        "USER anonymous" => "230 accepted".into(),
                        "SIZE file.bin" => format!("213 {}", payload.len()),
                        "EPSV" => {
                            let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
                            let port = socket.local_addr().unwrap().port();
                            data = Some(socket);
                            format!("229 Entering Extended Passive Mode (|||{port}|)")
                        }
                        "RETR file.bin" => {
                            assert!(protected);
                            control.get_mut().write_all(b"150 ready\r\n").await.unwrap();
                            let (socket, _) = data.take().unwrap().accept().await.unwrap();
                            let mut stream = acceptor.accept(socket).await.unwrap();
                            stream.write_all(payload).await.unwrap();
                            stream.shutdown().await.unwrap();
                            control
                                .get_mut()
                                .write_all(b"226 transfer complete\r\n")
                                .await
                                .unwrap();
                            control.get_mut().shutdown().await.unwrap();
                            return;
                        }
                        _ => panic!("Unexpected FTPS command {command:?}"),
                    };
                    control
                        .get_mut()
                        .write_all(format!("{reply}\r\n").as_bytes())
                        .await
                        .unwrap();
                    command.clear();
                }
            });
            let stage = std::env::temp_dir().join(format!("drift-ftps-{}", uuid::Uuid::new_v4()));
            prepare_stage(&stage).unwrap();
            let client =
                HttpClient::new(ConnectionLimits::default(), &ProxySettings::Direct, None).unwrap();
            let source = FtpSource::new(&url, scheme, || Ok(client_tls.clone())).unwrap();
            let report = |_: &str, _, _| {};
            let advance = |_| {};
            let path = download_once(
                &client,
                &source,
                &stage,
                &CancellationToken::new(),
                (&report, &advance),
                false,
            )
            .await
            .unwrap();
            assert_eq!(std::fs::read(path).unwrap(), payload);
            std::fs::remove_dir_all(stage).unwrap();
            timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap();
        }
    }
}
