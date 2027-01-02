mod adaptive;
use drift_http::{Exchange, Profile, RUNTIME, Url, header, header::HeaderMap};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    fs,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
use tokio::time::sleep;
type Result<T> = std::result::Result<T, Error>;
const MIB: u64 = 1024 * 1024;
pub use drift_core::*;
pub use drift_store::*;
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct Validator(String, String);

/// Current HTTP work only. End is exclusive. Never persisted as resume state.
#[derive(Clone, Debug)]
pub struct RangeProgress {
    pub start: u64,
    pub offset: u64,
    pub end: u64,
}

pub(crate) struct Observer<'a> {
    pub bytes: &'a dyn Fn(u64),
    pub last_failure: &'a dyn Fn(&Url) -> Option<Duration>,
    pub split_failed: &'a dyn Fn(&Url),
    pub segments: &'a dyn Fn(Vec<RangeProgress>),
}

pub struct Source {
    url: Url,
    pub name: String,
    pub size: Option<u64>,
    validator: Option<Validator>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Manifest {
    identity: (String, u64, Validator),
    count: usize,
}

/// A verified replacement is bound to the exact manifest we probed. A new
/// query can update a signature, but must never splice different resources.
pub(crate) struct Refresh {
    previous: Manifest,
    replacement: String,
}

impl Refresh {
    pub(crate) fn probe(job: &Job, address: &str) -> Result<Self> {
        let old = validate_url(&job.url)?;
        if !matches!(job.status, Status::Paused | Status::Failed)
            || job.options.stream
            || job.single_stream
            || !job.options.mirrors.is_empty()
            || job.awaiting_browser()
            || job.storage_paused
        {
            return Err(Error::Message(
                "Pause a direct, resumable HTTP download first.".into(),
            ));
        }
        if address.len() > 8192 {
            return Err(Error::Message(
                "The replacement address is too long.".into(),
            ));
        }
        let mut url = validate_url(address)?;
        url.set_fragment(None);
        if old.origin() != url.origin() || old.path() != url.path() {
            return Err(Error::Message(
                "Use a new signed link for the same site and file path.".into(),
            ));
        }
        let previous: Manifest = read_json(&job.stage().join("manifest.json")).map_err(|_| {
            Error::Message("No saved range identity. Add this file as a new download.".into())
        })?;
        let original = validate_url(&previous.identity.0)?;
        if original.origin() != url.origin() || original.path() != url.path() {
            return Err(Error::Message(
                "The saved source was redirected. Add a new download instead.".into(),
            ));
        }
        let profile = Profile::new(url.clone(), &job.options.network)?.same_origin_only();
        RUNTIME.block_on(async {
            let check=async {
                let mut result=profile.request(url.clone(),false,Some((0,0)),None).await?;
                let response=&mut result.response;
                let headers=response.headers();
                if response.status()!=206 || response.url()!=&url
                    || bounds(headers)!=Some((0,0,previous.identity.1))
                    || strong_validator(headers).as_ref()!=Some(&previous.identity.2)
                    || !identity_encoding(headers)
                    || length(headers).is_some_and(|n|n!=1)
                    || response.chunk().await.ok().flatten().is_none_or(|v|v.len()!=1)
                {
                    return Err(Error::Message(
                        "The new link does not match the saved size and validator. Original address retained.".into()
                    ));
                }
                Ok(Self{previous,replacement:url.to_string()})
            };
            tokio::time::timeout(Duration::from_secs(15),check).await
                .map_err(|_|Error::Message("The replacement address timed out.".into()))?
        })
    }

    pub(crate) fn apply(
        self,
        job: &mut Job,
        database: &drift_store::Database,
    ) -> std::io::Result<()> {
        let path = job.stage().join("manifest.json");
        let mut current: Manifest = read_json(&path)?;
        if current.identity != self.previous.identity || current.count != self.previous.count {
            return Err(std::io::Error::other(
                "The saved source changed during verification.",
            ));
        }
        current.identity.0 = self.replacement.clone();
        let mut updated = job.clone();
        updated.url = self.replacement;
        updated.retry = None;
        updated.status = Status::Paused;
        updated.error.clear();
        // A crash between these writes can force a clean restart. Source::sink
        // still checks the full identity before using any staged bytes.
        write_json(&path, &current)?;
        if let Err(e) = database.update(&updated) {
            write_json(&path, &self.previous)?;
            return Err(e);
        }
        *job = updated;
        Ok(())
    }
}

// A timestamp is optional metadata. Its presence alone is not proof that
// two responses have identical bytes.
fn modified_time(headers: &HeaderMap) -> Option<std::time::SystemTime> {
    let mut values = headers.get_all("last-modified").iter();
    let first = values.next()?.to_str().ok()?.trim();
    if values.next().is_some() {
        return None;
    }
    httpdate::parse_http_date(first).ok()
}

fn strong_validator(headers: &HeaderMap) -> Option<Validator> {
    if let Some(etag) = header_text(headers, "etag")
        && let Some(inner) = etag
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
        && inner
            .bytes()
            .all(|byte| byte == b'!' || (0x23..=0x7e).contains(&byte))
    {
        return Some(Validator("ETag".into(), etag.into()));
    }
    let modified = header_text(headers, "last-modified")?;
    let date = httpdate::parse_http_date(header_text(headers, "date")?).ok()?;
    let modified_at = modified_time(headers)?;
    if date.duration_since(modified_at).ok()? >= Duration::from_secs(60) {
        Some(Validator("Last-Modified".into(), modified.into()))
    } else {
        None
    }
}

pub(crate) fn bounds(headers: &HeaderMap) -> Option<(u64, u64, u64)> {
    let (unit, value) = header_text(headers, "content-range")?.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (interval, total) = value.split_once('/')?;
    let (start, end) = interval.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn length(headers: &HeaderMap) -> Option<u64> {
    if headers.contains_key(header::TRANSFER_ENCODING) {
        return None;
    }
    header_text(headers, "content-length")?.parse().ok()
}

fn identity_encoding(headers: &HeaderMap) -> bool {
    header_text(headers, "content-encoding")
        .is_none_or(|value| value.eq_ignore_ascii_case("identity"))
}

impl Source {
    pub fn single_stream(&self) -> bool {
        self.validator.is_none()
    }
    fn sink(&self, stage: &Path, stop: &AtomicBool) -> Result<SegmentSink> {
        let size = self.size.unwrap();
        let identity = (self.url.to_string(), size, self.validator.clone().unwrap());
        let manifest = stage.join("manifest.json");
        if manifest.try_exists()? {
            let old: Manifest = read_json(&manifest).map_err(|_| {
                Error::NeedsRepair(
                    "Unreadable resume manifest. Cancel and resume to restart.".into(),
                )
            })?;
            if old.identity != identity {
                // Never truncate bytes from another version during a restart.
                let backup = stage.join(format!("previous-{}", uuid::Uuid::new_v4()));
                fs::create_dir(&backup)?;
                for name in ["ranges.bin", "file.part", "manifest.json"] {
                    if stage.join(name).try_exists()? {
                        fs::rename(stage.join(name), backup.join(name))?;
                    }
                }
                sync_directory(stage)?;
            }
        }
        if !manifest.try_exists()? {
            if stage.join("ranges.bin").try_exists()? || stage.join("file.part").try_exists()? {
                return Err(Error::NeedsRepair(
                    "Missing identity for existing partial file.".into(),
                ));
            }
            write_json(
                &manifest,
                &Manifest {
                    identity: identity.clone(),
                    count: 1,
                },
            )?;
        }
        let mut sink = SegmentSink::open_interruptible(stage, size, stop)?;
        if !stage.join("ranges.bin").try_exists()?
            && let Ok(old) = read_json::<Manifest>(&stage.join("parts.json"))
            && (1..=8).contains(&old.count)
            && old.identity == identity
        {
            let boundary = |i: usize| (i as u128 * size as u128 / old.count as u128) as u64;
            for i in 0..old.count {
                sink.import(
                    &stage.join(format!("part-{i}")),
                    boundary(i)..boundary(i + 1),
                )?;
            }
            sink.flush()?;
        }
        Ok(sink)
    }
}

async fn cancelled(stop: &AtomicBool) {
    while check(stop).is_ok() {
        sleep(Duration::from_millis(50)).await;
    }
}

async fn full(
    profile: &Profile,
    mut exchange: Exchange,
    stage: &Path,
    report: &impl Fn(&Source, u64),
    advance: &Observer<'_>,
) -> Result<PathBuf> {
    let response = &mut exchange.response;
    if response.status() != 200 || !identity_encoding(response.headers()) {
        return Err(Error::Message(format!(
            "Unsupported file response (HTTP {})",
            response.status()
        )));
    }
    let source = Source {
        url: response.url().clone(),
        name: filename(response.url(), Some(response.headers())),
        size: length(response.headers()),
        validator: None,
    };
    (advance.segments)(vec![]);
    report(&source, 0);
    let path = stage.join("full");
    let mut file = create_payload(&path)?;
    let mut received = 0;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::Transient("Interrupted body".into(), None))?
    {
        profile.pace(response.url(), chunk.len() as u64).await;
        received += chunk.len() as u64;
        file.write_all(&chunk)?;
        (advance.bytes)(chunk.len() as u64);
    }
    if source.size.is_some_and(|n| n != received) {
        return Err(Error::Transient("Incomplete file".into(), None));
    }
    if let Some(time) = modified_time(response.headers()) {
        // Filesystems without timestamp support can still publish valid data.
        let _ = file.set_modified(time);
    }
    file.sync_all()?;
    Ok(path)
}

// The coordinator and segment futures run on the same task. Shrinking an
// active range cannot race a write, even if a response chunk spans the split.
struct Segment {
    offset: Cell<u64>,
    end: Cell<u64>,
    rate: RefCell<adaptive::Rate>,
    start: u64,
}
impl Segment {
    fn left(&self) -> u64 {
        self.end.get() - self.offset.get()
    }
    fn rate(&self) -> f64 {
        self.rate.borrow().value()
    }
}

enum SegmentEnd {
    Complete(Rc<Segment>),
    Interrupted(Rc<Segment>),
}

async fn fetch(
    profile: &Profile,
    segment: Rc<Segment>,
    source: &Source,
    sink: &RefCell<SegmentSink>,
    advance: &Observer<'_>,
) -> Result<SegmentEnd> {
    let validator = source.validator.as_ref().unwrap();
    let end = segment.end.get() - 1;
    let start = segment.start;
    let mut exchange = profile
        .request(
            source.url.clone(),
            false,
            Some((start, end)),
            Some(&validator.1),
        )
        .await?;
    let response = &mut exchange.response;
    let headers = response.headers();
    if response.url() != &source.url
        || response.status() != 206
        || bounds(headers) != Some((start, end, source.size.unwrap()))
        || !identity_encoding(headers)
        || length(headers).is_some_and(|n| n != end - start + 1)
        || header_text(headers, &validator.0).is_some_and(|v| v != validator.1)
    {
        return Err(Error::RangeMismatch);
    }
    while segment.left() != 0 {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => return Err(Error::RangeMismatch),
            Err(_) => return Ok(SegmentEnd::Interrupted(segment)),
        };
        profile
            .pace(response.url(), segment.left().min(chunk.len() as u64))
            .await;
        let n = segment.left().min(chunk.len() as u64);
        let offset = segment.offset.get();
        sink.borrow_mut().write(offset, &chunk[..n as usize])?;
        segment.offset.set(offset + n);
        (advance.bytes)(n);
    }
    Ok(SegmentEnd::Complete(segment))
}

// An interrupted response has already passed the URL, validator and range
// checks. Only lend its unwritten suffix to an unstarted right neighbor.
// Never extend an in-flight request or cross a recovered block.
fn merge_tail(pending: &mut [Range<u64>], tail: Range<u64>) -> bool {
    if tail.is_empty() || tail.end - tail.start >= MIB {
        return false;
    }
    let Some(index) = pending
        .iter()
        .position(|next| next.start == tail.end && next.end - tail.start <= 256 * MIB)
    else {
        return false;
    };
    pending[index].start = tail.start;
    // Pending work is sorted shortest first. The merged span can only grow.
    let mut at = index;
    while at + 1 < pending.len()
        && pending[at + 1].end - pending[at + 1].start < pending[at].end - pending[at].start
    {
        pending.swap(at, at + 1);
        at += 1;
    }
    true
}

fn split(span: Range<u64>) -> (Range<u64>, Range<u64>) {
    let mid = span.start.midpoint(span.end) / BLOCK * BLOCK;
    (span.start..mid, mid..span.end)
}

// Allocate workers to the largest gaps, then divide each gap once. Repeated
// midpoint splits leave long tails for non-power-of-two connection counts.
fn plan_ranges(gaps: Vec<Range<u64>>, target: usize) -> Vec<Range<u64>> {
    let len = |span: &Range<u64>| span.end - span.start;
    let mut counts = gaps
        .iter()
        .map(|gap| len(gap).div_ceil(256 * MIB))
        .collect::<Vec<_>>();
    let mut pieces = counts.iter().sum::<u64>();
    while pieces < target as u64 {
        let Some((i, size)) = gaps
            .iter()
            .enumerate()
            .map(|(i, g)| (i, len(g) / counts[i]))
            .max_by_key(|&(_, size)| size)
        else {
            break;
        };
        if size < 2 * MIB {
            break;
        }
        counts[i] += 1;
        pieces += 1;
    }
    let mut pending = Vec::with_capacity(pieces as usize);
    for (span, count) in gaps.into_iter().zip(counts) {
        let blocks = len(&span) / BLOCK;
        let mut start = span.start;
        for part in 1..count {
            // Extra complete blocks go first. Only the last piece can end mid-block.
            let end = start + (blocks / count + u64::from(part <= blocks % count)) * BLOCK;
            pending.push(start..end);
            start = end;
        }
        pending.push(start..span.end);
    }
    pending.sort_unstable_by_key(len);
    pending
}

async fn schedule(
    profile: &Profile,
    source: &Source,
    sink: &RefCell<SegmentSink>,
    connections: usize,
    report: &impl Fn(&Source, u64),
    advance: &Observer<'_>,
) -> Result<()> {
    let pending = sink.borrow().missing();
    let remaining = pending.iter().map(|s| s.end - s.start).sum::<u64>();
    report(source, source.size.unwrap() - remaining);
    let initial = connections.min((remaining / (2 * MIB)).max(1) as usize);
    let pending = plan_ranges(pending, initial);
    run_ranges(profile, source, sink, connections, advance, pending).await
}

async fn run_ranges(
    profile: &Profile,
    source: &Source,
    sink: &RefCell<SegmentSink>,
    connections: usize,
    advance: &Observer<'_>,
    mut pending: Vec<Range<u64>>,
) -> Result<()> {
    if pending.len() > 1 {
        drift_core::fault("plan-split");
    }
    let mut active = Vec::new();
    let mut tasks = FuturesUnordered::new();
    let mut sampled = Instant::now();
    let mut policy = adaptive::Policy::new(sampled);
    let mut rate = adaptive::Rate::default();
    let mut completed = 0u64;
    loop {
        while tasks.len() < connections && !pending.is_empty() {
            let span = pending.pop().unwrap();
            let seg = Rc::new(Segment {
                start: span.start,
                offset: Cell::new(span.start),
                end: Cell::new(span.end),
                rate: RefCell::default(),
            });
            tasks.push(fetch(profile, seg.clone(), source, sink, advance));
            active.push(seg);
        }
        // Report only at scheduler boundaries, never lock on each packet.
        (advance.segments)(
            active
                .iter()
                .map(|seg| RangeProgress {
                    start: seg.start,
                    offset: seg.offset.get(),
                    end: seg.end.get(),
                })
                .collect(),
        );
        if tasks.is_empty() {
            break;
        }
        let due = sampled + adaptive::WINDOW;
        let wake = sink.borrow().checkpoint_due().map_or(due, |t| t.min(due));
        tokio::select! {
            result=tasks.next()=>{
                let done = match result.unwrap()? {
                    SegmentEnd::Complete(seg) => seg,
                    SegmentEnd::Interrupted(seg) if seg.offset.get() > seg.start
                        && merge_tail(&mut pending, seg.offset.get()..seg.end.get()) => seg,
                    SegmentEnd::Interrupted(_) => return Err(Error::Transient("Interrupted segment".into(), None)),
                };
                completed+=done.offset.get()-done.start;
                active.retain(|s|!Rc::ptr_eq(s,&done));
            }
            _=tokio::time::sleep_until(wake.into())=>{}
        }
        sink.borrow_mut().flush_due()?;
        let now = Instant::now();
        if now < due {
            continue;
        }
        let elapsed = now - sampled;
        sampled = now;
        let mut total = completed;
        for seg in &active {
            let bytes = seg.offset.get() - seg.start;
            seg.rate.borrow_mut().sample(bytes, elapsed);
            total += bytes;
        }
        rate.sample(total, elapsed);
        if policy.sample(now, rate.value()) {
            (advance.split_failed)(&source.url);
        }
        if tasks.len() < connections && pending.is_empty() && policy.ready(now) && rate.value() > 0.
        {
            let mut rates = active.iter().map(|s| s.rate()).collect::<Vec<_>>();
            rates.sort_by(f64::total_cmp);
            if let Some(s) = active
                .iter()
                .filter(|s| {
                    s.left() > 2 * MIB + BLOCK
                        && (active.len() == 1 || s.rate() < rates[rates.len() / 2] * 0.6)
                })
                .max_by_key(|s| s.left())
                && policy.start(now, rate.value(), (advance.last_failure)(&source.url))
            {
                let (a, b) = split(s.offset.get()..s.end.get());
                drift_core::fault("split");
                s.end.set(a.end);
                pending.push(b);
            }
        }
    }
    Ok(())
}

async fn interruptible<T>(stop: &AtomicBool, task: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::select! {
        result=task=>result,
        _=cancelled(stop)=>Err(Error::Paused)
    }
}

async fn attempt(
    profile: &Profile,
    original: Url,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: &impl Fn(&Source, u64),
    advance: &Observer<'_>,
) -> Result<PathBuf> {
    let probe = interruptible(
        stop,
        profile.request(original.clone(), false, Some((0, 0)), None),
    )
    .await?;
    drift_core::fault("probe");
    let response = &probe.response;
    match response.status().as_u16() {
        200 => return interruptible(stop, full(profile, probe, stage, report, advance)).await,
        206 | 400 | 416 | 501 => (),
        status => return Err(Error::Message(format!("Server returned HTTP {status}."))),
    }
    let negotiated_h2 = response.version() == drift_http::Version::HTTP_2;
    let headers = response.headers();
    if response.status() == 206
        && let Some((0, 0, size)) = bounds(headers)
        && size > 0
        && identity_encoding(headers)
        && let Some(validator) = strong_validator(headers)
    {
        let source = Source {
            url: response.url().clone(),
            name: filename(response.url(), Some(headers)),
            size: Some(size),
            validator: Some(validator),
        };
        let modified = modified_time(headers);
        drop(probe);
        crate::startup::mark("probed");
        let mut sink = source.sink(stage, stop)?;
        sink.enable_background_checkpoints();
        crate::startup::mark("allocated");
        let sink = RefCell::new(sink);
        let result = tokio::select! {
            result=schedule(profile,&source,&sink,connections,report,advance)=>result,
            _=cancelled(stop)=>Err(Error::Paused)
        };
        crate::startup::mark("received");
        let mut sink = sink.into_inner();
        if result.is_ok()
            && let Some(time) = modified
        {
            let _ = sink.set_modified(time);
        }
        sink.flush()?;
        crate::startup::mark("durable");
        match result {
            Err(Error::RangeMismatch) => (),
            Err(e) => return Err(e),
            Ok(()) if sink.missing().is_empty() => return Ok(sink.path),
            _ => return Err(Error::NeedsRepair("Incomplete bitmap".into())),
        }
    } else {
        drop(probe)
    }
    if negotiated_h2 {
        profile.prefer_http1()?;
    }
    interruptible(
        stop,
        full(
            profile,
            interruptible(stop, profile.request(original, false, None, None)).await?,
            stage,
            report,
            advance,
        ),
    )
    .await
}

pub fn download(
    url: &str,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: impl Fn(&Source, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    download_with(
        url,
        stage,
        connections,
        stop,
        report,
        advance,
        &Network::default(),
    )
}
pub fn download_with(
    url: &str,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: impl Fn(&Source, u64),
    advance: impl Fn(u64),
    network: &Network,
) -> Result<PathBuf> {
    let observer = Observer {
        bytes: &advance,
        last_failure: &|_| None,
        split_failed: &|_| {},
        segments: &|_| {},
    };
    let mut retry = 0;
    loop {
        let result = download_once(url, stage, connections, stop, &report, &observer, network);
        let Some(wait) = result.as_ref().err().and_then(|e| retry_delay(e, retry)) else {
            return result;
        };
        retry += 1;
        RUNTIME.block_on(async {
            interruptible(stop, async {
                sleep(wait).await;
                Ok(())
            })
            .await
        })?;
    }
}

/// Only the standalone helper sleeps. The queue stores this deadline and
/// releases the worker so other jobs can use the slot during backoff.
pub(crate) fn retry_delay(error: &Error, retry: u8) -> Option<Duration> {
    let Error::Transient(reason, delay) = error else {
        return None;
    };
    let server = reason.starts_with("HTTP 5");
    if retry >= 9 || (server && retry >= 4) || (reason == "Interrupted body" && retry >= 2) {
        return None;
    }
    let wait = delay.unwrap_or_else(|| {
        if server {
            return Duration::from_secs(5);
        }
        let jitter = uuid::Uuid::new_v4().as_u128() as u64 % 401 + 800;
        Duration::from_millis((1u64 << retry).min(60) * jitter)
    });
    Some(wait.min(Duration::from_secs(86400)))
}

pub(crate) fn download_once(
    url: &str,
    stage: &Path,
    connections: usize,
    stop: &AtomicBool,
    report: impl Fn(&Source, u64),
    advance: &Observer<'_>,
    network: &Network,
) -> Result<PathBuf> {
    crate::startup::mark("worker");
    check(stop)?;
    prepare_stage(stage)?;
    crate::startup::mark("stage");
    let original = validate_url(url)?;
    RUNTIME.block_on(async {
        let profile = Profile::new(original.clone(), network)?;
        crate::startup::mark("profile");
        let result = attempt(
            &profile,
            original,
            stage,
            connections.clamp(1, 32),
            stop,
            &report,
            advance,
        )
        .await;
        (advance.segments)(vec![]);
        result
    })
}

#[test]
fn segments_balance_without_gaps_or_overwriting_recovered_blocks() {
    for target in 1..=32 {
        let size = 96 * MIB + 79;
        let mut ranges = plan_ranges(std::iter::once(0..size).collect(), target);
        assert_eq!(ranges.len(), target);
        let lengths = ranges.iter().map(|r| r.end - r.start).collect::<Vec<_>>();
        assert!(lengths.last().unwrap() - lengths[0] <= BLOCK);
        ranges.sort_by_key(|r| r.start);
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges.last().unwrap().end, size);
        assert!(
            ranges
                .windows(2)
                .all(|w| w[0].end == w[1].start && w[1].start % BLOCK == 0)
        );
    }
    let ranges = plan_ranges(vec![0..BLOCK, 2 * BLOCK..(2048 * MIB + 1)], 7);
    assert!(
        ranges
            .iter()
            .all(|r| r.end - r.start <= 256 * MIB && (r.end <= BLOCK || r.start >= 2 * BLOCK))
    );
    assert_eq!(
        ranges.iter().map(|r| r.end - r.start).sum::<u64>(),
        2048 * MIB + 1 - BLOCK
    );
}

#[cfg(test)]
mod timestamp_tests {
    use super::*;
    #[test]
    fn malformed_and_ambiguous_dates_are_ignored() {
        let mut headers = HeaderMap::new();
        headers.insert("last-modified", "not a date".parse().unwrap());
        assert!(modified_time(&headers).is_none());
        headers.insert("date", "Sun, 06 Nov 1994 09:49:37 GMT".parse().unwrap());
        headers.insert(
            "last-modified",
            "Sun, 06 Nov 1994 08:49:37 GMT".parse().unwrap(),
        );
        assert!(strong_validator(&headers).is_some());
        headers.append(
            "last-modified",
            "Sun, 06 Nov 1994 08:39:37 GMT".parse().unwrap(),
        );
        assert!(modified_time(&headers).is_none());
        assert!(strong_validator(&headers).is_none());
    }
}

#[test]
fn interrupted_tail_only_joins_an_adjacent_pending_range() {
    let mut pending = vec![MIB..2 * MIB, 4 * MIB..(5 * MIB + 1)];
    assert!(!merge_tail(&mut pending, 0..MIB));
    assert!(!merge_tail(&mut pending, 47..(MIB - BLOCK)));
    assert!(!merge_tail(&mut pending, 2 * MIB..2 * MIB));
    assert!(merge_tail(&mut pending, 137..MIB));
    assert_eq!(pending, [4 * MIB..(5 * MIB + 1), 137..2 * MIB]);
    assert!(!merge_tail(
        std::slice::from_mut(&mut (MIB..257 * MIB)),
        BLOCK..MIB
    ));
}

#[test]
fn interrupted_response_shares_the_next_request_without_losing_bytes() {
    use drift_testkit::{Mode, Server};
    let server = Server::new(Mode::ResetOnce, Duration::from_millis(1));
    let expected = drift_testkit::payload()[..2 * MIB as usize].to_vec();
    server.state.lock().unwrap().data = std::sync::Arc::new(expected.clone());
    let source = Source {
        name: "fixture.bin".into(),
        validator: Some(Validator("etag".into(), "\"a\"".into())),
        url: Url::parse(&server.url).unwrap(),
        size: Some(2 * MIB),
    };
    let temp = tempfile::tempdir().unwrap();
    let sink = RefCell::new(SegmentSink::open(temp.path(), 2 * MIB).unwrap());
    let bytes = Cell::new(0);
    let advance = Observer {
        bytes: &|n| bytes.set(bytes.get() + n),
        last_failure: &|_| None,
        split_failed: &|_| panic!("unexpected split"),
        segments: &|_| {},
    };
    RUNTIME.block_on(async {
        let profile = Profile::new(source.url.clone(), &Network::default()).unwrap();
        // Use smaller adjacent pieces than the production 256 MiB ceiling.
        run_ranges(
            &profile,
            &source,
            &sink,
            1,
            &advance,
            vec![MIB..2 * MIB, 0..MIB],
        )
        .await
        .unwrap();
    });
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].0, Some((0, MIB as usize - 1)));
    assert_eq!(requests[1].0, Some((131072, 2 * MIB as usize - 1)));
    assert!(
        requests
            .iter()
            .all(|(_, tag)| tag.as_deref() == Some("\"a\""))
    );
    assert_eq!(bytes.get(), 2 * MIB);
    assert!(sink.borrow().missing().is_empty());
    assert_eq!(fs::read(&sink.borrow().path).unwrap(), expected);
}
