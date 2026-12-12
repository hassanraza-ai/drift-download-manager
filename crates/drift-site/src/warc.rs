use crate::{Project, frontier, links, load, project_lock};
use drift_core::{CancellationToken, Error, Result, check, site::normalize_url};
use http::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use url::{Position, Url};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
pub(crate) struct Record {
    address: String,
    timestamp: jiff::Timestamp,
    response_headers: Vec<(String, String)>,
    length: u64,
    original_body: bool,
}

impl Record {
    pub(crate) fn new(url: &Url, headers: &HeaderMap) -> Self {
        let response_headers = headers
            .iter()
            .filter_map(|(name, value)| {
                if archived_header(name.as_str()) {
                    Some((name.to_string(), value.to_str().ok()?.to_owned()))
                } else {
                    None
                }
            })
            .collect();
        Self {
            address: url.to_string(),
            timestamp: jiff::Timestamp::now(),
            response_headers,
            length: 0,
            original_body: false,
        }
    }

    pub(crate) fn save(
        mut self,
        records: &Path,
        name: &str,
        written: u64,
        original: Option<&[u8]>,
    ) -> Result<()> {
        self.original_body = original.is_some();
        self.length = original.map_or(written, |body| body.len() as u64);
        if let Some(body) = original {
            let mut temp = tempfile::NamedTempFile::new_in(records)?;
            temp.write_all(body)?;
            temp.as_file().sync_all()?;
            temp.persist(records.join(format!("{name}.body")))
                .map_err(|error| Error::from(error.error))?;
        }
        drift_store::write_json(&records.join(format!("{name}.json")), &self)?;
        Ok(())
    }
}

pub fn export_warc(directory: &Path, destination: &Path, stop: &CancellationToken) -> Result<()> {
    let directory = directory.canonicalize()?;
    let project: Project = load(&directory)?;
    if !project.record_warc {
        return Err(Error::Message(
            "Enable WARC recording when creating the site project.".into(),
        ));
    }
    let start = project.validate()?;
    let _lock = project_lock(&directory)?;
    let files = directory.join("files");
    let records = directory.join("records");
    for folder in [&files, &records] {
        if !fs::symlink_metadata(folder)?.is_dir() {
            return Err(Error::Message(
                "The site project's capture directory is unavailable.".into(),
            ));
        }
    }
    let database = frontier::open(&directory)?;
    let addresses = frontier::saved_addresses(&database)?;
    if addresses.is_empty() {
        return Err(Error::Message(
            "This site project has no captured responses.".into(),
        ));
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    let mut buffer = vec![0; 64 * 1024];
    for address in addresses {
        check(stop)?;
        let url = normalize_url(&address)?;
        let name = links::local_name(&url, &start);
        let metadata = records.join(format!("{name}.json"));
        if !fs::symlink_metadata(&metadata)?.is_file() {
            return Err(Error::Message("A captured response is unavailable.".into()));
        }
        let record: Record = drift_store::read_json(&metadata)?;
        let path = if record.original_body {
            records.join(format!("{name}.body"))
        } else {
            files.join(&name)
        };
        if !fs::symlink_metadata(&path)?.is_file() || fs::metadata(&path)?.len() != record.length {
            return Err(Error::Message(
                "A captured response body has changed or is missing.".into(),
            ));
        }
        write_record_pair(&mut output, record, File::open(path)?, &mut buffer, stop)?;
    }
    output.as_file().sync_all()?;
    output
        .persist_noclobber(destination)
        .map_err(|error| Error::from(error.error))?;
    Ok(())
}

fn archived_header(name: &str) -> bool {
    !matches!(
        name,
        "authorization"
            | "proxy-authorization"
            | "proxy-authenticate"
            | "cookie"
            | "set-cookie"
            | "transfer-encoding"
            | "connection"
            | "trailer"
            | "keep-alive"
            | "content-length"
            | "upgrade"
    )
}

fn write_record_pair(
    output: &mut impl Write,
    record: Record,
    mut body: File,
    buffer: &mut [u8],
    stop: &CancellationToken,
) -> Result<()> {
    let url = normalize_url(&record.address)?;
    let host = &url[Position::BeforeHost..Position::AfterPort];
    let path = &url[Position::BeforePath..Position::AfterQuery];
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Drift/{}\r\nAccept-Encoding: identity\r\n\r\n",
        env!("CARGO_PKG_VERSION"),
    );
    let request_id = Uuid::new_v4();
    let response_id = Uuid::new_v4();
    warc_headers(
        output,
        "request",
        &url,
        record.timestamp,
        request_id,
        response_id,
        request.len() as u64,
    )?;
    output.write_all(request.as_bytes())?;
    output.write_all(b"\r\n\r\n")?;

    let mut response = Vec::new();
    response.write_all(b"HTTP/1.1 200 OK\r\n")?;
    for (name, value) in record.response_headers {
        if let Ok(name) = HeaderName::from_bytes(name.as_bytes())
            && archived_header(name.as_str())
            && let Ok(value) = HeaderValue::from_str(&value)
        {
            write!(response, "{name}: ")?;
            response.write_all(value.as_bytes())?;
            response.write_all(b"\r\n")?;
        }
    }
    write!(response, "Content-Length: {}\r\n\r\n", record.length)?;
    let length = (response.len() as u64)
        .checked_add(record.length)
        .ok_or_else(|| Error::Message("The captured response is too large.".into()))?;
    warc_headers(
        output,
        "response",
        &url,
        record.timestamp,
        response_id,
        request_id,
        length,
    )?;
    output.write_all(&response)?;
    let mut remaining = record.length;
    while remaining > 0 {
        check(stop)?;
        let maximum = buffer
            .len()
            .min(usize::try_from(remaining).unwrap_or(usize::MAX));
        let bytes = body.read(&mut buffer[..maximum])?;
        if bytes == 0 {
            return Err(Error::Message(
                "A captured response ended unexpectedly.".into(),
            ));
        }
        output.write_all(&buffer[..bytes])?;
        remaining -= bytes as u64;
    }
    output.write_all(b"\r\n\r\n")?;
    Ok(())
}

fn warc_headers(
    output: &mut impl Write,
    kind: &str,
    url: &Url,
    date: jiff::Timestamp,
    id: Uuid,
    related: Uuid,
    length: u64,
) -> Result<()> {
    write!(
        output,
        "WARC/1.1\r\nWARC-Type: {kind}\r\nWARC-Target-URI: {url}\r\nWARC-Date: {date}\r\nWARC-Record-ID: <urn:uuid:{id}>\r\nWARC-Concurrent-To: <urn:uuid:{related}>\r\nContent-Type: application/http; msgtype={kind}\r\nContent-Length: {length}\r\n\r\n",
    )?;
    Ok(())
}
