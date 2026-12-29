mod grabber;
use crate::queue::{self, Action, Job, Queue, Settings, Status};
use eframe::egui::{self, Color32, RichText};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use url::Url;

const BG: Color32 = Color32::from_rgb(16, 21, 30);
const SIDE: Color32 = Color32::from_rgb(21, 28, 39);
const PANEL: Color32 = Color32::from_rgb(26, 35, 49);
const HOVER: Color32 = Color32::from_rgb(35, 51, 71);
const LINE: Color32 = Color32::from_rgb(42, 57, 75);
const TEXT: Color32 = Color32::from_rgb(237, 244, 253);
const MUTED: Color32 = Color32::from_rgb(166, 184, 204);
const ACCENT: Color32 = Color32::from_rgb(100, 228, 197);
const INK: Color32 = Color32::from_rgb(14, 41, 38);
const RED: Color32 = Color32::from_rgb(255, 173, 174);

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Active,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl Filter {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Active,
        Self::Paused,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All downloads",
            Self::Active => "In progress",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    fn contains(self, status: Status) -> bool {
        match self {
            Self::All => true,
            Self::Active => status.busy(),
            Self::Paused => status == Status::Paused,
            Self::Completed => matches!(status, Status::Completed | Status::Skipped),
            Self::Failed => matches!(status, Status::Failed | Status::NeedsRepair),
            Self::Cancelled => status == Status::Cancelled,
        }
    }
}

#[derive(Default)]
struct Access {
    login: String,
    ssh_user: String,
    ssh_host_key: String,
}

impl Access {
    fn edit(&mut self, ui: &mut egui::Ui, sftp: bool) {
        if sftp {
            ui.horizontal(|ui| {
                ui.label("SSH user");
                ui.add(egui::TextEdit::singleline(&mut self.ssh_user).desired_width(150.0));
                ui.label("Use an Ed25519 agent key");
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.ssh_host_key)
                    .desired_width(490.0)
                    .hint_text("Verified host fingerprint (SHA256:…)"),
            );
        } else {
            ui.horizontal(|ui| {
                ui.label("HTTPS login");
                ui.add(
                    egui::TextEdit::singleline(&mut self.login)
                        .desired_width(305.0)
                        .hint_text("Optional saved profile name"),
                )
                .on_hover_text("Use the name from drift login set. Never paste passwords here.");
            });
        }
    }
    fn network(&self, sftp: bool, limit: u64) -> queue::Network {
        queue::Network {
            limit,
            login: (!sftp && !self.login.trim().is_empty()).then(|| self.login.trim().to_owned()),
            ssh_user: sftp.then(|| self.ssh_user.trim().to_owned()),
            ssh_host_key: sftp.then(|| self.ssh_host_key.trim().to_owned()),
            ..Default::default()
        }
    }
}

enum Dialog {
    Add {
        links: String,
        access: Box<Access>,
        checksum: String,
        name: String,
        collision: queue::Collision,
        stream: bool,
        height: u64,
        queue_name: Option<String>,
        queue_names: Vec<String>,
        priority: u8,
        limit: u64,
        later: bool,
        folder: FolderField,
    },
    Settings {
        folder: FolderField,
        active: usize,
        connections: usize,
        watch_clipboard: bool,
        limits: queue::automation::Limits,
    },
    Cancel(Vec<String>),
    Message(String),
    CloseError(String),
}

struct FolderField {
    path: String,
    browsing: Option<(PathBuf, Vec<PathBuf>)>,
}

impl FolderField {
    fn new(path: &Path) -> Self {
        Self {
            path: path.to_string_lossy().into_owned(),
            browsing: None,
        }
    }

    fn render(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Save to").strong());
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(385.0));
            if ui.button("Browse…").clicked() {
                if self.browsing.is_some() {
                    self.browsing = None;
                } else {
                    let path = PathBuf::from(&self.path);
                    let root = if path.is_dir() { path } else { queue::home() };
                    self.browsing = Some((root.clone(), child_folders(&root)));
                }
            }
        });
        if let Some((current, entries)) = &self.browsing {
            let mut navigate = None;
            let mut chosen = false;
            egui::Frame::new().fill(BG).inner_margin(9).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(current.parent().is_some(), egui::Button::new("Up"))
                        .clicked()
                    {
                        navigate = current.parent().map(Path::to_path_buf);
                    }
                    ui.add(egui::Label::new(current.display().to_string()).truncate());
                });
                egui::ScrollArea::vertical()
                    .id_salt("folders")
                    .max_height(120.0)
                    .show(ui, |ui| {
                        for path in entries {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            if ui.selectable_label(false, name).clicked() {
                                navigate = Some(path.clone());
                            }
                        }
                    });
                if ui.button("Use this folder").clicked() {
                    self.path = current.to_string_lossy().into_owned();
                    chosen = true;
                }
            });
            if chosen {
                self.browsing = None;
            } else if let Some(path) = navigate {
                self.browsing = Some((path.clone(), child_folders(&path)));
            }
        }
    }
}

fn child_folders(path: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && !path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .starts_with('.')
        })
        .collect();
    folders.sort_unstable();
    folders
}

pub struct Drift {
    grabber: grabber::Grabber,
    cli: Option<drift_cli::Server>,
    browser: Option<crate::browser::Bridge>,
    clipboard: crate::clipboard::Clipboard,
    queue: Result<Queue, String>,
    events: Option<queue::Events>,
    pending: Option<queue::Reply>,
    shutdown: Option<queue::Reply>,
    filter: Filter,
    wildcard: [String; 2],
    queue_filter: Option<String>,
    search: String,
    sort: Option<(usize, bool)>,
    selection: HashSet<String>,
    dialog: Option<Dialog>,
    form_error: String,
    focus_links: bool,
    closing: bool,
    ready_to_close: bool,
}

impl Drift {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = BG;
        visuals.window_fill = PANEL;
        visuals.extreme_bg_color = BG;
        visuals.override_text_color = Some(TEXT);
        visuals.widgets.inactive.bg_fill = PANEL;
        visuals.widgets.inactive.weak_bg_fill = PANEL;
        visuals.widgets.hovered.bg_fill = HOVER;
        visuals.widgets.hovered.weak_bg_fill = HOVER;
        visuals.selection.bg_fill = HOVER;
        ctx.set_visuals(visuals);
        let directory = queue::data_dir();
        let queue = Queue::open(&directory).map_err(|error| error.to_string());
        let events = queue.as_ref().ok().map(|queue| {
            let ctx = ctx.clone();
            queue.subscribe(move || ctx.request_repaint())
        });
        let watch_clipboard = queue
            .as_ref()
            .is_ok_and(|queue| queue.snapshot().1.watch_clipboard);
        let clipboard_ctx = ctx.clone();
        let clipboard = crate::clipboard::Clipboard::start(watch_clipboard, move || {
            clipboard_ctx.request_repaint()
        });
        let browser = queue.as_ref().ok().and_then(|queue| {
            let ctx = ctx.clone();
            match crate::browser::Bridge::start(&directory, queue.clone(), move || {
                ctx.request_repaint()
            }) {
                Ok(bridge) => Some(bridge),
                Err(error) => {
                    eprintln!("Drift browser integration: {error}");
                    None
                }
            }
        });
        let cli = queue.as_ref().ok().and_then(|queue| {
            let ctx = ctx.clone();
            drift_cli::Server::start(&directory, queue.clone(), move || ctx.request_repaint())
                .map_err(|e| eprintln!("CLI server: {e}"))
                .ok()
        });
        let grabber = grabber::Grabber::new(
            &events
                .as_ref()
                .map(|e| e.borrow().settings.folder.clone())
                .unwrap_or_else(queue::home),
        );
        Self {
            grabber,
            cli,
            browser,
            clipboard,
            queue,
            events,
            pending: None,
            shutdown: None,
            filter: Filter::All,
            wildcard: ["1".into(), "10".into()],
            queue_filter: None,
            search: String::new(),
            sort: None,
            selection: HashSet::new(),
            dialog: None,
            form_error: String::new(),
            focus_links: false,
            closing: false,
            ready_to_close: false,
        }
    }

    fn add_dialog(&mut self, settings: &Settings, links: String) {
        self.dialog = Some(Dialog::Add {
            links,
            access: Default::default(),
            checksum: String::new(),
            name: String::new(),
            collision: Default::default(),
            stream: false,
            height: 0,
            queue_names: std::iter::once("Main".to_string())
                .chain(settings.automation.queues.keys().cloned())
                .collect(),
            queue_name: self.queue_filter.clone(),
            priority: 0,
            limit: 0,
            later: false,
            folder: FolderField::new(&settings.folder),
        });
        self.form_error.clear();
        self.focus_links = true;
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, jobs: &[Job], settings: &Settings) {
        egui::Panel::left("library")
            .resizable(false)
            .exact_size(192.0)
            .frame(egui::Frame::new().fill(SIDE).inner_margin(16))
            .show(ui, |ui| {
                ui.add_space(9.0);
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 7, ACCENT);
                    let p = rect.min;
                    ui.painter().line(
                        vec![
                            p + egui::vec2(18.0, 8.0),
                            p + egui::vec2(18.0, 21.0),
                            p + egui::vec2(12.0, 15.0),
                            p + egui::vec2(18.0, 21.0),
                            p + egui::vec2(24.0, 15.0),
                        ],
                        (2.0, INK),
                    );
                    ui.painter().line(
                        vec![
                            p + egui::vec2(10.0, 23.0),
                            p + egui::vec2(10.0, 28.0),
                            p + egui::vec2(26.0, 28.0),
                            p + egui::vec2(26.0, 23.0),
                        ],
                        (2.0, INK),
                    );
                    ui.label(RichText::new("Drift").size(28.0).strong());
                });
                ui.add_space(28.0);
                ui.label(RichText::new("LIBRARY").size(11.0).strong().color(MUTED));
                ui.add_space(7.0);
                if !settings.automation.queues.is_empty() {
                    let previous = self.queue_filter.clone();
                    egui::ComboBox::from_id_salt("queue-filter")
                        .width(ui.available_width())
                        .selected_text(self.queue_filter.as_deref().unwrap_or("All queues"))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.queue_filter, None, "All queues");
                            for name in std::iter::once("Main")
                                .chain(settings.automation.queues.keys().map(String::as_str))
                            {
                                ui.selectable_value(
                                    &mut self.queue_filter,
                                    Some(name.to_string()),
                                    name,
                                );
                            }
                        });
                    if previous != self.queue_filter {
                        self.selection.clear();
                    }
                } else {
                    self.queue_filter = None;
                }
                for filter in Filter::ALL {
                    let count = jobs
                        .iter()
                        .filter(|job| {
                            filter.contains(job.status)
                                && self.queue_filter.as_ref().is_none_or(|q| job.queue() == q)
                        })
                        .count();
                    let selected = self.filter == filter;
                    let title = RichText::new(format!("{}    {count}", filter.label()))
                        .color(if selected { ACCENT } else { MUTED });
                    if ui
                        .add_sized(
                            [ui.available_width(), 33.0],
                            egui::Button::selectable(selected, title),
                        )
                        .clicked()
                    {
                        self.filter = filter;
                        self.selection.clear();
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    let shortcut = if cfg!(target_os = "macos") {
                        "⌘L"
                    } else {
                        "Ctrl+L"
                    };
                    ui.label(
                        RichText::new(format!("{shortcut}  Add links"))
                            .size(12.0)
                            .color(MUTED),
                    );
                    ui.add_space(7.0);
                    let title = if self.grabber.running() {
                        "Site grabber • Active"
                    } else {
                        "Site grabber"
                    };
                    if ui
                        .add_enabled(!self.closing, egui::Button::new(title))
                        .clicked()
                    {
                        self.grabber.open = true;
                    }
                    if ui
                        .add_enabled(!self.closing, egui::Button::new("Settings"))
                        .clicked()
                    {
                        self.form_error.clear();
                        self.dialog = Some(Dialog::Settings {
                            folder: FolderField::new(&settings.folder),
                            active: settings.active,
                            connections: settings.connections,
                            watch_clipboard: settings.watch_clipboard,
                            limits: settings.automation.limits,
                        });
                    }
                });
            });
    }

    fn main_panel(
        &mut self,
        ui: &mut egui::Ui,
        jobs: &[Job],
        settings: &Settings,
        save_error: &str,
        queue: &Queue,
    ) {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(22))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(RichText::new(self.filter.label()).size(29.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!self.closing, primary("+ Add download"))
                            .clicked()
                        {
                            self.add_dialog(settings, String::new());
                        }
                        let search = ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .id(egui::Id::unique("history-search"))
                                .desired_width(185.0)
                                .hint_text("Search files and sites"),
                        );
                        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                            search.request_focus();
                        }
                        if search.changed() {
                            self.selection.clear();
                        }
                    });
                });
                if !self.closing
                    && self.dialog.is_none()
                    && let Some(links) = self.clipboard.links()
                {
                    ui.horizontal(|ui| {
                        let caption = if links.lines().count() == 1 {
                            "Link copied to clipboard".into()
                        } else {
                            format!("{} links copied to clipboard", links.lines().count())
                        };
                        ui.label(RichText::new(caption).color(ACCENT));
                        if ui.button("Review links").clicked() {
                            self.clipboard.dismiss();
                            self.add_dialog(settings, links);
                        }
                        if ui.button("Dismiss").clicked() {
                            self.clipboard.dismiss();
                        }
                    });
                }
                ui.add_space(18.0);
                let downloading: Vec<_> = jobs
                    .iter()
                    .filter(|job| job.status == Status::Downloading)
                    .collect();
                let rate = downloading.iter().map(|job| job.rate).sum::<f64>();
                let completed = jobs
                    .iter()
                    .filter(|job| job.status == Status::Completed)
                    .count();
                ui.columns(3, |tiles| {
                    stat(
                        &mut tiles[0],
                        "Downloading",
                        &downloading.len().to_string(),
                        TEXT,
                    );
                    stat(
                        &mut tiles[1],
                        "Combined speed",
                        &format!("{}/s", bytes(rate)),
                        ACCENT,
                    );
                    stat(&mut tiles[2], "Completed", &completed.to_string(), TEXT);
                });
                ui.add_space(16.0);

                let query = self.search.trim().to_lowercase();
                let mut visible: Vec<_> = jobs
                    .iter()
                    .rev()
                    .filter(|job| {
                        self.filter.contains(job.status)
                            && self.queue_filter.as_ref().is_none_or(|q| job.queue() == q)
                    })
                    .filter(|job| {
                        query.is_empty()
                            || job.name.to_lowercase().contains(&query)
                            || job
                                .url
                                .split(['?', '#'])
                                .next()
                                .unwrap_or_default()
                                .to_lowercase()
                                .contains(&query)
                    })
                    .collect();
                if let Some((column, reverse)) = self.sort {
                    let progress = |j: &Job| j.received as f64 / j.total.unwrap_or(0).max(1) as f64;
                    let time_left = |j: &Job| {
                        if j.rate > 0.0 {
                            j.total.unwrap_or(u64::MAX).saturating_sub(j.received) as f64 / j.rate
                        } else {
                            f64::INFINITY
                        }
                    };
                    visible.sort_by(|a, b| {
                        let order = match column {
                            0 => a.name.cmp(&b.name),
                            1 => a.status.label().cmp(b.status.label()),
                            2 => progress(a).total_cmp(&progress(b)),
                            3 => a.total.cmp(&b.total),
                            4 => a.rate.total_cmp(&b.rate),
                            _ => time_left(a).total_cmp(&time_left(b)),
                        };
                        if reverse { order.reverse() } else { order }
                    });
                }
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(egui::Stroke::new(1.0, LINE))
                    .corner_radius(6)
                    .show(ui, |ui| {
                        let height = (ui.available_height() - 65.0).max(110.0);
                        let width = ui.available_width();
                        ui.set_min_size(egui::vec2(width, height));
                        let columns = [(width - 482.0).max(130.0), 91.0, 113.0, 69.0, 92.0, 68.0];
                        egui::Frame::new()
                            .fill(SIDE)
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                row(ui, &columns, |ui, index, size| {
                                    let name = [
                                        "File",
                                        "Status",
                                        "Progress",
                                        "Size",
                                        "Speed",
                                        "Time left",
                                    ][index];
                                    let title = match self.sort {
                                        Some((column, desc)) if column == index => {
                                            format!("{name} {}", if desc { "↓" } else { "↑" })
                                        }
                                        _ => name.to_string(),
                                    };
                                    if ui
                                        .add_sized(
                                            size,
                                            egui::Button::new(
                                                RichText::new(title).color(MUTED).strong(),
                                            )
                                            .frame(false)
                                            .truncate(),
                                        )
                                        .clicked()
                                    {
                                        self.sort = match self.sort {
                                            Some((column, true)) if column == index => None,
                                            Some((column, false)) if column == index => {
                                                Some((index, true))
                                            }
                                            _ => Some((index, false)),
                                        };
                                    }
                                });
                            });
                        if visible.is_empty() {
                            ui.add_space(((height - 99.0) / 2.0).max(3.0));
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(if jobs.is_empty() {
                                        "No downloads yet"
                                    } else {
                                        "No downloads in this view"
                                    })
                                    .size(20.0)
                                    .strong(),
                                );
                                if jobs.is_empty() {
                                    ui.label(
                                        RichText::new("Add a direct link to start downloading.")
                                            .color(MUTED),
                                    );
                                }
                            });
                        } else {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .max_height(height - 40.0)
                                .show_rows(ui, 35.0, visible.len(), |ui, rows| {
                                    for job in &visible[rows] {
                                        let selected = self.selection.contains(&job.id);
                                        let fill = if selected { HOVER } else { PANEL };
                                        egui::Frame::new()
                                            .fill(fill)
                                            .inner_margin(egui::Margin::symmetric(8, 4))
                                            .show(ui, |ui| {
                                                row(ui, &columns, |ui, index, size| {
                                                    if index == 0 {
                                                        let response = ui.add_sized(
                                                            size,
                                                            egui::Button::selectable(
                                                                selected, &job.name,
                                                            )
                                                            .truncate(),
                                                        );
                                                        if response.double_clicked()
                                                            && job.status == Status::Completed
                                                        {
                                                            self.open_path(Path::new(&job.path));
                                                        } else if response.clicked() {
                                                            if ui.input(|input| {
                                                                input.modifiers.command
                                                            }) {
                                                                if !self.selection.remove(&job.id) {
                                                                    self.selection
                                                                        .insert(job.id.clone());
                                                                }
                                                            } else {
                                                                self.selection.clear();
                                                                self.selection
                                                                    .insert(job.id.clone());
                                                            }
                                                        }
                                                        response.on_hover_text(&job.name);
                                                        return;
                                                    }
                                                    if index == 2 {
                                                        if let Some(total) =
                                                            job.total.filter(|total| *total != 0)
                                                        {
                                                            ui.add_sized(
                                                                size,
                                                                egui::ProgressBar::new(
                                                                    (job.received as f64
                                                                        / total as f64)
                                                                        .min(1.0)
                                                                        as f32,
                                                                )
                                                                .show_percentage()
                                                                .fill(ACCENT),
                                                            );
                                                        } else {
                                                            let text = if job.status
                                                                == Status::Completed
                                                            {
                                                                "100%".into()
                                                            } else {
                                                                bytes(job.received as f64)
                                                            };
                                                            ui.add_sized(
                                                                size,
                                                                egui::Label::new(text).truncate(),
                                                            );
                                                        }
                                                        return;
                                                    }
                                                    let (value, color) = match index {
                                                        1 => (
                                                            job.status.label().to_owned(),
                                                            status_color(job.status),
                                                        ),
                                                        3 => (
                                                            job.total.map_or_else(
                                                                || "—".into(),
                                                                |size| bytes(size as f64),
                                                            ),
                                                            MUTED,
                                                        ),
                                                        4 if job.rate > 0.0 => {
                                                            (format!("{}/s", bytes(job.rate)), TEXT)
                                                        }
                                                        5 => (eta(job), MUTED),
                                                        _ => ("—".into(), MUTED),
                                                    };
                                                    ui.add_sized(
                                                        size,
                                                        egui::Label::new(
                                                            RichText::new(value)
                                                                .size(12.0)
                                                                .color(color),
                                                        )
                                                        .truncate(),
                                                    );
                                                });
                                            });
                                    }
                                });
                        }
                    });
                ui.add_space(8.0);
                let selected: Vec<_> = visible
                    .into_iter()
                    .filter(|job| self.selection.contains(&job.id))
                    .collect();
                let statuses = |status| selected.iter().any(|job| job.status == status);
                let stable = !self.closing;
                let ids = || {
                    selected
                        .iter()
                        .map(|job| job.id.clone())
                        .collect::<Vec<_>>()
                };
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            stable && (statuses(Status::Queued) || statuses(Status::Downloading)),
                            egui::Button::new("Pause"),
                        )
                        .clicked()
                    {
                        self.act(queue, &ids(), Action::Pause);
                    }
                    if ui
                        .add_enabled(
                            stable
                                && (statuses(Status::Paused)
                                    || statuses(Status::Failed)
                                    || statuses(Status::Cancelled)),
                            egui::Button::new("Resume / Retry"),
                        )
                        .clicked()
                    {
                        self.act(queue, &ids(), Action::Resume);
                    }
                    let cancellable = [
                        Status::Queued,
                        Status::Downloading,
                        Status::Pausing,
                        Status::Paused,
                        Status::Failed,
                        Status::NeedsRepair,
                    ]
                    .into_iter()
                    .any(statuses);
                    if ui
                        .add_enabled(stable && cancellable, egui::Button::new("Cancel"))
                        .clicked()
                    {
                        self.dialog = Some(Dialog::Cancel(ids()));
                    }
                    if ui
                        .add_enabled(
                            stable && selected.len() == 1 && statuses(Status::Completed),
                            egui::Button::new("Open file"),
                        )
                        .clicked()
                    {
                        self.open_path(Path::new(&selected[0].path));
                    }
                    if ui
                        .add_enabled(
                            stable && selected.len() == 1,
                            egui::Button::new("Open folder"),
                        )
                        .clicked()
                    {
                        self.open_path(&selected[0].folder);
                    }
                    if ui
                        .add_enabled(
                            stable && selected.iter().any(|job| !job.status.busy()),
                            egui::Button::new("Remove"),
                        )
                        .clicked()
                    {
                        self.act(queue, &ids(), Action::Remove);
                    }
                });

                ui.add_space(5.0);
                let detail = if !save_error.is_empty() {
                    save_error.to_owned()
                } else if self.closing {
                    "Pausing transfers before closing…".into()
                } else if let [job] = selected.as_slice() {
                    if job.error.is_empty() {
                        let host = Url::parse(&job.url)
                            .ok()
                            .and_then(|url| url.host_str().map(str::to_owned))
                            .unwrap_or_default();
                        let path = if job.path.is_empty() {
                            job.folder.display().to_string()
                        } else {
                            job.path.clone()
                        };
                        format!(
                            "{host}   ·   {} received   ·   {path}",
                            bytes(job.received as f64)
                        )
                    } else {
                        job.error.clone()
                    }
                } else if selected.len() > 1 {
                    format!("{} downloads selected", selected.len())
                } else {
                    format!("Download folder   {}", settings.folder.display())
                };
                ui.add(egui::Label::new(RichText::new(&detail).size(12.0).color(MUTED)).truncate())
                    .on_hover_text(detail);
            });
    }

    fn act(&mut self, queue: &Queue, ids: &[String], action: Action) {
        self.pending = Some(queue.request_action(ids.to_vec(), action));
    }

    fn poll_command(&mut self, ctx: &egui::Context) {
        use std::sync::mpsc::TryRecvError;
        let Some(reply) = self.pending.take() else {
            return;
        };
        match reply.try_recv() {
            Err(TryRecvError::Empty) => {
                self.pending = Some(reply);
                ctx.request_repaint_after(Duration::from_millis(30));
            }
            Err(TryRecvError::Disconnected) => {
                self.dialog = Some(Dialog::Message("Engine stopped".into()))
            }
            Ok(Err(error)) => {
                if matches!(
                    self.dialog,
                    Some(Dialog::Add { .. } | Dialog::Settings { .. })
                ) {
                    self.form_error = error;
                } else {
                    self.dialog = Some(Dialog::Message(error));
                }
            }
            Ok(Ok(())) => match self.dialog.take() {
                Some(Dialog::Add { .. }) => {
                    self.clipboard.dismiss();
                    self.filter = Filter::All;
                    self.queue_filter = None;
                    self.search.clear();
                    self.selection.clear();
                }
                Some(Dialog::Settings {
                    watch_clipboard, ..
                }) => self.clipboard.set_enabled(watch_clipboard),
                _ => (),
            },
        }
    }

    fn close(&mut self, ctx: &egui::Context, queue: Queue) {
        use std::sync::mpsc::TryRecvError;
        if self.shutdown.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.shutdown = Some(rx);
            let servers = (self.cli.take(), self.browser.take());
            std::thread::spawn(move || {
                queue.begin_close();
                drop(servers);
                let result = loop {
                    match queue.finish_close() {
                        Ok(true) => break Ok(()),
                        Ok(false) => std::thread::sleep(Duration::from_millis(50)),
                        Err(e) => break Err(e.to_string()),
                    }
                };
                let _ = tx.send(result);
            });
        }
        let result = match self.shutdown.as_ref().unwrap().try_recv() {
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
            Err(TryRecvError::Disconnected) => Err("Engine stopped".to_owned()),
            Ok(result) => result,
        };
        self.shutdown = None;
        match result {
            Ok(()) => {
                self.ready_to_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(e) => self.dialog = Some(Dialog::CloseError(e)),
        }
    }

    fn open_path(&mut self, path: &Path) {
        let command = if cfg!(target_os = "windows") {
            "explorer.exe"
        } else if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let result = if path.exists() {
            Command::new(command).arg(path).spawn().map(|_| ())
        } else {
            Err(std::io::Error::other(
                "This file or folder is no longer at its saved location.",
            ))
        };
        if let Err(error) = result {
            self.dialog = Some(Dialog::Message(error.to_string()));
        }
    }

    fn show_dialog(&mut self, ctx: &egui::Context, queue: &Queue, default_folder: &Path) {
        if self.pending.is_some() {
            egui::Modal::new(egui::Id::unique("drift-wait")).show(ctx, |ui| {
                ui.spinner();
                ui.label("Saving changes…");
            });
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut keep = true;
        let is_close_error = matches!(dialog, Dialog::CloseError(_));
        let modal = egui::Modal::new(egui::Id::unique("drift-dialog")).show(ctx, |ui| {
            ui.set_width(510.0);
            match &mut dialog {
                Dialog::Add {
                    links,
                    access,
                    folder,
                    checksum,
                    name,
                    collision,
                    stream,
                    height,
                    queue_name,
                    queue_names,
                    priority,
                    limit,
                    later,
                } => {
                    ui.heading("Download links");
                    ui.label(
                        RichText::new("Paste one file or YouTube video link per line.")
                            .color(MUTED),
                    );
                    let entry = ui.add(
                        egui::TextEdit::multiline(links)
                            .desired_rows(6)
                            .desired_width(490.0),
                    );
                    if std::mem::take(&mut self.focus_links) {
                        entry.request_focus();
                    }
                    if ui.button("Paste from clipboard").clicked() {
                        entry.request_focus();
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                    }
                    ui.horizontal(|ui| {
                        if links.contains('*') {
                            ui.label("* from");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.wildcard[0])
                                    .desired_width(50.0),
                            );
                            ui.label("to");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.wildcard[1])
                                    .desired_width(50.0),
                            );
                        }
                        if ui
                            .button("Expand batch")
                            .on_hover_text(
                                "Preview [001-100], [a-z], {1..12} or * in the link list",
                            )
                            .clicked()
                        {
                            match queue::batch::expand(
                                links,
                                Some((&self.wildcard[0], &self.wildcard[1])),
                            ) {
                                Ok(items) => {
                                    *links = items.join("\n");
                                    self.form_error.clear();
                                }
                                Err(e) => self.form_error = e.to_string(),
                            }
                        }
                        ui.label(format!(
                            "{} links",
                            links.lines().filter(|l| !l.trim().is_empty()).count()
                        ));
                    });
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        use queue::Collision;
                        ui.add(
                            egui::TextEdit::singleline(name)
                                .desired_width(265.0)
                                .hint_text("Filename for a single download"),
                        );
                        egui::ComboBox::from_id_salt("collision")
                            .selected_text(match collision {
                                Collision::Number => "Number duplicates",
                                Collision::Skip => "Skip duplicates",
                                Collision::Replace => "Replace existing file",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    collision,
                                    Collision::Number,
                                    "Number duplicates",
                                );
                                ui.selectable_value(collision, Collision::Skip, "Skip duplicates");
                                ui.selectable_value(
                                    collision,
                                    Collision::Replace,
                                    "Replace existing file",
                                );
                            });
                    });
                    if *collision == queue::Collision::Replace {
                        ui.colored_label(
                            RED,
                            "The named file will be replaced after a successful download.",
                        );
                    }
                    ui.add(
                        egui::TextEdit::singleline(checksum)
                            .desired_width(490.0)
                            .hint_text("Optional checksum for one file, e.g. sha256:…"),
                    );
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("route")
                            .selected_text(queue_name.as_deref().unwrap_or("Automatic"))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(queue_name, None, "Automatic");
                                for name in queue_names.iter() {
                                    ui.selectable_value(queue_name, Some(name.clone()), name);
                                }
                            });
                        ui.label("Priority");
                        ui.add(egui::DragValue::new(priority).range(0..=10));
                        ui.label("Limit");
                        ui.add(
                            egui::DragValue::new(limit)
                                .range(0..=1048576)
                                .suffix(" KiB/s"),
                        )
                        .on_hover_text("0 for unlimited");
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(stream, "Capture HLS or DASH (FFmpeg)");
                        if *stream {
                            ui.label("Max height");
                            ui.add(egui::DragValue::new(height).range(0..=16384))
                                .on_hover_text("0 for highest quality");
                        }
                    });
                    let sftp=links.lines().any(|url|url.trim_start().get(..7).is_some_and(|s|s.eq_ignore_ascii_case("sftp://")));
                    access.edit(ui,sftp);
                    ui.checkbox(later, "Save paused for later");
                    folder.render(ui);
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui
                            .add(primary(if *later {
                                "Save downloads"
                            } else {
                                "Start downloads"
                            }))
                            .clicked()
                        {
                            let options = queue::JobOptions {
                                collision: *collision,
                                name: (!name.is_empty()).then(|| name.clone()),
                                stream: *stream,
                                max_height: (*height > 0).then_some(*height),
                                queue: queue_name.clone(),
                                priority: *priority,
                                network: access.network(sftp,*limit * 1024),
                                explicit_folder: Path::new(folder.path.trim()) != default_folder,
                                checksum: (!checksum.trim().is_empty())
                                    .then(|| checksum.trim().to_ascii_lowercase()),
                                ..Default::default()
                            };
                            self.pending = Some(queue.request_add(
                                links.clone(),
                                PathBuf::from(folder.path.trim()),
                                *later,
                                options,
                            ));
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Settings {
                    folder,
                    active,
                    connections,
                    watch_clipboard,
                    limits,
                } => {
                    ui.heading("Settings");
                    folder.render(ui);
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        ui.label("Simultaneous downloads");
                        ui.add(egui::DragValue::new(active).range(1..=5));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Connections per file");
                        ui.add(egui::DragValue::new(connections).range(1..=32));
                    });
                    ui.checkbox(watch_clipboard, "Detect links on the clipboard");
                    ui.separator();
                    ui.strong("Shared limits");
                    ui.label("Pause active jobs before changing these limits. A speed of 0 is unlimited.");
                    egui::Grid::new("shared-limits").spacing([20.0,6.0]).show(ui,|ui|{
                        ui.label("Scope");
                        ui.label("Connections");
                        ui.label("Speed (KiB/s)");
                        ui.end_row();
                        ui.label("All downloads");
                        ui.add(egui::DragValue::new(&mut limits.global_connections).range(1..=128));
                        ui.add(egui::DragValue::new(&mut limits.global_kib).range(0..=1_048_576));
                        ui.end_row();
                        ui.label("Per origin");
                        ui.add(egui::DragValue::new(&mut limits.host_connections).range(1..=32));
                        ui.add(egui::DragValue::new(&mut limits.host_kib).range(0..=1_048_576));
                        ui.end_row();
                    });
                    if let Some(events)=&self.events {
                        let event=events.borrow();
                        let profiles=&event.settings.automation.rate_profiles;
                        if !profiles.is_empty() {
                            let active=queue::automation::scheduled_rate(profiles,queue::automation::now(),limits.global_kib);
                            let label=if active==0 {"Unlimited".into()} else {format!("{active} KiB/s")};
                            ui.label(format!("Global speed with schedules applied · {label}"));
                        }
                    }
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui.add(primary("Save settings")).clicked() {
                            self.pending = Some(queue.request_settings(
                                PathBuf::from(folder.path.trim()),
                                *active,
                                *connections,
                                *watch_clipboard,
                                *limits,
                            ));
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Cancel(ids) => {
                    ui.heading("Cancel downloads?");
                    ui.label("Drift will delete partial data for the selected downloads.");
                    ui.horizontal(|ui| {
                        if ui.add(primary("Cancel downloads")).clicked() {
                            self.act(queue, ids, Action::Cancel);
                            keep = false;
                        }
                        if ui.button("Keep downloads").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Message(message) => {
                    ui.heading("Drift");
                    ui.label(&*message);
                    if ui.button("OK").clicked() {
                        keep = false;
                    }
                }
                Dialog::CloseError(message) => {
                    ui.heading("Could not save the queue");
                    ui.label(&*message);
                    ui.horizontal(|ui| {
                        if ui.button("Retry").clicked() {
                            keep = false;
                        }
                        if ui.button("Close Drift").clicked() {
                            keep = false;
                            self.ready_to_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
            }
        });
        if keep && (self.pending.is_some() || is_close_error || !modal.should_close()) {
            self.dialog = Some(dialog);
        }
    }
}

impl eframe::App for Drift {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let queue = match &self.queue {
            Ok(queue) => queue.clone(),
            Err(error) => {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.heading("Could not open Drift");
                    ui.label(error);
                });
                return;
            }
        };
        self.poll_command(&ctx);
        let event = self.events.as_ref().unwrap().borrow().clone();
        let settings = &event.settings;
        let jobs = &event.jobs;
        if ctx.input(|input| input.viewport().close_requested()) && !self.ready_to_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.closing {
                self.closing = true;
                self.grabber.pause();
                self.dialog = None;
            }
        }
        if self.dialog.is_none() && self.pending.is_none() {
            if self.closing && !self.ready_to_close {
                self.close(&ctx, queue.clone());
            } else if !self.closing {
                let paste = (!ctx.memory(|m| m.has_focus(egui::Id::unique("history-search"))))
                    .then(|| {
                        ctx.input_mut(|input| {
                            let index = input
                                .events
                                .iter()
                                .position(|event| matches!(event, egui::Event::Paste(_)))?;
                            match input.events.remove(index) {
                                egui::Event::Paste(text) => Some(text),
                                _ => None,
                            }
                        })
                    })
                    .flatten();
                if let Some(text) = paste
                    && let Some(links) = crate::clipboard::links_in(&text)
                {
                    self.clipboard.dismiss();
                    self.add_dialog(settings, links);
                } else if ctx
                    .input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::L))
                {
                    self.add_dialog(settings, String::new());
                }
            }
        }
        if self.pending.is_some() || self.closing && self.dialog.is_none() {
            ui.disable();
        }
        self.sidebar(ui, jobs, settings);
        self.main_panel(ui, jobs, settings, &event.error, &queue);
        if !self.closing
            && let Some(path) = self.grabber.render(&ctx)
            && path.is_dir()
        {
            self.open_path(&path);
        }
        self.show_dialog(&ctx, &queue, &settings.folder);
        if let Some(job) = jobs.iter().find(|j| j.storage_paused) {
            egui::Area::new(egui::Id::unique("storage-warning"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -36.0])
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.colored_label(RED, &job.error);
                        ui.label("Drift checks for space every 30 seconds.");
                    });
                });
        }
        if self.closing || jobs.iter().any(|job| job.status.busy()) {
            ctx.request_repaint_after(Duration::from_millis(220));
        }
    }
}

fn row(
    ui: &mut egui::Ui,
    columns: &[f32; 6],
    mut cell: impl FnMut(&mut egui::Ui, usize, egui::Vec2),
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (index, width) in columns.iter().enumerate() {
            ui.allocate_ui_with_layout(
                egui::vec2(*width, 27.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    cell(ui, index, egui::vec2(*width, 25.0));
                },
            );
        }
    });
}

fn primary(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(INK).strong())
        .fill(ACCENT)
        .min_size(egui::vec2(127.0, 30.0))
}

fn stat(ui: &mut egui::Ui, title: &str, value: &str, color: Color32) {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(PANEL)
        .stroke(egui::Stroke::new(1.0, LINE))
        .corner_radius(6)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width((width - 26.0).max(35.0));
            ui.label(RichText::new(title).color(MUTED));
            ui.label(RichText::new(value).size(23.0).color(color).strong());
        });
}

fn error_text(ui: &mut egui::Ui, error: &str) {
    ui.add_space(8.0);
    if !error.is_empty() {
        ui.label(RichText::new(error).color(RED));
    }
}

fn status_color(status: Status) -> Color32 {
    match status {
        Status::Downloading => Color32::from_rgb(141, 187, 255),
        Status::Completed => ACCENT,
        Status::Paused => Color32::from_rgb(255, 210, 154),
        Status::Failed | Status::NeedsRepair => RED,
        _ => MUTED,
    }
}

fn bytes(mut size: f64) -> String {
    for (index, unit) in ["B", "KiB", "MiB", "GiB", "TiB"].into_iter().enumerate() {
        if size < 1024.0 || index == 4 {
            return if index == 0 {
                format!("{size:.0} {unit}")
            } else {
                format!("{size:.1} {unit}")
            };
        }
        size /= 1024.0;
    }
    unreachable!()
}

fn eta(job: &Job) -> String {
    let Some(total) = job.total.filter(|_| job.rate > 0.0) else {
        return "—".into();
    };
    let seconds = (total.saturating_sub(job.received) as f64 / job.rate).round() as u64;
    if seconds >= 3600 {
        format!("{}h {}m", seconds / 3600, seconds / 60 % 60)
    } else if seconds >= 60 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}
