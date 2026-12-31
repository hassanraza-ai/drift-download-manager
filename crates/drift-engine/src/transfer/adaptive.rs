//! Compare a split against the aggregate rate immediately before it. Pending
//! work and the initial range allocation never depend on the feedback loop.
use std::time::{Duration, Instant};

pub(super) const WINDOW: Duration = Duration::from_millis(500);
const COOLDOWN: Duration = Duration::from_secs(2);
const BACKOFF: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Rate {
    previous: u64,
    average: Option<f64>,
}

impl Rate {
    pub fn sample(&mut self, total: u64, elapsed: Duration) {
        let current = total.saturating_sub(self.previous) as f64 / elapsed.as_secs_f64().max(0.001);
        self.previous = total;
        self.average = Some(
            self.average
                .map_or(current, |prev| 0.5 * prev + 0.5 * current),
        );
    }
    pub fn value(&self) -> f64 {
        self.average.unwrap_or_default()
    }
}

pub(super) struct Policy {
    next: Instant,
    threshold: f64,
    trial: Option<(f64, u8)>,
}

impl Policy {
    pub fn new(now: Instant) -> Self {
        Self {
            next: now + COOLDOWN,
            threshold: 1.15,
            trial: None,
        }
    }

    pub fn ready(&self, now: Instant) -> bool {
        now >= self.next && self.trial.is_none()
    }

    pub fn start(&mut self, now: Instant, rate: f64, last_failure: Option<Duration>) -> bool {
        if !self.ready(now) || rate <= 0.0 {
            return false;
        }
        if let Some(age) = last_failure {
            self.threshold = 1.25;
            if age < BACKOFF {
                self.next = now + (BACKOFF - age);
                return false;
            }
        }
        self.trial = Some((rate * self.threshold, 0));
        self.next = now + COOLDOWN;
        true
    }

    /// Return true once, on the second consecutive missed window.
    pub fn sample(&mut self, now: Instant, rate: f64) -> bool {
        let Some((target, misses)) = self.trial else {
            return false;
        };
        if rate >= target {
            self.trial = None;
        } else if misses == 0 {
            self.trial = Some((target, 1));
        } else {
            self.trial = None;
            self.next = now + BACKOFF;
            self.threshold = 1.25;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_misses_pause_only_speculative_splits_and_raise_target() {
        let zero = Instant::now();
        let t = |s| zero + Duration::from_secs(s);
        let mut policy = Policy::new(zero);
        assert!(!policy.start(t(1), 100., None));
        assert!(policy.start(t(2), 100., None));
        assert!(!policy.sample(t(2) + WINDOW, 114.));
        assert!(policy.sample(t(3), 114.));
        assert!(!policy.sample(t(4), 150.));
        assert!(!policy.start(t(32), 100., None));
        assert!(policy.start(t(33), 100., None));
        assert!(!policy.sample(t(33) + WINDOW, 120.));
        assert!(policy.sample(t(34), 124.));
    }
    #[test]
    fn restart_honors_remaining_penalty_then_healthy_split_reopens() {
        let zero = Instant::now();
        let t = |s| zero + Duration::from_secs(s);
        let mut policy = Policy::new(zero);
        assert!(!policy.start(t(2), 100., Some(Duration::from_secs(20))));
        assert!(!policy.start(t(11), 100., None));
        assert!(policy.start(t(12), 100., Some(BACKOFF)));
        assert!(!policy.sample(t(12) + WINDOW, 100.));
        assert!(!policy.sample(t(13), 125.));
        assert!(!policy.start(t(13), 100., None));
        assert!(policy.start(t(14), 100., None));
    }
    #[test]
    fn recent_windows_outweigh_early_speed() {
        let mut rate = Rate::default();
        rate.sample(100, WINDOW);
        rate.sample(100, WINDOW);
        rate.sample(100, WINDOW);
        assert_eq!(rate.value(), 50.);
    }
}
