use drift_core::CancellationToken;
use drift_store::BLOCK_SIZE;
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

pub(crate) const SAMPLE_INTERVAL: Duration = Duration::from_millis(500);
const SPLIT_COOLDOWN: Duration = Duration::from_secs(2);
const MIN_SPLIT_PART: u64 = 1024 * 1024;
const MAX_SEGMENT: u64 = 256 * 1024 * 1024;
const MIN_GAIN: f64 = 1.15;

pub(crate) struct Segment {
    pub(crate) range: Range<u64>,
    pub(crate) received: u64,
}

impl Segment {
    pub(crate) fn new(range: Range<u64>) -> Self {
        let received = range.start;
        Self { range, received }
    }
}

pub(crate) struct ActiveSegment {
    range: Range<u64>,
    pub(crate) received: Arc<AtomicU64>,
    pub(crate) stop: CancellationToken,
    cut: Option<u64>,
    sample: u64,
    rate: f64,
}

impl ActiveSegment {
    pub(crate) fn start(segment: &Segment, stop: &CancellationToken) -> Self {
        Self {
            range: segment.range.clone(),
            received: Arc::new(AtomicU64::new(segment.received)),
            stop: stop.child_token(),
            cut: None,
            sample: segment.received,
            rate: 0.0,
        }
    }

    pub(crate) fn claim_split(&self) -> Option<[Segment; 2]> {
        let cut = self.cut?;
        let received = self.received.load(Relaxed);
        let start = self.range.start.max(received / BLOCK_SIZE * BLOCK_SIZE);
        Some([
            Segment {
                range: start..cut,
                received,
            },
            Segment::new(cut..self.range.end),
        ])
    }

    fn remaining(&self) -> u64 {
        self.range.end.saturating_sub(self.sample)
    }

    fn split(&mut self) {
        let midpoint = self.sample + self.remaining() / 2;
        self.cut = Some(midpoint / BLOCK_SIZE * BLOCK_SIZE);
        self.stop.cancel();
    }
}

pub(crate) struct SplitPolicy {
    last_sample: Instant,
    next_split: Instant,
    last_split_rate: Option<f64>,
    missed_gain: u8,
}

impl SplitPolicy {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            last_sample: now,
            next_split: now + SPLIT_COOLDOWN,
            last_split_rate: None,
            missed_gain: 0,
        }
    }

    pub(crate) fn sample<'a>(
        &mut self,
        active: impl Iterator<Item = &'a mut ActiveSegment>,
        now: Instant,
        can_split: bool,
    ) {
        let elapsed = now.duration_since(self.last_sample).as_secs_f64();
        if elapsed == 0.0 {
            return;
        }
        self.last_sample = now;
        let mut segments: Vec<_> = active.collect();
        let mut rates = Vec::with_capacity(segments.len());
        for segment in &mut segments {
            let received = segment.received.load(Relaxed);
            let sample_rate = received.saturating_sub(segment.sample) as f64 / elapsed;
            segment.rate = segment.rate * 0.8 + sample_rate * 0.2;
            segment.sample = received;
            if segment.cut.is_none() {
                rates.push(segment.rate);
            }
        }
        if !can_split || now < self.next_split || rates.is_empty() {
            return;
        }

        let total_rate: f64 = rates.iter().sum();
        if let Some(prior) = self.last_split_rate.take() {
            if total_rate >= MIN_GAIN * prior {
                self.missed_gain = 0;
            } else {
                self.missed_gain += 1;
                if self.missed_gain >= 2 {
                    self.missed_gain = 0;
                    self.next_split = now + Duration::from_secs(30);
                    return;
                }
            }
        }
        rates.sort_unstable_by(f64::total_cmp);
        let slow_rate = 0.6 * rates[rates.len() / 2];
        let split = segments
            .into_iter()
            .filter(|segment| {
                segment.cut.is_none()
                    && segment.sample > segment.range.start
                    && segment.remaining() >= 2 * MIN_SPLIT_PART + BLOCK_SIZE
                    && (rates.len() == 1
                        || segment.rate < slow_rate
                        || segment.remaining() > MAX_SEGMENT)
            })
            .max_by_key(|segment| segment.remaining());
        if let Some(segment) = split {
            segment.split();
            self.last_split_rate = Some(total_rate);
            self.next_split = now + SPLIT_COOLDOWN;
        }
    }
}
