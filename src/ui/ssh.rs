use super::egui;
use super::tr;
use drift_engine::hosts::{Endpoint, Review};
use std::{sync::mpsc, time::Duration};

type Result = std::result::Result<Review, String>;
#[derive(Default)]
pub(super) struct Check {
    endpoint: Option<Endpoint>,
    pending: Option<mpsc::Receiver<Result>>,
    result: Option<Result>,
}

impl Check {
    pub fn active(&self) -> bool {
        self.endpoint.is_some()
    }
    pub fn render(&mut self, ui: &mut egui::Ui, links: &str, pin: &mut String) {
        let endpoint = Endpoint::batch(links.lines());
        if self.endpoint.as_ref() != endpoint.as_ref().ok() {
            *self = Self::default();
            pin.clear();
        }
        let endpoint = match endpoint {
            Ok(endpoint) => endpoint,
            Err(error) => {
                ui.label(error.to_string());
                return;
            }
        };
        self.endpoint = Some(endpoint.clone());
        ui.horizontal_wrapped(|ui| {
            ui.label(endpoint.label());
            if ui
                .add_enabled(
                    self.pending.is_none(),
                    egui::Button::new(tr("Check SSH host")),
                )
                .clicked()
            {
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(endpoint.check().map_err(|e| e.to_string()));
                });
                self.pending = Some(rx);
                self.result = None;
                pin.clear();
            }
        });
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(result) => self.result = Some(result),
                Err(mpsc::TryRecvError::Empty) => {
                    ui.label(tr("Checking host key without signing in…"));
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return;
                }
                Err(_) => self.result = Some(Err("SSH check stopped.".into())),
            }
            self.pending = None;
        }
        match &self.result {
            Some(Ok(review)) => {
                let known = review.known();
                let label = if known {
                    "Use saved fingerprint"
                } else {
                    "Trust and save this host"
                };
                ui.label(if known {
                    "Matches Drift known_hosts."
                } else {
                    "New SSH host. Verify this fingerprint with the administrator first."
                });
                ui.monospace(review.fingerprint());
                let action = ui
                    .horizontal(|ui| {
                        if ui.button(label).clicked() {
                            if !known && let Err(e) = review.remember() {
                                return Some(Err(e.to_string()));
                            }
                            *pin = review.fingerprint();
                            return Some(Ok(()));
                        }
                        ui.button(tr("Dismiss")).clicked().then_some(Ok(()))
                    })
                    .inner;
                if let Some(action) = action {
                    self.result = action.err().map(Err);
                }
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            None => {}
        }
    }
}
