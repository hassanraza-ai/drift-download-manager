use super::{DesktopNotice, EngineHandle, Inner, Worker};
use drift_core::{
    Status,
    schedule::{
        self, CompletionAction, CompletionNotice, Schedule, ScheduleAction, ScheduleRequest,
        ScheduleTarget,
    },
};
use std::{collections::HashSet, io, sync::Arc, time::Duration};

pub(crate) struct ScheduledRun {
    schedule: String,
    action: CompletionAction,
    jobs: HashSet<String>,
}

impl Inner {
    fn finish_scheduled_runs(&mut self) {
        let mut notified = false;
        self.scheduled_runs.retain(|run| {
            let mut succeeded = 0;
            let mut completed = 0;
            for job in self
                .state
                .jobs
                .iter()
                .filter(|job| run.jobs.contains(&job.id))
            {
                match job.status {
                    Status::Completed | Status::Skipped => succeeded += 1,
                    Status::Failed | Status::Cancelled => {}
                    _ => return true,
                }
                completed += 1;
            }
            if completed > 0 {
                let unsuccessful = run.jobs.len() - succeeded;
                let action = if unsuccessful == 0 {
                    run.action
                } else {
                    CompletionAction::Notify
                };
                if self.completions.len() == 16 {
                    self.completions.pop_front();
                }
                self.completions.push_back(CompletionNotice {
                    action,
                    schedule: run.schedule.clone(),
                    succeeded,
                    unsuccessful,
                });
                if action == CompletionAction::Notify {
                    let _ = self.desktop_notices.send(DesktopNotice {
                        title: "Scheduled downloads finished",
                        message: format!(
                            "{}: {succeeded} successful, {unsuccessful} unsuccessful.",
                            run.schedule
                        ),
                    });
                }
                notified = true;
            }
            false
        });
        if notified {
            self.updates.send_modify(|_| {});
        }
    }
}

impl EngineHandle {
    pub fn take_completion(&self) -> Option<CompletionNotice> {
        self.0.lock().unwrap().completions.pop_front()
    }

    pub fn save_schedule(&self, request: ScheduleRequest) -> io::Result<()> {
        let name = request.name.trim();
        if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) {
            return Err(io::Error::other(
                "Use a schedule name between 1 and 80 bytes without control characters.",
            ));
        }
        if request.after != CompletionAction::None && request.action != ScheduleAction::Start {
            return Err(io::Error::other(
                "Completion actions apply to schedules that start downloads.",
            ));
        }
        let now = schedule::unix_seconds();
        let valid = |minutes| (1..=schedule::MAX_MINUTES).contains(&minutes);
        let next_run = if let Some(calendar) = &request.calendar {
            if request.delay_minutes != 0 || request.interval_minutes.is_some() {
                return Err(io::Error::other(
                    "Choose a calendar time or an elapsed delay and interval.",
                ));
            }
            calendar.next_after(now).map_err(io::Error::other)?
        } else if !valid(request.delay_minutes)
            || request
                .interval_minutes
                .is_some_and(|minutes| !valid(minutes))
        {
            return Err(io::Error::other(
                "Use a delay and repeat interval between one minute and one year.",
            ));
        } else {
            now + request.delay_minutes * 60
        };

        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        let queue_id = match &request.target {
            ScheduleTarget::Queue => inner
                .state
                .queues
                .iter()
                .find(|queue| queue.id == request.queue)
                .or_else(|| {
                    inner
                        .state
                        .queues
                        .iter()
                        .find(|queue| queue.name.eq_ignore_ascii_case(&request.queue))
                })
                .ok_or_else(|| io::Error::other("Download queue not found."))?
                .id
                .clone(),
            ScheduleTarget::AllQueues => drift_core::main_queue_id(),
            ScheduleTarget::Job(id) => {
                if request.action != ScheduleAction::Start {
                    return Err(io::Error::other("A download schedule must use Start."));
                }
                inner
                    .state
                    .jobs
                    .iter()
                    .find(|job| job.id == *id && !job.browser_reserved)
                    .ok_or_else(|| io::Error::other("Scheduled download not found."))?
                    .queue_id
                    .clone()
            }
        };
        let schedule = Schedule {
            name: name.to_owned(),
            queue_id,
            target: request.target,
            action: request.action,
            after: request.after,
            interval_minutes: request.interval_minutes,
            calendar: request.calendar,
            on_missed: request.on_missed,
            next_run: Some(next_run),
        };
        let schedules = &mut inner.state.settings.schedules;
        let previous = schedules.clone();
        match schedules
            .iter_mut()
            .find(|item| item.name.eq_ignore_ascii_case(name))
        {
            Some(item) => *item = schedule,
            None => schedules.push(schedule),
        }
        if let Err(error) = inner.save() {
            inner.state.settings.schedules = previous;
            return Err(error);
        }
        inner
            .scheduled_runs
            .retain(|run| !run.schedule.eq_ignore_ascii_case(name));
        Ok(())
    }

    pub fn remove_schedule(&self, name: &str) -> io::Result<()> {
        let mut inner = self.0.lock().unwrap();
        if inner.closing {
            return Err(io::Error::other("Drift is closing."));
        }
        let schedules = &mut inner.state.settings.schedules;
        let index = schedules
            .iter()
            .position(|item| item.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Schedule not found."))?;
        let removed = schedules.remove(index);
        if let Err(error) = inner.save() {
            inner.state.settings.schedules.insert(index, removed);
            return Err(error);
        }
        inner
            .scheduled_runs
            .retain(|run| !run.schedule.eq_ignore_ascii_case(name));
        Ok(())
    }

    pub(crate) fn start_scheduler(&self) {
        let weak_inner = Arc::downgrade(&self.0);
        let weak_runtime = Arc::downgrade(&self.1);
        self.1.runtime.as_ref().unwrap().spawn(async move {
            let period = Duration::from_secs(2);
            let mut timer = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                let (Some(inner), Some(runtime)) = (weak_inner.upgrade(), weak_runtime.upgrade())
                else {
                    break;
                };
                let handle = Self(inner, runtime);
                tokio::task::block_in_place(|| handle.run_schedules(schedule::unix_seconds()));
            }
        });
    }

    pub(crate) fn run_schedules(&self, now: u64) {
        let mut inner = self.0.lock().unwrap();
        if inner.closing || !inner.dispatch_enabled {
            return;
        }
        if inner.save_error.is_empty() && !inner.scheduled_runs.is_empty() {
            inner.finish_scheduled_runs();
        }
        if !inner.state.settings.bandwidth_profiles.is_empty() {
            self.1
                .client
                .set_bandwidth_limit(inner.state.settings.bandwidth_at(now));
        }
        let mut due: Vec<_> = inner
            .state
            .settings
            .schedules
            .iter()
            .enumerate()
            .filter_map(|(index, schedule)| {
                let deadline = schedule.latest_due(now)?;
                let run = schedule.on_missed.allows(now - deadline);
                if run && schedule.action == ScheduleAction::Start && inner.storage_error.is_some()
                {
                    return None;
                }
                Some((deadline, index, run))
            })
            .collect();
        if due.is_empty() {
            return;
        }
        // Use the most recent missed occurrence of each schedule, in time order.
        due.sort_unstable();
        let previous_schedules = inner.state.settings.schedules.clone();
        let previous_jobs = inner.state.jobs.clone();
        let mut stopping = Vec::new();
        let mut scheduled = Vec::new();
        for (_, index, run) in due {
            let schedule = &mut inner.state.settings.schedules[index];
            schedule.consume(now);
            let target = schedule.target.clone();
            let queue = schedule.queue_id.clone();
            let action = schedule.action;
            let after = schedule.after;
            let name = schedule.name.clone();
            if let ScheduleTarget::Job(id) = &target
                && !inner.state.jobs.iter().any(|job| job.id == *id)
            {
                inner.state.settings.schedules[index].next_run = None;
                continue;
            }
            if !run {
                continue;
            }
            let mut started = HashSet::new();
            for job in inner.state.jobs.iter_mut().filter(|job| {
                !job.browser_reserved
                    && match &target {
                        ScheduleTarget::Queue => job.queue_id == queue,
                        ScheduleTarget::AllQueues => true,
                        ScheduleTarget::Job(id) => job.id == *id,
                    }
            }) {
                match (action, job.status) {
                    (ScheduleAction::Start, Status::Paused) => {
                        job.status = Status::Queued;
                        job.error.clear();
                    }
                    (ScheduleAction::Pause, Status::Queued) => job.status = Status::Paused,
                    (ScheduleAction::Pause, Status::Downloading) => {
                        job.status = Status::Pausing;
                        stopping.push(job.id.clone());
                    }
                    _ => {}
                }
                if after != CompletionAction::None
                    && action == ScheduleAction::Start
                    && matches!(job.status, Status::Queued | Status::Downloading)
                {
                    started.insert(job.id.clone());
                }
            }
            if !started.is_empty() {
                scheduled.push(ScheduledRun {
                    schedule: name,
                    action: after,
                    jobs: started,
                });
            }
        }
        if let Err(error) = inner.save() {
            inner.state.settings.schedules = previous_schedules;
            inner.state.jobs = previous_jobs;
            inner.save_error = format!("Could not run scheduled downloads. {error}");
            inner.publish();
            return;
        }
        for run in scheduled {
            inner
                .scheduled_runs
                .retain(|old| old.schedule != run.schedule);
            inner.scheduled_runs.push(run);
        }
        for Worker { id, stop, .. } in &inner.workers {
            if stopping.contains(id) {
                stop.cancel();
            }
        }
        drop(inner);
        self.dispatch();
    }
}
