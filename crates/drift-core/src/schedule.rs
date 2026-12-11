use chrono::{DateTime, Datelike, Days, NaiveTime, TimeZone, Weekday};
use chrono_tz::Tz;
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Schedule {
    pub name: String,
    pub queue_id: String,
    pub action: ScheduleAction,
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
    pub action: ScheduleAction,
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
        let time = NaiveTime::parse_from_str(self.time.trim(), "%H:%M")
            .map_err(|_| "Enter a local time in 24-hour HH:MM format.")?;
        let timezone = self
            .timezone
            .trim()
            .parse::<Tz>()
            .map_err(|_| "Enter an IANA time zone such as Europe/London or UTC.")?;
        if self.weekdays.len() > 128 {
            return Err("Enter a list of weekdays up to 128 bytes.".into());
        }
        let weekdays = self
            .weekdays
            .split(|character: char| character == ',' || character.is_ascii_whitespace())
            .filter(|part| !part.is_empty())
            .map(|part| part.parse::<Weekday>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(
                |_| "Enter weekdays such as Mon, Wed, Fri, or leave them blank for every day.",
            )?;
        let date = DateTime::from_timestamp(i64::try_from(now).unwrap_or(i64::MAX), 0)
            .map(|date| date.with_timezone(&timezone).date_naive())
            .ok_or("The schedule time is out of range.")?;
        for offset in 0..=14 {
            let offset = Days::new(offset);
            let day = if past {
                date.checked_sub_days(offset)
            } else {
                date.checked_add_days(offset)
            };
            let Some(day) = day else {
                break;
            };
            if !weekdays.is_empty() && !weekdays.contains(&day.weekday()) {
                continue;
            }
            // A gap has no occurrence. A repeated clock time runs at its first occurrence.
            if let Some(occurred) = timezone.from_local_datetime(&day.and_time(time)).earliest()
                && let Ok(timestamp) = u64::try_from(occurred.timestamp())
                && (timestamp <= now) == past
            {
                return Ok(timestamp);
            }
        }
        Err("The calendar schedule has no matching occurrence.".into())
    }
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
            && let Ok(zone) = calendar.timezone.trim().parse::<Tz>()
            && let Ok(seconds) = i64::try_from(next)
            && let Some(date) = DateTime::from_timestamp(seconds, 0)
        {
            return date
                .with_timezone(&zone)
                .format("%Y-%m-%d %H:%M %Z")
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
        DateTime::parse_from_rfc3339(value).unwrap().timestamp() as u64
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
            action: ScheduleAction::Start,
            interval_minutes: None,
            calendar: Some(calendar),
            on_missed: MissedPolicy::RunNow,
            next_run: Some(first),
        };
        let wake = timestamp("2026-11-01T06:00:00Z");
        assert_eq!(schedule.latest_due(wake), Some(first));
        assert!(schedule.consume(wake));
        assert!(!schedule.consume(timestamp("2026-11-01T06:30:00Z")));
        assert_eq!(schedule.next_run, Some(timestamp("2026-11-08T06:30:00Z")));
    }
}
