//! Optional, bounded source comparison. A sample is never reused as payload.
//! The whole download must still pass the user-supplied SHA-256 check.
use drift_core::{Error, Job, check, header_text, validate_url};
use drift_http::{Profile, RUNTIME};
use futures_util::{StreamExt, stream};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const SAMPLE: u64 = 128 * 1024;

async fn sample(address: &str, profile: &Profile) -> Option<(u64, f64)> {
    let url = validate_url(address).ok()?;
    let start = Instant::now();
    let mut exchange = profile
        .request(url, false, Some((0, SAMPLE - 1)), None)
        .await
        .ok()?;
    let response = &mut exchange.response;
    if response.status() != 206
        || header_text(response.headers(), "content-encoding")
            .is_some_and(|v| !v.eq_ignore_ascii_case("identity"))
    {
        return None;
    }
    let (first, last, total) = crate::transfer::bounds(response.headers())?;
    let size = total.min(SAMPLE);
    if first != 0
        || last.checked_add(1)? != size
        || response.content_length().is_some_and(|n| n != size)
    {
        return None;
    }
    let mut received = 0;
    while let Some(chunk) = response.chunk().await.ok()? {
        received += chunk.len() as u64;
        if received > size {
            return None;
        }
        profile.pace(response.url(), chunk.len() as u64).await;
    }
    (received == size).then(|| {
        (
            total,
            size as f64 / start.elapsed().as_secs_f64().max(0.000001),
        )
    })
}

pub fn rank(job: &Job, connections: usize, stop: &AtomicBool) -> Result<Vec<usize>, Error> {
    check(stop)?;
    // A single profile shares the job clock and sends custom headers only
    // to the original origin, even when sampling multiple sources at once.
    let profile = &Profile::new(validate_url(&job.url)?, &job.options.network)?;
    let links = std::iter::once(&job.url).chain(&job.options.mirrors);
    let concurrency = job.options.connections.unwrap_or(connections).clamp(1, 4);
    RUNTIME.block_on(async {
        let samples = stream::iter(links.enumerate())
            .map(|(index, address)| async move {
                let speed = tokio::time::timeout(Duration::from_secs(5), sample(address, profile))
                    .await
                    .ok()
                    .flatten();
                (index, speed)
            })
            .buffer_unordered(concurrency)
            .collect::<Vec<_>>();
        let cancel = async {
            while check(stop).is_ok() {
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        };
        let mut results = tokio::select! {
            values=samples=>values,
            _=cancel=>return Err(Error::Paused),
        };
        check(stop)?;
        // Break ties and preserve unmeasured fallback order by input index.
        results.sort_by_key(|(i, _)| *i);
        let length = results
            .iter()
            .find_map(|(_, sample)| sample.map(|(n, _)| n));
        let score = |sample: Option<(u64, f64)>| {
            sample
                .filter(|(n, _)| Some(*n) == length)
                .map_or(0., |(_, bps)| bps)
        };
        results.sort_by(|a, b| score(b.1).total_cmp(&score(a.1)));
        Ok(results.into_iter().map(|(index, _)| index).collect())
    })
}
