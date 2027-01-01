use super::tr;
use eframe::egui;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

#[cfg(drift_sparkle)]
unsafe extern "C" {
    fn drift_sparkle(manual: i32) -> i32;
}

pub(super) struct Updates {
    next: Option<Instant>,
    pending: Option<mpsc::Receiver<String>>,
    status: String,
}

impl Default for Updates {
    fn default() -> Self {
        let next = (cfg!(drift_sparkle) || drift_update::online()).then(|| {
            let jitter = uuid::Uuid::new_v4().as_u128() % 270;
            Instant::now() + Duration::from_secs(30 + jitter as u64)
        });
        Self {
            next,
            pending: None,
            status: String::new(),
        }
    }
}

impl Updates {
    // Sparkle schedules future checks itself. Keep the manual control active
    // after the initial jittered startup, even if setup failed.
    #[cfg(drift_sparkle)]
    fn sparkle(&mut self, manual: bool) {
        self.next = None;
        // SAFETY: both callers run on the desktop event loop. The bridge checks
        // the AppKit main thread before initializing its single controller.
        self.status = match unsafe { drift_sparkle(i32::from(manual)) } {
            1 => String::new(),
            0 => "An update check is already in progress.".into(),
            _ => "Unable to start the macOS updater. Check the installation.".into(),
        };
    }

    #[cfg(not(drift_sparkle))]
    fn check(&mut self, ctx: &egui::Context) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.next = Some(Instant::now() + Duration::from_secs(86400));
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(
                drift_update::check().unwrap_or_else(|e| format!("Update check failed. {e}")),
            );
            ctx.request_repaint();
        });
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(message) => self.status = message,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.status = "Update check stopped.".into()
                }
                Err(mpsc::TryRecvError::Empty) => return,
            }
            self.pending = None;
        }
        if let Some(next) = self.next {
            let wait = next.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                #[cfg(drift_sparkle)]
                self.sparkle(false);
                #[cfg(not(drift_sparkle))]
                self.check(ctx);
            } else {
                ctx.request_repaint_after(wait);
            }
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.label(concat!("Drift ", env!("CARGO_PKG_VERSION")));
        if !cfg!(drift_sparkle) && self.next.is_none() {
            ui.label(tr("This installation has no built-in update feed. Use your original installation source."));
            return;
        }
        ui.label(tr("Stable channel · Checks daily while Drift is open."));
        if self.pending.is_some() {
            ui.spinner();
        } else if ui.button(tr("Check now")).clicked() {
            #[cfg(drift_sparkle)]
            self.sparkle(true);
            #[cfg(not(drift_sparkle))]
            self.check(ui.ctx());
        }
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
    }
}
