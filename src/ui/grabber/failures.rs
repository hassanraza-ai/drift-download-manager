use super::*;
use drift_grabber::review::{Failure, PAGE_SIZE, failures};

type Page = Result<(Progress, Vec<Failure>), String>;

#[derive(Default)]
pub(super) struct FailureList {
    folder: PathBuf,
    offset: usize,
    rows: Vec<Failure>,
    loading: Option<mpsc::Receiver<Page>>,
    error: String,
}

impl FailureList {
    pub fn load(&mut self, folder: &Path, offset: usize) {
        self.rows.clear();
        self.error.clear();
        self.offset = offset;
        self.folder = folder.to_owned();
        let dir = self.folder.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.loading = Some(rx);
        thread::spawn(move || {
            let page = drift_grabber::read_progress(&dir)
                .and_then(|counts| Ok((counts, failures(&dir, offset)?)))
                .map_err(|error| error.to_string());
            let _ = tx.send(page);
        });
    }

    pub fn poll(&mut self, ctx: &egui::Context, progress: &mut Progress) {
        let Some(rx) = self.loading.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok((counts, rows))) => {
                *progress = counts;
                self.rows = rows;
            }
            Ok(Err(error)) => self.error = error,
            Err(mpsc::TryRecvError::Empty) => {
                self.loading = Some(rx);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            Err(_) => self.error = "Could not read saved failures.".into(),
        }
    }

    pub fn render(&mut self, ui: &mut egui::Ui, total: usize) {
        if self.loading.is_some() {
            ui.spinner();
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        } else if !self.error.is_empty() {
            ui.label(&self.error);
        } else if !self.rows.is_empty() {
            ui.separator();
            ui.strong(format!(
                "Failed pages {}–{} of {total}",
                self.offset + 1,
                self.offset + self.rows.len()
            ));
            ui.label(tr(
                "Addresses omit queries and fragments. Resume the saved project to retry failures.",
            ));
            egui::ScrollArea::vertical()
                .id_salt("failed-pages")
                .max_height(165.)
                .show(ui, |ui| {
                    for row in &self.rows {
                        ui.label(egui::RichText::new(&row.address).strong());
                        ui.label(&row.reason);
                        ui.add_space(5.);
                    }
                });
            ui.horizontal(|ui| {
                let dir = self.folder.clone();
                if ui
                    .add_enabled(self.offset > 0, egui::Button::new(tr("Previous failures")))
                    .clicked()
                {
                    self.load(&dir, self.offset.saturating_sub(PAGE_SIZE));
                }
                if ui
                    .add_enabled(
                        self.offset + PAGE_SIZE < total,
                        egui::Button::new(tr("Next failures")),
                    )
                    .clicked()
                {
                    self.load(&dir, self.offset + PAGE_SIZE);
                }
            });
        }
    }
}
