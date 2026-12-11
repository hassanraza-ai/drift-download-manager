use drift_core::{Error, Result, SourceInfo, Validator, check, validate_url};
use drift_http::{
    bounds, filename, header_text, identity_encoding, length, request, strong_validator,
};
use drift_store::{prepare_stage, read_json, write_json};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
    time::Duration,
};
use ureq::http::Response;
use url::Url;

const CHUNK: usize = 128 * 1024;
const MIN_SEGMENT: u64 = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize, Serialize)]
struct Manifest {
    identity: (String, u64, Validator),
    count: usize,
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn discard_parts(stage: &Path) -> io::Result<()> {
    for entry in stage.read_dir()? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with("part-") {
            fs::remove_file(entry.path())?;
        }
    }
    remove_if_exists(&stage.join("parts.json"))
}

fn stream(
    response: &mut Response<ureq::Body>,
    target: &mut File,
    mut remaining: Option<u64>,
    stopped: impl Fn() -> Result<()>,
    advance: impl Fn(u64),
) -> Result<()> {
    let mut reader = response.body_mut().as_reader();
    let mut buffer = vec![0; CHUNK];
    while remaining != Some(0) {
        stopped()?;
        let limit = remaining.unwrap_or(CHUNK as u64).min(CHUNK as u64) as usize;
        let read = reader
            .read(&mut buffer[..limit])
            .map_err(|error| Error::Message(format!("The connection was interrupted. {error}")))?;
        if read == 0 {
            if remaining.is_some() {
                return Err(Error::Message(
                    "The connection closed before the file was complete.".into(),
                ));
            }
            break;
        }
        target.write_all(&buffer[..read])?;
        advance(read as u64);
        if let Some(bytes) = &mut remaining {
            *bytes -= read as u64;
        }
    }
    target.sync_data()?;
    Ok(())
}

fn full(
    url: Url,
    mut response: Response<ureq::Body>,
    stage: &Path,
    stop: &AtomicBool,
    report: impl Fn(&SourceInfo, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    let status = response.status();
    if !status.is_success() {
        return Err(Error::Message(format!(
            "Server returned HTTP {}.",
            status.as_u16()
        )));
    }
    if status.as_u16() != 200 || !identity_encoding(response.headers()) {
        return Err(Error::Message(
            "The server returned an unsupported file response.".into(),
        ));
    }
    let headers = response.headers();
    let source = SourceInfo {
        name: filename(&url, Some(headers)),
        size: length(headers),
        url,
        validator: None,
    };
    discard_parts(stage)?;
    report(&source, 0);
    let target = stage.join("full");
    stream(
        &mut response,
        &mut File::create(&target)?,
        source.size,
        || check(stop),
        advance,
    )?;
    Ok(target)
}

struct Segment {
    part: PathBuf,
    start: u64,
    end: u64,
    size: u64,
}

fn ranged(
    agent: &ureq::Agent,
    source: &SourceInfo,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: impl Fn(&SourceInfo, u64),
    advance: &(impl Fn(u64) + Sync),
) -> Result<PathBuf> {
    let total = source.size.expect("validated range size");
    let validator = source.validator.as_ref().expect("validated range header");
    let manifest_path = stage.join("parts.json");
    let identity = (source.url.to_string(), total, validator.clone());
    let count = match read_json::<Manifest>(&manifest_path) {
        Ok(old) if old.identity == identity && (1..=8).contains(&old.count) => old.count,
        _ => {
            discard_parts(stage)?;
            let count = connections.min((total / MIN_SEGMENT).clamp(1, 8) as usize);
            write_json(&manifest_path, &Manifest { identity, count })?;
            count
        }
    };
    let width = total / count as u64;
    let remainder = total % count as u64;
    let boundary = |i: u64| width * i + remainder * i / count as u64;
    let mut segments = Vec::with_capacity(count);
    for index in 0..count as u64 {
        let (start, end) = (boundary(index), boundary(index + 1) - 1);
        let part = stage.join(format!("part-{index}"));
        let mut size = match part.metadata() {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        if size > end - start + 1 {
            fs::remove_file(&part)?;
            size = 0;
        }
        segments.push(Segment {
            part,
            start,
            end,
            size,
        });
    }
    report(source, segments.iter().map(|segment| segment.size).sum());

    let peer_stop = AtomicBool::new(false);
    for group in segments.chunks(connections) {
        thread::scope(|scope| {
            let workers: Vec<_> = group
                .iter()
                .map(|segment| {
                    scope.spawn(|| {
                        let stopped = || {
                            check(stop)?;
                            check(&peer_stop)
                        };
                        let fetch = || {
                            stopped()?;
                            if segment.size == segment.end - segment.start + 1 {
                                return Ok(());
                            }
                            let start = segment.start + segment.size;
                            let end = segment.end;
                            let (url, mut response) = request(
                                agent,
                                source.url.clone(),
                                Some((start, end)),
                                Some(validator),
                                stop,
                            )?;
                            let headers = response.headers();
                            let expected = end - start + 1;
                            if url != source.url
                                || response.status().as_u16() != 206
                                || bounds(headers) != Some((start, end, total))
                                || !identity_encoding(headers)
                                || length(headers).is_some_and(|bytes| bytes != expected)
                                || header_text(headers, &validator.0)
                                    .is_some_and(|value| value != validator.1)
                            {
                                return Err(Error::RangeMismatch);
                            }
                            let mut file = OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&segment.part)?;
                            stream(&mut response, &mut file, Some(expected), stopped, advance)
                        };
                        let result = fetch();
                        if result.is_err() {
                            peer_stop.store(true, Relaxed);
                        }
                        result
                    })
                })
                .collect();
            let mut error = None;
            for worker in workers {
                if let Err(failure) = worker.join().unwrap_or_else(|_| {
                    Err(Error::Message(
                        "A transfer worker stopped unexpectedly.".into(),
                    ))
                }) && (error.is_none()
                    || matches!(error, Some(Error::Paused))
                    || matches!(failure, Error::RangeMismatch))
                {
                    error = Some(failure);
                }
            }
            check(stop)?;
            error.map_or(Ok(()), Err)
        })?;
    }
    if count == 1 {
        return Ok(segments.remove(0).part);
    }

    let staged = stage.join("assembled");
    let mut target = File::create(&staged)?;
    let mut buffer = vec![0; CHUNK];
    for segment in segments {
        let mut file = File::open(segment.part)?;
        loop {
            check(stop)?;
            let size = file.read(&mut buffer)?;
            if size == 0 {
                break;
            }
            target.write_all(&buffer[..size])?;
        }
    }
    target.sync_all()?;
    Ok(staged)
}

pub fn download(
    url: &str,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: impl Fn(&SourceInfo, u64),
    advance: impl Fn(u64) + Sync,
) -> Result<PathBuf> {
    check(stop)?;
    prepare_stage(stage)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_resolve(Some(TIMEOUT))
        .timeout_connect(Some(TIMEOUT))
        .timeout_recv_response(Some(TIMEOUT))
        .timeout_per_read(Some(TIMEOUT))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let original = validate_url(url)?;
    let (url, probe) = request(&agent, original.clone(), Some((0, 0)), None, stop)?;
    let status = probe.status().as_u16();
    if status == 200 {
        return full(url, probe, stage, stop, report, advance);
    }
    if status == 206 {
        let headers = probe.headers();
        if let Some((0, 0, size)) = bounds(headers)
            && size > 0
            && identity_encoding(headers)
            && let Some(validator) = strong_validator(headers)
        {
            let source = SourceInfo {
                name: filename(&url, Some(headers)),
                url,
                size: Some(size),
                validator: Some(validator),
            };
            drop(probe);
            remove_if_exists(&stage.join("full"))?;
            match ranged(&agent, &source, stage, connections, stop, &report, &advance) {
                Err(Error::RangeMismatch) => (),
                result => return result,
            }
        }
    } else if !matches!(status, 400 | 416 | 501) {
        return Err(Error::Message(format!("Server returned HTTP {status}.")));
    }
    let (url, response) = request(&agent, original, None, None, stop)?;
    full(url, response, stage, stop, report, advance)
}
