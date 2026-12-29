//! Queue routing and deterministic schedule evaluation, independent of the GUI.
use crate::{Job, Status};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Automation {
    pub limits: Limits,
    pub queues: BTreeMap<String, QueueRule>,
    pub categories: Vec<Category>,
    pub schedules: BTreeMap<String, Schedule>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueRule {
    pub folder: Option<PathBuf>,
    pub active: usize,
    #[serde(default)]
    pub fifo: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    pub name: String,
    pub extensions: Vec<String>,
    pub queue: String,
    pub folder: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Once(Timestamp),
    Every(u32),
    Cron(String),
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    StartQueue,
    PauseQueue,
    ResumeAll,
    PauseAll,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub trigger: Trigger,
    pub action: Operation,
    pub queue: Option<String>,
    pub max_late_seconds: Option<u32>,
    #[serde(default = "utc_zone")]
    pub timezone: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub next: Option<Timestamp>,
}

fn utc_zone() -> String {
    "UTC".into()
}

impl Schedule {
    pub fn after(&self, now: Timestamp) -> Result<Option<Timestamp>, String> {
        match &self.trigger {
            Trigger::Once(time) => Ok((*time > now).then_some(*time)),
            Trigger::Every(0) => Err("A recurring interval must be positive.".into()),
            Trigger::Every(seconds) => {
                let delta = i64::from(*seconds);
                let anchor = self.next.unwrap_or(now);
                let missed = now.duration_since(anchor).as_secs().max(0) / delta;
                Ok(anchor
                    .checked_add(SignedDuration::from_secs((missed + 1) * delta))
                    .ok())
            }
            Trigger::Cron(pattern) => {
                let cron = pattern
                    .parse::<jiff_cron::Schedule>()
                    .map_err(|_| "Invalid cron expression. Include seconds.")?;
                let zone =
                    TimeZone::get(&self.timezone).map_err(|_| "Invalid schedule time zone.")?;
                // Skip the second occurrence of a repeated wall time.
                for local in cron.after(now.to_zoned(zone.clone())).take(10000) {
                    let first = zone
                        .to_ambiguous_timestamp(local.datetime())
                        .earlier()
                        .map_err(|_| "Schedule out of range.")?;
                    if local.timestamp() == first && first > now {
                        return Ok(Some(first));
                    }
                }
                Ok(None)
            }
        }
    }

    fn initialize(&mut self, now: Timestamp) -> Result<(), String> {
        TimeZone::get(&self.timezone).map_err(|_| "Invalid schedule time zone.")?;
        self.next = match self.trigger {
            Trigger::Once(when) => Some(when),
            _ => {
                self.next = None;
                self.after(now)?
            }
        };
        if self.next.is_none() {
            return Err("Schedule has no upcoming occurrence.".into());
        }
        Ok(())
    }
}

impl Automation {
    pub fn has_queue(&self, name: &str) -> bool {
        name == "Main" || self.queues.contains_key(name)
    }
    pub fn initialize(&mut self, now: Timestamp) -> Result<(), String> {
        self.limits.validate()?;
        let valid = |name: &str| {
            !name.trim().is_empty() && name.len() <= 80 && !name.contains(char::is_control)
        };
        for (name, q) in &self.queues {
            if !valid(name)
                || name.eq_ignore_ascii_case("Main")
                || !(1..=5).contains(&q.active)
                || q.folder.as_ref().is_some_and(|p| !p.is_absolute())
            {
                return Err(
                    "Specify a distinct queue name, 1–5 workers and an absolute folder.".into(),
                );
            }
        }
        for rule in &self.categories {
            if !valid(&rule.name)
                || !self.has_queue(&rule.queue)
                || rule.extensions.is_empty()
                || rule.folder.as_ref().is_some_and(|p| !p.is_absolute())
            {
                return Err("Invalid category, queue or folder.".into());
            }
        }
        for (name, s) in &mut self.schedules {
            if !valid(name)
                || s.queue
                    .as_ref()
                    .is_some_and(|q| q != "Main" && !self.queues.contains_key(q))
            {
                return Err("Invalid schedule name or queue.".into());
            }
            s.initialize(now)?;
        }
        Ok(())
    }

    /// Advance the trigger and change job state in the same transaction.
    pub fn evaluate(&mut self, jobs: &mut [Job], now: Timestamp) -> Result<bool, String> {
        let mut changed = false;
        for s in self.schedules.values_mut() {
            let Some(next) = s.next else { continue };
            if s.disabled || next > now {
                continue;
            }
            changed = true;
            s.next = s.after(now)?;
            s.disabled = s.next.is_none();
            if s.max_late_seconds
                .is_some_and(|max| now.duration_since(next).as_secs() > max as i64)
            {
                continue;
            }
            for job in &mut *jobs {
                if matches!(s.action, Operation::StartQueue | Operation::PauseQueue)
                    && job.queue() != s.queue.as_deref().unwrap_or("Main")
                {
                    continue;
                }
                match s.action {
                    Operation::StartQueue | Operation::ResumeAll
                        if job.status == Status::Paused
                            && !job.storage_paused
                            && !job.awaiting_browser() =>
                    {
                        job.status = Status::Queued
                    }
                    Operation::PauseAll | Operation::PauseQueue if job.storage_paused => {
                        job.storage_paused = false;
                        job.error.clear();
                    }
                    Operation::PauseAll | Operation::PauseQueue => match job.status {
                        Status::Queued => job.status = Status::Paused,
                        Status::Downloading => job.status = Status::Pausing,
                        _ => (),
                    },
                    _ => (),
                }
            }
        }
        Ok(changed)
    }
}

pub fn now() -> Timestamp {
    Timestamp::now()
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub global_connections: usize,
    pub host_connections: usize,
    pub global_kib: u64,
    pub host_kib: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            global_connections: 16,
            host_connections: 8,
            global_kib: 0,
            host_kib: 0,
        }
    }
}
impl Limits {
    pub fn validate(self) -> Result<(), String> {
        if !(1..=128).contains(&self.global_connections)
            || !(1..=32).contains(&self.host_connections)
            || self.global_kib > 1 << 30
            || self.host_kib > 1 << 30
        {
            return Err(
                "Choose 1–128 total connections, 1–32 per origin and rates up to 2^30 KiB/s."
                    .into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }
    fn schedule(pattern: &str) -> Schedule {
        Schedule {
            trigger: Trigger::Cron(pattern.into()),
            timezone: "America/New_York".into(),
            action: Operation::StartQueue,
            queue: None,
            max_late_seconds: None,
            next: None,
            disabled: false,
        }
    }
    #[test]
    fn daylight_saving_transitions() {
        let spring = schedule("0 30 2 * * *");
        assert_eq!(
            spring.after(at("2026-03-08T05:00:00Z")).unwrap(),
            Some(at("2026-03-09T06:30:00Z"))
        );
        let fall = schedule("0 30 1 * * *");
        let first = fall.after(at("2026-11-01T04:00:00Z")).unwrap().unwrap();
        assert_eq!(first, at("2026-11-01T05:30:00Z"));
        assert_eq!(fall.after(first).unwrap(), Some(at("2026-11-02T06:30:00Z")));
    }
    #[test]
    fn missed_intervals_coalesce_without_drift() {
        let mut s = schedule("");
        s.trigger = Trigger::Every(60);
        s.next = Some(at("2026-01-01T00:00:00Z"));
        assert_eq!(
            s.after(at("2026-01-01T03:40:43Z")).unwrap(),
            Some(at("2026-01-01T03:41:00Z"))
        );
    }
}
