use drift_core::{CancellationToken, Error, Result, Validator, ftp_path, proxy::ProxySettings};
use drift_http::{HttpClient, filename, retry_wait};
use drift_store::{SparseFile, prepare_stage};
use std::{
    fs::{File, OpenOptions},
    future::Future,
    io::{self, Seek, SeekFrom, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use suppaftp::{
    FtpError, Mode,
    tokio::{AsyncFtpStream, AsyncNoTlsStream, TransferStream},
    types::{FileType, FtpResult},
};
use tokio::{io::AsyncReadExt, net::TcpStream, time::timeout};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(10);
type DownloadStream = TransferStream<AsyncNoTlsStream>;

pub(crate) async fn download(
    client: &HttpClient,
    url: &Url,
    stage: &Path,
    proxy: &ProxySettings,
    stop: &CancellationToken,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    if matches!(proxy, ProxySettings::Manual { .. })
        || matches!(proxy, ProxySettings::System)
            && ["ftp_proxy", "FTP_PROXY", "all_proxy", "ALL_PROXY"]
                .into_iter()
                .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    {
        return Err(Error::Message(
            "Select Direct in proxy settings to download from an FTP server.".into(),
        ));
    }
    let path = ftp_path(url)?;
    prepare_stage(stage)?;
    let mut resume = true;
    for attempt in 0..=2 {
        let result =
            download_once(client, url, &path, stage, stop, (&report, &advance), resume).await;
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

async fn download_once(
    client: &HttpClient,
    url: &Url,
    path: &str,
    stage: &Path,
    stop: &CancellationToken,
    progress: (&impl Fn(&str, Option<u64>, u64), &impl Fn(u64)),
    resume: bool,
) -> Result<PathBuf> {
    let (report, advance) = progress;
    let _connection = client.reserve_connection(url, stop).await?;
    let host = url
        .host_str()
        .expect("validated FTP host")
        .trim_matches(['[', ']']);
    let address = (host, url.port().unwrap_or(21));
    let socket = net(stop, TcpStream::connect(address))
        .await?
        .map_err(network_error)?;
    let peer = socket.peer_addr().map_err(network_error)?.ip();
    let mut ftp = net(stop, AsyncFtpStream::connect_with_stream(socket))
        .await?
        .map_err(|error| protocol_error("connection", error))?
        .passive_stream_builder(move |passive| {
            // Use the server's control address for the data connection, even if PASV advertises another host.
            Box::pin(async move {
                TcpStream::connect(SocketAddr::new(peer, passive.port()))
                    .await
                    .map_err(FtpError::ConnectionError)
            })
        });
    net(stop, ftp.login("anonymous", "anonymous@"))
        .await?
        .map_err(|error| protocol_error("anonymous login", error))?;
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
    let data = match retrieve(&mut ftp, path, peer.is_ipv4(), start, stop).await {
        Err(Error::Message(_)) if start > 0 => {
            start = 0;
            retrieve(&mut ftp, path, peer.is_ipv4(), start, stop).await?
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
    ftp: &mut AsyncFtpStream,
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
