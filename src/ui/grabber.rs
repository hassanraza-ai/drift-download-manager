mod failures;
use super::tr;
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
    preparing: bool,
    stop: Arc<AtomicBool>,
    worker: thread::JoinHandle<Result<Progress, String>>,
    updates: mpsc::Receiver<Progress>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Step {
    #[default]
    Sources,
    Rules,
    Review,
}

pub struct Grabber {
    step: Step,
    failures: failures::FailureList,
    pub open: bool,
    pending: Option<String>,
    project: Project,
    folder: FolderField,
    task: Option<Task>,
    progress: Progress,
    message: String,
    error: String,
}
fn list_editor(
    ui: &mut egui::Ui,
    title: &str,
    hint: &str,
    values: &mut Vec<String>,
    minimum: usize,
) {
    ui.horizontal(|ui| {
        ui.label(title);
        if ui.small_button(format!("Add {title}")).clicked() {
            values.push(String::new());
        }
    });
    let mut remove = None;
    let can_remove = values.len() > minimum;
    for (index, value) in values.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(value)
                    .desired_width(385.)
                    .hint_text(hint),
            )
            .accessible_name(format!("{title} {}", index + 1));
            if ui
                .add_enabled(can_remove, egui::Button::new(tr("Remove")))
                .clicked()
            {
                remove = Some(index);
            }
        });
    }
    if let Some(i) = remove {
        values.remove(i);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pages: u32,
    bytes: u64,
    interval: u64,
    concurrent: usize,
}

impl Limits {
    pub(super) fn edit(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(tr("Pages and assets"));
            ui.add(egui::DragValue::new(&mut self.pages).range(1..=50000))
                .labelled_by(label.id);
            let label = ui.label(tr("Byte limit"));
            ui.add(egui::DragValue::new(&mut self.bytes).range(1..=21474836480u64))
                .labelled_by(label.id);
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Request interval"));
            ui.add(
                egui::DragValue::new(&mut self.interval)
                    .range(200..=60000)
                    .suffix(" ms"),
            )
            .accessible_name(tr("Request interval in milliseconds"));
            let label = ui.label(tr("Concurrent requests"));
            ui.add(egui::DragValue::new(&mut self.concurrent).range(1..=8))
                .labelled_by(label.id);
        });
    }
}

impl Grabber {
    pub(super) fn limits(&self) -> Limits {
        Limits {
            pages: self.project.max_pages,
            bytes: self.project.max_bytes,
            interval: self.project.delay_ms,
            concurrent: self.project.concurrency,
        }
    }
    pub(super) fn use_limits(&mut self, limits: Limits) {
        if self.running() {
            return;
        }
        self.project.max_pages = limits.pages;
        self.project.max_bytes = limits.bytes;
        self.project.delay_ms = limits.interval;
        self.project.concurrency = limits.concurrent;
    }
    pub fn new(folder: &Path) -> Self {
        let project = Project {
            start_urls: vec![String::new()],
            ..Default::default()
        };
        Self {
            step: Step::Sources,
            failures: Default::default(),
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
            self.step = Step::Sources;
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
    fn draft(&mut self) {
        self.project.output_dir = PathBuf::from(self.folder.path.trim());
        for list in [
            &mut self.project.page_origins,
            &mut self.project.include,
            &mut self.project.exclude,
            &mut self.project.mime_allow,
        ] {
            list.retain(|v| !v.trim().is_empty());
        }
        self.project.same_host = self.project.page_origins.is_empty();
    }

    fn start(&mut self, preparing: bool) {
        self.error.clear();
        self.message.clear();
        self.draft();
        self.failures = Default::default();
        self.progress = Progress::default();
        let p = self.project.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (tx, updates) = mpsc::sync_channel(1);
        let worker = thread::spawn(move || {
            if preparing {
                return drift_grabber::prepare(&p)
                    .and_then(|()| drift_grabber::read_progress(&p.output_dir))
                    .map_err(|e| e.to_string());
            }
            drift_grabber::run(&p, &cancel, |state| {
                let _ = tx.try_send(state.clone());
            })
            .map_err(|e| e.to_string())
        });
        self.task = Some(Task {
            preparing,
            stop,
            worker,
            updates,
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(task) = self.task.take() else {
            self.failures.poll(ctx, &mut self.progress);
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
                self.message = if task.preparing {
                    "Saved a paused project. No network requests were made.".into()
                } else if task.stop.load(Ordering::Relaxed) {
                    "Paused. Start again to resume.".into()
                } else if p.failed > 0 {
                    "Finished with failures. See report.json or retry.".into()
                } else {
                    "Finished. Open the site folder to view saved pages.".into()
                };
                self.progress = p;
                if self.progress.failed > 0 {
                    self.failures.load(&self.project.output_dir, 0);
                }
            }
            Ok(Err(error)) => {
                self.error = error;
                if self.project.output_dir.join("project.sqlite").is_file() {
                    self.failures.load(&self.project.output_dir, 0);
                }
            }
            Err(_) => self.error = "Project stopped unexpectedly.".into(),
        }
    }

    fn sources(&mut self, ui: &mut egui::Ui) {
        let old = self.folder.path.clone();
        self.folder.render(ui);
        if old != self.folder.path {
            self.failures = Default::default();
            self.progress = Progress::default();
            self.message.clear();
            self.error.clear();
        }
        if ui.button(tr("Load saved project from folder")).clicked() {
            match drift_grabber::load(Path::new(&self.folder.path)) {
                Ok(p) => {
                    self.failures.load(&p.output_dir, 0);
                    self.project = p;
                    self.progress = Progress::default();
                    self.message = "Project loaded. Review the address before starting.".into();
                    self.error.clear();
                }
                Err(e) => self.error = e.to_string(),
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(tr("Project name"));
            ui.text_edit_singleline(&mut self.project.name)
                .accessible_name(tr("Project name"));
        });
        list_editor(
            ui,
            "start URL",
            "https://example.org/docs/",
            &mut self.project.start_urls,
            1,
        );
        ui.horizontal(|ui| {
            ui.label(tr("HTTPS login"));
            let mut profile = self.project.auth_profile.clone().unwrap_or_default();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut profile)
                        .hint_text(tr("Optional saved profile name")),
                )
                .accessible_name(tr("HTTPS login"))
                .changed()
            {
                self.project.auth_profile = (!profile.is_empty()).then_some(profile);
            }
        });
        if self.project.auth_profile.is_some() {
            ui.label(tr("Use a profile name only. Private pages will be saved to disk and included in exports."));
        }
        list_editor(
            ui,
            "additional page origin",
            "https://reference.example.org",
            &mut self.project.page_origins,
            0,
        );
        if !self.project.page_origins.is_empty() {
            ui.label(tr("Allow up to eight exact HTTPS sites. Each uses the same path prefix and its own robots.txt. Saved logins only apply to the first site."));
        }
        ui.horizontal(|ui| {
            ui.label(tr("Optional CSS origin"));
            ui.add(
                egui::TextEdit::singleline(&mut self.project.stylesheet_origin)
                    .hint_text("https://static.example.org"),
            )
            .accessible_name(tr("Optional CSS origin"));
        });
        ui.horizontal(|ui| {
            ui.label(tr("Path prefix"));
            ui.text_edit_singleline(&mut self.project.path_prefix)
                .accessible_name(tr("Path prefix"));
            ui.label(tr("Depth"));
            ui.add(egui::DragValue::new(&mut self.project.levels).range(0..=64))
                .accessible_name(tr("Depth"));
        });
        if ui.button(tr("Next to limits and filters")).clicked() {
            self.step = Step::Rules;
        }
    }
    fn rules(&mut self, ui: &mut egui::Ui) {
        let mut limits = self.limits();
        limits.edit(ui);
        self.use_limits(limits);
        ui.collapsing(tr("Filters and file size"), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Maximum bytes per file"));
                ui.add(egui::DragValue::new(&mut self.project.max_file_bytes).range(1..=drift_grabber::MAX_FILE)).accessible_name(tr("Maximum bytes per file"));
            });
            ui.label(tr("Use regular expressions on full URLs. Include rules apply to discovered links. Exclusions also apply to start URLs and redirects."));
            list_editor(ui, "include rule", r"\.(html?|css|png)$", &mut self.project.include, 0);
            list_editor(ui, "exclude rule", "/private/", &mut self.project.exclude, 0);
            ui.label(tr("Keep only responses matching an allowed type. Empty lists allow all. Blank filter rows are ignored."));
            list_editor(ui, "MIME type", "text/html or image/*", &mut self.project.mime_allow, 0);
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.project.zip, "ZIP");
            ui.checkbox(&mut self.project.warc, "WARC");
            ui.checkbox(&mut self.project.rewrite_links, tr("Offline links"));
        });
        ui.checkbox(
            &mut self.project.preserve_paths,
            tr("Keep safe website folder names"),
        );
        if self.project.rewrite_links {
            ui.checkbox(
                &mut self.project.warn_external,
                tr("Warn before opening links outside the offline copy"),
            );
        } else {
            self.project.warn_external = false;
        }
        ui.horizontal(|ui| {
            if ui.button(tr("Back to sources")).clicked() {
                self.step = Step::Sources;
            }
            if ui.button(tr("Review project")).clicked() {
                self.draft();
                self.step = Step::Review;
            }
        });
    }
    fn summary(&mut self, ui: &mut egui::Ui) {
        ui.heading(&self.project.name);
        ui.label(format!("Save to {}", self.folder.path.trim()));
        for address in &self.project.start_urls {
            ui.label(address);
        }
        ui.label(format!(
            "Path prefix {} · Depth {}",
            self.project.path_prefix, self.project.levels
        ));
        ui.label(format!(
            "Up to {} pages and assets · {} bytes total",
            self.project.max_pages, self.project.max_bytes
        ));
        ui.label(format!(
            "{} ms between requests · {} at once",
            self.project.delay_ms, self.project.concurrency
        ));
        ui.label(format!(
            "Up to {} bytes per file",
            self.project.max_file_bytes
        ));
        for (title, list) in [
            ("Include", &self.project.include),
            ("Exclude", &self.project.exclude),
            ("MIME types", &self.project.mime_allow),
        ] {
            if !list.is_empty() {
                ui.label(format!("{title} · {}", list.join(", ")));
            }
        }
        if let Some(name) = &self.project.auth_profile {
            ui.label(format!(
                "Saved login {name}. Files and exports may contain private data."
            ));
        }
        for site in &self.project.page_origins {
            ui.label(format!("Also allow pages from {site} without a login"));
        }
        if !self.project.stylesheet_origin.is_empty() {
            ui.label(format!(
                "Stylesheets from {}",
                self.project.stylesheet_origin
            ));
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(tr("Output"));
            ui.label(tr("Folder"));
            if self.project.zip {
                ui.label("ZIP");
            }
            if self.project.warc {
                ui.label("WARC");
            }
            if self.project.preserve_paths {
                ui.label(tr("Website folders"));
            }
            if self.project.warn_external {
                ui.label(tr("External link warnings"));
            }
        });
        if ui.button(tr("Back to limits and filters")).clicked() {
            self.step = Step::Rules;
        }
    }
    pub fn render(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        self.poll(ctx);
        let colors = drift_ui::palette(ctx);
        let mut open = self.open;
        let mut show = None;
        let mut dismiss = false;
        egui::Window::new(tr("Site grabber"))
            .open(&mut open)
            .default_width(550.)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.label(tr("Save public documentation you have permission to copy."));
                ui.label(
                    egui::RichText::new(tr(
                        "Only listed sites are allowed. Drift checks robots.txt for each site.",
                    ))
                    .color(colors.muted),
                );
                ui.add_space(8.);
                if let Some(url) = self.pending.clone() {
                    ui.strong(tr("Review incoming start URL"));
                    ui.label(&url);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.running(),
                                egui::Button::new(tr("Replace start URLs in form")),
                            )
                            .clicked()
                        {
                            self.step = Step::Sources;
                            self.project.start_urls = vec![url];
                            self.pending = None;
                        }
                        if ui.button(tr("Dismiss")).clicked() {
                            self.pending = None;
                        }
                    });
                    ui.separator();
                }
                ui.add_enabled_ui(!self.running(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut self.step, Step::Sources, "1. Sources and scope");
                        ui.selectable_value(&mut self.step, Step::Rules, "2. Limits and filters");
                        if ui
                            .selectable_value(&mut self.step, Step::Review, "3. Review and save")
                            .clicked()
                        {
                            self.draft();
                        }
                    });
                    ui.separator();
                    match self.step {
                        Step::Sources => self.sources(ui),
                        Step::Rules => self.rules(ui),
                        Step::Review => self.summary(ui),
                    }
                });
                ui.separator();
                let p = &self.progress;
                ui.label(format!(
                    "{} saved   {} remaining   {} skipped   {} failed",
                    p.done, p.pending, p.skipped, p.failed
                ));
                ui.label(format!("{:.2} MiB stored", p.bytes as f64 / 1048576.));
                if self.running()
                    && let Some(error) = &p.last_error
                {
                    ui.colored_label(colors.red, error);
                }
                self.failures.render(ui, p.failed as usize);
                if !self.error.is_empty() {
                    ui.colored_label(colors.red, &self.error);
                }
                if !self.message.is_empty() {
                    ui.label(&self.message);
                }
                ui.horizontal_wrapped(|ui| {
                    if self.running() {
                        ui.spinner();
                        if self.task.as_ref().is_some_and(|task| !task.preparing)
                            && ui.button(tr("Pause project")).clicked()
                        {
                            self.pause();
                            self.message = "Waiting for the current request to stop…".into();
                        }
                    } else {
                        if self.step == Step::Review
                            && ui
                                .add_enabled(
                                    self.pending.is_none(),
                                    primary(ui, tr("Start or resume")),
                                )
                                .clicked()
                        {
                            self.start(false);
                        }
                        if self.step == Step::Review
                            && ui
                                .add_enabled(
                                    self.pending.is_none() && !self.running(),
                                    egui::Button::new(tr("Save paused project")),
                                )
                                .clicked()
                        {
                            self.start(true);
                        }
                        if ui.button(tr("Open output folder")).clicked() {
                            show = Some(PathBuf::from(self.folder.path.trim()));
                        }
                    }
                    if ui.button(tr("Close project window")).clicked() {
                        dismiss = true;
                    }
                });
            });
        if dismiss {
            open = false;
        }
        if !open {
            self.pending = None;
        }
        self.open = open;
        show
    }
}
