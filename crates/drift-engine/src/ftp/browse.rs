use super::{DownloadStream, FtpSource, platform_tls, protocol_error};
use drift_core::{
    CancellationToken, Error, FtpScheme, Result, WebDavResource, proxy::ProxySettings,
};
use drift_http::HttpClient;
use std::{collections::HashSet, time::Duration};
use suppaftp::{FtpError, Mode, Status, list::File, tokio::AsyncRustlsFtpStream, types::FtpResult};
use tokio::io::AsyncReadExt;
use url::Url;

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 5_000;

pub fn list_blocking(address: &str, proxy: &ProxySettings) -> Result<Vec<WebDavResource>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = HttpClient::new(Default::default(), proxy, None)?;
    runtime.block_on(list(&client, address, proxy, &CancellationToken::new()))
}

pub async fn list(
    client: &HttpClient,
    address: &str,
    proxy: &ProxySettings,
    stop: &CancellationToken,
) -> Result<Vec<WebDavResource>> {
    super::require_direct(proxy)?;
    let url = Url::parse(address.trim()).map_err(|_| invalid_address())?;
    let scheme = FtpScheme::from_url(&url).ok_or_else(invalid_address)?;
    let path = drift_core::ftp_directory_path(&url)?;
    let source = FtpSource::with_path(&url, path, scheme, platform_tls)?;
    tokio::time::timeout(
        Duration::from_secs(20),
        list_directory(client, &source, stop),
    )
    .await
    .map_err(|_| Error::Transient("The FTP directory request timed out.".into()))?
}

fn invalid_address() -> Error {
    Error::Message("Enter an anonymous FTP or FTPS directory address.".into())
}

async fn list_directory(
    client: &HttpClient,
    source: &FtpSource<'_>,
    stop: &CancellationToken,
) -> Result<Vec<WebDavResource>> {
    let _permit = client.reserve_connection(&source.address, stop).await?;
    let (mut ftp, ipv4) = source.connect(stop).await?;
    source.login(&mut ftp, stop).await?;
    if !source.path.is_empty() {
        super::net(stop, ftp.cwd(source.path.as_ref()))
            .await?
            .map_err(|error| protocol_error("directory change", error))?;
    }
    ftp.set_mode(Mode::ExtendedPassive);
    let transfer = listing_stream(&mut ftp, "MLSD", ipv4, stop).await?;
    let (machine_readable, mut data) = match transfer {
        Err(FtpError::UnexpectedResponse(response))
            if matches!(response.status.code(), 500 | 501 | 502 | 504) =>
        {
            let data = listing_stream(&mut ftp, "LIST", ipv4, stop)
                .await?
                .map_err(|error| protocol_error("directory listing", error))?;
            (false, data)
        }
        result => (
            true,
            result.map_err(|error| protocol_error("directory listing", error))?,
        ),
    };

    let mut bytes = Vec::new();
    super::net(
        stop,
        (&mut data).take(MAX_BYTES + 1).read_to_end(&mut bytes),
    )
    .await?
    .map_err(super::network_error)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Error::Message("The FTP listing exceeds 2 MiB.".into()));
    }
    super::net(stop, data.finish())
        .await?
        .map_err(|error| protocol_error("directory listing completion", error))?;
    parse(source.url, &bytes, machine_readable)
}

async fn listing_stream(
    ftp: &mut AsyncRustlsFtpStream,
    command: &str,
    ipv4: bool,
    stop: &CancellationToken,
) -> Result<FtpResult<DownloadStream>> {
    let start = [Status::AlreadyOpen, Status::AboutToSend];
    match super::net(stop, ftp.custom_data_command(command, &start)).await? {
        Err(FtpError::UnexpectedResponse(response))
            if ipv4 && matches!(response.status.code(), 500 | 501 | 502 | 504 | 522) =>
        {
            ftp.set_mode(Mode::Passive);
            super::net(stop, ftp.custom_data_command(command, &start))
                .await
                .map(|result| result.map(|(_, data)| data))
        }
        result => Ok(result.map(|(_, data)| data)),
    }
}

fn parse(base: &Url, bytes: &[u8], machine_readable: bool) -> Result<Vec<WebDavResource>> {
    let mut seen = HashSet::new();
    let mut resources = Vec::new();
    for line in bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
    {
        let line = line.trim_end_matches('\r');
        let entry = if machine_readable {
            facts(line)
        } else {
            File::try_from(line)
                .ok()
                .filter(|entry| entry.is_directory() || entry.is_file())
                .map(|entry| {
                    (
                        entry.name().to_owned(),
                        entry.is_directory(),
                        Some(entry.size() as u64),
                    )
                })
        };
        let Some((name, collection, size)) = entry else {
            continue;
        };
        if name.is_empty()
            || matches!(name.as_str(), "." | "..")
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
            || !seen.insert(name.clone())
        {
            continue;
        }
        if resources.len() == MAX_ENTRIES {
            return Err(Error::Message(
                "The FTP directory contains more than 5,000 entries.".into(),
            ));
        }
        let mut url = base.clone();
        url.set_fragment(None);
        {
            let mut path = url.path_segments_mut().map_err(|_| invalid_address())?;
            path.pop_if_empty().push(&name);
            if collection {
                path.push("");
            }
        }
        resources.push(WebDavResource {
            url: url.into(),
            name,
            collection,
            size: if collection { None } else { size },
        });
    }
    resources.sort_by(|a, b| {
        b.collection
            .cmp(&a.collection)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(resources)
}

fn facts(line: &str) -> Option<(String, bool, Option<u64>)> {
    let (facts, name) = line.split_once(' ')?;
    let mut collection = None;
    let mut size = None;
    for fact in facts.split(';') {
        let Some((key, value)) = fact.split_once('=') else {
            continue;
        };
        if key.eq_ignore_ascii_case("type") {
            if value.eq_ignore_ascii_case("dir") {
                collection = Some(true);
            } else if value.eq_ignore_ascii_case("file") {
                collection = Some(false);
            } else {
                return None;
            }
        } else if key.eq_ignore_ascii_case("size") {
            size = value.parse::<u64>().ok();
        }
    }
    Some((name.to_owned(), collection?, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftp_listing_keeps_direct_descendants_and_percent_encodes_names() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
            thread,
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut stream = BufReader::new(stream);
            stream.get_mut().write_all(b"220 fixture\r\n").unwrap();
            let passive = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = passive.local_addr().unwrap().port();
            for (command, reply) in [
                ("USER anonymous", "230 Logged in".to_owned()),
                ("CWD pub/", "250 Opened".to_owned()),
                (
                    "EPSV",
                    format!("229 Entering Extended Passive Mode (|||{port}|)"),
                ),
                ("MLSD", "150 Sending listing".to_owned()),
            ] {
                let mut request = String::new();
                stream.read_line(&mut request).unwrap();
                assert_eq!(request.trim_end(), command);
                write!(stream.get_mut(), "{reply}\r\n").unwrap();
            }
            let (mut data, _) = passive.accept().unwrap();
            data.write_all(b"Type=cdir; /pub\r\nType=pdir; /\r\nType=dir; manuals\r\nType=file;Size=123; payload #1.zip\r\nType=file;Size=1; ../escape\r\n").unwrap();
            drop(data);
            stream
                .get_mut()
                .write_all(b"226 Listing complete\r\n")
                .unwrap();
        });
        let base = format!("ftp://{address}/pub/");
        let rows = list_blocking(&base, &ProxySettings::Direct).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].url, format!("{base}manuals/"));
        assert_eq!(rows[1].url, format!("{base}payload%20%231.zip"));
        assert_eq!(rows[1].size, Some(123));
        server.join().unwrap();
    }
}
