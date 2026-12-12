use drift_core::{DownloadQueue, Status, queue_file::Format};
use drift_ipc::desktop::{CommandReply, DesktopCommand, DesktopConnection};
use eframe::egui::{self, RichText};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

type FileRequest = (CommandReply, Option<Receiver<Vec<String>>>);

pub(super) fn accepts_drop(path: &Path) -> bool {
    Format::from_extension(path).is_some()
        || path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("url"))
}

pub(super) struct Form {
    importing: bool,
    path: String,
    format: Format,
    queue: Option<String>,
    queues: Vec<DownloadQueue>,
    pending: Option<FileRequest>,
    status: Option<Status>,
    message: String,
    failed: bool,
}

pub(super) enum Outcome {
    Continue,
    Close,
    Review {
        links: String,
        queue: Option<String>,
    },
}

impl Form {
    pub(super) fn new(queues: &[DownloadQueue], queue: Option<String>) -> Self {
        Self {
            importing: true,
            path: String::new(),
            format: Format::Auto,
            queue,
            queues: queues.to_vec(),
            pending: None,
            status: None,
            message: String::new(),
            failed: false,
        }
    }

    pub(super) fn start_import(&mut self, connection: &dyn DesktopConnection, path: PathBuf) {
        self.path = path.to_string_lossy().into_owned();
        let (sender, receiver) = mpsc::channel();
        let command = DesktopCommand::PreviewQueueFile {
            path,
            format: self.format,
            urls: sender,
        };
        self.submit(connection, command, Some(receiver));
    }

    fn submit(
        &mut self,
        connection: &dyn DesktopConnection,
        command: DesktopCommand,
        urls: Option<Receiver<Vec<String>>>,
    ) {
        self.message.clear();
        self.failed = false;
        match connection.submit(command) {
            Ok(reply) => self.pending = Some((reply, urls)),
            Err(error) => self.fail(error),
        }
    }

    fn fail(&mut self, error: String) {
        self.message = error;
        self.failed = true;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        connection: &dyn DesktopConnection,
    ) -> Outcome {
        if let Some((reply, urls)) = self.pending.take() {
            match reply.try_recv() {
                Ok(Ok(())) => {
                    if let Some(urls) = urls {
                        match urls.try_recv() {
                            Ok(urls) => {
                                return Outcome::Review {
                                    links: urls.join("\n"),
                                    queue: self.queue.clone(),
                                };
                            }
                            Err(_) => self.fail("The URL list preview is unavailable.".into()),
                        }
                    } else {
                        self.message = "Download links exported.".into();
                    }
                }
                Ok(Err(error)) => self.fail(error),
                Err(TryRecvError::Empty) => {
                    self.pending = Some((reply, urls));
                    ui.ctx().request_repaint_after(Duration::from_millis(150));
                }
                Err(TryRecvError::Disconnected) => {
                    self.fail("Drift’s command service has stopped.".into());
                }
            }
        }

        ui.heading("Import or export downloads");
        let mut outcome = Outcome::Continue;
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            ui.horizontal(|ui| {
                let import = ui
                    .selectable_value(&mut self.importing, true, "Import")
                    .changed();
                let export = ui
                    .selectable_value(&mut self.importing, false, "Export")
                    .changed();
                if import || export {
                    self.message.clear();
                }
            });
            let label = ui.label(if self.importing {
                "URL list path"
            } else {
                "New file path"
            });
            ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(475.0))
                .labelled_by(label.id);
            ui.horizontal_wrapped(|ui| {
                ui.label("Format");
                egui::ComboBox::from_id_salt("queue-file-format")
                    .selected_text(self.format.label())
                    .show_ui(ui, |ui| {
                        for format in Format::VALUES {
                            ui.selectable_value(&mut self.format, format, format.label());
                        }
                    });
                ui.label("Queue");
                let name = self
                    .queue
                    .as_ref()
                    .and_then(|id| self.queues.iter().find(|queue| queue.id == *id))
                    .map(|queue| queue.name.as_str())
                    .unwrap_or(if self.importing {
                        "Automatic"
                    } else {
                        "All queues"
                    });
                egui::ComboBox::from_id_salt("queue-file-queue")
                    .selected_text(name)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.queue,
                            None,
                            if self.importing {
                                "Automatic"
                            } else {
                                "All queues"
                            },
                        );
                        for queue in &self.queues {
                            ui.selectable_value(
                                &mut self.queue,
                                Some(queue.id.clone()),
                                &queue.name,
                            );
                        }
                    });
            });
            if !self.importing {
                ui.horizontal(|ui| {
                    ui.label("Status");
                    egui::ComboBox::from_id_salt("queue-file-status")
                        .selected_text(self.status.map_or("All statuses", Status::label))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.status, None, "All statuses");
                            for status in [
                                Status::Queued,
                                Status::Downloading,
                                Status::Paused,
                                Status::Completed,
                                Status::Failed,
                                Status::Cancelled,
                                Status::Skipped,
                            ] {
                                ui.selectable_value(&mut self.status, Some(status), status.label());
                            }
                        });
                });
                ui.label("Drift removes private query strings from exported URLs.");
            }
            ui.horizontal(|ui| {
                let label = if self.importing {
                    "Preview links"
                } else {
                    "Export links"
                };
                if ui
                    .add_enabled(!self.path.trim().is_empty(), super::primary(ui, label))
                    .clicked()
                {
                    let path = PathBuf::from(self.path.trim());
                    if self.importing {
                        self.start_import(connection, path);
                    } else {
                        self.submit(
                            connection,
                            DesktopCommand::ExportQueueFile {
                                path,
                                format: self.format,
                                status: self.status,
                                queue: self.queue.clone(),
                            },
                            None,
                        );
                    }
                }
                if ui.button("Close").clicked() {
                    outcome = Outcome::Close;
                }
            });
        });
        if self.pending.is_some() {
            ui.label("Working…");
        } else if self.failed {
            ui.colored_label(ui.visuals().error_fg_color, &self.message);
        } else if !self.message.is_empty() {
            ui.label(RichText::new(&self.message).strong());
        }
        outcome
    }
}
