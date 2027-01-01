//! A user-requested manifest preview, independent of the download queue.
use super::{egui, queue, tr};
use crate::video::stream;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

type Response = Result<stream::Choices, String>;

pub(super) struct Preview {
    address: String,
    stop: Arc<AtomicBool>,
    pending: mpsc::Receiver<Response>,
    result: Option<Response>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Preview {
    fn start(address: &str, network: queue::Network) -> Self {
        let (send, pending) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let task = Self {
            address: address.into(),
            stop: stop.clone(),
            pending,
            result: None,
        };
        let address = address.to_owned();
        let _ = std::thread::Builder::new()
            .name("drift-manifest".into())
            .spawn(move || {
                let result = stream::inspect(&address, &network, &stop).map_err(|e| e.to_string());
                let _ = send.send(result);
            });
        task
    }
    fn poll(&mut self) {
        if self.result.is_none() {
            self.result = match self.pending.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Could not inspect the playlist.".into()))
                }
            }
        }
    }
}

impl super::Access {
    pub(super) fn quality(&mut self, ui: &mut egui::Ui, links: &str, height: &mut u64) {
        let address = links.trim();
        if self.preview.as_ref().is_some_and(|p| p.address != address) {
            self.preview = None;
        }
        if let Some(task) = &mut self.preview {
            task.poll();
        }
        ui.horizontal_wrapped(|ui| {
            if self.preview.as_ref().is_some_and(|p|p.result.is_none()) {
                ui.spinner();
                ui.label(tr("Reading manifest…"));
                if ui.button(tr("Stop preview")).clicked(){self.preview=None;}
                ui.ctx().request_repaint_after(Duration::from_millis(80));
                return;
            }
            if ui.add_enabled(queue::validate_url(address).is_ok(),egui::Button::new(tr("Check qualities")))
                .on_hover_text(tr("Fetch one manifest with the current connection settings. No media segments will be downloaded."))
                .clicked(){
                self.preview=Some(Preview::start(address,self.network(false,0)));
                ui.ctx().request_repaint();
            }
            if let Some(result) = self.preview.as_ref().and_then(|p| p.result.as_ref()) {
                match result {
                    Err(message) => super::error_text(ui, message),
                    Ok(choices) => {
                        ui.label(choices.format);
                        if choices.live {
                            ui.label(tr("Live stream. Choose a recording duration below."));
                        } else if choices.heights.is_empty() {
                            ui.label(tr("No alternative heights advertised"));
                        }
                        if !choices.heights.is_empty() {
                            egui::ComboBox::from_id_salt("stream-height")
                                .selected_text(if *height == 0 {
                                    tr("Highest bitrate").to_owned()
                                } else {
                                    format!("≤ {height}p")
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(height, 0, tr("Highest bitrate"));
                                    for &h in &choices.heights {
                                        ui.selectable_value(height, h, format!("≤ {h}p"));
                                    }
                                });
                        }
                    }
                }
            }
        });
    }
}
