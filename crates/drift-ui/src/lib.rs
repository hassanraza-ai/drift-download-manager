use drift_core::schedule::{
    self, CalendarSchedule, CompletionAction, MissedPolicy, Schedule, ScheduleAction,
    ScheduleRequest, ScheduleTarget,
};
mod appearance;
mod clipboard;
mod clipboard_settings;
mod download_table;
mod properties;
mod queue_file;
mod sftp;
mod site;
mod startup;

use drift_core::{
    Action, CategoryRule, CollisionPolicy, ConnectionLimits, DownloadQueue, EngineSnapshot, Job,
    MAX_CONNECTIONS_PER_FILE, MAX_CONNECTIONS_PER_HOST, MAX_GLOBAL_CONNECTIONS, Settings, Status,
    WebDavResource,
    appearance::{Appearance, Density},
    bandwidth::{BandwidthProfile, MAX_KIB, MAX_PROFILES},
    deep_link::OpenRequest,
    table::Column,
};
use drift_core::{
    batch::{self, ProbeResult, Wildcard},
    proxy::ProxySettings,
};
use drift_ipc::desktop::{
    BatchProbeUpdates, CommandReply, DesktopCommand, DesktopConnection, EngineUpdates,
    UpdateStatus, WebDavReceiveError, WebDavUpdates, batch_probe_channel, webdav_channel,
};
use eframe::egui::{self, Color32, RichText};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, mpsc::TryRecvError},
    time::{Duration, Instant},
};
use url::Url;

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Active,
    Paused,
    Completed,
    Failed,
    Cancelled,
    Skipped,
}

impl Filter {
    const ALL: [Self; 7] = [
        Self::All,
        Self::Active,
        Self::Paused,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
        Self::Skipped,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All downloads",
            Self::Active => "In progress",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Skipped => "Skipped",
        }
    }

    fn contains(self, status: Status) -> bool {
        match self {
            Self::All => true,
            Self::Active => status.busy(),
            Self::Paused => status == Status::Paused,
            Self::Completed => status == Status::Completed,
            Self::Failed => status == Status::Failed,
            Self::Cancelled => status == Status::Cancelled,
            Self::Skipped => status == Status::Skipped,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
        }
    }
}

enum Dialog {
    Add {
        links: String,
        queue: Option<String>,
        checksum: String,
        video_height: Option<u16>,
        mirrors: String,
        folder: FolderField,
        later: bool,
    },
    QueueFile(Box<queue_file::Form>),
    Properties(Box<properties::Form>),
    Batch {
        pattern: String,
        queue: Option<String>,
        wildcard: Wildcard,
        preview: Vec<String>,
        results: Vec<Option<ProbeResult>>,
        probing: Option<(BatchProbeUpdates, CommandReply)>,
        folder: FolderField,
    },
    RefreshAddress {
        id: String,
        address: String,
    },
    JobSpeed {
        id: String,
        name: String,
        limit: u64,
    },
    SiteGrabber(Box<site::SiteDialog>),
    SftpHost(sftp::HostDialog),
    SiteLogin {
        address: String,
        username: String,
        password: zeroize::Zeroizing<String>,
    },
    SiteHeaders {
        address: String,
        headers: zeroize::Zeroizing<String>,
        reveal: bool,
    },
    RemoteDirectory {
        address: String,
        resources: Vec<WebDavResource>,
        selected: HashSet<usize>,
        loading: Option<WebDavUpdates>,
        folder: FolderField,
        queue: Option<String>,
    },
    Settings {
        folder: FolderField,
        active: usize,
        connections: usize,
        connection_limits: ConnectionLimits,
        proxy: ProxySettings,
        bandwidth_kib: u64,
        bandwidth_profiles: Vec<BandwidthProfile>,
        collision_policy: CollisionPolicy,
        watch_clipboard: bool,
        clipboard_rules: clipboard_settings::Form,
        desktop_notifications: bool,
        appearance: Appearance,
        login_startup: startup::LoginStartup,
    },
    QueueSettings {
        name: String,
        new: bool,
        folder: FolderField,
        active: usize,
    },
    Categories {
        queues: Vec<DownloadQueue>,
        rules: Vec<CategoryRule>,
        selected: Option<usize>,
        name: String,
        extensions: String,
        folder: FolderField,
        queue_id: String,
    },
    Schedules {
        queues: Vec<DownloadQueue>,
        existing: Vec<Schedule>,
        name: String,
        queue_id: String,
        job: Option<(String, String)>,
        all_queues: bool,
        action: ScheduleAction,
        delay: u64,
        repeat: u64,
        calendar: Option<CalendarSchedule>,
        on_missed: MissedPolicy,
        after: CompletionAction,
        confirm_close: bool,
    },
    ScheduledClose {
        message: String,
        deadline: Instant,
    },
    Cancel(Vec<String>),
    KeyboardShortcuts,
    About {
        update_file: String,
    },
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

    fn render(&mut self, ui: &mut egui::Ui, home: &Path) {
        ui.label(RichText::new("Save to").strong());
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(385.0));
            if ui.button("Browse…").clicked() {
                if self.browsing.is_some() {
                    self.browsing = None;
                } else {
                    let path = PathBuf::from(&self.path);
                    let root = if path.is_dir() {
                        path
                    } else {
                        home.to_path_buf()
                    };
                    self.browsing = Some((root.clone(), child_folders(&root)));
                }
            }
        });
        if let Some((current, entries)) = &self.browsing {
            let mut navigate = None;
            let mut chosen = false;
            egui::Frame::new()
                .fill(ui.visuals().panel_fill)
                .inner_margin(9)
                .show(ui, |ui| {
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

fn folder_path(field: &FolderField) -> Option<PathBuf> {
    let path = field.path.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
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

pub fn run(
    home: PathBuf,
    portable: bool,
    connect: impl FnOnce(&egui::Context) -> Result<Arc<dyn DesktopConnection>, String> + 'static,
) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([925.0, 660.0])
            .with_app_id("io.github.hassanraza_ai.Drift"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Drift · Download Manager",
        options,
        Box::new(move |cc| {
            let connection = connect(&cc.egui_ctx);
            Ok(Box::new(Drift::new(
                &cc.egui_ctx,
                home,
                portable,
                connection,
            )))
        }),
    )
}

type DesktopQueue = Arc<dyn DesktopConnection>;
type ConnectedQueue = (DesktopQueue, EngineUpdates);

enum PendingAction {
    Add,
    Configure(bool),
    SaveQueue,
    SaveCategory,
    SaveSchedule,
    RefreshAddress,
    SaveJobSpeed,
    SiteLogin,
    SaveClipboardRule,
    Act,
    Close,
}

struct Drift {
    home: PathBuf,
    portable: bool,
    appearance: Appearance,
    clipboard: clipboard::Clipboard,
    queue: Result<ConnectedQueue, String>,
    pending: Option<(PendingAction, CommandReply)>,
    filter: Filter,
    queue_filter: Option<String>,
    search: String,
    focus_search: bool,
    selection: HashSet<String>,
    dialog: Option<Dialog>,
    form_error: String,
    focus_links: bool,
    closing: bool,
    ready_to_close: bool,
}

impl Drift {
    fn new(
        ctx: &egui::Context,
        home: PathBuf,
        portable: bool,
        connection: Result<DesktopQueue, String>,
    ) -> Self {
        let queue = connection.map(|queue| {
            let updates = queue.subscribe();
            (queue, updates)
        });
        let (appearance, watch_clipboard) = queue
            .as_ref()
            .map(|(_, updates)| {
                let snapshot = updates.borrow();
                (
                    snapshot.settings.appearance,
                    snapshot.settings.watch_clipboard,
                )
            })
            .unwrap_or_default();
        appearance::apply(ctx, appearance);
        let clipboard_ctx = ctx.clone();
        let clipboard =
            clipboard::Clipboard::start(watch_clipboard, move || clipboard_ctx.request_repaint());
        Self {
            home,
            portable,
            appearance,
            clipboard,
            queue,
            pending: None,
            filter: Filter::All,
            queue_filter: None,
            search: String::new(),
            focus_search: false,
            selection: HashSet::new(),
            dialog: None,
            form_error: String::new(),
            focus_links: false,
            closing: false,
            ready_to_close: false,
        }
    }

    fn add_dialog(&mut self, settings: &Settings, queues: &[DownloadQueue], links: String) {
        let (queue, folder) = self.download_target(settings, queues);
        self.dialog = Some(Dialog::Add {
            links,
            queue,
            checksum: String::new(),
            video_height: None,
            mirrors: String::new(),
            folder: FolderField::new(folder),
            later: false,
        });
        self.form_error.clear();
        self.focus_links = true;
    }

    fn batch_dialog(&mut self, settings: &Settings, queues: &[DownloadQueue]) {
        self.form_error.clear();
        let (queue, folder) = self.download_target(settings, queues);
        self.dialog = Some(Dialog::Batch {
            pattern: String::new(),
            queue,
            wildcard: Wildcard {
                from: 1,
                to: 10,
                padding: 0,
            },
            preview: Vec::new(),
            results: Vec::new(),
            probing: None,
            folder: FolderField::new(folder),
        });
    }

    fn global_shortcuts(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        queues: &[DownloadQueue],
    ) {
        use egui::{Key, Modifiers};

        let command = |key| ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, key));
        if command(Key::Q) {
            self.closing = true;
        } else if command(Key::F) {
            self.focus_search = true;
        } else if command(Key::N) || command(Key::L) {
            self.add_dialog(settings, queues, String::new());
        } else if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F1)) {
            self.dialog = Some(Dialog::KeyboardShortcuts);
        } else if !ctx.egui_wants_keyboard_input() {
            let (batch, paste) = ctx.input_mut(|input| {
                let batch = input.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::V);
                let paste = input
                    .events
                    .iter()
                    .position(|event| matches!(event, egui::Event::Paste(_)))
                    .and_then(|index| match input.events.remove(index) {
                        egui::Event::Paste(text) => clipboard::links_in(&text),
                        _ => None,
                    });
                (batch, paste)
            });
            if batch {
                self.batch_dialog(settings, queues);
            } else if let Some(links) = paste {
                self.clipboard.dismiss();
                self.add_dialog(settings, queues, links);
            }
        }
    }

    fn download_target<'a>(
        &self,
        settings: &'a Settings,
        queues: &'a [DownloadQueue],
    ) -> (Option<String>, &'a Path) {
        Self::download_target_for(self.queue_filter.as_deref(), settings, queues)
    }

    fn download_target_for<'a>(
        queue_id: Option<&str>,
        settings: &'a Settings,
        queues: &'a [DownloadQueue],
    ) -> (Option<String>, &'a Path) {
        let selected = queue_id.and_then(|id| queues.iter().find(|queue| queue.id == id));
        let destination = selected.or_else(|| {
            queues
                .iter()
                .find(|queue| queue.id == drift_core::MAIN_QUEUE_ID)
        });
        let folder = destination
            .and_then(|queue| queue.folder.as_deref())
            .unwrap_or(&settings.folder);
        let category_controls_folder = settings
            .categories
            .iter()
            .any(|rule| selected.is_none_or(|queue| queue.id == rule.queue_id));
        (
            selected.map(|queue| queue.id.clone()),
            if category_controls_folder {
                Path::new("")
            } else {
                folder
            },
        )
    }

    fn handle_drop(
        &mut self,
        ctx: &egui::Context,
        connection: &dyn DesktopConnection,
        queues: &[DownloadQueue],
    ) {
        let files = ctx.input(|input| input.raw.dropped_files.clone());
        match files.as_slice() {
            [] => {}
            [file] if queue_file::accepts_drop(file.path()) => {
                let mut form = queue_file::Form::new(queues, self.queue_filter.clone());
                form.start_import(connection, file.path().to_path_buf());
                self.dialog = Some(Dialog::QueueFile(Box::new(form)));
            }
            _ => {
                self.dialog = Some(Dialog::Message(
                    "Drop one TXT, CSV, JSON, or HTML link list, or one Internet shortcut.".into(),
                ));
            }
        }
    }

    fn sidebar(
        &mut self,
        ui: &mut egui::Ui,
        jobs: &[Job],
        settings: &Settings,
        queue: &dyn DesktopConnection,
    ) {
        let show = |ui: &mut egui::Ui| {
            ui.add_space(9.0);
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, 7, ui.visuals().hyperlink_color);
                let p = rect.min;
                ui.painter().line(
                    vec![
                        p + egui::vec2(18.0, 8.0),
                        p + egui::vec2(18.0, 21.0),
                        p + egui::vec2(12.0, 15.0),
                        p + egui::vec2(18.0, 21.0),
                        p + egui::vec2(24.0, 15.0),
                    ],
                    (2.0, appearance::accent_ink(ui.visuals())),
                );
                ui.painter().line(
                    vec![
                        p + egui::vec2(10.0, 23.0),
                        p + egui::vec2(10.0, 28.0),
                        p + egui::vec2(26.0, 28.0),
                        p + egui::vec2(26.0, 23.0),
                    ],
                    (2.0, appearance::accent_ink(ui.visuals())),
                );
                ui.label(RichText::new("Drift").size(28.0).strong());
            });
            if self.portable {
                ui.label(
                    RichText::new("Portable mode")
                        .size(12.0)
                        .color(ui.visuals().hyperlink_color),
                );
            }
            ui.add_space(28.0);
            ui.label(
                RichText::new("LIBRARY")
                    .size(11.0)
                    .strong()
                    .color(ui.visuals().weak_text_color()),
            );
            ui.add_space(7.0);
            for filter in Filter::ALL {
                let count = jobs
                    .iter()
                    .filter(|job| filter.contains(job.status))
                    .count();
                let selected = self.filter == filter;
                let title =
                    RichText::new(format!("{}    {count}", filter.label())).color(if selected {
                        ui.visuals().hyperlink_color
                    } else {
                        ui.visuals().weak_text_color()
                    });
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
                        .color(ui.visuals().weak_text_color()),
                );
                ui.add_space(7.0);
                let about = if matches!(queue.update_status(), UpdateStatus::Available { .. }) {
                    "Update available"
                } else {
                    "About Drift"
                };
                if ui
                    .add_enabled(!self.closing, egui::Button::new(about))
                    .clicked()
                {
                    self.form_error.clear();
                    self.dialog = Some(Dialog::About {
                        update_file: String::new(),
                    });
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
                        connection_limits: settings.connection_limits,
                        proxy: settings.proxy.clone(),
                        bandwidth_kib: settings
                            .bandwidth_limit
                            .map_or(0, |limit| limit.get().div_ceil(1024)),
                        bandwidth_profiles: settings.bandwidth_profiles.clone(),
                        collision_policy: settings.collision_policy,
                        watch_clipboard: settings.watch_clipboard,
                        clipboard_rules: clipboard_settings::Form::new(&settings.clipboard_rules),
                        desktop_notifications: settings.desktop_notifications,
                        appearance: settings.appearance,
                        login_startup: startup::LoginStartup::load(queue),
                    });
                }
                if ui
                    .add_enabled(!self.closing, egui::Button::new("Site grabber"))
                    .clicked()
                {
                    self.form_error.clear();
                    self.dialog = Some(Dialog::SiteGrabber(Box::new(site::SiteDialog::new(
                        &settings.folder,
                    ))));
                }
                if ui
                    .add_enabled(!self.closing, egui::Button::new("SFTP host key"))
                    .clicked()
                {
                    self.form_error.clear();
                    self.dialog = Some(Dialog::SftpHost(sftp::HostDialog::default()));
                }
                if ui
                    .add_enabled(!self.closing, egui::Button::new("Site login"))
                    .clicked()
                {
                    self.form_error.clear();
                    self.dialog = Some(Dialog::SiteLogin {
                        address: String::new(),
                        username: String::new(),
                        password: zeroize::Zeroizing::new(String::new()),
                    });
                }
                if ui
                    .add_enabled(!self.closing, egui::Button::new("Site headers"))
                    .clicked()
                {
                    self.form_error.clear();
                    self.dialog = Some(Dialog::SiteHeaders {
                        address: String::new(),
                        headers: zeroize::Zeroizing::new(String::new()),
                        reveal: false,
                    });
                }
            });
        };
        if ui.available_width() < 730.0 {
            let height = (ui.available_height() - 55.0).max(100.0);
            egui::Panel::top("compact-library").show(ui, |ui| {
                ui.menu_button("Library and settings", |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .show(ui, show);
                });
            });
            return;
        }
        egui::Panel::left("library")
            .resizable(false)
            .exact_size(192.0)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().faint_bg_color)
                    .inner_margin(16),
            )
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, show);
            });
    }

    fn schedules_dialog(
        &mut self,
        queues: &[DownloadQueue],
        settings: &Settings,
        job: Option<&Job>,
    ) {
        self.form_error.clear();
        self.dialog = Some(Dialog::Schedules {
            queues: queues.to_vec(),
            existing: settings.schedules.clone(),
            name: String::new(),
            queue_id: self
                .queue_filter
                .clone()
                .unwrap_or_else(drift_core::main_queue_id),
            job: job.map(|job| (job.id.clone(), job.name.clone())),
            all_queues: false,
            action: ScheduleAction::Start,
            delay: 10,
            repeat: 0,
            calendar: None,
            on_missed: MissedPolicy::RunNow,
            after: CompletionAction::None,
            confirm_close: false,
        });
    }

    fn main_panel(
        &mut self,
        ui: &mut egui::Ui,
        jobs: &[Job],
        queues: &[DownloadQueue],
        settings: &Settings,
        save_error: &str,
        queue: &dyn DesktopConnection,
    ) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(22),
            )
            .show(ui, |ui| {
                let title = self.filter.label();
                let show_tools = |ui: &mut egui::Ui| {
                    if ui
                        .add_enabled(!self.closing, primary(ui, "+ Add download"))
                        .clicked()
                    {
                        self.add_dialog(settings, queues, String::new());
                    }
                    if ui
                        .add_enabled(!self.closing, egui::Button::new("Batch download"))
                        .clicked()
                    {
                        self.batch_dialog(settings, queues);
                    }
                    if ui
                        .add_enabled(!self.closing, egui::Button::new("Import / export"))
                        .clicked()
                    {
                        self.dialog = Some(Dialog::QueueFile(Box::new(queue_file::Form::new(
                            queues,
                            self.queue_filter.clone(),
                        ))));
                    }
                    if ui
                        .add_enabled(!self.closing, egui::Button::new("Browse server"))
                        .clicked()
                    {
                        self.form_error.clear();
                        let (queue, folder) = self.download_target(settings, queues);
                        self.dialog = Some(Dialog::RemoteDirectory {
                            address: String::new(),
                            resources: Vec::new(),
                            selected: HashSet::new(),
                            loading: None,
                            folder: FolderField::new(folder),
                            queue,
                        });
                    }
                };
                if ui.available_width() >= 670.0 {
                    ui.horizontal(|ui| {
                        ui.heading(RichText::new(title).size(29.0).strong());
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            show_tools,
                        );
                    });
                } else {
                    ui.heading(RichText::new(title).size(29.0).strong());
                    ui.horizontal_wrapped(show_tools);
                }
                ui.horizontal_wrapped(|ui| {
                    let selected = self
                        .queue_filter
                        .as_deref()
                        .and_then(|id| queues.iter().find(|queue| queue.id == id));
                    let selected_name = selected
                        .map_or("All queues", |queue| queue.name.as_str())
                        .to_owned();
                    egui::ComboBox::from_id_salt("queue_filter")
                        .selected_text(selected_name)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(&mut self.queue_filter, None, "All queues")
                                .changed()
                            {
                                self.selection.clear();
                                ui.ctx().request_repaint();
                            }
                            for queue in queues {
                                if ui
                                    .selectable_value(
                                        &mut self.queue_filter,
                                        Some(queue.id.clone()),
                                        &queue.name,
                                    )
                                    .changed()
                                {
                                    self.selection.clear();
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                    if ui
                        .add_enabled(!self.closing, egui::Button::new("Schedules"))
                        .clicked()
                    {
                        self.schedules_dialog(queues, settings, None);
                    }
                    if ui
                        .add_enabled(!self.closing, egui::Button::new("Categories"))
                        .clicked()
                    {
                        self.form_error.clear();
                        self.dialog = Some(Dialog::Categories {
                            queues: queues.to_vec(),
                            rules: settings.categories.clone(),
                            selected: None,
                            name: String::new(),
                            extensions: String::new(),
                            folder: FolderField::new(Path::new("")),
                            queue_id: drift_core::main_queue_id(),
                        });
                    }
                    if ui
                        .add_enabled(!self.closing, egui::Button::new("New queue"))
                        .clicked()
                    {
                        self.form_error.clear();
                        self.dialog = Some(Dialog::QueueSettings {
                            name: String::new(),
                            new: true,
                            folder: FolderField::new(Path::new("")),
                            active: 0,
                        });
                    }
                    if let Some(current) = self
                        .queue_filter
                        .as_ref()
                        .and_then(|id| queues.iter().find(|queue| queue.id == *id))
                        && ui
                            .add_enabled(!self.closing, egui::Button::new("Edit queue"))
                            .clicked()
                    {
                        self.form_error.clear();
                        self.dialog = Some(Dialog::QueueSettings {
                            name: current.name.clone(),
                            new: false,
                            folder: FolderField::new(
                                current.folder.as_deref().unwrap_or_else(|| Path::new("")),
                            ),
                            active: current.active.unwrap_or_default(),
                        });
                    }
                });
                if !self.closing
                    && self.dialog.is_none()
                    && self.pending.is_none()
                    && let Some(links) = self
                        .clipboard
                        .links()
                        .and_then(|text| settings.clipboard_rules.filter(&text))
                {
                    ui.horizontal_wrapped(|ui| {
                        let caption = if links.lines().count() == 1 {
                            "Link copied to clipboard".into()
                        } else {
                            format!("{} links copied to clipboard", links.lines().count())
                        };
                        ui.label(RichText::new(caption).color(ui.visuals().hyperlink_color));
                        if ui.button("Review links").clicked() {
                            self.clipboard.dismiss();
                            self.add_dialog(settings, queues, links.clone());
                        }
                        if ui.button("Dismiss").clicked() {
                            self.clipboard.dismiss();
                        }
                        ui.menu_button("Never ask for host", |ui| {
                            let hosts: BTreeSet<_> = links
                                .lines()
                                .filter_map(|link| Url::parse(link).ok())
                                .filter_map(|url| url.host_str().map(str::to_owned))
                                .collect();
                            for host in hosts {
                                if ui.button(&host).clicked() {
                                    ui.close();
                                    let mut settings = settings.clone();
                                    let saved = settings
                                        .clipboard_rules
                                        .ignore_host(&host)
                                        .and_then(|()| {
                                            self.submit(
                                                queue,
                                                DesktopCommand::Configure(settings),
                                                PendingAction::SaveClipboardRule,
                                            )
                                        });
                                    if let Err(error) = saved {
                                        self.dialog = Some(Dialog::Message(error));
                                    }
                                }
                            }
                        });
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
                let text = ui.visuals().text_color();
                let accent = ui.visuals().hyperlink_color;
                if ui.available_height() >= 365.0 {
                    ui.columns(3, |tiles| {
                        stat(
                            &mut tiles[0],
                            "Downloading",
                            &downloading.len().to_string(),
                            text,
                        );
                        stat(
                            &mut tiles[1],
                            "Combined speed",
                            &format!("{}/s", bytes(rate)),
                            accent,
                        );
                        stat(&mut tiles[2], "Completed", &completed.to_string(), text);
                    });
                } else {
                    ui.label(format!(
                        "{} downloading · {}/s · {completed} completed",
                        downloading.len(),
                        bytes(rate)
                    ));
                }
                ui.add_space(16.0);

                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .id_salt("download_search")
                        .hint_text("Search download names or categories")
                        .desired_width(ui.available_width()),
                );
                if std::mem::take(&mut self.focus_search) {
                    search.request_focus();
                }
                if search.changed() {
                    self.selection.clear();
                }
                let query = self.search.trim().to_lowercase();
                let mut visible: Vec<_> = jobs
                    .iter()
                    .rev()
                    .filter(|job| self.filter.contains(job.status))
                    .filter(|job| {
                        query.is_empty()
                            || job.name.to_lowercase().contains(&query)
                            || job.category.to_lowercase().contains(&query)
                    })
                    .collect();
                let view = format!(
                    "{}/{}",
                    self.filter.key(),
                    self.queue_filter.as_deref().unwrap_or_default()
                );
                let layout = settings
                    .table_layouts
                    .get(&view)
                    .copied()
                    .filter(|layout| layout.valid())
                    .unwrap_or_default();
                if let Some(order) = layout.sort {
                    download_table::sort(&mut visible, order);
                }
                let shortcuts = !search.has_focus()
                    && !self.closing
                    && self.dialog.is_none()
                    && self.pending.is_none();
                if shortcuts
                    && ui.input_mut(|input| {
                        input.consume_key(egui::Modifiers::COMMAND, egui::Key::A)
                    })
                {
                    self.selection = visible.iter().map(|job| job.id.clone()).collect();
                }
                let show_table = |ui: &mut egui::Ui| {
                    let height = (ui.available_height() - 65.0).max(110.0);
                    let width = ui.available_width().max(615.0);
                    ui.set_min_size(egui::vec2(width, height));
                    let columns = download_table::widths(layout, width);
                    egui::Frame::new()
                        .fill(ui.visuals().faint_bg_color)
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            row(ui, &columns, |ui, index, size| {
                                if let Some(layout) = download_table::column_header(
                                    ui,
                                    layout,
                                    index,
                                    size,
                                    !self.closing
                                        && self.dialog.is_none()
                                        && self.pending.is_none(),
                                ) && let Err(error) = self.submit(
                                    queue,
                                    DesktopCommand::SaveTableLayout {
                                        view: view.clone(),
                                        layout,
                                    },
                                    PendingAction::Act,
                                ) {
                                    self.dialog = Some(Dialog::Message(error));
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
                                        .color(ui.visuals().weak_text_color()),
                                );
                            }
                        });
                    } else {
                        let row_padding = match settings.appearance.density {
                            Density::Compact => 1,
                            Density::Comfortable => 4,
                        };
                        let row_height = DOWNLOAD_ROW_HEIGHT + 2.0 * f32::from(row_padding);
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .max_height(height - 40.0)
                            .show_rows(ui, row_height, visible.len(), |ui, rows| {
                                for job in &visible[rows] {
                                    let selected = self.selection.contains(&job.id);
                                    let fill = if selected {
                                        ui.visuals().selection.bg_fill
                                    } else {
                                        ui.visuals().window_fill
                                    };
                                    egui::Frame::new()
                                        .fill(fill)
                                        .inner_margin(egui::Margin::symmetric(8, row_padding))
                                        .show(ui, |ui| {
                                            row(ui, &columns, |ui, index, size| {
                                                let column = layout.columns[index];
                                                if column == Column::File {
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
                                                        if ui.input(|input| input.modifiers.command)
                                                        {
                                                            if !self.selection.remove(&job.id) {
                                                                self.selection
                                                                    .insert(job.id.clone());
                                                            }
                                                        } else {
                                                            self.selection.clear();
                                                            self.selection.insert(job.id.clone());
                                                        }
                                                    }
                                                    response.on_hover_text(&job.name).context_menu(
                                                        |ui| {
                                                            self.job_menu(
                                                                ui, queue, job, queues, settings,
                                                            );
                                                        },
                                                    );
                                                    return;
                                                }
                                                if column == Column::Progress {
                                                    if let Some(total) =
                                                        job.total.filter(|total| *total != 0)
                                                    {
                                                        ui.add_sized(
                                                            size,
                                                            egui::ProgressBar::new(
                                                                (job.received as f64 / total as f64)
                                                                    .min(1.0)
                                                                    as f32,
                                                            )
                                                            .show_percentage()
                                                            .fill(ui.visuals().hyperlink_color),
                                                        );
                                                    } else {
                                                        let text =
                                                            if job.status == Status::Completed {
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
                                                let (value, color) = match column {
                                                    Column::Status => (
                                                        job.status.label().to_owned(),
                                                        status_color(ui, job.status),
                                                    ),
                                                    Column::Size => (
                                                        job.total.map_or_else(
                                                            || "—".into(),
                                                            |size| bytes(size as f64),
                                                        ),
                                                        ui.visuals().weak_text_color(),
                                                    ),
                                                    Column::Speed if job.rate > 0.0 => (
                                                        format!("{}/s", bytes(job.rate)),
                                                        ui.visuals().text_color(),
                                                    ),
                                                    Column::TimeLeft => {
                                                        (eta(job), ui.visuals().weak_text_color())
                                                    }
                                                    _ => {
                                                        ("—".into(), ui.visuals().weak_text_color())
                                                    }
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
                };
                let table_width = ui.available_width();
                egui::Frame::new()
                    .fill(ui.visuals().window_fill)
                    .stroke(egui::Stroke::new(1.0, ui.visuals().window_stroke.color))
                    .corner_radius(6)
                    .show(ui, |ui| {
                        egui::ScrollArea::horizontal()
                            .id_salt("download-columns")
                            .max_width(table_width)
                            .show(ui, show_table);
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
                if shortcuts && !selected.is_empty() {
                    let command = ui.input_mut(|input| {
                        if input.consume_key(egui::Modifiers::NONE, egui::Key::Delete) {
                            Some(Action::Remove)
                        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Space) {
                            if statuses(Status::Queued) || statuses(Status::Downloading) {
                                Some(Action::Pause)
                            } else {
                                Some(Action::Resume)
                            }
                        } else {
                            None
                        }
                    });
                    if let Some(action) = command {
                        self.act(queue, &ids(), action);
                    }
                }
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
                                    || statuses(Status::Skipped)
                                    || statuses(Status::Cancelled)),
                            egui::Button::new("Resume / Retry"),
                        )
                        .clicked()
                    {
                        self.act(queue, &ids(), Action::Resume);
                    }
                    if stable
                        && selected
                            .iter()
                            .any(|job| job.recording && job.status == Status::Downloading)
                        && ui.button("Save recording").clicked()
                    {
                        self.act(queue, &ids(), Action::SaveRecording);
                    }
                    if stable
                        && selected.len() == 1
                        && selected[0].can_refresh_address()
                        && ui.button("Change address").clicked()
                    {
                        self.form_error.clear();
                        self.dialog = Some(Dialog::RefreshAddress {
                            id: selected[0].id.clone(),
                            address: String::new(),
                        });
                    }
                    ui.add_enabled_ui(stable && !selected.is_empty(), |ui| {
                        ui.menu_button("Priority", |ui| {
                            for priority in drift_core::Priority::VALUES {
                                let current = selected.iter().all(|job| job.priority == priority);
                                if ui.selectable_label(current, priority.label()).clicked() {
                                    self.act(queue, &ids(), Action::SetPriority(priority));
                                    ui.close();
                                }
                            }
                        });
                    });
                    let can_move = stable
                        && !selected.is_empty()
                        && selected.iter().all(|job| {
                            !job.browser_reserved
                                && !matches!(
                                    job.status,
                                    Status::Downloading | Status::Pausing | Status::Cancelling
                                )
                        });
                    if queues.len() > 1 {
                        ui.add_enabled_ui(can_move, |ui| {
                            ui.menu_button("Move to queue", |ui| {
                                for destination in queues {
                                    if selected.iter().all(|job| job.queue_id == destination.id) {
                                        continue;
                                    }
                                    if ui.button(&destination.name).clicked() {
                                        let command = DesktopCommand::MoveToQueue {
                                            ids: ids(),
                                            queue: destination.id.clone(),
                                        };
                                        if let Err(error) =
                                            self.submit(queue, command, PendingAction::Act)
                                        {
                                            self.dialog = Some(Dialog::Message(error));
                                        }
                                        ui.close();
                                    }
                                }
                            });
                        });
                    }
                    let cancellable = [
                        Status::Queued,
                        Status::Downloading,
                        Status::Pausing,
                        Status::Paused,
                        Status::Failed,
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
                            "{host}   ·   {}   ·   {} received   ·   {path}",
                            job.category,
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
                ui.add(
                    egui::Label::new(
                        RichText::new(&detail)
                            .size(12.0)
                            .color(ui.visuals().weak_text_color()),
                    )
                    .truncate(),
                )
                .on_hover_text(detail);
            });
    }

    fn submit(
        &mut self,
        queue: &dyn DesktopConnection,
        command: DesktopCommand,
        action: PendingAction,
    ) -> Result<(), String> {
        if self.pending.is_some() {
            return Err("Drift is processing another request.".to_owned());
        }
        self.pending = Some((action, queue.submit(command)?));
        Ok(())
    }

    fn act(&mut self, queue: &dyn DesktopConnection, ids: &[String], action: Action) {
        if self.pending.is_some() {
            return;
        }
        let command = DesktopCommand::Act {
            ids: ids.to_vec(),
            action,
        };
        if let Err(error) = self.submit(queue, command, PendingAction::Act) {
            self.dialog = Some(Dialog::Message(error));
        }
    }

    fn job_menu(
        &mut self,
        ui: &mut egui::Ui,
        queue: &dyn DesktopConnection,
        job: &Job,
        queues: &[DownloadQueue],
        settings: &Settings,
    ) {
        if self.closing {
            return;
        }
        if job.status == Status::Completed && ui.button("Open file").clicked() {
            ui.close();
            self.open_path(Path::new(&job.path));
        }
        if ui.button("Open folder").clicked() {
            ui.close();
            self.open_path(&job.folder);
        }
        if ui.button("Copy URL").clicked() {
            self.clipboard.copied_from_app(&job.url);
            ui.ctx().copy_text(job.url.clone());
            ui.close();
        }
        if ui.button("Properties").clicked() {
            ui.close();
            self.dialog = Some(Dialog::Properties(Box::new(properties::Form::new(job))));
        }
        if job.can_change_speed() && ui.button("Limit speed").clicked() {
            ui.close();
            self.form_error.clear();
            self.dialog = Some(Dialog::JobSpeed {
                id: job.id.clone(),
                name: job.name.clone(),
                limit: job.speed_kib.map_or(0, std::num::NonZeroU64::get),
            });
        }
        if job.can_refresh_address() && ui.button("Change address").clicked() {
            ui.close();
            self.form_error.clear();
            self.dialog = Some(Dialog::RefreshAddress {
                id: job.id.clone(),
                address: String::new(),
            });
        }
        let command = match job.status {
            Status::Queued | Status::Downloading => Some(("Pause", Action::Pause)),
            Status::Paused | Status::Failed | Status::Skipped | Status::Cancelled => {
                Some(("Resume / Retry", Action::Resume))
            }
            _ => None,
        };
        if let Some((label, action)) = command
            && ui.button(label).clicked()
        {
            ui.close();
            self.act(queue, std::slice::from_ref(&job.id), action);
        }
        if matches!(
            job.status,
            Status::Paused | Status::Queued | Status::Downloading
        ) && ui.button("Schedule download").clicked()
        {
            ui.close();
            self.schedules_dialog(queues, settings, Some(job));
        }
        if !job.status.busy() && ui.button("Remove from list").clicked() {
            ui.close();
            self.act(queue, std::slice::from_ref(&job.id), Action::Remove);
        }
    }

    fn poll_command(&mut self, ctx: &egui::Context) {
        let Some((action, reply)) = self.pending.take() else {
            return;
        };
        let result = match reply.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                self.pending = Some((action, reply));
                return;
            }
            Err(TryRecvError::Disconnected) => {
                Err("Drift’s command service has stopped.".to_owned())
            }
        };
        if self.closing && !matches!(action, PendingAction::Close) {
            return;
        }
        match (action, result) {
            (PendingAction::Add, Ok(())) => {
                self.dialog = None;
                self.clipboard.dismiss();
                self.filter = Filter::All;
                self.selection.clear();
            }
            (PendingAction::Configure(watch_clipboard), Ok(())) => {
                self.clipboard.set_enabled(watch_clipboard);
                self.dialog = None;
            }
            (
                PendingAction::SaveQueue
                | PendingAction::SaveCategory
                | PendingAction::SaveSchedule
                | PendingAction::SiteLogin
                | PendingAction::RefreshAddress
                | PendingAction::SaveJobSpeed,
                Ok(()),
            ) => self.dialog = None,
            (PendingAction::Act | PendingAction::SaveClipboardRule, Ok(())) => {}
            (PendingAction::Close, Ok(())) => {
                self.ready_to_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            (
                PendingAction::Add
                | PendingAction::Configure(_)
                | PendingAction::SaveQueue
                | PendingAction::SaveCategory
                | PendingAction::SaveSchedule
                | PendingAction::SiteLogin
                | PendingAction::RefreshAddress
                | PendingAction::SaveJobSpeed,
                Err(error),
            ) => self.form_error = error,
            (PendingAction::Act | PendingAction::SaveClipboardRule, Err(error)) => {
                self.dialog = Some(Dialog::Message(error));
            }
            (PendingAction::Close, Err(error)) => self.dialog = Some(Dialog::CloseError(error)),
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

    fn show_dialog(
        &mut self,
        ctx: &egui::Context,
        queue: &dyn DesktopConnection,
        snapshot: &EngineSnapshot,
    ) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut keep = true;
        let is_close_error = matches!(dialog, Dialog::CloseError(_));
        let dialog_kind = std::mem::discriminant(&dialog);
        let show = |ui: &mut egui::Ui| {
            ui.set_width(510.0);
            if self.pending.is_some() {
                ui.label("Saving changes…");
                return;
            }
            match &mut dialog {
                Dialog::Add {
                    links,
                    checksum,
                    video_height,
                    mirrors,
                    folder,
                    queue: target_queue,
                    later,
                } => {
                    ui.heading("Download links");
                    ui.label(
                        RichText::new("Paste one file or YouTube video link per line.")
                            .color(ui.visuals().weak_text_color()),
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
                        ui.label("Checksum (optional)");
                        ui.add(
                            egui::TextEdit::singleline(checksum)
                                .hint_text("sha256:hex")
                                .desired_width(305.0),
                        );
                    });
                    if !checksum.trim().is_empty() {
                        ui.label("Mirrors (optional, one URL per line)");
                        ui.add(
                            egui::TextEdit::multiline(mirrors)
                                .desired_rows(2)
                                .desired_width(490.0),
                        );
                    }
                    let has_video = links.lines().any(|link| {
                        drift_core::validate_url(link)
                            .is_ok_and(|url| drift_core::media::is_manifest(&url))
                    });
                    if has_video {
                        ui.horizontal(|ui| {
                            ui.label("Video resolution");
                            let selected = video_height
                                .map_or_else(|| "Automatic".into(), |height| format!("{height}p"));
                            egui::ComboBox::from_id_salt("video_resolution")
                                .selected_text(selected)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(video_height, None, "Automatic");
                                    for height in drift_core::media::VIDEO_HEIGHTS {
                                        ui.selectable_value(
                                            video_height,
                                            Some(height),
                                            format!("{height}p"),
                                        );
                                    }
                                });
                        });
                    }
                    ui.add_space(9.0);
                    folder.render(ui, &self.home);
                    ui.checkbox(later, "Start later");
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        let action = if *later {
                            "Add to queue"
                        } else {
                            "Start downloads"
                        };
                        if ui.add(primary(ui, action)).clicked() {
                            let expected = (!checksum.trim().is_empty())
                                .then(|| checksum.parse())
                                .transpose();
                            let result = match expected {
                                Ok(checksum) => self.submit(
                                    queue,
                                    DesktopCommand::Add {
                                        links: links.clone(),
                                        folder: folder_path(folder),
                                        queue: target_queue.clone(),
                                        mirrors: mirrors
                                            .lines()
                                            .map(str::trim)
                                            .filter(|url| !url.is_empty())
                                            .map(str::to_owned)
                                            .collect(),
                                        checksum,
                                        video_height: if has_video { *video_height } else { None },
                                        later: *later,
                                    },
                                    PendingAction::Add,
                                ),
                                Err(error) => Err(error.to_string()),
                            };
                            self.form_error = result.err().unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::QueueFile(file) => match file.show(ui, queue) {
                    queue_file::Outcome::Continue => {}
                    queue_file::Outcome::Close => keep = false,
                    queue_file::Outcome::Review { links, queue } => {
                        let (target, folder) = Self::download_target_for(
                            queue.as_deref(),
                            &snapshot.settings,
                            &snapshot.queues,
                        );
                        self.dialog = Some(Dialog::Add {
                            links,
                            queue: target,
                            checksum: String::new(),
                            video_height: None,
                            mirrors: String::new(),
                            folder: FolderField::new(folder),
                            later: true,
                        });
                        self.form_error.clear();
                        keep = false;
                    }
                },
                Dialog::JobSpeed { id, name, limit } => {
                    ui.heading("Download speed limit");
                    ui.label(&*name);
                    ui.add(
                        egui::DragValue::new(limit)
                            .range(0..=MAX_KIB)
                            .suffix(" KiB/s"),
                    );
                    ui.label("0 uses the shared bandwidth limit.");
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui.add(primary(ui, "Save speed limit")).clicked() {
                            self.form_error = self
                                .submit(
                                    queue,
                                    DesktopCommand::SetJobSpeed {
                                        id: id.clone(),
                                        kib_per_second: *limit,
                                    },
                                    PendingAction::SaveJobSpeed,
                                )
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Properties(form) => {
                    if let Some(job) = snapshot.jobs.iter().find(|job| job.id == form.id) {
                        match form.show(ui, job, &snapshot.queues, queue) {
                            properties::Response::Continue => {}
                            properties::Response::Close => keep = false,
                            properties::Response::ChangeAddress => {
                                self.form_error.clear();
                                self.dialog = Some(Dialog::RefreshAddress {
                                    id: job.id.clone(),
                                    address: String::new(),
                                });
                                keep = false;
                            }
                        }
                    } else {
                        ui.label("The download was removed.");
                        if ui.button("Close").clicked() {
                            keep = false;
                        }
                    }
                }
                Dialog::Batch {
                    pattern,
                    wildcard,
                    preview,
                    results,
                    probing,
                    folder,
                    queue: target_queue,
                } => {
                    ui.heading("Batch download");
                    let mut changed = ui
                        .add(
                            egui::TextEdit::singleline(pattern)
                                .hint_text("https://example.com/file[001-100].zip")
                                .desired_width(490.0),
                        )
                        .changed();
                    if pattern.contains('*') {
                        ui.horizontal(|ui| {
                            ui.label("From");
                            changed |= ui
                                .add(egui::DragValue::new(&mut wildcard.from).range(0..=u64::MAX))
                                .changed();
                            ui.label("To");
                            changed |= ui
                                .add(egui::DragValue::new(&mut wildcard.to).range(0..=u64::MAX))
                                .changed();
                            ui.label("Padding");
                            changed |= ui
                                .add(egui::DragValue::new(&mut wildcard.padding).range(0..=20))
                                .changed();
                        });
                    }
                    if changed {
                        preview.clear();
                        results.clear();
                        *probing = None;
                        self.form_error.clear();
                    }
                    if ui.button("Preview URLs").clicked() {
                        match batch::expand(pattern, *wildcard) {
                            Ok(urls) => {
                                *preview = urls;
                                results.clear();
                                *probing = None;
                                self.form_error.clear();
                            }
                            Err(error) => self.form_error = error.to_string(),
                        }
                    }
                    let previous_folder = folder.path.clone();
                    folder.render(ui, &self.home);
                    if folder.path != previous_folder {
                        results.clear();
                        *probing = None;
                    }
                    if let Some((updates, reply)) = probing.as_mut() {
                        while let Ok((index, result)) = updates.try_recv() {
                            results[index] = Some(result);
                        }
                        if let Ok(Err(error)) = reply.try_recv() {
                            self.form_error = error;
                            *probing = None;
                        } else if updates.is_closed() && updates.is_empty() {
                            *probing = None;
                        } else {
                            ctx.request_repaint_after(Duration::from_millis(125));
                        }
                    }
                    if !preview.is_empty() {
                        ui.label(format!("{} URLs", preview.len()));
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(probing.is_none(), egui::Button::new("Check URLs"))
                                .clicked()
                            {
                                let (updates, receiver) = batch_probe_channel();
                                let request = DesktopCommand::ProbeBatch {
                                    urls: preview.clone(),
                                    folder: folder_path(folder),
                                    queue: target_queue.clone(),
                                    updates,
                                };
                                match queue.submit(request) {
                                    Ok(reply) => {
                                        results.resize_with(preview.len(), || None);
                                        results.fill_with(|| None);
                                        *probing = Some((receiver, reply));
                                        self.form_error.clear();
                                        ctx.request_repaint_after(Duration::from_millis(125));
                                    }
                                    Err(error) => self.form_error = error,
                                }
                            }
                            if probing.is_some() && ui.button("Stop checking").clicked() {
                                *probing = None;
                            }
                        });
                        egui::ScrollArea::vertical().max_height(135.0).show_rows(
                            ui,
                            20.0,
                            preview.len(),
                            |ui, rows| {
                                for index in rows {
                                    let url = &preview[index];
                                    ui.horizontal(|ui| {
                                        if let Some(Some(result)) = results.get(index) {
                                            if let Some(status) = result.status {
                                                ui.label(format!("HTTP {status}"));
                                            }
                                            if let Some(size) = result.size {
                                                ui.label(bytes(size as f64));
                                            }
                                            if result.conflict {
                                                ui.label("File exists");
                                            }
                                            if let Some(message) = &result.message {
                                                ui.label("Unavailable").on_hover_text(message);
                                            }
                                        }
                                        ui.add(egui::Label::new(url).truncate()).on_hover_text(url);
                                    });
                                }
                            },
                        );
                    }
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!preview.is_empty(), primary(ui, "Start downloads"))
                            .clicked()
                        {
                            let command = DesktopCommand::Add {
                                links: preview.join("\n"),
                                checksum: None,
                                video_height: None,
                                later: false,
                                mirrors: Vec::new(),
                                queue: target_queue.clone(),
                                folder: folder_path(folder),
                            };
                            self.form_error = self
                                .submit(queue, command, PendingAction::Add)
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::RefreshAddress { id, address } => {
                    ui.heading("Change download address");
                    ui.add(
                        egui::TextEdit::singleline(address)
                            .hint_text("New link to the same file")
                            .desired_width(470.0),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!address.trim().is_empty(), primary(ui, "Verify and save"))
                            .clicked()
                        {
                            self.form_error = self
                                .submit(
                                    queue,
                                    DesktopCommand::RefreshAddress {
                                        id: id.to_owned(),
                                        address: address.trim().to_owned(),
                                    },
                                    PendingAction::RefreshAddress,
                                )
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::SftpHost(host) => {
                    keep = host.show(ui, queue);
                }
                Dialog::SiteGrabber(site) => match site.show(ui, &self.home, queue) {
                    site::SiteAction::Keep => {}
                    site::SiteAction::Close => keep = false,
                    site::SiteAction::Open(path) => self.open_path(&path),
                },
                Dialog::SiteLogin {
                    address,
                    username,
                    password,
                } => {
                    ui.heading("Site login");
                    ui.label("HTTPS, FTPS, or SFTP site");
                    ui.add(egui::TextEdit::singleline(address).desired_width(470.0));
                    ui.label("Username");
                    ui.add(egui::TextEdit::singleline(username).desired_width(470.0));
                    ui.label("Password");
                    ui.add(
                        egui::TextEdit::singleline(&mut **password)
                            .password(true)
                            .desired_width(470.0),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !address.trim().is_empty() && !username.is_empty(),
                                primary(ui, "Save login"),
                            )
                            .clicked()
                        {
                            let command = DesktopCommand::SaveSiteLogin {
                                address: address.to_owned(),
                                username: username.to_owned(),
                                password: std::mem::replace(
                                    password,
                                    zeroize::Zeroizing::new(String::new()),
                                ),
                            };
                            self.form_error = self
                                .submit(queue, command, PendingAction::SiteLogin)
                                .err()
                                .unwrap_or_default();
                        }
                        if ui
                            .add_enabled(
                                !address.trim().is_empty(),
                                egui::Button::new("Forget login"),
                            )
                            .clicked()
                        {
                            let command = DesktopCommand::ForgetSiteLogin(address.to_owned());
                            self.form_error = self
                                .submit(queue, command, PendingAction::SiteLogin)
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::SiteHeaders {
                    address,
                    headers,
                    reveal,
                } => {
                    ui.heading("Site headers");
                    ui.label("HTTPS site");
                    ui.add(egui::TextEdit::singleline(address).desired_width(470.0));
                    ui.label("One request header per line");
                    ui.add(
                        egui::TextEdit::multiline(&mut **headers)
                            .password(!*reveal)
                            .desired_rows(5)
                            .char_limit(2048)
                            .desired_width(470.0),
                    );
                    ui.checkbox(reveal, "Show headers");
                    ui.horizontal(|ui| {
                        let available = !address.trim().is_empty();
                        let update = if ui
                            .add_enabled(
                                available && !headers.trim().is_empty(),
                                primary(ui, "Save headers"),
                            )
                            .clicked()
                        {
                            *reveal = false;
                            Some(Some(std::mem::replace(
                                headers,
                                zeroize::Zeroizing::new(String::new()),
                            )))
                        } else if ui
                            .add_enabled(available, egui::Button::new("Forget headers"))
                            .clicked()
                        {
                            Some(None)
                        } else {
                            None
                        };
                        if let Some(headers) = update {
                            let command = DesktopCommand::SetSiteHeaders {
                                address: address.to_owned(),
                                headers,
                            };
                            self.form_error = self
                                .submit(queue, command, PendingAction::SiteLogin)
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::RemoteDirectory {
                    address,
                    resources,
                    selected,
                    loading,
                    folder,
                    queue: target_queue,
                } => {
                    ui.heading("Browse server");
                    let mut requested = None;
                    if let Some(result) = loading.as_mut().map(WebDavUpdates::try_recv) {
                        match result {
                            Ok(Ok(rows)) => {
                                *loading = None;
                                *resources = rows;
                                if resources.is_empty() {
                                    self.form_error =
                                        "This collection has no accessible children.".into();
                                }
                            }
                            Ok(Err(error)) => {
                                *loading = None;
                                self.form_error = error;
                            }
                            Err(WebDavReceiveError::Closed) => {
                                *loading = None;
                                self.form_error = "Could not read the directory.".into();
                            }
                            Err(WebDavReceiveError::Empty) => {}
                        }
                    }
                    ui.horizontal(|ui| {
                        let input = ui.add(
                            egui::TextEdit::singleline(address)
                                .hint_text("WebDAV or FTP directory URL")
                                .desired_width(390.0),
                        );
                        if input.changed() {
                            resources.clear();
                            selected.clear();
                            *loading = None;
                            self.form_error.clear();
                        }
                        if ui
                            .add_enabled(
                                loading.is_none() && !address.trim().is_empty(),
                                egui::Button::new("Open"),
                            )
                            .clicked()
                        {
                            requested = Some(address.trim().to_owned());
                        }
                    });
                    if loading.is_some() {
                        ui.label("Loading collection…");
                        ctx.request_repaint_after(Duration::from_millis(125));
                    }
                    egui::ScrollArea::vertical().max_height(200.0).show_rows(
                        ui,
                        24.0,
                        resources.len(),
                        |ui, rows| {
                            for index in rows {
                                let resource = &resources[index];
                                ui.push_id(index, |ui| {
                                    if resource.collection {
                                        if ui
                                            .button(format!("Open {}", resource.name))
                                            .on_hover_text(&resource.url)
                                            .clicked()
                                        {
                                            requested = Some(resource.url.clone());
                                        }
                                    } else {
                                        ui.horizontal(|ui| {
                                            let mut checked = selected.contains(&index);
                                            if ui
                                                .checkbox(&mut checked, &resource.name)
                                                .on_hover_text(&resource.url)
                                                .changed()
                                            {
                                                if checked {
                                                    selected.insert(index);
                                                } else {
                                                    selected.remove(&index);
                                                }
                                            }
                                            if let Some(size) = resource.size {
                                                ui.label(bytes(size as f64));
                                            }
                                        });
                                    }
                                });
                            }
                        },
                    );
                    if let Some(requested) = requested {
                        address.clone_from(&requested);
                        let (updates, receiver) = webdav_channel();
                        resources.clear();
                        selected.clear();
                        match queue.submit(DesktopCommand::BrowseResources {
                            address: requested,
                            updates,
                        }) {
                            Ok(_) => {
                                self.form_error.clear();
                                *loading = Some(receiver);
                                ctx.request_repaint_after(Duration::from_millis(125));
                            }
                            Err(error) => self.form_error = error,
                        }
                    }
                    folder.render(ui, &self.home);
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!selected.is_empty(), primary(ui, "Start downloads"))
                            .clicked()
                        {
                            let links = resources
                                .iter()
                                .enumerate()
                                .filter(|(index, _)| selected.contains(index))
                                .map(|(_, entry)| entry.url.as_str())
                                .collect::<Vec<_>>()
                                .join("\n");
                            let command = DesktopCommand::Add {
                                links,
                                folder: folder_path(folder),
                                queue: target_queue.clone(),
                                mirrors: Vec::new(),
                                checksum: None,
                                video_height: None,
                                later: false,
                            };
                            self.form_error = self
                                .submit(queue, command, PendingAction::Add)
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Close").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Settings {
                    folder,
                    active,
                    connections,
                    connection_limits,
                    proxy,
                    bandwidth_kib,
                    bandwidth_profiles,
                    collision_policy,
                    watch_clipboard,
                    clipboard_rules,
                    desktop_notifications,
                    appearance,
                    login_startup,
                } => {
                    ui.heading("Settings");
                    appearance::settings(ui, appearance);
                    folder.render(ui, &self.home);
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        ui.label("Simultaneous downloads");
                        ui.add(egui::DragValue::new(active).range(1..=5));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Connections per file");
                        ui.add(
                            egui::DragValue::new(connections).range(1..=MAX_CONNECTIONS_PER_FILE),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Connections per host");
                        ui.add(
                            egui::DragValue::new(&mut connection_limits.per_host)
                                .range(1..=MAX_CONNECTIONS_PER_HOST),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Total connections");
                        ui.add(
                            egui::DragValue::new(&mut connection_limits.global)
                                .range(1..=MAX_GLOBAL_CONNECTIONS),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Proxy");
                        if ui
                            .selectable_label(matches!(proxy, ProxySettings::System), "System")
                            .clicked()
                        {
                            *proxy = ProxySettings::System;
                        }
                        if ui
                            .selectable_label(matches!(proxy, ProxySettings::Direct), "Direct")
                            .clicked()
                        {
                            *proxy = ProxySettings::Direct;
                        }
                        if ui
                            .selectable_label(
                                matches!(proxy, ProxySettings::Manual { .. }),
                                "Manual",
                            )
                            .clicked()
                            && !matches!(proxy, ProxySettings::Manual { .. })
                        {
                            *proxy = ProxySettings::Manual {
                                address: String::new(),
                                bypass: String::new(),
                            };
                        }
                    });
                    if let ProxySettings::Manual { address, bypass } = proxy {
                        ui.horizontal(|ui| {
                            ui.label("Proxy address");
                            ui.add(
                                egui::TextEdit::singleline(address)
                                    .hint_text("socks5://localhost:1080")
                                    .desired_width(340.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Bypass hosts");
                            ui.add(
                                egui::TextEdit::singleline(bypass)
                                    .hint_text("localhost,.example.org")
                                    .desired_width(340.0),
                            );
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label("Total bandwidth limit");
                        ui.add(
                            egui::DragValue::new(bandwidth_kib)
                                .range(0..=10_485_760)
                                .suffix(" KiB/s"),
                        );
                        ui.label("0 is unlimited");
                    });
                    ui.checkbox(watch_clipboard, "Detect links on the clipboard");
                    clipboard_rules.show(ui);
                    ui.checkbox(
                        desktop_notifications,
                        "Show desktop notifications when downloads finish",
                    );
                    login_startup.show(ui, queue);
                    ui.collapsing("Scheduled bandwidth limits", |ui| {
                        let mut remove = None;
                        egui::ScrollArea::vertical()
                            .max_height(230.0)
                            .show(ui, |ui| {
                                for (index, profile) in bandwidth_profiles.iter_mut().enumerate() {
                                    ui.push_id(index, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label("Name");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut profile.name)
                                                    .desired_width(220.0),
                                            );
                                            if ui.button("Remove").clicked() {
                                                remove = Some(index);
                                            }
                                        });
                                        ui.horizontal(|ui| {
                                            ui.label("From");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut profile.from)
                                                    .desired_width(50.0),
                                            );
                                            ui.label("To");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut profile.to)
                                                    .desired_width(50.0),
                                            );
                                            ui.label("Time zone");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut profile.timezone)
                                                    .desired_width(120.0),
                                            );
                                        });
                                        ui.horizontal(|ui| {
                                            ui.label("Days");
                                            ui.add(
                                                egui::TextEdit::singleline(&mut profile.weekdays)
                                                    .hint_text("Every day, or Mon,Fri")
                                                    .desired_width(160.0),
                                            );
                                            ui.add(
                                                egui::DragValue::new(&mut profile.kib_per_second)
                                                    .range(0..=MAX_KIB)
                                                    .suffix(" KiB/s"),
                                            );
                                        });
                                        ui.separator();
                                    });
                                }
                            });
                        if let Some(index) = remove {
                            bandwidth_profiles.remove(index);
                        }
                        if ui
                            .add_enabled(
                                bandwidth_profiles.len() < MAX_PROFILES,
                                egui::Button::new("Add profile"),
                            )
                            .clicked()
                        {
                            bandwidth_profiles.push(BandwidthProfile::default());
                        }
                        if !bandwidth_profiles.is_empty() {
                            ui.label("The first matching profile applies. 0 is unlimited.");
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("When a filename already exists");
                        egui::ComboBox::from_id_salt("file-collision-policy")
                            .selected_text(collision_policy.label())
                            .show_ui(ui, |ui| {
                                for policy in CollisionPolicy::VALUES {
                                    ui.selectable_value(collision_policy, policy, policy.label());
                                }
                            });
                    });
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui.add(primary(ui, "Save settings")).clicked() {
                            let clipboard_rules = match clipboard_rules.rules() {
                                Ok(rules) => rules,
                                Err(error) => {
                                    self.form_error = error;
                                    return;
                                }
                            };
                            let command = DesktopCommand::Configure(Settings {
                                folder: PathBuf::from(folder.path.trim()),
                                active: *active,
                                connections: *connections,
                                connection_limits: *connection_limits,
                                proxy: proxy.clone(),
                                bandwidth_limit: std::num::NonZeroU64::new(*bandwidth_kib * 1024),
                                bandwidth_profiles: bandwidth_profiles.clone(),
                                collision_policy: *collision_policy,
                                categories: Vec::new(),
                                schedules: Vec::new(),
                                watch_clipboard: *watch_clipboard,
                                clipboard_rules,
                                desktop_notifications: *desktop_notifications,
                                appearance: *appearance,
                                table_layouts: Default::default(),
                            });
                            self.form_error = self
                                .submit(queue, command, PendingAction::Configure(*watch_clipboard))
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::QueueSettings {
                    name,
                    new,
                    folder,
                    active,
                } => {
                    ui.heading("Queue settings");
                    ui.horizontal(|ui| {
                        ui.label("Queue name");
                        ui.add_enabled(*new, egui::TextEdit::singleline(name));
                    });
                    folder.render(ui, &self.home);
                    ui.label("Leave the folder empty to use the default download folder.");
                    ui.horizontal(|ui| {
                        ui.label("Simultaneous downloads");
                        ui.add(egui::DragValue::new(active).range(0..=5));
                        ui.label("0 uses the global limit");
                    });
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui.add(primary(ui, "Save queue")).clicked() {
                            let destination = folder.path.trim();
                            let command = DesktopCommand::SaveQueue {
                                name: name.trim().to_owned(),
                                folder: (!destination.is_empty())
                                    .then(|| PathBuf::from(destination)),
                                active: (*active != 0).then_some(*active),
                            };
                            self.form_error = self
                                .submit(queue, command, PendingAction::SaveQueue)
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Categories {
                    queues,
                    rules,
                    selected,
                    name,
                    extensions,
                    folder,
                    queue_id,
                } => {
                    ui.heading("Download categories");
                    let prior = *selected;
                    let current = prior.map_or("New category", |index| rules[index].name.as_str());
                    egui::ComboBox::from_id_salt("category_rule")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(selected, None, "New category");
                            for (index, rule) in rules.iter().enumerate() {
                                ui.selectable_value(selected, Some(index), &rule.name);
                            }
                        });
                    if prior != *selected {
                        let rule = selected.map(|index| &rules[index]);
                        *name = rule.map_or_else(String::new, |rule| rule.name.clone());
                        *extensions =
                            rule.map_or_else(String::new, |rule| rule.extensions.join(", "));
                        *folder = FolderField::new(
                            rule.and_then(|rule| rule.folder.as_deref())
                                .unwrap_or_else(|| Path::new("")),
                        );
                        *queue_id = rule
                            .map_or_else(drift_core::main_queue_id, |rule| rule.queue_id.clone());
                        self.form_error.clear();
                    }
                    ui.horizontal(|ui| {
                        ui.label("Category name");
                        ui.add_enabled(selected.is_none(), egui::TextEdit::singleline(name));
                    });
                    ui.horizontal(|ui| {
                        ui.label("File extensions");
                        ui.add(egui::TextEdit::singleline(extensions).hint_text("zip, tar, 7z"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Queue");
                        let current = queues
                            .iter()
                            .find(|queue| queue.id == *queue_id)
                            .map_or("Main", |queue| queue.name.as_str());
                        egui::ComboBox::from_id_salt("category_queue")
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                for queue in queues {
                                    ui.selectable_value(queue_id, queue.id.clone(), &queue.name);
                                }
                            });
                    });
                    folder.render(ui, &self.home);
                    ui.label("Leave the folder empty to use the queue folder.");
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui.add(primary(ui, "Save category")).clicked() {
                            let rule = CategoryRule {
                                name: name.clone(),
                                extensions: extensions
                                    .split(',')
                                    .filter(|value| !value.trim().is_empty())
                                    .map(str::to_owned)
                                    .collect(),
                                folder: folder_path(folder),
                                queue_id: queue_id.clone(),
                            };
                            self.form_error = self
                                .submit(
                                    queue,
                                    DesktopCommand::SaveCategory(rule),
                                    PendingAction::SaveCategory,
                                )
                                .err()
                                .unwrap_or_default();
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Schedules {
                    queues,
                    existing,
                    name,
                    queue_id,
                    job,
                    all_queues,
                    action,
                    delay,
                    repeat,
                    calendar,
                    on_missed,
                    after,
                    confirm_close,
                } => {
                    ui.heading("Download schedules");
                    if !existing.is_empty() {
                        let now = schedule::unix_seconds();
                        egui::ScrollArea::vertical()
                            .max_height(130.0)
                            .show(ui, |ui| {
                                for rule in existing {
                                    ui.horizontal(|ui| {
                                        let queue_name = queues
                                            .iter()
                                            .find(|queue| queue.id == rule.queue_id)
                                            .map_or("Main", |queue| queue.name.as_str());
                                        let target = match &rule.target {
                                            ScheduleTarget::Queue => queue_name.to_owned(),
                                            ScheduleTarget::AllQueues => "all queues".into(),
                                            ScheduleTarget::Job(id) => {
                                                format!("download {}", id.get(..8).unwrap_or(id))
                                            }
                                        };
                                        ui.label(format!(
                                            "{} · {} {} · {}",
                                            rule.name,
                                            rule.action.label(),
                                            target,
                                            rule.next_label(now)
                                        ));
                                        if ui.button("Edit").clicked() {
                                            name.clone_from(&rule.name);
                                            queue_id.clone_from(&rule.queue_id);
                                            *job = match &rule.target {
                                                ScheduleTarget::Job(id) => Some((
                                                    id.clone(),
                                                    format!(
                                                        "Download {}",
                                                        id.get(..8).unwrap_or(id)
                                                    ),
                                                )),
                                                _ => None,
                                            };
                                            *all_queues = rule.target == ScheduleTarget::AllQueues;
                                            *action = rule.action;
                                            *delay = rule.next_run.map_or(10, |time| {
                                                time.saturating_sub(now).div_ceil(60).max(1)
                                            });
                                            *repeat = rule.interval_minutes.unwrap_or_default();
                                            calendar.clone_from(&rule.calendar);
                                            *on_missed = rule.on_missed;
                                            *after = rule.after;
                                            *confirm_close = rule.after == CompletionAction::Close;
                                        }
                                        if ui.button("Remove").clicked() {
                                            self.form_error = self
                                                .submit(
                                                    queue,
                                                    DesktopCommand::RemoveSchedule(
                                                        rule.name.clone(),
                                                    ),
                                                    PendingAction::SaveSchedule,
                                                )
                                                .err()
                                                .unwrap_or_default();
                                        }
                                    });
                                }
                            });
                        ui.separator();
                    }
                    ui.horizontal(|ui| {
                        ui.label("Schedule name");
                        ui.text_edit_singleline(name);
                    });
                    if let Some((_, filename)) = job {
                        let choose_queue = ui
                            .horizontal_wrapped(|ui| {
                                ui.label(format!("Start {filename}"));
                                ui.button("Schedule a queue").clicked()
                            })
                            .inner;
                        if choose_queue {
                            *job = None;
                        }
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(all_queues, "All queues");
                            if !*all_queues {
                                let current = queues
                                    .iter()
                                    .find(|queue| queue.id == *queue_id)
                                    .map_or("Main", |queue| queue.name.as_str());
                                egui::ComboBox::from_id_salt("schedule_queue")
                                    .selected_text(current)
                                    .show_ui(ui, |ui| {
                                        for queue in queues {
                                            ui.selectable_value(
                                                queue_id,
                                                queue.id.clone(),
                                                &queue.name,
                                            );
                                        }
                                    });
                            }
                            ui.selectable_value(action, ScheduleAction::Start, "Start");
                            ui.selectable_value(action, ScheduleAction::Pause, "Pause");
                        });
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .selectable_label(calendar.is_none(), "After a delay")
                            .clicked()
                        {
                            *calendar = None;
                        }
                        if ui
                            .selectable_label(calendar.is_some(), "At a local time")
                            .clicked()
                            && calendar.is_none()
                        {
                            *calendar = Some(CalendarSchedule {
                                time: "08:00".into(),
                                timezone: "UTC".into(),
                                weekdays: String::new(),
                            });
                        }
                    });
                    if let Some(day) = calendar {
                        ui.horizontal(|ui| {
                            ui.label("Time (HH:MM)");
                            ui.add(egui::TextEdit::singleline(&mut day.time).desired_width(60.0));
                            ui.label("Time zone");
                            ui.add(
                                egui::TextEdit::singleline(&mut day.timezone)
                                    .hint_text("Europe/London"),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("Days");
                            ui.add(
                                egui::TextEdit::singleline(&mut day.weekdays)
                                    .hint_text("Every day, or Mon, Wed, Fri"),
                            );
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.label("Run in");
                            ui.add(
                                egui::DragValue::new(delay)
                                    .range(1..=schedule::MAX_MINUTES)
                                    .suffix(" min"),
                            );
                            ui.label("Repeat every");
                            ui.add(
                                egui::DragValue::new(repeat)
                                    .range(0..=schedule::MAX_MINUTES)
                                    .suffix(" min"),
                            );
                            ui.label("0 runs once");
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label("Missed runs");
                        egui::ComboBox::from_id_salt("schedule_missed_runs")
                            .selected_text(on_missed.label())
                            .show_ui(ui, |ui| {
                                for policy in MissedPolicy::VALUES {
                                    ui.selectable_value(on_missed, policy, policy.label());
                                }
                            });
                    });
                    if *action == ScheduleAction::Start {
                        ui.horizontal(|ui| {
                            ui.label("After the downloads finish");
                            egui::ComboBox::from_id_salt("schedule_completion")
                                .selected_text(after.label())
                                .show_ui(ui, |ui| {
                                    for choice in CompletionAction::VALUES {
                                        ui.selectable_value(after, choice, choice.label());
                                    }
                                });
                        });
                        if *after == CompletionAction::Close {
                            ui.checkbox(confirm_close, "Allow this schedule to close Drift");
                        }
                    }
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        let ready = *action == ScheduleAction::Pause
                            || *after != CompletionAction::Close
                            || *confirm_close;
                        if ui
                            .add_enabled(ready, primary(ui, "Save schedule"))
                            .clicked()
                        {
                            let request = ScheduleRequest {
                                name: name.clone(),
                                queue: queue_id.clone(),
                                target: if let Some((id, _)) = job {
                                    ScheduleTarget::Job(id.clone())
                                } else if *all_queues {
                                    ScheduleTarget::AllQueues
                                } else {
                                    ScheduleTarget::Queue
                                },
                                action: *action,
                                delay_minutes: if calendar.is_none() { *delay } else { 0 },
                                interval_minutes: (calendar.is_none() && *repeat != 0)
                                    .then_some(*repeat),
                                calendar: calendar.clone(),
                                on_missed: *on_missed,
                                after: if *action == ScheduleAction::Start {
                                    *after
                                } else {
                                    CompletionAction::None
                                },
                            };
                            self.form_error = self
                                .submit(
                                    queue,
                                    DesktopCommand::SaveSchedule(request),
                                    PendingAction::SaveSchedule,
                                )
                                .err()
                                .unwrap_or_default();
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
                        if ui.add(primary(ui, "Cancel downloads")).clicked() {
                            self.act(queue, ids, Action::Cancel);
                            keep = false;
                        }
                        if ui.button("Keep downloads").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::KeyboardShortcuts => {
                    ui.heading("Keyboard shortcuts");
                    let modifier = if cfg!(target_os = "macos") {
                        "⌘"
                    } else {
                        "Ctrl+"
                    };
                    egui::Grid::new("keyboard_shortcuts").show(ui, |ui| {
                        for (key, action) in [
                            ("N", "Add downloads"),
                            ("Shift+V", "Open batch download"),
                            ("F", "Search downloads"),
                            ("A", "Select shown downloads"),
                            ("Q", "Exit Drift"),
                        ] {
                            ui.label(format!("{modifier}{key}"));
                            ui.label(action);
                            ui.end_row();
                        }
                        for (key, action) in [
                            ("Space", "Pause or resume selection"),
                            ("Delete", "Remove inactive downloads"),
                        ] {
                            ui.label(key);
                            ui.label(action);
                            ui.end_row();
                        }
                    });
                    if ui.button("Close").clicked() {
                        keep = false;
                    }
                }
                Dialog::About { update_file } => {
                    ui.heading("About Drift");
                    ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                    ui.label("Stable channel");
                    let status = queue.update_status();
                    match &status {
                        UpdateStatus::Disabled => {
                            ui.label("This build uses manual or package-manager updates.");
                        }
                        UpdateStatus::Idle => {}
                        UpdateStatus::Checking => {
                            ui.label("Checking for updates…");
                        }
                        UpdateStatus::Available { version, notes } => {
                            ui.label(format!("Drift {version} is available."));
                            ui.hyperlink_to("Release notes", notes);
                            let label = ui.label("Save verified package to");
                            ui.add(egui::TextEdit::singleline(update_file).desired_width(475.0))
                                .labelled_by(label.id);
                            if ui
                                .add_enabled(
                                    !update_file.trim().is_empty(),
                                    egui::Button::new("Download package"),
                                )
                                .clicked()
                            {
                                self.form_error = queue
                                    .download_update(PathBuf::from(update_file.trim()))
                                    .err()
                                    .unwrap_or_default();
                            }
                            error_text(ui, &self.form_error);
                        }
                        UpdateStatus::Downloading => {
                            ui.label("Downloading and verifying the update package…");
                        }
                        UpdateStatus::Downloaded { version, file } => {
                            ui.label(format!("Verified Drift {version} package"));
                            ui.add(
                                egui::Label::new(file.display().to_string())
                                    .wrap()
                                    .selectable(true),
                            );
                            if let Some(folder) = file.parent()
                                && ui.button("Show download folder").clicked()
                            {
                                self.open_path(folder);
                            }
                        }
                        UpdateStatus::Current => {
                            ui.label("Drift is up to date for this platform.");
                        }
                        UpdateStatus::Unavailable(error) => {
                            ui.label(error);
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !matches!(
                                    status,
                                    UpdateStatus::Disabled
                                        | UpdateStatus::Checking
                                        | UpdateStatus::Downloading
                                ),
                                egui::Button::new("Check now"),
                            )
                            .clicked()
                        {
                            queue.check_for_update();
                        }
                        if ui.button("Close").clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::ScheduledClose { message, deadline } => {
                    ui.heading("Scheduled downloads complete");
                    ui.label(&*message);
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    ui.label(format!(
                        "Closing Drift in {} seconds",
                        remaining.as_millis().div_ceil(1000)
                    ));
                    if ui.button("Keep Drift open").clicked() {
                        keep = false;
                    } else if remaining.is_zero() {
                        self.closing = true;
                        keep = false;
                        ctx.request_repaint();
                    } else {
                        ctx.request_repaint_after(remaining.min(Duration::from_secs(1)));
                    }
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
        };
        let bounds = ctx.content_rect().size() - egui::vec2(40.0, 40.0);
        let modal = egui::Modal::new(egui::Id::unique("drift-dialog")).show(ctx, |ui| {
            egui::ScrollArea::both()
                .id_salt(dialog_kind)
                .max_width(bounds.x.max(100.0))
                .max_height(bounds.y.max(100.0))
                .show(ui, show);
        });
        if keep && (is_close_error || self.pending.is_some() || !modal.should_close()) {
            self.dialog = Some(dialog);
        }
    }
}

impl eframe::App for Drift {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Ok((_, updates)) = &self.queue {
            let appearance = updates.borrow().settings.appearance;
            if self.appearance != appearance {
                self.appearance = appearance;
                appearance::apply(ctx, appearance);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let (queue, snapshot) = match &self.queue {
            Ok((queue, updates)) => (queue.clone(), Arc::clone(&updates.borrow())),
            Err(error) => {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.heading("Could not open Drift");
                    ui.label(error);
                });
                return;
            }
        };
        let EngineSnapshot {
            jobs,
            queues,
            settings,
            save_error,
            storage_error,
        } = snapshot.as_ref();
        let filtered = self.queue_filter.as_ref().map(|id| {
            jobs.iter()
                .filter(|job| job.queue_id == *id)
                .cloned()
                .collect::<Vec<_>>()
        });
        let jobs = filtered.as_deref().unwrap_or(jobs);
        if ctx.input(|input| input.viewport().close_requested()) && !self.ready_to_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.closing {
                self.closing = true;
                self.dialog = None;
            }
        }
        self.poll_command(&ctx);
        if !self.closing
            && let Some(request) =
                queue.take_open_request(self.dialog.is_none() && self.pending.is_none())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            match request {
                OpenRequest::Activate => ctx.request_repaint(),
                OpenRequest::Download(url) => self.add_dialog(settings, queues, url),
                OpenRequest::Site(url) => {
                    self.dialog = Some(Dialog::SiteGrabber(Box::new(
                        site::SiteDialog::new(&settings.folder).with_address(url),
                    )));
                }
            }
        }
        if self.dialog.is_none() && self.pending.is_none() {
            if self.closing && !self.ready_to_close {
                if let Err(error) =
                    self.submit(queue.as_ref(), DesktopCommand::Close, PendingAction::Close)
                {
                    self.dialog = Some(Dialog::CloseError(error));
                }
            } else if !self.closing {
                self.handle_drop(&ctx, queue.as_ref(), queues);
                if self.dialog.is_none() {
                    self.global_shortcuts(&ctx, settings, queues);
                }
            }
        }
        if !self.closing
            && self.dialog.is_none()
            && self.pending.is_none()
            && let Some(notice) = queue.take_completion()
        {
            let message = format!(
                "{} finished with {} successful and {} unsuccessful downloads.",
                notice.schedule, notice.succeeded, notice.unsuccessful
            );
            self.dialog = Some(match notice.action {
                CompletionAction::Close => Dialog::ScheduledClose {
                    message,
                    deadline: Instant::now() + Duration::from_secs(60),
                },
                _ => Dialog::Message(message),
            });
        }
        self.sidebar(ui, jobs, settings, queue.as_ref());
        let notice = if save_error.is_empty() {
            storage_error.as_deref().unwrap_or_default()
        } else {
            save_error
        };
        self.main_panel(ui, jobs, queues, settings, notice, queue.as_ref());
        self.show_dialog(&ctx, queue.as_ref(), &snapshot);
        if self.closing || self.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(220));
        }
    }
}

const DOWNLOAD_ROW_HEIGHT: f32 = 27.0;

fn row(
    ui: &mut egui::Ui,
    columns: &[f32; 6],
    mut cell: impl FnMut(&mut egui::Ui, usize, egui::Vec2),
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (index, width) in columns.iter().enumerate() {
            ui.allocate_ui_with_layout(
                egui::vec2(*width, DOWNLOAD_ROW_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    cell(ui, index, egui::vec2(*width, 25.0));
                },
            );
        }
    });
}

fn primary<'a>(ui: &egui::Ui, text: &'a str) -> egui::Button<'a> {
    egui::Button::new(
        RichText::new(text)
            .color(appearance::accent_ink(ui.visuals()))
            .strong(),
    )
    .fill(ui.visuals().hyperlink_color)
    .min_size(egui::vec2(127.0, 30.0))
}

fn stat(ui: &mut egui::Ui, title: &str, value: &str, color: Color32) {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(ui.visuals().window_fill)
        .stroke(egui::Stroke::new(1.0, ui.visuals().window_stroke.color))
        .corner_radius(6)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width((width - 26.0).max(35.0));
            ui.label(RichText::new(title).color(ui.visuals().weak_text_color()));
            ui.label(RichText::new(value).size(23.0).color(color).strong());
        });
}

fn error_text(ui: &mut egui::Ui, error: &str) {
    ui.add_space(8.0);
    if !error.is_empty() {
        ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
    }
}

fn status_color(ui: &egui::Ui, status: Status) -> Color32 {
    match status {
        Status::Downloading | Status::Completed => ui.visuals().hyperlink_color,
        Status::Paused => ui.visuals().warn_fg_color,
        Status::Failed => ui.visuals().error_fg_color,
        _ => ui.visuals().weak_text_color(),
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
