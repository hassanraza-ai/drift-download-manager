//! Scope confirmation to a fixed batch or a recurring start in this desktop session.
use super::*;
use crate::queue::automation::{Operation, Schedule, Trigger};
use drift_platform::completion::{Power, Program, request_power};
use std::{sync::mpsc, time::Instant};

#[derive(Clone, Copy, Default, PartialEq)]
enum Choice {
    #[default]
    Notify,
    Quit,
    Power(Power),
    Run,
}
impl Choice {
    fn label(self) -> &'static str {
        match self {
            Self::Notify => tr("Show a notification"),
            Self::Quit => tr("Quit Drift"),
            Self::Power(Power::Sleep) => tr("Sleep"),
            Self::Power(Power::Hibernate) => tr("Hibernate"),
            Self::Power(Power::Shutdown) => tr("Shut down"),
            Self::Run => tr("Run a program"),
        }
    }
}

#[derive(Default)]
pub(super) struct Draft {
    schedule: Option<(String, Schedule)>,
    choice: Choice,
    path: String,
    arguments: String,
    confirm: bool,
    paused: bool,
    error: String,
    preparing: Option<mpsc::Receiver<std::io::Result<Batch>>>,
}
#[derive(Clone)]
struct Batch {
    ids: HashSet<String>,
    choice: Choice,
    program: Option<Program>,
    name: String,
    timer: Option<(Instant, Instant)>,
    revealed: bool,
}
struct Recurring {
    name: String,
    starts: mpsc::Receiver<Vec<String>>,
    template: Batch,
}
#[derive(Default)]
pub(super) struct Completion {
    recurring: Option<Recurring>,
    batch: Option<Batch>,
    result: Option<mpsc::Receiver<std::io::Result<()>>>,
    message: String,
}
#[derive(Debug, PartialEq)]
enum Progress {
    Cancel,
    Wait,
    Ready,
}
impl Batch {
    fn progress(&self, jobs: &[Job]) -> Progress {
        let mut seen = 0;
        let mut waiting = false;
        for job in jobs {
            if !self.ids.contains(&job.id) {
                if job.status.busy() && self.choice != Choice::Notify {
                    waiting = true;
                }
                continue;
            }
            seen += 1;
            match job.status {
                Status::Queued | Status::Downloading | Status::Paused | Status::Pausing => {
                    waiting = true
                }
                Status::Completed => (),
                _ => return Progress::Cancel,
            }
        }
        if seen != self.ids.len() || seen == 0 {
            Progress::Cancel
        } else if waiting {
            Progress::Wait
        } else {
            Progress::Ready
        }
    }
    fn remaining(&mut self, now: Instant) -> Duration {
        let (start, last) = self.timer.get_or_insert((now, now));
        // Never count time spent asleep or with a stalled window against cancellation.
        if now.duration_since(*last) > Duration::from_secs(4) {
            *start = now;
        }
        *last = now;
        Duration::from_secs(60).saturating_sub(now.duration_since(*start))
    }
}

impl Completion {
    pub fn button(&mut self, ui: &mut egui::Ui) -> bool {
        if self.batch.is_some() || self.recurring.is_some() {
            if ui.button(tr("Cancel finish action")).clicked() {
                self.cancel();
            }
            false
        } else {
            ui.add_enabled(
                self.result.is_none(),
                egui::Button::new(tr("When finished…")),
            )
            .clicked()
        }
    }
    fn cancel(&mut self) {
        self.batch = None;
        self.recurring = None;
        self.message = "Completion action cancelled.".into();
    }
    pub fn editor(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        event: &queue::EngineEvent,
        queue: Option<&str>,
        engine: &Queue,
    ) -> bool {
        ui.heading(tr("When downloads finish"));
        if let Some(rx) = &draft.preparing {
            match rx.try_recv() {
                Ok(Ok(batch)) => {
                    return self.approve(engine, draft, batch);
                }
                Ok(Err(e)) => draft.error = e.to_string(),
                Err(mpsc::TryRecvError::Disconnected) => {
                    draft.error = "Could not check the program.".into()
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label(tr("Checking the selected program…"));
                    return !ui.button(tr("Cancel")).clicked();
                }
            }
            draft.preparing = None;
            draft.confirm = false;
        }
        let rules = &event.settings.automation.schedules;
        if let Some((name, rule)) = &mut draft.schedule {
            rule.next = rules.get(name).and_then(|current| current.next);
            if rules.get(name) != Some(rule) {
                draft.schedule = None;
                draft.confirm = false;
                draft.error = "The schedule changed. Review the current rule.".into();
            }
        }
        let before = draft.schedule.clone();
        if rules.values().any(Schedule::recurring_start) {
            egui::ComboBox::from_label(tr("Apply after"))
                .selected_text(
                    draft
                        .schedule
                        .as_ref()
                        .map_or("Current jobs", |(name, _)| name.as_str()),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut draft.schedule, None, "Current jobs");
                    for (name, rule) in rules.iter().filter(|(_, r)| r.recurring_start()) {
                        ui.selectable_value(
                            &mut draft.schedule,
                            Some((name.clone(), rule.clone())),
                            name,
                        );
                    }
                });
        }
        let mut changed = before != draft.schedule;
        let ids = if let Some((name, rule)) = &draft.schedule {
            let scope = if rule.action == Operation::ResumeAll {
                "all queues"
            } else {
                rule.queue.as_deref().unwrap_or("Main")
            };
            let timing = match &rule.trigger {
                Trigger::Every(seconds) => format!("Every {seconds} seconds"),
                Trigger::Cron(pattern) => format!("{pattern} ({})", rule.timezone),
                Trigger::Once(_) => unreachable!(),
            };
            ui.label(timing);
            ui.label(format!("After each start by “{name}” in {scope}, wait for the jobs it resumed. Overlapping runs finish together. A failed or removed job, changing the rule or closing Drift cancels this permission."));
            HashSet::new()
        } else {
            changed |= ui
                .checkbox(
                    &mut draft.paused,
                    tr("Include paused jobs, including scheduled starts"),
                )
                .changed();
            let ids: HashSet<_> = event
                .jobs
                .iter()
                .filter(|j| {
                    queue.is_none_or(|name| name == j.queue())
                        && !j.awaiting_browser()
                        && (matches!(j.status, Status::Queued | Status::Downloading)
                            || draft.paused && j.status == Status::Paused)
                })
                .map(|j| j.id.clone())
                .collect();
            ui.label(format!("{} jobs in {}. This runs once after every included job succeeds. Removing, cancelling or skipping a job, a failure, or closing Drift cancels the action.",ids.len(),queue.unwrap_or("all queues")));
            ids
        };
        let before = draft.choice;
        egui::ComboBox::from_id_salt("completion")
            .selected_text(before.label())
            .show_ui(ui, |ui| {
                for choice in [
                    Choice::Notify,
                    Choice::Quit,
                    Choice::Power(Power::Sleep),
                    Choice::Power(Power::Hibernate),
                    Choice::Power(Power::Shutdown),
                    Choice::Run,
                ] {
                    if cfg!(target_os = "macos") && choice == Choice::Power(Power::Hibernate) {
                        continue;
                    }
                    ui.selectable_value(&mut draft.choice, choice, choice.label());
                }
            });
        changed |= before != draft.choice;
        if draft.choice == Choice::Run {
            ui.label(tr("Allow one trusted native executable by absolute path. Never use a file from the download queue."));
            #[cfg(windows)]
            ui.label(tr("Runs inside Windows AppContainer without added capabilities. Choose an executable accessible to packaged applications."));
            #[cfg(target_os = "macos")]
            ui.label(tr("Requires sandbox-exec. The program can read its executable and system libraries. Access to personal files and network services is blocked."));
            #[cfg(target_os = "linux")]
            ui.label(tr("Requires Bubblewrap. The program runs with private temporary storage, without home files, downloads, desktop services or network access."));
            changed |= ui
                .add(egui::TextEdit::singleline(&mut draft.path).desired_width(480.))
                .changed();
            ui.label(tr(
                "Optional literal arguments, one per line. No shell or URL substitution.",
            ));
            changed |= ui
                .add(egui::TextEdit::multiline(&mut draft.arguments).desired_rows(2))
                .changed();
        }
        if draft.choice != Choice::Notify {
            ui.label(tr("Drift waits for other transfers and the grabber to finish, then shows a 60-second countdown. Save your work before enabling a power action."));
        }
        if changed {
            draft.confirm = false;
            draft.error.clear();
        }
        ui.checkbox(
            &mut draft.confirm,
            if let Some((name, _)) = &draft.schedule {
                format!(
                    "Allow “{}” after each run of “{name}” until Drift closes",
                    draft.choice.label()
                )
            } else {
                format!("Allow “{}” once in this session", draft.choice.label())
            },
        );
        if !draft.error.is_empty() {
            ui.colored_label(palette(ui.ctx()).red, &draft.error);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    draft.confirm && (!ids.is_empty() || draft.schedule.is_some()),
                    egui::Button::new(if draft.schedule.is_some() {
                        "Enable for this session"
                    } else {
                        "Enable once"
                    }),
                )
                .clicked()
            {
                let mut batch = Batch {
                    ids,
                    choice: draft.choice,
                    program: None,
                    name: draft.choice.label().into(),
                    timer: None,
                    revealed: false,
                };
                if draft.choice == Choice::Run {
                    let (tx, rx) = mpsc::channel();
                    draft.preparing = Some(rx);
                    let path = draft.path.clone();
                    let arguments = draft.arguments.clone();
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        let result = Program::allow(Path::new(&path), &arguments).map(|program| {
                            batch.program = Some(program);
                            batch.name = format!("Run {path}");
                            batch
                        });
                        let _ = tx.send(result);
                        ctx.request_repaint();
                    });
                    return true;
                }
                return self.approve(engine, draft, batch);
            }
            !ui.button(tr("Cancel")).clicked()
        })
        .inner
    }
    fn approve(&mut self, engine: &Queue, draft: &mut Draft, batch: Batch) -> bool {
        if let Some((name, rule)) = &draft.schedule {
            let Some(starts) = engine.watch_starts(name.clone(), rule.clone()) else {
                draft.error = "The schedule changed. Review the current rule.".into();
                draft.confirm = false;
                draft.preparing = None;
                return true;
            };
            self.message = format!("After each start by {name} · {}", batch.name);
            self.recurring = Some(Recurring {
                name: name.clone(),
                starts,
                template: batch,
            });
        } else {
            self.arm(batch);
        }
        false
    }

    // Drain again before dispatching. A later start invalidates any countdown
    // and a disconnected subscription invalidates the entire permission.
    fn collect_starts(&mut self) -> bool {
        let Some(rule) = &self.recurring else {
            return false;
        };
        let mut changed = false;
        loop {
            match rule.starts.try_recv() {
                Ok(ids) => {
                    let batch = self.batch.get_or_insert_with(|| rule.template.clone());
                    batch.ids.extend(ids);
                    batch.timer = None;
                    batch.revealed = false;
                    self.message = format!(
                        "{} · After {} downloads · {}",
                        rule.name,
                        batch.ids.len(),
                        batch.name
                    );
                    changed = true;
                }
                Err(mpsc::TryRecvError::Empty) => return changed,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.cancel();
                    return true;
                }
            }
        }
    }
    fn arm(&mut self, batch: Batch) {
        self.message = format!("After {} downloads · {}", batch.ids.len(), batch.name);
        self.batch = Some(batch);
    }
    pub fn banner(&mut self, ui: &mut egui::Ui) {
        if self.message.is_empty() {
            return;
        }
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(&self.message).truncate())
                .on_hover_text(&self.message);
            if self.batch.is_none()
                && self.recurring.is_none()
                && self.result.is_none()
                && ui.small_button(tr("Dismiss")).clicked()
            {
                self.message.clear();
            }
        });
    }
    pub fn wake(&mut self, ctx: &egui::Context, jobs: &[Job]) {
        self.collect_starts();
        if let Some(batch) = &mut self.batch
            && !batch.revealed
            && batch.progress(jobs) != Progress::Wait
        {
            batch.revealed = true;
            shell::show(ctx);
        }
    }
    pub fn tick(
        &mut self,
        ctx: &egui::Context,
        jobs: &[Job],
        blocked: bool,
        queue: &Queue,
    ) -> bool {
        self.tick_with(
            ctx,
            jobs,
            blocked,
            Instant::now(),
            || queue.snapshot(),
            request_power,
        )
    }

    fn tick_with(
        &mut self,
        ctx: &egui::Context,
        jobs: &[Job],
        blocked: bool,
        now: Instant,
        snapshot: impl FnOnce() -> (Vec<Job>, Settings, String),
        dispatch_power: impl FnOnce(Power) -> std::io::Result<()> + Send + 'static,
    ) -> bool {
        if let Some(rx) = &self.result {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(std::io::Error::other("Worker stopped."))
                }
                Err(mpsc::TryRecvError::Empty) => return false,
            };
            self.result = None;
            if result.is_err() && self.recurring.is_some() {
                self.cancel();
            }
            self.message.push_str(&match result {
                Ok(()) => " · Finished".into(),
                Err(e) => format!(" · {e}"),
            });
        }
        let Some(batch) = self.batch.as_mut() else {
            return false;
        };
        match batch.progress(jobs) {
            Progress::Cancel => {
                self.cancel();
                return false;
            }
            Progress::Wait => {
                batch.revealed = false;
                batch.timer = None;
                return false;
            }
            Progress::Ready => (),
        }
        if blocked {
            batch.timer = None;
            return false;
        }
        if batch.choice != Choice::Notify {
            let left = batch.remaining(now);
            let mut cancel = false;
            let modal =
                egui::Modal::new(egui::Id::unique("completion-countdown")).show(ctx, |ui| {
                    ui.set_max_width(430.);
                    ui.heading(tr("Downloads complete"));
                    ui.label(format!(
                        "{} in {} seconds",
                        batch.name,
                        left.as_secs_f32().ceil()
                    ));
                    cancel = ui.button(tr("Cancel action")).clicked();
                });
            if cancel || modal.should_close() {
                self.cancel();
                return false;
            }
            if !left.is_zero() {
                ctx.request_repaint_after(Duration::from_millis(300));
                return false;
            }
        }
        let (latest, settings, error) = snapshot();
        let ready = batch.progress(&latest) == Progress::Ready;
        if self.collect_starts() {
            ctx.request_repaint();
            return false;
        }
        if !error.is_empty() || !ready {
            self.cancel();
            return false;
        }
        let batch = self.batch.take().unwrap();
        match batch.choice {
            Choice::Notify => {
                let ctx = ctx.clone();
                drift_platform::notify(
                    shell::notification_labels(&settings.desktop.language, false),
                    false,
                    batch.ids.len(),
                    false,
                    move |_| shell::show(&ctx),
                );
                self.message = if let Some(rule) = &self.recurring {
                    format!("Notification requested · Waiting for {}", rule.name)
                } else {
                    "Requested a completion notification.".into()
                };
            }
            Choice::Quit => return true,
            Choice::Power(_) | Choice::Run => {
                let (tx, rx) = mpsc::channel();
                let ctx = ctx.clone();
                self.result = Some(rx);
                self.message = format!("Requested {}", batch.name);
                std::thread::spawn(move || {
                    let result = match (batch.choice, batch.program) {
                        (Choice::Power(power), _) => dispatch_power(power),
                        (Choice::Run, Some(program)) => program.run(),
                        _ => Err(std::io::Error::other("Action not confirmed.")),
                    };
                    let _ = tx.send(result);
                    ctx.request_repaint();
                });
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn batch() -> Batch {
        Batch {
            ids: HashSet::from(["a".into()]),
            choice: Choice::Quit,
            name: String::new(),
            program: None,
            timer: None,
            revealed: false,
        }
    }
    #[test]
    fn recurring_starts_combine_reset_countdowns_and_revoke_on_disconnect() {
        let mut completion = Completion::default();
        let (tx, starts) = mpsc::sync_channel(4);
        let mut template = batch();
        template.ids.clear();
        completion.recurring = Some(Recurring {
            name: "Morning".into(),
            starts,
            template,
        });
        assert!(!completion.collect_starts());
        tx.send(vec!["one".into()]).unwrap();
        assert!(completion.collect_starts());
        completion.batch.as_mut().unwrap().remaining(Instant::now());
        tx.send(vec!["two".into(), "one".into()]).unwrap();
        assert!(completion.collect_starts());
        let current = completion.batch.take().unwrap();
        assert!(current.timer.is_none());
        let mut countdown = current.clone();
        assert_eq!(countdown.remaining(Instant::now()), Duration::from_secs(60));
        assert_eq!(current.ids, HashSet::from(["one".into(), "two".into()]));
        tx.send(vec!["three".into()]).unwrap();
        assert!(completion.collect_starts());
        assert_eq!(
            completion.batch.as_ref().unwrap().ids,
            HashSet::from(["three".into()])
        );
        drop(tx);
        assert!(completion.collect_starts());
        assert!(completion.batch.is_none() && completion.recurring.is_none());
    }

    #[test]
    fn a_countdown_requires_sixty_seconds_of_responsive_ui() {
        let mut action = batch();
        let start = Instant::now();
        for n in 0..60 {
            assert_eq!(
                action.remaining(start + Duration::from_secs(n)),
                Duration::from_secs(60 - n)
            );
        }
        assert!(action.remaining(start + Duration::from_secs(60)).is_zero());
        assert_eq!(
            action.remaining(start + Duration::from_secs(70)),
            Duration::from_secs(60)
        );
    }
    #[test]
    fn countdown_rechecks_scope_and_dispatches_only_once() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let queue = Queue::open_idle(&dir).unwrap();
        queue.add("https://example.org/a", &dir).unwrap();
        let (mut jobs, settings, _) = queue.snapshot();
        jobs[0].id = "a".into();
        jobs[0].status = Status::Completed;
        let start = Instant::now();
        for choice in [
            Choice::Quit,
            Choice::Power(Power::Sleep),
            Choice::Power(Power::Hibernate),
            Choice::Power(Power::Shutdown),
        ] {
            for stale in [true, false] {
                let ctx = egui::Context::default();
                let mut completion = Completion::default();
                completion.arm(Batch {
                    choice,
                    name: choice.label().into(),
                    ..batch()
                });
                let (tx, rx) = mpsc::channel();
                let mut quits = 0;
                // The dialog is blocked for a frame halfway through. Require
                // a fresh uninterrupted minute before the final snapshot.
                for second in 0..=92 {
                    let mut output = ctx.run_ui(egui::RawInput::default(), |_| {
                        let tx = tx.clone();
                        if completion.tick_with(
                            &ctx,
                            &jobs,
                            second == 30,
                            start + Duration::from_secs(second),
                            || {
                                assert_eq!(second, 91);
                                let mut latest = jobs.clone();
                                if stale {
                                    latest[0].status = Status::Failed;
                                }
                                (latest, settings.clone(), String::new())
                            },
                            move |power| {
                                tx.send(power).unwrap();
                                Ok(())
                            },
                        ) {
                            quits += 1;
                        }
                    });
                    output.textures_delta.clear();
                    if second < 91 {
                        assert!(completion.batch.is_some());
                    }
                }
                assert!(completion.batch.is_none());
                assert_eq!(quits, usize::from(!stale && choice == Choice::Quit));
                drop(tx);
                if let Choice::Power(power) = choice
                    && !stale
                {
                    assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), power);
                }
                assert_eq!(
                    rx.recv_timeout(Duration::from_secs(5)),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                );
            }
        }
        drop(queue);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_successful_approved_jobs_allow_completion() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let queue = Queue::open_idle(&dir).unwrap();
        queue
            .add("https://example.org/a\nhttps://example.org/b", &dir)
            .unwrap();
        let mut jobs = queue.snapshot().0;
        jobs[0].id = "a".into();
        let mut action = batch();
        assert_eq!(action.progress(&jobs), Progress::Wait);
        assert_eq!(action.progress(&jobs[1..]), Progress::Cancel);
        jobs[0].status = Status::Completed;
        assert_eq!(action.progress(&jobs), Progress::Wait);
        jobs[1].status = Status::Completed;
        assert_eq!(action.progress(&jobs), Progress::Ready);
        for status in [
            Status::Cancelled,
            Status::Cancelling,
            Status::Failed,
            Status::NeedsRepair,
            Status::Skipped,
        ] {
            jobs[0].status = status;
            assert_eq!(action.progress(&jobs), Progress::Cancel);
        }
        jobs[0].status = Status::Paused;
        assert_eq!(action.progress(&jobs), Progress::Wait);
        action.choice = Choice::Notify;
        jobs[0].status = Status::Completed;
        jobs[1].status = Status::Downloading;
        assert_eq!(action.progress(&jobs), Progress::Ready);
        let mut completion = Completion::default();
        completion.arm(action);
        completion.cancel();
        assert!(completion.batch.is_none());
        drop(queue);
        fs::remove_dir_all(dir).unwrap();
    }
}
