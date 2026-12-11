use crate::{Failure, apply, number, required, utf8};
use drift_core::schedule::{ScheduleAction, ScheduleRequest, unix_seconds};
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
                        let next = schedule.next_run.map_or_else(
                            || "finished".to_owned(),
                            |time| format!("in {} minutes", time.saturating_sub(now).div_ceil(60)),
                        );
                        println!(
                            "{}  {}  {}  {}",
                            schedule.name,
                            schedule.action.label(),
                            schedule.queue_id,
                            next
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
                action: ScheduleAction::Start,
                delay_minutes: 0,
                interval_minutes: None,
            };
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--in") => request.delay_minutes = number(&mut args, "--in")?,
                    Some("--every") => {
                        request.interval_minutes = Some(number(&mut args, "--every")?)
                    }
                    Some("--queue") => {
                        request.queue = utf8(required(&mut args, "--queue")?, "queue name")?
                    }
                    Some("--action") => {
                        let value = utf8(required(&mut args, "--action")?, "action")?;
                        request.action = match value.as_str() {
                            "start" => ScheduleAction::Start,
                            "pause" => ScheduleAction::Pause,
                            _ => return Err(Failure::usage("Choose start or pause.")),
                        };
                    }
                    _ => return Err(Failure::usage("Use --in, --every, --queue, or --action.")),
                }
            }
            if request.delay_minutes == 0 {
                return Err(Failure::usage("Use --in to specify a delay in minutes."));
            }
            apply(execute, Command::SaveSchedule { request })
        }
        _ => Err(Failure::usage(
            "Usage: drift schedule list | add NAME --in MINUTES | remove NAME",
        )),
    }
}
