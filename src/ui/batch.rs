//! Opt-in link metadata preview for direct downloads.
use super::{Access, bytes, egui, queue, tr};
use drift_engine::preview::{self, Row};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

pub(super) struct Checks {
    links: String,
    folder: String,
    queue: Option<String>,
    profile: String,
    results: Vec<Option<Row>>,
    updates: mpsc::Receiver<Row>,
    stop: Arc<AtomicBool>,
    received: usize,
    finished: bool,
}
impl Drop for Checks {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl Checks {
    fn show(&mut self, ui: &mut egui::Ui) {
        while !self.finished {
            match self.updates.try_recv() {
                Ok(row) => {
                    let index = row.index;
                    self.results[index] = Some(row);
                    self.received += 1;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => self.finished = true,
            }
        }
        let total = self.results.len();
        ui.horizontal(|ui| {
            ui.label(format!("{} of {total} checked", self.received));
            if !self.finished {
                ui.spinner();
                ui.ctx().request_repaint_after(Duration::from_millis(80));
            } else if self.received < total {
                ui.label(tr("Stopped early. Retry later if the site is busy."));
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("batch-checks")
            .max_height(150.)
            .show_rows(ui, 21., total, |ui, range| {
                for i in range {
                    ui.horizontal(|ui| {
                        ui.label(format!("{}.", i + 1));
                        if let Some(row) = self.results[i].as_ref() {
                            ui.label(
                                row.status
                                    .map_or_else(|| "Unavailable".into(), |n| format!("HTTP {n}")),
                            );
                            ui.label(row.size.map_or_else(|| "—".into(), |n| bytes(n as f64)));
                            if row.exists == Some(true) {
                                ui.strong(tr("Exists"));
                            }
                            ui.add(egui::Label::new(&row.name).truncate());
                        } else {
                            ui.label(if self.finished {
                                "Unchecked"
                            } else {
                                "Waiting…"
                            });
                        }
                    });
                }
            });
    }
}
impl Access {
    pub(super) fn check_links(
        &mut self,
        ui: &mut egui::Ui,
        links: &str,
        folder: &str,
        queue: &Option<String>,
        settings: &queue::Settings,
    ) {
        let addresses = || links.lines().map(str::trim).filter(|s| !s.is_empty());
        let count = addresses().count();
        if !(2..=10_000).contains(&count) || links.len() > 16 * 1024 * 1024 {
            self.checks = None;
            return;
        }
        let mut network = self.network(false, 0);
        let profile = serde_json::to_string(&network).unwrap_or_default();
        if self.checks.as_ref().is_some_and(|c| {
            c.links != links || c.folder != folder || c.queue != *queue || c.profile != profile
        }) {
            self.checks = None;
        }
        if let Some(checks) = &mut self.checks {
            checks.show(ui);
            if ui
                .button(if checks.finished {
                    "Clear preview"
                } else {
                    "Stop checks"
                })
                .clicked()
            {
                self.checks = None;
            }
            return;
        }
        ui.label(tr("Optional HEAD requests use your current connection settings. Some sites reject checks but still allow downloads."));
        if ui.button(format!("Check {count} links")).clicked() {
            let config = settings.automation.clone();
            network.limits = config.limits;
            let destination = Path::new(folder).to_owned();
            let options = queue::JobOptions {
                network,
                queue: queue.clone(),
                explicit_folder: destination != settings.folder,
                ..Default::default()
            };
            let (tx, updates) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let signal = stop.clone();
            let urls = addresses().map(str::to_owned).collect::<Vec<_>>();
            let _ = std::thread::Builder::new()
                .name("drift-batch".into())
                .spawn(move || {
                    preview::run(&urls, &config, &options, &destination, &signal, |row| {
                        let _ = tx.send(row);
                    });
                });
            self.checks = Some(Checks {
                links: links.into(),
                folder: folder.into(),
                queue: queue.clone(),
                profile,
                results: (0..count).map(|_| None).collect(),
                updates,
                stop,
                received: 0,
                finished: false,
            });
            ui.ctx().request_repaint();
        }
    }
}
