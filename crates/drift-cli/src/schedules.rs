use crate::{Failure, apply, number, required, utf8};
use drift_core::schedule::{
    CompletionAction, MissedPolicy, ScheduleAction, ScheduleRequest, ScheduleTarget, unix_seconds,
};
use drift_ipc::commands::{Command, Reply};
use std::{ffi::OsString, path::Path};

pub(crate) fn run(
    directory: &Path,
    mut args: impl Iterator<Item = OsString>,
    execute: impl FnOnce(Command) -> Result<Reply, Failure>,
) -> Result<(), Failure> {
    match args.next().as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("list") if args.next().is_none() => {
            match drift_store::read_settings(directory) {
                Ok(settings) => {
                    let now = unix_seconds();
                    for schedule in settings.schedules {
                        let next = if schedule.calendar.is_some() {
                            schedule.next_label(now)
                        } else {
                            schedule.next_run.map_or_else(
                                || "finished".to_owned(),
                                |time| {
                                    format!("in {} minutes", time.saturating_sub(now).div_ceil(60))
                                },
                            )
                        };
                        let after = if schedule.after == CompletionAction::None {
                            String::new()
                        } else {
                            format!("  {}", schedule.after.label())
                        };
                        println!(
                            "{}  {}  {}  {}{}",
                            schedule.name,
                            schedule.action.label(),
                            match &schedule.target {
                                ScheduleTarget::Queue => schedule.queue_id.as_str(),
                                ScheduleTarget::AllQueues => "all queues",
                                ScheduleTarget::Job(id) => id,
                            },
                            next,
                            after
                        );
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(Failure::unavailable(error.to_string())),
            }
            Ok(())
        }
        Some("remove") => {
            let name = utf8(required(&mut args, "schedule name")?, "schedule name")?;
            if args.next().is_some() {
                return Err(Failure::usage("Supply a single schedule name."));
            }
            apply(execute, Command::RemoveSchedule { name })
        }
        Some("add") => {
            let mut request = ScheduleRequest {
                name: utf8(required(&mut args, "schedule name")?, "schedule name")?,
                queue: drift_core::main_queue_id(),
                target: ScheduleTarget::Queue,
                action: ScheduleAction::Start,
                delay_minutes: 0,
                interval_minutes: None,
                calendar: None,
                on_missed: MissedPolicy::RunNow,
                after: Default::default(),
            };
            let mut named_queue = false;
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--in") => request.delay_minutes = number(&mut args, "--in")?,
                    Some("--every") => {
                        request.interval_minutes = Some(number(&mut args, "--every")?)
                    }
                    Some("--at") => {
                        request.calendar.get_or_insert_default().time =
                            utf8(required(&mut args, "--at")?, "local time")?;
                    }
                    Some("--timezone") => {
                        request.calendar.get_or_insert_default().timezone =
                            utf8(required(&mut args, "--timezone")?, "time zone")?;
                    }
                    Some("--days") => {
                        request.calendar.get_or_insert_default().weekdays =
                            utf8(required(&mut args, "--days")?, "weekdays")?;
                    }
                    Some("--missed") => {
                        let value = utf8(required(&mut args, "--missed")?, "missed-run policy")?;
                        request.on_missed = match value.as_str() {
                            "run" => MissedPolicy::RunNow,
                            "skip" => MissedPolicy::Skip,
                            "within-hour" => MissedPolicy::WithinHour,
                            _ => return Err(Failure::usage("Choose run, skip, or within-hour.")),
                        };
                    }
                    Some("--after") => {
                        let action = utf8(required(&mut args, "--after")?, "completion action")?;
                        request.after = match action.as_str() {
                            "none" => CompletionAction::None,
                            "notify" => CompletionAction::Notify,
                            "close" => CompletionAction::Close,
                            _ => return Err(Failure::usage("Choose none, notify, or close.")),
                        };
                    }
                    Some("--queue") => {
                        request.queue = utf8(required(&mut args, "--queue")?, "queue name")?;
                        named_queue = true;
                    }
                    Some("--job" | "--all") => {
                        if request.target != ScheduleTarget::Queue {
                            return Err(Failure::usage("Choose a single schedule target."));
                        }
                        request.target = if arg == "--job" {
                            ScheduleTarget::Job(utf8(required(&mut args, "--job")?, "download ID")?)
                        } else {
                            ScheduleTarget::AllQueues
                        };
                    }
                    Some("--action") => {
                        let value = utf8(required(&mut args, "--action")?, "action")?;
                        request.action = match value.as_str() {
                            "start" => ScheduleAction::Start,
                            "pause" => ScheduleAction::Pause,
                            _ => return Err(Failure::usage("Choose start or pause.")),
                        };
                    }
                    _ => {
                        return Err(Failure::usage(
                            "Use --in or --at with --timezone. See drift --help.",
                        ));
                    }
                }
            }
            if named_queue && request.target != ScheduleTarget::Queue {
                return Err(Failure::usage("Choose --queue NAME, --job ID, or --all."));
            }
            if matches!(request.target, ScheduleTarget::Job(_))
                && request.action != ScheduleAction::Start
            {
                return Err(Failure::usage("Use the Start action with --job ID."));
            }
            if let Some(calendar) = &request.calendar {
                if request.delay_minutes != 0 || request.interval_minutes.is_some() {
                    return Err(Failure::usage(
                        "Choose a calendar time or an elapsed delay and interval.",
                    ));
                }
                calendar
                    .next_after(unix_seconds())
                    .map_err(Failure::usage)?;
            } else if request.delay_minutes == 0 {
                return Err(Failure::usage("Use --in or --at with --timezone."));
            }
            apply(execute, Command::SaveSchedule { request })
        }
        _ => Err(Failure::usage(
            "Use drift schedule list, add, or remove. See drift --help for arguments.",
        )),
    }
}
