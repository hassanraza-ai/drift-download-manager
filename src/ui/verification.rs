//! A read-only check explicitly started by the user for a published file.
use super::tr;
use super::{Job, Status, bytes, egui};
use drift_engine::checksum;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    time::Duration,
};

struct Running {
    cancel: Arc<AtomicBool>,
    received: Arc<AtomicU64>,
    result: mpsc::Receiver<Result<String, String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Review {
    running: Option<Running>,
    result: Option<Result<String, String>>,
}

impl Review {
    fn start(&mut self, job: &Job) {
        let path = std::path::PathBuf::from(&job.path);
        let expected = job.options.checksum.clone();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicU64::new(0));
        self.running = Some(Running {
            cancel: cancel.clone(),
            received: received.clone(),
            result: rx,
        });
        self.result = None;
        let work = move || {
            let kind = match &expected {
                Some(value) => checksum::validate(value)?.0,
                None => "sha256",
            };
            let hex = checksum::digest(&path, kind, &cancel, |count| {
                received.fetch_add(count, Relaxed);
            })?;
            Ok::<_, drift_engine::queue::Error>(format!("{kind}:{hex}"))
        };
        if let Err(error) = std::thread::Builder::new()
            .name("drift-verify".into())
            .spawn(move || {
                let _ = tx.send(work().map_err(|error| error.to_string()));
            })
        {
            self.result = Some(Err(error.to_string()));
            self.running = None;
        }
    }

    pub fn render(&mut self, ui: &mut egui::Ui, job: &Job) {
        if job.status != Status::Completed || job.path.is_empty() {
            return;
        }
        ui.separator();
        if let Some(task) = &self.running {
            self.result = Some(match task.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.label(format!(
                        "Checked {}",
                        bytes(task.received.load(Relaxed) as f64)
                    ));
                    if ui.button(tr("Stop checking")).clicked() {
                        self.running = None;
                    }
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return;
                }
                Err(_) => Err("Could not finish checking the file.".into()),
            });
            self.running = None;
        }
        let label = if job.options.checksum.is_some() {
            tr("Verify checksum")
        } else {
            tr("Calculate SHA-256")
        };
        if ui.button(label).clicked() {
            self.start(job);
            ui.ctx().request_repaint();
        }
        match &self.result {
            Some(Ok(actual)) => {
                if let Some(expected) = &job.options.checksum {
                    if expected.eq_ignore_ascii_case(actual) {
                        ui.label(tr("The saved file matches the expected checksum."));
                    } else {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            tr("Checksum mismatch. Do not open the file."),
                        );
                    }
                } else {
                    ui.label(tr("Compare this value with the publisher’s checksum."));
                }
                ui.monospace(actual);
                if ui.button(tr("Copy checksum")).clicked() {
                    ui.ctx().copy_text(actual.clone());
                }
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            None => {}
        }
    }
}
