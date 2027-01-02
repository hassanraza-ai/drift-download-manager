//! Queue routing and deterministic schedule evaluation, independent of the GUI.
use crate::{Job, Status};
use jiff::{SignedDuration, Timestamp, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Automation {
    pub limits: Limits,
    pub rate_profiles: Vec<RateProfile>,
    pub queues: BTreeMap<String, QueueRule>,
    pub categories: Vec<Category>,
    pub schedules: BTreeMap<String, Schedule>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueRule {
    pub folder: Option<PathBuf>,
    pub active: usize,
    #[serde(default)]
    pub fifo: bool,
    #[serde(default)]
    pub limit_kib: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_prefix: Option<String>,
    pub queue: String,
    pub folder: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Once(Timestamp),
    Every(u32),
    Cron(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    StartQueue,
    PauseQueue,
    ResumeAll,
    PauseAll,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    pub fn recurring_start(&self) -> bool {
        !self.disabled
            && self.next.is_some()
            && !matches!(self.trigger, Trigger::Once(_))
            && matches!(self.action, Operation::ResumeAll | Operation::StartQueue)
    }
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

/// Profiles are ordered. The first matching local wall-time window wins.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RateProfile {
    pub name: String,
    pub days: Vec<String>,
    pub from: String,
    pub to: String,
    #[serde(default = "utc_zone")]
    pub timezone: String,
    pub global_kib: u64,
}

const WEEK: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

fn minute(value: &str) -> Option<u16> {
    let (h, m) = value.split_once(':')?;
    if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h = h.parse::<u16>().ok()?;
    let m = m.parse::<u16>().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

impl RateProfile {
    fn valid(&self) -> bool {
        !self.name.trim().is_empty()
            && self.name.len() <= 80
            && !self.name.contains(char::is_control)
            && (1..=7).contains(&self.days.len())
            && self.days.iter().all(|s| WEEK.contains(&s.as_str()))
            && self.from != self.to
            && minute(&self.from).is_some()
            && minute(&self.to).is_some()
            && TimeZone::get(&self.timezone).is_ok()
            && self.global_kib <= 1_048_576
    }
    fn active(&self, instant: Timestamp) -> bool {
        let (Some(start), Some(end), Ok(zone)) = (
            minute(&self.from),
            minute(&self.to),
            TimeZone::get(&self.timezone),
        ) else {
            return false;
        };
        let wall = instant.to_zoned(zone);
        let t = wall.hour() as u16 * 60 + wall.minute() as u16;
        let mut day = wall.weekday().to_monday_zero_offset() as usize;
        if start < end {
            if !(start..end).contains(&t) {
                return false;
            }
        } else if t < end {
            day = (day + 6) % 7;
        } else if t < start {
            return false;
        }
        self.days.iter().any(|v| v == WEEK[day])
    }
}

pub fn scheduled_rate(profiles: &[RateProfile], instant: Timestamp, default: u64) -> u64 {
    profiles
        .iter()
        .find(|p| p.active(instant))
        .map_or(default, |p| p.global_kib)
}

/// A concrete media type or a category prefix (e.g. video/). Data from
/// browsers is a routing hint only, never a file extension or command.
pub fn valid_mime(value: &str, prefix: bool) -> bool {
    let Some((group, subtype)) = value.split_once('/') else {
        return false;
    };
    let token = |s: &str| {
        s.len() <= 127
            && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    };
    token(group) && ((prefix && subtype.is_empty()) || token(subtype))
}

impl Automation {
    pub fn has_queue(&self, name: &str) -> bool {
        name == "Main" || self.queues.contains_key(name)
    }
    /// Match routes before touching the filesystem, for both previews and enqueue.
    pub fn route(
        &self,
        filename: &str,
        options: &crate::JobOptions,
    ) -> Result<(String, Option<&Category>, Option<&PathBuf>), crate::Error> {
        let mime = options.mime_type.as_deref();
        if mime.is_some_and(|m| !valid_mime(m, false)) {
            return Err(crate::Error::Message(
                "Use a MIME type without parameters, such as video/mp4.".into(),
            ));
        }
        let category = self.categories.iter().find(|c| {
            if let Some(name) = &options.category {
                return &c.name == name;
            }
            c.extensions.iter().any(|ext| {
                let boundary = filename.len().saturating_sub(ext.len());
                !ext.is_empty()
                    && boundary > 0
                    && filename.as_bytes()[boundary - 1] == b'.'
                    && filename
                        .get(boundary..)
                        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ext))
            }) || c
                .mime_prefix
                .as_deref()
                .zip(mime)
                .is_some_and(|(prefix, mime)| {
                    valid_mime(prefix, true)
                        && mime
                            .get(..prefix.len())
                            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                })
        });
        if options.category.is_some() && category.is_none() {
            return Err(crate::Error::Message("Unknown category.".into()));
        }
        let queue = options
            .queue
            .clone()
            .or_else(|| category.map(|c| c.queue.clone()))
            .unwrap_or_else(|| "Main".into());
        let target = if options.explicit_folder {
            None
        } else {
            category
                .filter(|c| c.queue == queue)
                .and_then(|c| c.folder.as_ref())
                .or_else(|| self.queues.get(&queue).and_then(|q| q.folder.as_ref()))
        };
        Ok((queue, category, target))
    }
    pub fn queue_limit(&self, name: &str) -> u64 {
        self.queues.get(name).map_or(0, |rule| rule.limit_kib)
    }
    pub fn initialize(&mut self, now: Timestamp) -> Result<(), String> {
        self.initialize_edit(now, None)
    }

    /// Ignore normal clock advancement when comparing an open editor to current rules.
    pub fn same_rules(&self, other: &Self) -> bool {
        let mut copy = self.clone();
        for (name, rule) in &mut copy.schedules {
            rule.next = other.schedules.get(name).and_then(|s| s.next);
        }
        copy == *other
    }

    pub fn initialize_edit(
        &mut self,
        now: Timestamp,
        previous: Option<&Self>,
    ) -> Result<(), String> {
        self.limits.validate()?;
        if self.rate_profiles.len() > 64 || !self.rate_profiles.iter().all(RateProfile::valid) {
            return Err("Use up to 64 named rate profiles with Mon–Sun, distinct HH:MM boundaries, time zone and 0–1048576 KiB/s.".into());
        }
        let valid = |name: &str| {
            !name.trim().is_empty() && name.len() <= 80 && !name.contains(char::is_control)
        };
        for (name, q) in &self.queues {
            if !valid(name)
                || name.eq_ignore_ascii_case("Main")
                || !(1..=crate::MAX_ACTIVE_JOBS).contains(&q.active)
                || q.limit_kib > 1_048_576
                || q.folder.as_ref().is_some_and(|p| !p.is_absolute())
            {
                return Err(
                    "Specify a distinct queue name, 1–50 workers, 0–1048576 KiB/s and an absolute folder.".into(),
                );
            }
        }
        for rule in &self.categories {
            if !valid(&rule.name)
                || !self.has_queue(&rule.queue)
                || (rule.extensions.is_empty() && rule.mime_prefix.is_none())
                || rule
                    .mime_prefix
                    .as_deref()
                    .is_some_and(|s| !valid_mime(s, true))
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
            if let Some(existing) = previous.and_then(|old| old.schedules.get(name)) {
                s.next = existing.next;
                if s == existing {
                    continue;
                }
            }
            s.initialize(now)?;
        }
        Ok(())
    }

    /// Advance the trigger and change job state in the same transaction.
    pub fn evaluate(&mut self, jobs: &mut [Job], now: Timestamp) -> Result<bool, String> {
        self.evaluate_with_starts(jobs, now, |_, _| {})
    }

    /// Report the transition made by this rule, excluding no-ops and skipped runs.
    /// The caller must commit the whole change before publishing the IDs.
    pub fn evaluate_with_starts(
        &mut self,
        jobs: &mut [Job],
        now: Timestamp,
        mut started: impl FnMut(&str, &str),
    ) -> Result<bool, String> {
        let mut changed = false;
        for (name, s) in &mut self.schedules {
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
                        job.status = Status::Queued;
                        started(name, &job.id);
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

    #[test]
    fn type_and_compound_suffixes_follow_route_order_and_explicit_choices() {
        let mut config = Automation::default();
        config.categories.push(Category {
            name: "Video".into(),
            mime_prefix: Some("video/".into()),
            extensions: vec![],
            queue: "Main".into(),
            folder: Some(std::env::temp_dir()),
        });
        config.categories.push(Category {
            name: "Archive".into(),
            mime_prefix: None,
            extensions: vec!["Tar.Gz".into()],
            queue: "Main".into(),
            folder: None,
        });
        config.initialize(now()).unwrap();
        let mut options = crate::JobOptions::default();
        assert!(config.route("tar.gz", &options).unwrap().1.is_none());
        assert_eq!(
            config.route("包.TAR.gz", &options).unwrap().1.unwrap().name,
            "Archive"
        );
        options.mime_type = Some("Video/MP4".into());
        let (_, rule, folder) = config.route("archive.tar.gz", &options).unwrap();
        assert_eq!(rule.unwrap().name, "Video");
        assert!(folder.is_some());
        options.explicit_folder = true;
        assert!(config.route("download", &options).unwrap().2.is_none());
        options.category = Some("Archive".into());
        assert_eq!(
            config.route("download", &options).unwrap().1.unwrap().name,
            "Archive"
        );
        for invalid in [
            "",
            "video/",
            "video/*",
            "a/b/c",
            "x/y;z",
            "video/mp4\n",
            "video/视频",
        ] {
            options.mime_type = Some(invalid.into());
            assert!(config.route("download", &options).is_err(), "{invalid:?}");
        }
        for invalid in ["", "/", "video", "video/*", "video/mp4;"] {
            config.categories[0].mime_prefix = Some(invalid.into());
            assert!(config.initialize(now()).is_err());
        }
    }
    #[test]
    fn rate_profiles_follow_wall_time_across_wake_dst_and_midnight() {
        let profile = RateProfile {
            name: "Weekend".into(),
            days: vec!["Sat".into()],
            from: "22:00".into(),
            to: "03:30".into(),
            timezone: "America/New_York".into(),
            global_kib: 512,
        };
        assert!(profile.valid());
        let mut invalid = profile.clone();
        invalid.from = "24:00".into();
        assert!(!invalid.valid());
        let mut override_rate = profile.clone();
        override_rate.global_kib = 0;
        let rates = [override_rate, profile];
        let rate = |time| scheduled_rate(&rates, at(time), 100);
        assert_eq!(rate("2026-03-08T02:59:00Z"), 100);
        assert_eq!(rate("2026-03-08T03:00:00Z"), 0);
        assert_eq!(rate("2026-03-08T07:29:59Z"), 0);
        assert_eq!(rate("2026-03-08T07:30:00Z"), 100);
        assert_eq!(rate("2026-11-01T05:30:00Z"), 0);
        assert_eq!(rate("2026-11-01T06:30:00Z"), 0);
        assert_eq!(rate("2026-11-02T06:30:00Z"), 100);
    }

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
    fn clock_rewind_and_repeated_local_time_do_not_replay_a_committed_tick() {
        let mut config = Automation::default();
        config
            .schedules
            .insert("Morning".into(), schedule("0 30 1 * * *"));
        config.initialize(at("2026-11-01T04:00:00Z")).unwrap();
        for (time, due) in [
            ("2026-11-01T05:29:59Z", false),
            ("2026-11-01T05:30:00Z", true),
            ("2026-11-01T05:00:00Z", false),
            ("2026-11-01T05:30:00Z", false),
            ("2026-11-01T06:30:00Z", false),
            ("2026-11-02T06:30:00Z", true),
        ] {
            assert_eq!(config.evaluate(&mut [], at(time)).unwrap(), due, "{time}");
        }
        assert_eq!(
            config.schedules["Morning"].next,
            Some(at("2026-11-03T06:30:00Z"))
        );
    }

    #[test]
    fn every_minute_of_the_repeated_hour_runs_only_once() {
        for minute in 0..60 {
            let mut rule = schedule(&format!("0 {minute} 1 * * *"));
            rule.initialize(at("2026-11-01T04:00:00Z")).unwrap();
            let first = at(&format!("2026-11-01T05:{minute:02}:00Z"));
            assert_eq!(rule.next, Some(first));
            assert_eq!(
                rule.after(first).unwrap(),
                Some(at(&format!("2026-11-02T06:{minute:02}:00Z")))
            );
            let mut gap = schedule(&format!("0 {minute} 2 * * *"));
            gap.initialize(at("2026-03-08T05:00:00Z")).unwrap();
            assert_eq!(
                gap.next,
                Some(at(&format!("2026-03-09T06:{minute:02}:00Z")))
            );
        }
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
