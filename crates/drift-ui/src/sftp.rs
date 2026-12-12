use super::primary;
use drift_ipc::desktop::{DesktopCommand, DesktopConnection};
use eframe::egui;
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct HostDialog {
    address: String,
    fingerprint: Option<String>,
    confirmed: bool,
    pending: Option<(bool, Receiver<Result<String, String>>)>,
    error: String,
    saved: bool,
}

impl HostDialog {
    pub fn show(&mut self, ui: &mut egui::Ui, queue: &dyn DesktopConnection) -> bool {
        self.poll();
        ui.heading("SFTP host key");
        ui.label("SFTP file URL");
        let edit = egui::TextEdit::singleline(&mut self.address)
            .hint_text("sftp://user@example.com/path/file")
            .desired_width(470.0);
        if ui.add_enabled(self.pending.is_none(), edit).changed() {
            self.fingerprint = None;
            self.confirmed = false;
            self.saved = false;
            self.error.clear();
        }
        if let Some(fingerprint) = &self.fingerprint {
            ui.label("Server fingerprint");
            ui.monospace(fingerprint);
            if self.saved {
                ui.label("Host key saved. Add or retry the download.");
            } else {
                ui.checkbox(
                    &mut self.confirmed,
                    "I verified this fingerprint with the server operator",
                );
            }
        }
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        let mut keep = true;
        ui.horizontal(|ui| {
            if self.pending.is_some() {
                ui.spinner();
            }
            if ui
                .add_enabled(
                    self.pending.is_none() && !self.address.trim().is_empty(),
                    egui::Button::new("Inspect host"),
                )
                .clicked()
            {
                self.submit(queue, None);
            }
            if ui
                .add_enabled(
                    self.pending.is_none() && self.confirmed && !self.saved,
                    primary(ui, "Save host key"),
                )
                .clicked()
            {
                self.submit(queue, self.fingerprint.clone());
            }
            if ui.button("Close").clicked() {
                keep = false;
            }
        });
        keep
    }

    fn submit(&mut self, queue: &dyn DesktopConnection, fingerprint: Option<String>) {
        self.error.clear();
        let saving = fingerprint.is_some();
        if !saving {
            self.fingerprint = None;
            self.confirmed = false;
            self.saved = false;
        }
        let (updates, reply) = mpsc::channel();
        let command = DesktopCommand::InspectSftpHost {
            address: self.address.trim().to_owned(),
            fingerprint,
            updates,
        };
        match queue.submit(command) {
            Ok(_) => self.pending = Some((saving, reply)),
            Err(error) => self.error = error,
        }
    }

    fn poll(&mut self) {
        let Some((saving, reply)) = &self.pending else {
            return;
        };
        let result = match reply.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The SFTP host check stopped.".into()),
        };
        match result {
            Ok(fingerprint) => {
                self.fingerprint = Some(fingerprint);
                self.saved = *saving;
            }
            Err(error) => self.error = error,
        }
        self.pending = None;
    }
}
