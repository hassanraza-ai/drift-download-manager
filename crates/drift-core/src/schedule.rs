use serde::{Deserialize, Serialize};
use std::time::SystemTime;

pub const MAX_MINUTES: u64 = 525_600;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleAction {
    Start,
    Pause,
}

impl ScheduleAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Pause => "Pause",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Schedule {
    pub name: String,
    pub queue_id: String,
    pub action: ScheduleAction,
    pub interval_minutes: Option<u64>,
    pub next_run: Option<u64>,
}

#[derive(Deserialize, Serialize)]
pub struct ScheduleRequest {
    pub name: String,
    pub queue: String,
    pub action: ScheduleAction,
    pub delay_minutes: u64,
    pub interval_minutes: Option<u64>,
}

pub fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Schedule {
    pub fn consume(&mut self, now: u64) -> bool {
        let Some(deadline) = self.next_run.filter(|deadline| *deadline <= now) else {
            return false;
        };
        self.next_run = self.interval_minutes.and_then(|minutes| {
            let period = minutes.checked_mul(60).filter(|period| *period > 0)?;
            let elapsed = (now - deadline) / period;
            let skipped = elapsed.checked_add(1)?.checked_mul(period)?;
            deadline.checked_add(skipped)
        });
        true
    }
}
