//! A confirmation is scoped to a fixed batch in this desktop session only.
use super::*;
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
            Self::Notify => "Show a notification",
            Self::Quit => tr("Quit Drift"),
            Self::Power(Power::Sleep) => "Sleep",
            Self::Power(Power::Hibernate) => "Hibernate",
            Self::Power(Power::Shutdown) => "Shut down",
            Self::Run => "Run a program",
        }
    }
}

#[derive(Default)]
pub(super) struct Draft {
    choice: Choice,
    path: String,
    arguments: String,
    confirm: bool,
    paused: bool,
    error: String,
    preparing: Option<mpsc::Receiver<std::io::Result<Batch>>>,
}
struct Batch {
    ids: HashSet<String>,
    choice: Choice,
    program: Option<Program>,
    name: String,
    timer: Option<(Instant, Instant)>,
    revealed: bool,
}
#[derive(Default)]
pub(super) struct Completion {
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
        if self.batch.is_some() {
            if ui.button("Cancel finish action").clicked() {
                self.cancel();
            }
            false
        } else {
            ui.add_enabled(self.result.is_none(), egui::Button::new("When finished…"))
                .clicked()
        }
    }
    fn cancel(&mut self) {
        self.batch = None;
        self.message = "Completion action cancelled.".into();
    }
    pub fn editor(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        jobs: &[Job],
        queue: Option<&str>,
    ) -> bool {
        ui.heading("When downloads finish");
        if let Some(rx) = &draft.preparing {
            match rx.try_recv() {
                Ok(Ok(batch)) => {
                    self.arm(batch);
                    return false;
                }
                Ok(Err(e)) => draft.error = e.to_string(),
                Err(mpsc::TryRecvError::Disconnected) => {
                    draft.error = "Could not check the program.".into()
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label("Checking the selected program…");
                    return !ui.button(tr("Cancel")).clicked();
                }
            }
            draft.preparing = None;
            draft.confirm = false;
        }
        let mut changed = ui
            .checkbox(
                &mut draft.paused,
                "Include paused jobs, including scheduled starts",
            )
            .changed();
        let ids: HashSet<_> = jobs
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
            ui.label("Allow one trusted native executable by absolute path. Never use a file from the download queue.");
            changed |= ui
                .add(egui::TextEdit::singleline(&mut draft.path).desired_width(480.))
                .changed();
            ui.label("Optional literal arguments, one per line. No shell or URL substitution.");
            changed |= ui
                .add(egui::TextEdit::multiline(&mut draft.arguments).desired_rows(2))
                .changed();
        }
        if draft.choice != Choice::Notify {
            ui.label("Drift waits for other transfers and the grabber to finish, then shows a 60-second countdown. Save your work before enabling a power action.");
        }
        if changed {
            draft.confirm = false;
            draft.error.clear();
        }
        ui.checkbox(
            &mut draft.confirm,
            format!("Allow “{}” once in this session", draft.choice.label()),
        );
        if !draft.error.is_empty() {
            ui.colored_label(palette(ui.ctx()).red, &draft.error);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    draft.confirm && !ids.is_empty(),
                    egui::Button::new("Enable once"),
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
                self.arm(batch);
                return false;
            }
            !ui.button(tr("Cancel")).clicked()
        })
        .inner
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
                && self.result.is_none()
                && ui.small_button(tr("Dismiss")).clicked()
            {
                self.message.clear();
            }
        });
    }
    pub fn wake(&mut self, ctx: &egui::Context, jobs: &[Job]) {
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
        if let Some(rx) = &self.result {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(std::io::Error::other("Worker stopped."))
                }
                Err(mpsc::TryRecvError::Empty) => return false,
            };
            self.result = None;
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
            let left = batch.remaining(Instant::now());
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
        let (latest, settings, error) = queue.snapshot();
        if !error.is_empty() || batch.progress(&latest) != Progress::Ready {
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
                self.message = "Requested a completion notification.".into();
            }
            Choice::Quit => return true,
            Choice::Power(_) | Choice::Run => {
                let (tx, rx) = mpsc::channel();
                let ctx = ctx.clone();
                self.result = Some(rx);
                self.message = format!("Requested {}", batch.name);
                std::thread::spawn(move || {
                    let result = match (batch.choice, batch.program) {
                        (Choice::Power(power), _) => request_power(power),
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
