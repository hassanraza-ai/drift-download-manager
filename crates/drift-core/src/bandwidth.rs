use crate::schedule::{local_time, timezone, weekdays};
use jiff::{
    Timestamp,
    civil::{Time, Weekday},
    tz::TimeZone,
};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

pub const MAX_KIB: u64 = 1_048_576;
pub const MAX_PROFILES: usize = 20;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct BandwidthProfile {
    pub name: String,
    pub weekdays: String,
    pub from: String,
    pub to: String,
    pub timezone: String,
    pub kib_per_second: u64,
}

impl Default for BandwidthProfile {
    fn default() -> Self {
        Self {
            name: String::new(),
            weekdays: String::new(),
            from: "09:00".into(),
            to: "18:00".into(),
            timezone: "UTC".into(),
            kib_per_second: 2048,
        }
    }
}

struct Window {
    timezone: TimeZone,
    days: Vec<Weekday>,
    from: Time,
    to: Time,
}

impl BandwidthProfile {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.name.trim().is_empty()
            || self.name.len() > 80
            || self.name.chars().any(char::is_control)
        {
            return Err("Use a bandwidth profile name between 1 and 80 bytes.");
        }
        if self.kib_per_second > MAX_KIB {
            return Err("Bandwidth profiles are limited to 1 GiB/s.");
        }
        self.window()?;
        Ok(())
    }

    fn window(&self) -> Result<Window, &'static str> {
        let timezone = timezone(&self.timezone)?;
        let days = weekdays(&self.weekdays)?;
        let from = local_time(&self.from)?;
        let to = local_time(&self.to)?;
        if from == to {
            return Err("Profile start and end times must differ.");
        }
        Ok(Window {
            timezone,
            days,
            from,
            to,
        })
    }

    fn rate_at(&self, instant: Timestamp) -> Option<Option<NonZeroU64>> {
        let Window {
            timezone,
            days,
            from,
            to,
        } = self.window().ok()?;
        let local = instant.to_zoned_datetime(timezone);
        let time = local.time();
        let mut day = local.weekday();
        let active = if from < to {
            (from..to).contains(&time)
        } else if time < to {
            day = day.previous();
            true
        } else {
            time >= from
        };
        (active && (days.is_empty() || days.contains(&day)))
            .then(|| NonZeroU64::new(self.kib_per_second.saturating_mul(1024)))
    }
}

pub fn effective_limit(
    profiles: &[BandwidthProfile],
    fallback: Option<NonZeroU64>,
    now: u64,
) -> Option<NonZeroU64> {
    let instant = i64::try_from(now)
        .ok()
        .and_then(|now| Timestamp::from_second(now).ok());
    instant
        .and_then(|now| profiles.iter().find_map(|profile| profile.rate_at(now)))
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_overnight_profile_uses_the_day_it_started_and_can_disable_the_limit() {
        let night = BandwidthProfile {
            name: "Night".into(),
            weekdays: "Mon".into(),
            from: "22:00".into(),
            to: "06:00".into(),
            timezone: "Asia/Karachi".into(),
            kib_per_second: 0,
        };
        let fallback = NonZeroU64::new(1024);
        let timestamp = |text: &str| text.parse::<Timestamp>().unwrap().as_second() as u64;
        assert_eq!(
            effective_limit(
                std::slice::from_ref(&night),
                fallback,
                timestamp("2026-12-07T23:00:00Z")
            ),
            None
        );
        assert_eq!(
            effective_limit(
                std::slice::from_ref(&night),
                fallback,
                timestamp("2026-12-08T01:00:00Z")
            ),
            fallback
        );
    }
}
