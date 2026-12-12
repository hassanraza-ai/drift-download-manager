use drift_core::{CancellationToken, DownloadQueue, Job, Status, checksum::Checksum};
use drift_ipc::desktop::{CommandReply, DesktopCommand, DesktopConnection};
use eframe::egui::{self, RichText};
use std::sync::mpsc::{self, Receiver, TryRecvError};

struct Verification {
    start: CommandReply,
    result: Receiver<Result<String, String>>,
    stop: CancellationToken,
    expected: Checksum,
}

impl Drop for Verification {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

pub(super) struct Form {
    pub(super) id: String,
    expected: String,
    verification: Option<Verification>,
    result: Option<(String, bool)>,
}

pub(super) enum Response {
    Continue,
    ChangeAddress,
    Close,
}

impl Form {
    pub(super) fn new(job: &Job) -> Self {
        Self {
            id: job.id.clone(),
            expected: job.checksum_expected.clone().unwrap_or_default(),
            verification: None,
            result: None,
        }
    }

    fn verify(&mut self, connection: &dyn DesktopConnection) -> Result<(), String> {
        let expected = self
            .expected
            .parse::<Checksum>()
            .map_err(|error| error.to_string())?;
        let (result, response) = mpsc::channel();
        let stop = CancellationToken::new();
        let start = connection.submit(DesktopCommand::VerifyCompleted {
            id: self.id.clone(),
            expected: expected.clone(),
            stop: stop.clone(),
            result,
        })?;
        self.verification = Some(Verification {
            start,
            result: response,
            stop,
            expected,
        });
        Ok(())
    }

    fn poll(&mut self) {
        let Some(verification) = self.verification.as_ref() else {
            return;
        };
        let status = match verification.result.try_recv() {
            Ok(Ok(actual)) => {
                let matches = actual == verification.expected.expected();
                let message = if matches {
                    format!("Checksum matches. {actual}")
                } else {
                    format!("Checksum mismatch. Actual hash {actual}")
                };
                Some((message, matches))
            }
            Ok(Err(error)) => Some((error, false)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => match verification.start.try_recv() {
                Ok(Err(error)) => Some((error, false)),
                Err(TryRecvError::Empty) => None,
                _ => Some(("The checksum worker stopped.".into(), false)),
            },
        };
        if let Some(status) = status {
            self.result = Some(status);
            self.verification = None;
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        job: &Job,
        queues: &[DownloadQueue],
        connection: &dyn DesktopConnection,
    ) -> Response {
        self.poll();
        ui.heading(&job.name);
        let queue = queues
            .iter()
            .find(|queue| queue.id == job.queue_id)
            .map_or(job.queue_id.as_str(), |queue| queue.name.as_str());
        egui::Grid::new("download-properties")
            .num_columns(2)
            .show(ui, |ui| {
                field(ui, "Status", job.status.label());
                field(ui, "Queue", queue);
                field(ui, "Category", &job.category);
                field(ui, "Priority", job.priority.label());
                field(ui, "Download ID", &job.id);
                field(ui, "URL", &job.url);
                field(ui, "Save folder", &job.folder.display().to_string());
                if !job.path.is_empty() {
                    field(ui, "Saved file", &job.path);
                }
                let size = job.total.map_or_else(
                    || super::bytes(job.received as f64),
                    |total| {
                        format!(
                            "{} of {}",
                            super::bytes(job.received as f64),
                            super::bytes(total as f64)
                        )
                    },
                );
                field(ui, "Received", &size);
                if job.rate > 0.0 {
                    field(ui, "Speed", &format!("{}/s", super::bytes(job.rate)));
                    field(ui, "Time left", &super::eta(job));
                }
                if let Some(limit) = job.speed_kib {
                    field(ui, "Speed limit", &format!("{limit} KiB/s"));
                }
                if let Some(height) = job.video_height {
                    field(ui, "Preferred video height", &format!("{height}p"));
                }
                if let Some(expected) = &job.checksum_expected {
                    field(ui, "Expected checksum", expected);
                }
                if let Some(actual) = &job.checksum_actual {
                    field(ui, "Checksum at download", actual);
                }
            });
        if !job.mirrors.is_empty() {
            ui.collapsing("Mirrors", |ui| {
                for mirror in &job.mirrors {
                    ui.add(egui::Label::new(mirror).wrap().selectable(true));
                }
            });
        }
        if !job.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &job.error);
        }
        if job.status == Status::Completed {
            ui.separator();
            let expected = ui.label("Checksum to verify");
            ui.add_enabled(
                self.verification.is_none(),
                egui::TextEdit::singleline(&mut self.expected)
                    .hint_text("sha256:hex")
                    .desired_width(475.0),
            )
            .labelled_by(expected.id);
            if let Some((message, success)) = &self.result {
                ui.label(RichText::new(message).color(if *success {
                    ui.visuals().text_color()
                } else {
                    ui.visuals().error_fg_color
                }));
            }
        }
        let mut response = Response::Continue;
        ui.horizontal_wrapped(|ui| {
            if self.verification.is_some() {
                ui.label("Verifying file…");
                if ui.button("Cancel verification").clicked() {
                    self.verification = None;
                }
            } else if job.status == Status::Completed
                && ui
                    .add_enabled(
                        !self.expected.trim().is_empty(),
                        egui::Button::new("Verify file"),
                    )
                    .clicked()
            {
                self.result = None;
                if let Err(error) = self.verify(connection) {
                    self.result = Some((error, false));
                } else {
                    ui.ctx().request_repaint();
                }
            }
            if job.can_refresh_address() && ui.button("Change address").clicked() {
                response = Response::ChangeAddress;
            }
            if ui.button("Close").clicked() {
                response = Response::Close;
            }
        });
        response
    }
}

fn field(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.label(key);
    ui.add_sized(
        [365.0, 18.0],
        egui::Label::new(value).wrap().selectable(true),
    );
    ui.end_row();
}
