use drift_ipc::desktop::{DesktopCommand, DesktopConnection};
use eframe::egui;
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct LoginStartup {
    enabled: Option<bool>,
    result: Option<Receiver<Result<bool, String>>>,
    error: String,
}

impl LoginStartup {
    pub(super) fn load(queue: &dyn DesktopConnection) -> Self {
        let mut settings = Self::default();
        if queue.supports_login_startup() {
            settings.request(queue, None);
        }
        settings
    }

    fn request(&mut self, queue: &dyn DesktopConnection, enabled: Option<bool>) {
        let (status, result) = mpsc::channel();
        match queue.submit(DesktopCommand::LoginStartup { enabled, status }) {
            Ok(_) => {
                self.error.clear();
                self.result = Some(result);
            }
            Err(error) => self.error = error,
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, queue: &dyn DesktopConnection) {
        if !queue.supports_login_startup() {
            return;
        }
        if let Some(result) = &self.result {
            match result.try_recv() {
                Ok(Ok(enabled)) => {
                    self.result = None;
                    self.enabled = Some(enabled);
                }
                Ok(Err(error)) => {
                    self.result = None;
                    self.error = error;
                }
                Err(TryRecvError::Disconnected) => {
                    self.result = None;
                    self.error = "Could not read the desktop login setting.".into();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(mut enabled) = self.enabled {
            let response = ui.add_enabled(
                self.result.is_none(),
                egui::Checkbox::new(&mut enabled, "Open Drift at login"),
            );
            if response.changed() {
                self.request(queue, Some(enabled));
            }
            #[cfg(target_os = "macos")]
            if enabled {
                ui.label("Check Login Items in System Settings if macOS asks for approval.");
            }
        } else if self.result.is_some() {
            ui.label("Reading desktop login settings…");
        } else if ui.button("Retry login settings").clicked() {
            self.request(queue, None);
        }
        if !self.error.is_empty() {
            ui.label(&self.error);
        }
    }
}
