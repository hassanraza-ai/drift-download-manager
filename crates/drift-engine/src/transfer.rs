use drift_core::{Error, Result, SourceInfo, check, validate_url};
use drift_http::{
    bounds, filename, header_text, identity_encoding, length, request, strong_validator,
};
use drift_store::{SparseFile, prepare_stage};
use std::{
    fs::File,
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

fn stream(
    response: &mut Response<ureq::Body>,
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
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
        write(&buffer[..read])?;
        advance(read as u64);
        if let Some(bytes) = &mut remaining {
            *bytes -= read as u64;
        }
    }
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
    report(&source, 0);
    let target = stage.join("full");
    let mut file = File::create(&target)?;
    stream(
        &mut response,
        |chunk| file.write_all(chunk),
        source.size,
        || check(stop),
        advance,
    )?;
    file.sync_data()?;
    Ok(target)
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
    let sparse = SparseFile::open(stage, (source.url.to_string(), total, validator.clone()))?;
    sparse.import_legacy_parts(stop)?;
    report(source, sparse.received());
    let partitions = (connections as u64).min((total / MIN_SEGMENT).clamp(1, 8));
    let segments = sparse.missing(partitions);
    let peer_stop = AtomicBool::new(false);

    let result = segments.chunks(connections).try_for_each(|group| {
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
                            let start = segment.start;
                            let end = segment.end - 1;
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
                            let mut sink = sparse.sink(segment.clone())?;
                            stream(
                                &mut response,
                                |chunk| sink.write(chunk),
                                Some(expected),
                                stopped,
                                advance,
                            )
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
        })
    });
    sparse.checkpoint()?;
    result?;
    if sparse.received() != total {
        return Err(Error::Message(
            "The segmented transfer is incomplete.".into(),
        ));
    }
    Ok(sparse.path())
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
