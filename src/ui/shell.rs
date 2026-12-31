//! Process tray commands and notifications even while the viewport is hidden.
use super::*;
use drift_platform::{Tray, TrayAction};
use queue::desktop::CloseBehavior;
use std::{
    sync::{Arc, Weak, mpsc},
    time::Instant,
};

fn tray_labels(tag: &str) -> drift_platform::TrayLabels {
    drift_platform::TrayLabels {
        show: locale::native(tag, "Show Drift"),
        pause: locale::native(tag, "Pause all"),
        cap: locale::native(tag, "Session speed cap"),
        configured: locale::native(tag, "Use configured limits"),
        quit: locale::native(tag, "Quit Drift"),
    }
}

pub(super) fn notification_labels(tag: &str, failed: bool) -> drift_platform::NotificationLabels {
    drift_platform::NotificationLabels {
        title: if failed {
            locale::native(tag, "Downloads failed")
        } else {
            locale::native(tag, "Downloads complete")
        },
        show: locale::native(tag, "Show Drift"),
        folder: locale::native(tag, "Show in folder"),
    }
}

enum Event {
    Tray(TrayAction),
    Notification(Option<String>),
}
pub(super) struct Shell {
    tx: mpsc::SyncSender<Event>,
    rx: mpsc::Receiver<Event>,
    idle: drift_platform::IdleGuard,
    inhibit_idle: bool,
    tray: Option<Tray>,
    enabled: bool,
    previous: Weak<queue::EngineEvent>,
    statuses: Option<std::collections::HashMap<String, Status>>,
    updated: Option<Instant>,
    cap: u64,
    pause: Option<queue::Reply>,
    hidden: bool,
    problem: Option<String>,
}
impl Default for Shell {
    fn default() -> Self {
        let (tx, rx) = mpsc::sync_channel(32);
        Self {
            tx,
            rx,
            idle: Default::default(),
            inhibit_idle: false,
            tray: None,
            enabled: false,
            previous: Weak::new(),
            statuses: None,
            updated: None,
            cap: 0,
            pause: None,
            hidden: false,
            problem: None,
        }
    }
}
pub(super) fn show(ctx: &egui::Context) {
    for command in [
        egui::ViewportCommand::Visible(true),
        egui::ViewportCommand::Minimized(false),
        egui::ViewportCommand::Focus,
    ] {
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, command);
    }
    ctx.request_repaint_of(egui::ViewportId::ROOT);
}
fn changed_jobs(
    jobs: &[Job],
    statuses: &mut Option<std::collections::HashMap<String, Status>>,
) -> [Vec<String>; 2] {
    let mut changed = [Vec::new(), Vec::new()];
    let current = jobs
        .iter()
        .map(|j| {
            if let Some(previous) = statuses.as_ref()
                && previous.get(&j.id) != Some(&j.status)
            {
                match j.status {
                    Status::Completed => changed[0].push(j.id.clone()),
                    Status::Failed | Status::NeedsRepair => changed[1].push(j.id.clone()),
                    _ => (),
                }
            }
            (j.id.clone(), j.status)
        })
        .collect();
    *statuses = Some(current);
    changed
}

impl Shell {
    pub(super) fn hide(&mut self, ctx: &egui::Context, close: CloseBehavior) -> bool {
        match close {
            CloseBehavior::Exit => return false,
            CloseBehavior::Tray if self.tray.as_ref().is_some_and(Tray::available) => {
                self.hidden = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            _ => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
        }
        true
    }
    pub(super) fn message(&self) -> Option<&str> {
        self.problem.as_deref().or_else(|| {
            self.idle
                .unavailable()
                .then_some("Could not prevent idle sleep. Check your computer’s power settings.")
        })
    }
    pub(super) fn limit(&self) -> u64 {
        self.cap
    }
    fn sync(&mut self, ctx: &egui::Context, event: &Arc<queue::EngineEvent>) {
        let desktop = &event.settings.desktop;
        if self.previous.as_ptr() != Arc::as_ptr(event) {
            self.inhibit_idle = desktop.prevent_sleep
                && event
                    .jobs
                    .iter()
                    .any(|job| job.status == Status::Downloading);
        }
        self.idle.update(self.inhibit_idle);
        if self.enabled != desktop.tray {
            self.enabled = desktop.tray;
            self.problem = None;
            self.tray = None;
            self.updated = None;
            if self.enabled {
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                self.tray = Tray::new(
                    tray_labels(&desktop.language),
                    Arc::new(move |action| {
                        let _ = tx.try_send(Event::Tray(action));
                        ctx.request_repaint();
                    }),
                );
                if self.tray.is_none() {
                    self.problem =
                        Some("System tray unavailable. Drift can still minimize.".into());
                }
            } else {
                self.cap = 0;
                drift_engine::session_cap(0);
            }
        }
        if let Some(tray) = &mut self.tray
            && self
                .updated
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            let speed = event.jobs.iter().map(|j| j.rate).sum::<f64>();
            let schedules = event.settings.automation.schedules.len();
            let tag = &desktop.language;
            let schedule_label = locale::native(tag, "Schedules");
            let limit = if self.cap > 0 {
                format!(" • {} {} KiB/s", locale::native(tag, "Limit"), self.cap)
            } else {
                String::new()
            };
            tray.update(
                &format!(
                    "Drift • {}/s • {schedule_label} {}{}",
                    bytes(speed),
                    schedules,
                    limit
                ),
                tray_labels(tag),
            );
            self.updated = Some(Instant::now());
        }
        if self.previous.as_ptr() != Arc::as_ptr(event) {
            self.previous = Arc::downgrade(event);
            if desktop.notify_finished || desktop.notify_failed {
                let [finished, failed] = changed_jobs(&event.jobs, &mut self.statuses);
                for (failure, ids, enabled, sound) in [
                    (
                        false,
                        finished,
                        desktop.notify_finished,
                        desktop.sound_finished,
                    ),
                    (true, failed, desktop.notify_failed, desktop.sound_failed),
                ] {
                    if !enabled || ids.is_empty() {
                        continue;
                    }
                    let id = ids[0].clone();
                    let tx = self.tx.clone();
                    let ctx = ctx.clone();
                    drift_platform::notify(
                        notification_labels(&desktop.language, failure),
                        failure,
                        ids.len(),
                        sound,
                        move |folder| {
                            let _ = tx.try_send(Event::Notification(folder.then_some(id)));
                            ctx.request_repaint();
                        },
                    );
                }
            } else {
                self.statuses = None;
            }
        }
    }
}
impl Drift {
    pub(super) fn system(&mut self, ctx: &egui::Context) {
        if self.closing {
            return;
        }
        let (Some(events), Ok(queue)) = (&self.events, &self.queue) else {
            return;
        };
        self.updates.poll(ctx);
        let event = events.borrow().clone();
        crate::diagnostics::enable(event.settings.desktop.panic_reports);
        self.completion.wake(ctx, &event.jobs);
        let shell = &mut self.shell;
        shell.sync(ctx, &event);
        if shell.hidden && shell.tray.as_ref().is_none_or(|tray| !tray.available()) {
            shell.hidden = false;
            show(ctx);
        }
        if let Some(pending) = &shell.pause {
            match pending.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100))
                }
                result => {
                    shell.pause = None;
                    if !matches!(result, Ok(Ok(()))) {
                        shell.problem =
                            Some("Could not pause all downloads. Check the queue.".into());
                        show(ctx);
                    }
                }
            }
        }
        while let Ok(action) = shell.rx.try_recv() {
            match action {
                Event::Tray(TrayAction::Quit) => {
                    show(ctx);
                    self.closing = true;
                    self.grabber.pause();
                    self.dialog = None;
                    return;
                }
                Event::Tray(TrayAction::Pause) => {
                    if shell.pause.is_none() {
                        let ids = event
                            .jobs
                            .iter()
                            .filter(|job| {
                                matches!(job.status, Status::Queued | Status::Downloading)
                            })
                            .map(|j| j.id.clone())
                            .collect::<Vec<_>>();
                        if !ids.is_empty() {
                            shell.pause = Some(queue.request_action(ids, Action::Pause));
                            ctx.request_repaint();
                        }
                    }
                }
                Event::Tray(TrayAction::Limit(cap)) => {
                    drift_engine::session_cap(cap);
                    shell.cap = cap;
                    shell.updated = None;
                    ctx.request_repaint();
                }
                Event::Tray(TrayAction::Unavailable) => {
                    shell.problem =
                        Some("System tray unavailable. Drift can still minimize.".into());
                    if shell.hidden {
                        shell.hidden = false;
                        show(ctx);
                    }
                }
                Event::Tray(TrayAction::Show) | Event::Notification(None) => {
                    shell.hidden = false;
                    show(ctx);
                }
                Event::Notification(Some(id)) => {
                    shell.hidden = false;
                    show(ctx);
                    if let Some(j) = event
                        .jobs
                        .iter()
                        .find(|j| j.id == id && j.status == Status::Completed)
                        && let Some(parent) = Path::new(&j.path).parent()
                        && parent.is_absolute()
                    {
                        self.open_path(parent);
                        return;
                    }
                }
            }
        }
    }
}

#[test]
fn status_transitions_ignore_history_and_repeated_events() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    queue
        .enqueue(
            "https://example.org/a\nhttps://example.org/b",
            &dir,
            true,
            Default::default(),
        )
        .unwrap();
    let mut jobs = queue.snapshot().0;
    let mut previous = None;
    jobs[0].status = Status::Completed;
    assert!(changed_jobs(&jobs, &mut previous).iter().all(Vec::is_empty));
    jobs[1].status = Status::Failed;
    let [done, failed] = changed_jobs(&jobs, &mut previous);
    assert!(done.is_empty());
    assert_eq!(failed, [jobs[1].id.clone()]);
    assert!(changed_jobs(&jobs, &mut previous).iter().all(Vec::is_empty));
    jobs[1].status = Status::Completed;
    assert_eq!(changed_jobs(&jobs, &mut previous)[0], [jobs[1].id.clone()]);
    drop(queue);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tray_without_a_watcher_minimizes_and_explicit_exit_bypasses_hiding() {
    let mut shell = Shell::default();
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(Default::default(), |ui| {
        assert!(shell.hide(ui.ctx(), CloseBehavior::Tray));
        assert!(!shell.hidden);
        assert!(!shell.hide(ui.ctx(), CloseBehavior::Exit));
    });
    output.textures_delta.clear();
    let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(
        commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Minimized(true)))
    );
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Visible(false)))
    );
}

#[test]
fn tray_and_notifications_follow_the_profile_language() {
    for tag in locale::tags() {
        let menu = tray_labels(tag);
        let success = notification_labels(tag, false);
        let failure = notification_labels(tag, true);
        assert_eq!(success.show, menu.show);
        assert_ne!(success.title, failure.title);
        assert!(!menu.cap.is_empty() && !menu.configured.is_empty());
    }
    assert_eq!(tray_labels("ar").show, "إظهار Drift");
    assert_eq!(tray_labels("fr").pause, "Tout suspendre");
    assert_eq!(notification_labels("es", true).title, "Descargas fallidas");
}
