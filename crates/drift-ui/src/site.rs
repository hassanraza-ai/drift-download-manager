use super::{FolderField, bytes, folder_path, primary};
use drift_core::{
    CancellationToken,
    site::{Project, Report},
};
use drift_ipc::desktop::{
    DesktopCommand, DesktopConnection, SiteArchive, SiteEvent, SiteOperation,
};
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

pub(super) struct SiteDialog {
    project: Project,
    path: FolderField,
    existing: bool,
    report: Option<Report>,
    exported: Option<PathBuf>,
    include: String,
    exclude: String,
    mime: String,
    work: Option<Work>,
    error: String,
}

struct Work {
    stop: CancellationToken,
    events: Receiver<SiteEvent>,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

pub(super) enum SiteAction {
    Keep,
    Close,
    Open(PathBuf),
}

impl SiteDialog {
    pub fn new(folder: &Path) -> Self {
        Self {
            project: Project::new(String::new()),
            path: FolderField::new(&folder.join("Website copy")),
            existing: false,
            report: None,
            exported: None,
            include: String::new(),
            exclude: String::new(),
            mime: String::new(),
            work: None,
            error: String::new(),
        }
    }

    pub fn with_address(mut self, address: String) -> Self {
        self.project.start = address;
        self
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        home: &Path,
        queue: &dyn DesktopConnection,
    ) -> SiteAction {
        self.poll();
        ui.heading("Site grabber");
        let busy = self.work.is_some();
        let mut start = None;
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.existing, false, "New project");
                ui.selectable_value(&mut self.existing, true, "Existing project");
            });
            if !self.existing {
                ui.label("Starting page");
                ui.add(egui::TextEdit::singleline(&mut self.project.start).desired_width(470.0));
                ui.horizontal(|ui| {
                    ui.label("Link depth");
                    ui.add(egui::DragValue::new(&mut self.project.levels).range(0..=16));
                    ui.label("Resource limit");
                    ui.add(egui::DragValue::new(&mut self.project.max_pages).range(1..=10_000));
                });
                ui.horizontal(|ui| {
                    ui.label("Size limit (MiB)");
                    let mut limit = self.project.max_bytes.div_ceil(1024 * 1024);
                    if ui
                        .add(egui::DragValue::new(&mut limit).range(1..=20_480))
                        .changed()
                    {
                        self.project.max_bytes = limit * 1024 * 1024;
                    }
                    ui.label("Request delay (ms)");
                    ui.add(egui::DragValue::new(&mut self.project.delay_ms).range(100..=60_000));
                });
                ui.horizontal(|ui| {
                    ui.label("Path prefix");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.project.prefix).desired_width(180.0),
                    );
                    ui.checkbox(&mut self.project.allow_local, "Allow local address");
                });
            }
            if !self.existing {
                ui.checkbox(&mut self.project.record_warc, "Record HTTP for WARC export");
                ui.checkbox(
                    &mut self.project.use_site_login,
                    "Use saved HTTPS site login",
                );
                ui.collapsing("Filters", |ui| {
                    ui.label("Include URL patterns (one regex per line)");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.include)
                            .desired_rows(2)
                            .desired_width(470.0),
                    );
                    ui.label("Exclude URL patterns (one regex per line)");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.exclude)
                            .desired_rows(2)
                            .desired_width(470.0),
                    );
                    ui.label("Allowed MIME types");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.mime)
                            .hint_text("text/html, image/*")
                            .desired_width(470.0),
                    );
                });
            }
            self.path.render(ui, home);
            ui.horizontal(|ui| {
                if self.existing {
                    if ui.button("Show status").clicked() {
                        start = Some(SiteOperation::Status);
                    }
                    if ui.add(primary(ui, "Resume")).clicked() {
                        start = Some(SiteOperation::Resume);
                    }
                } else if ui
                    .add_enabled(
                        !self.project.start.trim().is_empty(),
                        primary(ui, "Start mirroring"),
                    )
                    .clicked()
                {
                    let patterns = |text: &str| {
                        text.lines()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .collect()
                    };
                    self.project.include = patterns(&self.include);
                    self.project.exclude = patterns(&self.exclude);
                    self.project.mime_allow = self
                        .mime
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect();
                    start = Some(SiteOperation::Start(self.project.clone()));
                }
            });
        });
        if let Some(operation) = start {
            self.submit(queue, operation);
        }
        if let Some(report) = &self.report {
            ui.label(format!(
                "{} saved, {} pending, {} skipped, {} failed · {}",
                report.saved,
                report.pending,
                report.skipped,
                report.failed,
                bytes(report.bytes as f64),
            ));
            if !report.failures.is_empty() {
                ui.collapsing("Recent failed resources", |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(132.0)
                        .show(ui, |ui| {
                            for failure in &report.failures {
                                ui.label(&failure.address);
                                ui.colored_label(ui.visuals().error_fg_color, &failure.reason);
                            }
                        });
                });
            }
        }
        if let Some(path) = &self.exported {
            ui.label(format!("Saved {}", path.display()));
        }
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        if let Some(work) = &self.work {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui
                    .add_enabled(!work.stop.is_cancelled(), egui::Button::new("Pause"))
                    .clicked()
                {
                    work.stop.cancel();
                }
            });
        }
        let mut action = SiteAction::Keep;
        ui.horizontal(|ui| {
            if let Some(directory) = folder_path(&self.path) {
                let page = directory.join("files/index.html");
                if page.is_file() {
                    if ui.button("Open offline copy").clicked() {
                        action = SiteAction::Open(page);
                    }
                    if ui
                        .add_enabled(!busy, egui::Button::new("Export ZIP"))
                        .clicked()
                    {
                        self.submit(
                            queue,
                            SiteOperation::Export {
                                destination: directory.join("offline.zip"),
                                format: SiteArchive::Zip,
                            },
                        );
                    }
                    if directory.join("records").is_dir()
                        && ui
                            .add_enabled(!busy, egui::Button::new("Export WARC"))
                            .clicked()
                    {
                        self.submit(
                            queue,
                            SiteOperation::Export {
                                destination: directory.join("offline.warc"),
                                format: SiteArchive::Warc,
                            },
                        );
                    }
                }
            }
            if ui.button("Close").clicked() {
                action = SiteAction::Close;
            }
        });
        action
    }

    fn submit(&mut self, queue: &dyn DesktopConnection, operation: SiteOperation) {
        let Some(directory) = folder_path(&self.path).filter(|path| path.is_absolute()) else {
            self.error = "Enter the full path to the project directory.".into();
            return;
        };
        self.error.clear();
        self.exported = None;
        if !matches!(operation, SiteOperation::Export { .. }) {
            self.report = None;
        }
        let (updates, events) = mpsc::channel();
        let stop = CancellationToken::new();
        let command = DesktopCommand::CrawlSite {
            directory,
            operation,
            updates,
            stop: stop.clone(),
        };
        match queue.submit(command) {
            Ok(_) => self.work = Some(Work { stop, events }),
            Err(error) => self.error = error,
        }
    }

    fn poll(&mut self) {
        while let Some(work) = &self.work {
            match work.events.try_recv() {
                Ok(SiteEvent::Progress(report)) => self.report = Some(report),
                Ok(SiteEvent::Exported(path)) => {
                    self.work = None;
                    self.exported = Some(path);
                }
                Ok(SiteEvent::Finished(result)) => {
                    self.work = None;
                    match result {
                        Ok(report) => {
                            self.report = Some(report);
                            self.existing = true;
                        }
                        Err(error) => self.error = error,
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.work = None;
                    self.error = "The site grabber stopped before reporting its result.".into();
                }
            }
        }
    }
}
