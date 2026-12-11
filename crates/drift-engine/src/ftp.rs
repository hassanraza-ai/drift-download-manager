use drift_core::{CancellationToken, Error, Result, ftp_path, proxy::ProxySettings};
use drift_http::{HttpClient, filename, retry_wait};
use drift_store::prepare_stage;
use std::{
    fs::File,
    future::Future,
    io::{self, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use suppaftp::{FtpError, Mode, tokio::AsyncFtpStream, types::FileType};
use tokio::{io::AsyncReadExt, net::TcpStream, time::timeout};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(10);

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
    let destination = stage.join("full");
    for attempt in 0..=2 {
        let result = download_once(client, url, &path, &destination, stop, &report, &advance).await;
        match result {
            Ok(()) => return Ok(destination),
            Err(Error::Transient(_)) if attempt < 2 => retry_wait(stop, attempt, None).await?,
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

async fn download_once(
    client: &HttpClient,
    url: &Url,
    path: &str,
    destination: &Path,
    stop: &CancellationToken,
    report: &impl Fn(&str, Option<u64>, u64),
    advance: &impl Fn(u64),
) -> Result<()> {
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
    let size = match net(stop, ftp.size(path)).await? {
        Ok(size) => Some(size as u64),
        Err(FtpError::UnexpectedResponse(_)) => None,
        Err(error) => return Err(protocol_error("file size", error)),
    };
    report(&filename(url, None), size, 0);
    ftp.set_mode(Mode::ExtendedPassive);
    let data = net(stop, ftp.retr_as_stream(path)).await?;
    let mut data = match data {
        Err(FtpError::UnexpectedResponse(response))
            if peer.is_ipv4() && matches!(response.status.code(), 500 | 501 | 502 | 504 | 522) =>
        {
            ftp.set_mode(Mode::Passive);
            net(stop, ftp.retr_as_stream(path)).await?
        }
        result => result,
    }
    .map_err(|error| protocol_error("download request", error))?;

    let mut file = File::create(destination)?;
    let mut remaining = size;
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = net(stop, data.read(&mut buffer))
            .await?
            .map_err(network_error)?;
        if read == 0 {
            break;
        }
        if let Some(remaining) = &mut remaining {
            *remaining = remaining.checked_sub(read as u64).ok_or_else(|| {
                Error::Transient("The FTP server returned more data than expected.".into())
            })?;
        }
        let mut chunk = &buffer[..read];
        while !chunk.is_empty() {
            let count = client.limit_chunk(chunk.len(), stop).await?;
            file.write_all(&chunk[..count])?;
            advance(count as u64);
            chunk = &chunk[count..];
        }
    }
    net(stop, data.finish())
        .await?
        .map_err(|error| protocol_error("transfer completion", error))?;
    if remaining.is_some_and(|bytes| bytes != 0) {
        return Err(Error::Transient(
            "The FTP server closed the transfer before the complete file arrived.".into(),
        ));
    }
    file.sync_data()?;
    Ok(())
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
