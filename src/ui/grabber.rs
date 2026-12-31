use super::{FolderField, egui, primary};
use drift_grabber::{Progress, Project};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

struct Task {
    stop: Arc<AtomicBool>,
    worker: thread::JoinHandle<Result<Progress, String>>,
    updates: mpsc::Receiver<Progress>,
}

pub struct Grabber {
    pub open: bool,
    pending: Option<String>,
    project: Project,
    folder: FolderField,
    task: Option<Task>,
    progress: Progress,
    message: String,
    error: String,
}
impl Grabber {
    pub fn new(folder: &Path) -> Self {
        let project = Project {
            start_urls: vec![String::new()],
            ..Default::default()
        };
        Self {
            open: false,
            pending: None,
            project,
            folder: FolderField::new(&folder.join("Offline documentation")),
            task: None,
            progress: Progress::default(),
            message: String::new(),
            error: String::new(),
        }
    }

    pub fn review(&mut self, url: String) {
        self.open = true;
        if self.running() || self.project.start_urls.iter().any(|s| !s.is_empty()) {
            self.pending = Some(url);
        } else {
            self.project.start_urls = vec![url];
        }
    }
    pub fn running(&self) -> bool {
        self.task.is_some()
    }
    pub fn pause(&self) {
        if let Some(task) = &self.task {
            task.stop.store(true, Ordering::Relaxed);
        }
    }
    fn start(&mut self) {
        self.error.clear();
        self.message.clear();
        self.project.output_dir = PathBuf::from(self.folder.path.trim());
        let p = self.project.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (tx, updates) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            drift_grabber::run(&p, &cancel, |state| {
                let _ = tx.try_send(state.clone());
            })
            .map_err(|e| e.to_string())
        });
        self.task = Some(Task {
            stop,
            worker,
            updates,
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(task) = self.task.take() else {
            return;
        };
        if let Ok(p) = task.updates.try_recv() {
            self.progress = p;
        }
        if !task.worker.is_finished() {
            self.task = Some(task);
            ctx.request_repaint_after(Duration::from_millis(150));
            return;
        }
        match task.worker.join() {
            Ok(Ok(p)) => {
                self.message = if task.stop.load(Ordering::Relaxed) {
                    "Paused. Start again to resume.".into()
                } else if p.failed > 0 {
                    "Finished with failures. See report.json or retry.".into()
                } else {
                    "Finished. Open the site folder to view saved pages.".into()
                };
                self.progress = p;
            }
            Ok(Err(error)) => self.error = error,
            Err(_) => self.error = "Project stopped unexpectedly.".into(),
        }
    }

    pub fn render(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        self.poll(ctx);
        let colors = drift_ui::palette(ctx);
        let mut open = self.open;
        let mut show = None;
        egui::Window::new("Site grabber")
            .open(&mut open)
            .default_width(500.)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.label("Save public documentation you have permission to copy.");
                ui.label(
                    egui::RichText::new(
                        "Pages stay on one origin. Drift checks robots.txt for each allowed host.",
                    )
                    .color(colors.muted),
                );
                ui.add_space(8.);
                if let Some(url) = self.pending.clone() {
                    ui.strong("Review incoming start URL");
                    ui.label(&url);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.running(),
                                egui::Button::new("Replace start URLs in form"),
                            )
                            .clicked()
                        {
                            self.project.start_urls = vec![url];
                            self.pending = None;
                        }
                        if ui.button("Dismiss").clicked() {
                            self.pending = None;
                        }
                    });
                    ui.separator();
                }
                ui.add_enabled_ui(!self.running(), |ui| {
                    self.folder.render(ui);
                    if ui.button("Load saved project from folder").clicked() {
                        match drift_grabber::load(Path::new(&self.folder.path)) {
                            Ok(p) => {
                                self.project = p;
                                self.progress = Progress::default();
                                self.message =
                                    "Project loaded. Review the address before starting.".into();
                                self.error.clear();
                            }
                            Err(e) => self.error = e.to_string(),
                        }
                    }
                    ui.separator();
                    ui.label("Start URL");
                    for url in &mut self.project.start_urls {
                        ui.add(
                            egui::TextEdit::singleline(url)
                                .desired_width(480.)
                                .hint_text("https://example.org/docs/"),
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.label("HTTPS login");
                        let mut profile=self.project.auth_profile.clone().unwrap_or_default();
                        if ui.add(egui::TextEdit::singleline(&mut profile).hint_text("Optional saved profile name")).changed(){
                            self.project.auth_profile=(!profile.is_empty()).then_some(profile);
                        }
                    });
                    if self.project.auth_profile.is_some() {
                        ui.label("Use a profile name only. Private pages will be saved to disk and included in exports.");
                    }
                    ui.horizontal(|ui|{
                        ui.label("Optional CSS origin");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.project.stylesheet_origin)
                                .hint_text("https://static.example.org"),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Path prefix");
                        ui.text_edit_singleline(&mut self.project.path_prefix);
                        ui.label("Depth");
                        ui.add(egui::DragValue::new(&mut self.project.levels).range(0..=64));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Pages and assets");
                        ui.add(egui::DragValue::new(&mut self.project.max_pages).range(1..=50000));
                        ui.label("Byte limit");
                        ui.add(
                            egui::DragValue::new(&mut self.project.max_bytes)
                                .range(1..=21474836480u64),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Request interval");
                        ui.add(
                            egui::DragValue::new(&mut self.project.delay_ms)
                                .range(200..=60000)
                                .suffix(" ms"),
                        );
                        ui.checkbox(&mut self.project.zip, "ZIP");
                        ui.checkbox(&mut self.project.warc, "WARC");
                        ui.checkbox(&mut self.project.rewrite_links, "Offline links");
                    });
                });
                ui.separator();
                let p = &self.progress;
                ui.label(format!(
                    "{} saved   {} remaining   {} skipped   {} failed",
                    p.done, p.pending, p.skipped, p.failed
                ));
                ui.label(format!("{:.2} MiB stored", p.bytes as f64 / 1048576.));
                if let Some(error) = &p.last_error {
                    ui.colored_label(colors.red, error);
                }
                if !self.error.is_empty() {
                    ui.colored_label(colors.red, &self.error);
                }
                if !self.message.is_empty() {
                    ui.label(&self.message);
                }
                ui.horizontal(|ui| {
                    if self.running() {
                        ui.spinner();
                        if ui.button("Pause project").clicked() {
                            self.pause();
                            self.message = "Waiting for the current request to stop…".into();
                        }
                    } else {
                        if ui
                            .add_enabled(self.pending.is_none(), primary(ui, "Start or resume"))
                            .clicked()
                        {
                            self.start();
                        }
                        if ui.button("Open output folder").clicked() {
                            show = Some(PathBuf::from(self.folder.path.trim()));
                        }
                    }
                });
            });
        if !open {
            self.pending = None;
        }
        self.open = open;
        show
    }
}
