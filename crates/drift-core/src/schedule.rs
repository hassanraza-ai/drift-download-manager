use jiff::{
    Timestamp, ToSpan,
    civil::{Time, Weekday},
    fmt::strtime::BrokenDownTime,
    tz::{self, AmbiguousOffset, TimeZone},
};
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MissedPolicy {
    #[default]
    RunNow,
    Skip,
    WithinHour,
}

impl MissedPolicy {
    pub const VALUES: [Self; 3] = [Self::RunNow, Self::Skip, Self::WithinHour];

    pub fn label(self) -> &'static str {
        match self {
            Self::RunNow => "Run on wake or reopen",
            Self::Skip => "Skip after 5 seconds",
            Self::WithinHour => "Run within one hour",
        }
    }

    pub fn allows(self, seconds_late: u64) -> bool {
        match self {
            Self::RunNow => true,
            Self::Skip => seconds_late <= 5,
            Self::WithinHour => seconds_late <= 3_600,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionAction {
    #[default]
    None,
    Notify,
    Close,
}

impl CompletionAction {
    pub const VALUES: [Self; 3] = [Self::None, Self::Notify, Self::Close];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Do nothing",
            Self::Notify => "Notify",
            Self::Close => "Close Drift",
        }
    }
}

pub struct CompletionNotice {
    pub action: CompletionAction,
    pub schedule: String,
    pub succeeded: usize,
    pub unsuccessful: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleTarget {
    #[default]
    Queue,
    AllQueues,
    Job(String),
}

impl ScheduleTarget {
    fn is_queue(&self) -> bool {
        matches!(self, Self::Queue)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Schedule {
    pub name: String,
    pub queue_id: String,
    #[serde(default, skip_serializing_if = "ScheduleTarget::is_queue")]
    pub target: ScheduleTarget,
    pub action: ScheduleAction,
    #[serde(default)]
    pub after: CompletionAction,
    pub interval_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarSchedule>,
    #[serde(default)]
    pub on_missed: MissedPolicy,
    pub next_run: Option<u64>,
}

#[derive(Deserialize, Serialize)]
pub struct ScheduleRequest {
    pub name: String,
    pub queue: String,
    #[serde(default, skip_serializing_if = "ScheduleTarget::is_queue")]
    pub target: ScheduleTarget,
    pub action: ScheduleAction,
    #[serde(default)]
    pub after: CompletionAction,
    pub delay_minutes: u64,
    pub interval_minutes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarSchedule>,
    #[serde(default)]
    pub on_missed: MissedPolicy,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CalendarSchedule {
    pub time: String,
    pub timezone: String,
    pub weekdays: String,
}

impl CalendarSchedule {
    pub fn next_after(&self, now: u64) -> Result<u64, String> {
        self.occurrence(now, false)
    }

    fn occurrence(&self, now: u64, past: bool) -> Result<u64, String> {
        let time = local_time(&self.time)?;
        let timezone = timezone(&self.timezone)?;
        let weekdays = weekdays(&self.weekdays)?;
        let date = i64::try_from(now)
            .ok()
            .and_then(|seconds| Timestamp::from_second(seconds).ok())
            .ok_or("The schedule time is out of range.")?
            .to_zoned_datetime(timezone.clone())
            .date();
        for offset in 0..=14 {
            let days = if past { -offset } else { offset };
            let Ok(day) = date.checked_add(days.days()) else {
                break;
            };
            if !weekdays.is_empty() && !weekdays.contains(&day.weekday()) {
                continue;
            }
            // A gap has no occurrence. A repeated clock time runs at its first occurrence.
            let occurrence = timezone.to_ambiguous_timestamp(day.to_datetime(time));
            if !matches!(occurrence.offset(), AmbiguousOffset::Gap { .. })
                && let Ok(occurred) = occurrence.earlier()
                && let Ok(timestamp) = u64::try_from(occurred.as_second())
                && (timestamp <= now) == past
            {
                return Ok(timestamp);
            }
        }
        Err("The calendar schedule has no matching occurrence.".into())
    }
}

pub(crate) fn local_time(value: &str) -> Result<Time, &'static str> {
    Time::strptime("%H:%M", value.trim()).map_err(|_| "Enter a local time in 24-hour HH:MM format.")
}

pub(crate) fn timezone(value: &str) -> Result<TimeZone, &'static str> {
    tz::db()
        .get(value.trim())
        .map_err(|_| "Enter an IANA time zone such as Europe/London or UTC.")
}

pub(crate) fn weekdays(input: &str) -> Result<Vec<Weekday>, &'static str> {
    if input.len() > 128 {
        return Err("Enter a list of weekdays up to 128 bytes.");
    }
    input
        .split(|character: char| character == ',' || character.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .map(|part| {
            BrokenDownTime::parse("%a", part)
                .or_else(|_| BrokenDownTime::parse("%A", part))
                .ok()?
                .weekday()
        })
        .collect::<Option<Vec<_>>>()
        .ok_or("Enter weekdays such as Mon, Wed, Fri, or leave them blank for every day.")
}

pub fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Schedule {
    pub fn latest_due(&self, now: u64) -> Option<u64> {
        let deadline = self.next_run.filter(|deadline| *deadline <= now)?;
        if let Some(calendar) = &self.calendar {
            return Some(
                calendar
                    .occurrence(now, true)
                    .unwrap_or(deadline)
                    .max(deadline),
            );
        }
        let period = self
            .interval_minutes
            .and_then(|minutes| minutes.checked_mul(60));
        Some(
            period
                .filter(|period| *period > 0)
                .map_or(deadline, |period| now - (now - deadline) % period),
        )
    }

    pub fn next_label(&self, now: u64) -> String {
        let Some(next) = self.next_run else {
            return "Finished".into();
        };
        if let Some(calendar) = &self.calendar
            && let Ok(zone) = tz::db().get(calendar.timezone.trim())
            && let Ok(seconds) = i64::try_from(next)
            && let Ok(date) = Timestamp::from_second(seconds)
        {
            return date
                .to_zoned_datetime(zone)
                .strftime("%Y-%m-%d %H:%M %Z")
                .to_string();
        }
        format!("In {} min", next.saturating_sub(now).div_ceil(60))
    }

    pub fn consume(&mut self, now: u64) -> bool {
        let Some(deadline) = self.next_run.filter(|deadline| *deadline <= now) else {
            return false;
        };
        if let Some(calendar) = &self.calendar {
            self.next_run = calendar.next_after(now).ok();
            return true;
        }
        self.next_run = self.interval_minutes.and_then(|minutes| {
            let period = minutes.checked_mul(60).filter(|period| *period > 0)?;
            let elapsed = (now - deadline) / period;
            let skipped = elapsed.checked_add(1)?.checked_mul(period)?;
            deadline.checked_add(skipped)
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timestamp(value: &str) -> u64 {
        value.parse::<Timestamp>().unwrap().as_second() as u64
    }

    #[test]
    fn calendar_skips_a_nonexistent_weekly_time() {
        let calendar = CalendarSchedule {
            time: "02:30".into(),
            timezone: "America/New_York".into(),
            weekdays: "Sun".into(),
        };
        assert_eq!(
            calendar
                .next_after(timestamp("2026-03-07T00:00:00Z"))
                .unwrap(),
            timestamp("2026-03-15T06:30:00Z"),
        );
    }

    #[test]
    fn calendar_uses_the_first_occurrence_and_runs_once_when_overdue() {
        let calendar = CalendarSchedule {
            time: "01:30".into(),
            timezone: "America/New_York".into(),
            weekdays: "Sun".into(),
        };
        let first = timestamp("2026-11-01T05:30:00Z");
        assert_eq!(calendar.next_after(first - 1).unwrap(), first);
        let mut schedule = Schedule {
            name: "Weekly".into(),
            queue_id: crate::main_queue_id(),
            target: ScheduleTarget::Queue,
            action: ScheduleAction::Start,
            interval_minutes: None,
            calendar: Some(calendar),
            on_missed: MissedPolicy::RunNow,
            after: Default::default(),
            next_run: Some(first),
        };
        let wake = timestamp("2026-11-01T06:00:00Z");
        assert_eq!(schedule.latest_due(wake), Some(first));
        assert!(schedule.consume(wake));
        assert!(!schedule.consume(timestamp("2026-11-01T06:30:00Z")));
        assert_eq!(schedule.next_run, Some(timestamp("2026-11-08T06:30:00Z")));
    }
}
