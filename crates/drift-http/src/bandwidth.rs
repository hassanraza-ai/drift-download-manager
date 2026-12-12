use drift_core::{CancellationToken, Error, Result};
use std::{
    num::NonZeroU64,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;

#[derive(Clone)]
pub(crate) struct TransferBandwidth {
    pub(crate) global: Arc<Bandwidth>,
    pub(crate) job: Option<Arc<Bandwidth>>,
}

impl TransferBandwidth {
    pub(crate) async fn take(&self, count: usize, stop: &CancellationToken) -> Result<usize> {
        let Some(job) = &self.job else {
            return self.global.take(count, stop).await;
        };
        let count = job.take(self.global.max_chunk(count), stop).await?;
        let mut pending = count;
        while pending > 0 {
            pending -= self.global.take(pending, stop).await?;
        }
        Ok(count)
    }
}

pub(crate) struct Bandwidth {
    budget: Mutex<Budget>,
    changed: Notify,
}

struct Budget {
    rate: Option<NonZeroU64>,
    tokens: f64,
    last: Instant,
}

impl Bandwidth {
    pub(crate) fn new(rate: Option<NonZeroU64>) -> Self {
        Self {
            budget: Mutex::new(Budget {
                rate,
                tokens: 0.0,
                last: Instant::now(),
            }),
            changed: Notify::new(),
        }
    }

    pub(crate) fn set(&self, rate: Option<NonZeroU64>) {
        let mut budget = self.budget.lock().unwrap();
        if rate != budget.rate {
            *budget = Budget {
                rate,
                tokens: 0.0,
                last: Instant::now(),
            };
            self.changed.notify_waiters();
        }
    }

    fn max_chunk(&self, count: usize) -> usize {
        self.budget.lock().unwrap().rate.map_or(count, |rate| {
            count.min(usize::try_from(rate.get().div_ceil(20)).unwrap_or(usize::MAX))
        })
    }

    pub(crate) async fn take(&self, count: usize, stop: &CancellationToken) -> Result<usize> {
        loop {
            drift_core::check(stop)?;
            let changed = self.changed.notified();
            let delay = {
                let mut budget = self.budget.lock().unwrap();
                let Some(rate) = budget.rate else {
                    return Ok(count);
                };
                let rate = rate.get() as f64;
                let now = Instant::now();
                let size = f64::min(count as f64, (rate / 20.0).ceil());
                budget.tokens = (budget.tokens
                    + now.duration_since(budget.last).as_secs_f64() * rate)
                    .min((rate / 4.0).max(1.0));
                budget.last = now;
                let remaining = size - budget.tokens;
                if remaining <= 0.0 {
                    budget.tokens -= size;
                    return Ok(size as usize);
                }
                Duration::from_secs_f64(remaining / rate)
            };
            tokio::select! {
                biased;
                _ = stop.cancelled() => return Err(Error::Paused),
                _ = changed => (),
                _ = tokio::time::sleep(delay) => (),
            }
        }
    }
}
