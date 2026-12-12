use crate::segments::{ActiveSegment, SAMPLE_INTERVAL, Segment, SplitPolicy};
use drift_core::{CancellationToken, Error, Result, SourceInfo, check, validate_url};
use drift_http::{
    HttpClient, HttpResponse, bounds, filename, header_text, identity_encoding, length, retry_wait,
    strong_validator,
};
use drift_store::{BLOCK_SIZE, SparseFile, prepare_stage};
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::{
    collections::{BTreeMap, BinaryHeap},
    fs::File,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};
use url::Url;

const MIN_SEGMENT: u64 = 2 * 1024 * 1024;
const MAX_BODY_RETRIES: u32 = 3;

async fn stream_body(
    response: &mut HttpResponse,
    mut remaining: Option<u64>,
    stop: &CancellationToken,
    mut write: impl FnMut(&[u8]) -> io::Result<()>,
) -> Result<()> {
    while let Some(chunk) = response.chunk(stop).await? {
        let count = chunk.len() as u64;
        if let Some(bytes) = &mut remaining {
            *bytes = bytes.checked_sub(count).ok_or(Error::RangeMismatch)?;
        }
        write(&chunk)?;
    }
    if remaining.is_some_and(|remaining| remaining != 0) {
        return Err(Error::Transient(
            "The connection closed before the file was complete.".into(),
        ));
    }
    Ok(())
}

async fn full(
    client: &HttpClient,
    original: Url,
    response: (Url, HttpResponse),
    stage: &Path,
    stop: &CancellationToken,
    report: &impl Fn(&SourceInfo, u64),
    advance: &impl Fn(u64),
) -> Result<PathBuf> {
    let (mut url, mut response) = response;
    let target = stage.join("full");
    for attempt in 0..=MAX_BODY_RETRIES {
        let status = response.status();
        if !status.is_success() {
            return Err(Error::HttpStatus(status.as_u16()));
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
        let mut file = File::create(&target)?;
        match stream_body(&mut response, source.size, stop, |chunk| {
            file.write_all(chunk)?;
            advance(chunk.len() as u64);
            Ok(())
        })
        .await
        {
            Ok(()) => {
                file.sync_data()?;
                return Ok(target);
            }
            Err(Error::Transient(_)) if attempt < MAX_BODY_RETRIES => {
                drop(file);
                drop(response);
                retry_wait(stop, attempt, None).await?;
                (url, response) = client.request(original.clone(), None, None, stop).await?;
            }
            Err(Error::RangeMismatch) => {
                return Err(Error::Message(
                    "The server returned more data than expected.".into(),
                ));
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

struct SegmentTransfer<'a, Progress> {
    client: &'a HttpClient,
    sparse: &'a SparseFile,
    source: &'a SourceInfo,
    advance: &'a Progress,
}

impl<Progress: Fn(u64)> SegmentTransfer<'_, Progress> {
    async fn fetch(
        &self,
        segment: Segment,
        progress: Arc<AtomicU64>,
        stop: CancellationToken,
    ) -> (u64, Result<()>) {
        let first = segment.range.start;
        (first, self.fetch_body(segment, &progress, &stop).await)
    }

    async fn fetch_body(
        &self,
        segment: Segment,
        progress: &AtomicU64,
        stop: &CancellationToken,
    ) -> Result<()> {
        let Self {
            client,
            sparse,
            source,
            advance,
        } = self;
        let total = source.size.expect("validated range size");
        let validator = source.validator.as_ref().expect("validated range header");
        let end = segment.range.end - 1;
        let mut start = segment.range.start;
        let mut accounted = segment.received;
        for attempt in 0..=MAX_BODY_RETRIES {
            let (url, mut response) = client
                .request(
                    source.url.clone(),
                    Some((start, end)),
                    Some(validator),
                    stop,
                )
                .await?;
            let headers = response.headers();
            let expected = end - start + 1;
            if matches!(response.status().as_u16(), 200 | 416) {
                return Err(Error::RangeMismatch);
            }
            if response.status().as_u16() != 206 {
                return Err(Error::HttpStatus(response.status().as_u16()));
            }
            if url != source.url
                || bounds(headers) != Some((start, end, total))
                || !identity_encoding(headers)
                || length(headers).is_some_and(|bytes| bytes != expected)
                || header_text(headers, &validator.0).is_some_and(|value| value != validator.1)
            {
                return Err(Error::RangeMismatch);
            }
            let mut sink = sparse.sink(start..segment.range.end)?;
            let mut received = start;
            let result = stream_body(&mut response, Some(expected), stop, |chunk| {
                sink.write(chunk)?;
                received += chunk.len() as u64;
                if received > accounted {
                    advance(received - accounted);
                    accounted = received;
                    progress.store(received, Relaxed);
                }
                Ok(())
            })
            .await;
            match result {
                Err(Error::Transient(_)) if attempt < MAX_BODY_RETRIES => {
                    drop(sink);
                    drop(response);
                    // Restart at a block boundary without counting already-written bytes again.
                    start = received.min(end) / BLOCK_SIZE * BLOCK_SIZE;
                    retry_wait(stop, attempt, None).await?;
                }
                result => return result,
            }
        }
        unreachable!()
    }
}

async fn ranged(
    client: &HttpClient,
    source: &SourceInfo,
    stage: &Path,
    connections: usize,
    stop: &CancellationToken,
    report: &impl Fn(&SourceInfo, u64),
    advance: &impl Fn(u64),
) -> Result<PathBuf> {
    let total = source.size.expect("validated range size");
    let validator = source.validator.as_ref().expect("validated range header");
    let path = stage.to_owned();
    let identity = (source.url.to_string(), total, validator.clone());
    let import_stop = stop.clone();
    let sparse = tokio::task::spawn_blocking(move || {
        let sparse = SparseFile::open(&path, identity)?;
        sparse.import_legacy_parts(&import_stop)?;
        Ok::<_, Error>(sparse)
    })
    .await
    .map_err(worker_error)??;
    check(stop)?;
    report(source, sparse.received());
    let partitions = (connections as u64).min((total / MIN_SEGMENT).max(1));
    let result = transfer_ranges(
        &SegmentTransfer {
            client,
            sparse: &sparse,
            source,
            advance,
        },
        sparse.missing(partitions).into_iter().map(Segment::new),
        connections,
        stop,
    )
    .await;
    tokio::task::spawn_blocking(move || {
        sparse.checkpoint()?;
        result?;
        if sparse.received() != total {
            return Err(Error::Message(
                "The segmented transfer is incomplete.".into(),
            ));
        }
        Ok(sparse.path())
    })
    .await
    .map_err(worker_error)?
}

struct PendingSegment(Segment);

impl Ord for PendingSegment {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let priority =
            |segment: &Segment| (segment.range.end - segment.received, segment.range.start);
        priority(&self.0).cmp(&priority(&other.0))
    }
}

impl PartialOrd for PendingSegment {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for PendingSegment {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for PendingSegment {}

async fn transfer_ranges(
    source: &SegmentTransfer<'_, impl Fn(u64)>,
    ranges: impl Iterator<Item = Segment>,
    connections: usize,
    stop: &CancellationToken,
) -> Result<()> {
    let mut pending: BinaryHeap<_> = ranges.map(PendingSegment).collect();
    let mut active = BTreeMap::new();
    let mut transfers = FuturesUnordered::new();
    let mut interval = tokio::time::interval(SAMPLE_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut splits = SplitPolicy::new(Instant::now());

    loop {
        check(stop)?;
        while active.len() < connections {
            let Some(PendingSegment(segment)) = pending.pop() else {
                break;
            };
            let worker = ActiveSegment::start(&segment, stop);
            let start = segment.range.start;
            transfers.push(source.fetch(segment, worker.received.clone(), worker.stop.clone()));
            active.insert(start, worker);
        }
        if active.is_empty() {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = stop.cancelled() => return Err(Error::Paused),
            completion = transfers.next() => {
                let (start, result) = completion.expect("each active segment has a transfer");
                let worker = active.remove(&start).expect("transfer has an active segment");
                if matches!(result, Err(Error::Paused)) && let Some(pieces) = worker.claim_split() {
                    pending.extend(pieces.into_iter().map(PendingSegment));
                } else {
                    result?;
                }
            }
            _ = interval.tick() => {
                let can_split = pending.is_empty() && active.len() < connections;
                splits.sample(active.values_mut(), Instant::now(), can_split);
            }
        }
    }
}

fn worker_error(error: tokio::task::JoinError) -> Error {
    Error::Message(format!("Could not finish writing download data. {error}"))
}

pub async fn download(
    client: &HttpClient,
    url: &str,
    stage: &Path,
    connections: usize,
    stop: &CancellationToken,
    report: impl Fn(&SourceInfo, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    check(stop)?;
    prepare_stage(stage)?;
    let original = validate_url(url)?;
    let (url, probe) = client
        .request(original.clone(), Some((0, 0)), None, stop)
        .await?;
    let status = probe.status().as_u16();
    if status == 200 {
        return full(
            client,
            original,
            (url, probe),
            stage,
            stop,
            &report,
            &advance,
        )
        .await;
    }
    if !matches!(status, 206 | 400 | 416 | 501) {
        return Err(Error::HttpStatus(status));
    }
    let source = ranged_source(url, &probe);
    drop(probe);
    if let Some(source) = source {
        match ranged(client, &source, stage, connections, stop, &report, &advance).await {
            Err(Error::RangeMismatch) => (),
            result => return result,
        }
    }
    let response = client.request(original.clone(), None, None, stop).await?;
    full(client, original, response, stage, stop, &report, &advance).await
}

fn ranged_source(url: Url, probe: &HttpResponse) -> Option<SourceInfo> {
    let headers = probe.headers();
    if probe.status().as_u16() == 206
        && let Some((0, 0, size)) = bounds(headers)
        && size > 0
        && identity_encoding(headers)
        && let Some(validator) = strong_validator(headers)
    {
        return Some(SourceInfo {
            name: filename(&url, Some(headers)),
            url,
            size: Some(size),
            validator: Some(validator),
        });
    }
    None
}

pub(crate) async fn replacement_source(
    client: &HttpClient,
    address: Url,
    stop: &CancellationToken,
) -> Result<SourceInfo> {
    let (url, response) = client.request(address, Some((0, 0)), None, stop).await?;
    if response.status().as_u16() == 200 && identity_encoding(response.headers()) {
        return Ok(SourceInfo {
            name: filename(&url, Some(response.headers())),
            url,
            size: length(response.headers()),
            validator: None,
        });
    }
    if !response.status().is_success() {
        return Err(Error::HttpStatus(response.status().as_u16()));
    }
    ranged_source(url, &response).ok_or_else(|| {
        Error::Message("The replacement address did not return a verifiable file.".into())
    })
}
