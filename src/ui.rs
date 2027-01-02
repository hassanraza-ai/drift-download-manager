mod automation;
mod batch;
mod completion;
mod drop_zone;
mod grabber;
mod help;
mod history;
mod job_menu;
mod navigation;
mod quality;
mod remote;
mod shell;
mod ssh;
mod statistics;
#[cfg(test)]
mod tests;
mod updates;
mod verification;
mod welcome;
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

use drift_platform::Launch;
use drift_ui::{
    Palette,
    keys::{self, Command as Shortcut},
    locale::{self, tr},
    palette,
};
use queue::desktop::Desktop;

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
            Self::All => tr("All downloads"),
            Self::Active => tr("In progress"),
            Self::Paused => tr("Paused"),
            Self::Completed => tr("Completed"),
            Self::Failed => tr("Failed"),
            Self::Cancelled => tr("Cancelled"),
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
        }
    }

    fn contains(self, status: Status) -> bool {
        match self {
            Self::All => true,
            Self::Active => status.busy(),
            Self::Paused => status == Status::Paused,
            Self::Completed => matches!(
                status,
                Status::Completed | Status::Unmerged | Status::Skipped
            ),
            Self::Failed => matches!(status, Status::Failed | Status::NeedsRepair),
            Self::Cancelled => status == Status::Cancelled,
        }
    }
}

#[derive(Default)]
struct Access {
    browser_target: Option<String>,
    remote: remote::Browser,
    ftp_active: bool,
    ftp_ascii: bool,
    checks: Option<batch::Checks>,
    preview: Option<quality::Preview>,
    connections: usize,
    mirrors: String,
    fastest_mirror: bool,
    proxy: String,
    pac: String,
    proxy_login: String,
    no_proxy: String,
    user_agent: String,
    accept: String,
    accept_language: String,
    connect_seconds: u64,
    stall_seconds: u64,
    referer: String,
    login: String,
    ssh_user: String,
    ssh_login: String,
    ssh_host_key: String,
    host_review: ssh::Check,
}

impl Access {
    fn from_job(job: &Job) -> Self {
        let net = &job.options.network;
        Self {
            connections: job.options.connections.unwrap_or_default(),
            proxy: net.proxy.clone().unwrap_or_default(),
            pac: net.pac.clone().unwrap_or_default(),
            proxy_login: net.proxy_login.clone().unwrap_or_default(),
            no_proxy: net.no_proxy.clone().unwrap_or_default(),
            user_agent: net.user_agent.clone().unwrap_or_default(),
            accept: net.accept.clone().unwrap_or_default(),
            accept_language: net.accept_language.clone().unwrap_or_default(),
            connect_seconds: net.connect_seconds.unwrap_or_default(),
            stall_seconds: net.stall_seconds.unwrap_or_default(),
            referer: net.referer.clone().unwrap_or_default(),
            login: net.login.clone().unwrap_or_default(),
            ..Self::default()
        }
    }
    fn connections(&self) -> Option<usize> {
        (self.connections != 0).then_some(self.connections)
    }
    fn edit(&mut self, ui: &mut egui::Ui, sftp: bool, direct: bool) {
        if sftp {
            ui.horizontal(|ui| {
                ui.label(tr("SSH user"));
                ui.add(egui::TextEdit::singleline(&mut self.ssh_user).desired_width(150.0))
                    .accessible_name(tr("SSH user"));
            });
            ui.horizontal(|ui| {
                ui.label(tr("SFTP login"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.ssh_login)
                        .hint_text(tr("Profile name or blank for SSH agent")),
                )
                .accessible_name(tr("SFTP login"));
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.ssh_host_key)
                    .desired_width(490.0)
                    .hint_text(tr("Verified host fingerprint (SHA256:…)")),
            )
            .accessible_name(tr("Verified SSH host fingerprint"));
        } else {
            ui.horizontal(|ui| {
                ui.label(tr("HTTPS login"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.login)
                        .desired_width(305.0)
                        .hint_text(tr("Optional saved profile name")),
                )
                .accessible_name(tr("HTTPS login"))
                .on_hover_text(tr(
                    "Use the name from drift login set. Never paste passwords here.",
                ));
            });
            ui.collapsing(tr("Connection and proxy"), |ui| {
                egui::Grid::new("job-connection")
                    .num_columns(2)
                    .show(ui, |ui| {
                        if direct {
                            ui.label(tr("Connections"));
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut self.connections).range(0..=32))
                                    .accessible_name(tr("Connections"));
                                ui.label(tr("0 uses the app default"));
                            });
                            ui.end_row();
                        }
                        for (label, field, hint) in [
                            (
                                tr("Proxy"),
                                &mut self.proxy,
                                tr("HTTP, HTTPS or SOCKS URL without credentials"),
                            ),
                            (
                                tr("Proxy login"),
                                &mut self.proxy_login,
                                tr("Saved proxy_basic name for HTTPS only"),
                            ),
                            (tr("Exceptions"), &mut self.no_proxy, "localhost, .example.org"),
                            ("Accept", &mut self.accept,"application/pdf"),
                            ("Accept-Language", &mut self.accept_language,"en-GB, en;q=0.8"),
                            (
                                tr("User agent"),
                                &mut self.user_agent,
                                tr("Default Drift user agent"),
                            ),
                        ] {
                            ui.label(label);
                            ui.add(
                                egui::TextEdit::singleline(field)
                                    .desired_width(340.)
                                    .hint_text(hint),
                            )
                            .accessible_name(label);
                            ui.end_row();
                        }
                        for (label, field, default) in [
                            (tr("Connect timeout"), &mut self.connect_seconds, 15),
                            (tr("Stall timeout"), &mut self.stall_seconds, 30),
                        ] {
                            ui.label(label);
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(field).range(0..=3600).suffix(" s"))
                                    .accessible_name(label);
                                ui.label(format!("0 uses {default} seconds"));
                            });
                            ui.end_row();
                        }
                    });
                ui.collapsing(tr("Proxy auto-configuration (PAC)"), |ui| {
                    ui.label(tr("Paste simple FindProxyForURL host rules. Leave manual proxy fields blank. Saved with this job."));
                    ui.add(egui::TextEdit::multiline(&mut self.pac)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(485.).desired_rows(4)
                        .hint_text("function FindProxyForURL(url, host) { return \"DIRECT\"; }"))
                        .accessible_name(tr("PAC policy"));
                });
            });
            ui.horizontal(|ui| {
                ui.label(tr("Referrer"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.referer)
                        .desired_width(390.)
                        .hint_text(tr("Optional HTTP(S) page without query or fragment")),
                )
                .accessible_name(tr("Referrer"));
            });
        }
    }
    fn network(&self, sftp: bool, limit: u64) -> queue::Network {
        let field = |s: &str| (!sftp && !s.trim().is_empty()).then(|| s.trim().to_owned());
        queue::Network {
            limit,
            ftp_active: self.ftp_active && !sftp,
            ftp_ascii: self.ftp_ascii && !sftp,
            proxy: field(&self.proxy),
            pac: field(&self.pac),
            proxy_login: field(&self.proxy_login),
            no_proxy: field(&self.no_proxy),
            user_agent: field(&self.user_agent),
            accept: field(&self.accept),
            accept_language: field(&self.accept_language),
            connect_seconds: (!sftp && self.connect_seconds > 0).then_some(self.connect_seconds),
            stall_seconds: (!sftp && self.stall_seconds > 0).then_some(self.stall_seconds),
            referer: (!sftp && !self.referer.trim().is_empty())
                .then(|| self.referer.trim().to_owned()),
            login: (!sftp && !self.login.trim().is_empty()).then(|| self.login.trim().to_owned()),
            ssh_login: (sftp && !self.ssh_login.trim().is_empty())
                .then(|| self.ssh_login.trim().to_owned()),
            ssh_user: sftp.then(|| self.ssh_user.trim().to_owned()),
            ssh_host_key: sftp.then(|| self.ssh_host_key.trim().to_owned()),
            ..Default::default()
        }
    }
}

enum Dialog {
    Help(String),
    Automation(Box<automation::Editor>),
    Welcome(Box<welcome::Setup>),
    Statistics(statistics::Dashboard),
    Completion(completion::Draft),
    Add {
        links: String,
        access: Box<Access>,
        description: String,
        checksum: String,
        name: String,
        collision: queue::Collision,
        stream: bool,
        record_seconds: u64,
        record_kib: u64,
        height: u64,
        queue_name: Option<String>,
        queue_names: Vec<String>,
        priority: u8,
        limit: u64,
        later: bool,
        folder: FolderField,
    },
    Settings {
        startup: Option<Result<bool, String>>,
        capture: Option<Result<bool, String>>,
        report: Option<String>,
        desktop: Box<Desktop>,
        folder: FolderField,
        active: usize,
        connections: usize,
        watch_clipboard: bool,
        limits: queue::automation::Limits,
    },
    Rename(String, String),
    Refresh(String, String),
    HttpSettings(String, u8, Box<Access>),
    Speed(String, u64),
    Properties(String, Box<verification::Review>),
    Remove(Vec<String>),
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
        let destination = ui.label(RichText::new(tr("Save to")).strong());
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(385.0))
                .labelled_by(destination.id);
            if ui.button(tr("Browse…")).clicked() {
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
            let colors = palette(ui.ctx());
            egui::Frame::new()
                .fill(colors.bg)
                .inner_margin(9)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(current.parent().is_some(), egui::Button::new(tr("Up")))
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
                    if ui.button(tr("Use this folder")).clicked() {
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
    graph: statistics::Graph,
    language: Option<&'static str>,
    completion: completion::Completion,
    updates: updates::Updates,
    drop_zone: drop_zone::DropZone,
    shell: shell::Shell,
    history: history::History,
    navigation: navigation::Navigation,
    #[cfg(test)]
    first_row: Option<String>,
    appearance: Option<(Palette, u16)>,
    shortcut: Option<Shortcut>,
    grabber: grabber::Grabber,
    launches: Option<std::sync::mpsc::Receiver<Launch>>,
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
    active_view: Option<(Filter, queue::desktop::HistoryOptions)>,
    selection: HashSet<String>,
    dialog: Option<Dialog>,
    form_error: String,
    focus_links: bool,
    closing: bool,
    allocation_notice: bool,
    ready_to_close: bool,
}

impl Drift {
    pub fn new(ctx: &egui::Context, queue: Result<Queue, String>, initial: Launch) -> Self {
        Palette::new(&Desktop::default(), false).apply(ctx);
        let directory = queue::data_dir();
        if let Ok(queue) = &queue {
            queue.start();
        }
        let events = queue.as_ref().ok().map(|queue| {
            let ctx = ctx.clone();
            queue.subscribe(move || ctx.request_repaint())
        });
        let watch_clipboard = queue.as_ref().ok().and_then(|queue| {
            let settings = queue.snapshot().1;
            settings
                .watch_clipboard
                .then_some(settings.desktop.clipboard)
        });
        let clipboard_ctx = ctx.clone();
        let clipboard = crate::clipboard::Clipboard::start(watch_clipboard, move || {
            clipboard_ctx.request_repaint()
        });
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let browser = queue.as_ref().ok().and_then(|queue| {
            let ctx = ctx.clone();
            match crate::browser::Bridge::start(
                &directory,
                queue.clone(),
                tx.clone(),
                move |focus| {
                    if focus {
                        shell::show(&ctx);
                    } else {
                        ctx.request_repaint();
                    }
                },
            ) {
                Ok(bridge) => Some(bridge),
                Err(error) => {
                    eprintln!("Drift browser integration: {error}");
                    None
                }
            }
        });
        let normal_start = initial == Launch::Focus;
        if !normal_start {
            let _ = tx.try_send(initial);
        }
        let cli = queue.as_ref().ok().and_then(|queue| {
            let ctx = ctx.clone();
            let activate = ctx.clone();
            drift_cli::Server::start_desktop(
                &directory,
                queue.clone(),
                move || ctx.request_repaint(),
                move |uri| {
                    let launch = drift_platform::parse_launch(uri.as_deref())?;
                    if launch != Launch::Focus {
                        tx.try_send(launch).map_err(|_| {
                            std::io::Error::other("Finish reviewing pending links first.")
                        })?;
                    }
                    shell::show(&activate);
                    Ok(())
                },
            )
            .map_err(|e| eprintln!("CLI server: {e}"))
            .ok()
        });
        let mut desktop = Self::with_services(queue, events, clipboard, browser, cli);
        desktop.launches = Some(rx);
        if normal_start && let Some(events) = &desktop.events {
            let state = events.borrow();
            if state.settings.desktop.setup_pending && state.jobs.is_empty() {
                desktop.dialog = Some(Dialog::Welcome(Box::new(welcome::Setup::new(
                    &state.settings,
                ))));
            }
        }
        desktop
    }

    fn external_review(&mut self, settings: &Settings) {
        if self.dialog.is_some() || self.grabber.open || self.pending.is_some() || self.closing {
            return;
        }
        match self.launches.as_ref().and_then(|rx| rx.try_recv().ok()) {
            Some(Launch::Add { url, referer }) => {
                self.add_dialog(settings, url);
                if let Some(Dialog::Add { access, .. }) = &mut self.dialog {
                    access.referer = referer.unwrap_or_default();
                }
            }
            Some(Launch::BrowserReview {
                url,
                referer,
                user_agent,
            }) => {
                self.add_dialog(settings, url.clone());
                if let Some(Dialog::Add { access, .. }) = &mut self.dialog {
                    access.browser_target = Some(url);
                    access.referer = referer;
                    access.user_agent = user_agent;
                }
            }
            Some(Launch::Grab(url)) => self.grabber.review(url),
            _ => (),
        }
    }

    fn with_services(
        queue: Result<Queue, String>,
        events: Option<queue::Events>,
        clipboard: crate::clipboard::Clipboard,
        browser: Option<crate::browser::Bridge>,
        cli: Option<drift_cli::Server>,
    ) -> Self {
        let grabber = grabber::Grabber::new(
            &events
                .as_ref()
                .map(|e| e.borrow().settings.folder.clone())
                .unwrap_or_else(queue::home),
        );
        Self {
            updates: Default::default(),
            completion: Default::default(),
            shell: Default::default(),
            drop_zone: Default::default(),
            history: Default::default(),
            navigation: Default::default(),
            graph: Default::default(),
            appearance: None,
            language: None,
            #[cfg(test)]
            first_row: None,
            shortcut: None,
            grabber,
            launches: None,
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
            active_view: None,
            selection: HashSet::new(),
            dialog: None,
            form_error: String::new(),
            focus_links: false,
            closing: false,
            allocation_notice: false,
            ready_to_close: false,
        }
    }

    fn add_dialog(&mut self, settings: &Settings, links: String) {
        self.dialog = Some(Dialog::Add {
            links,
            access: Default::default(),
            description: String::new(),
            checksum: String::new(),
            name: String::new(),
            collision: Default::default(),
            stream: false,
            record_seconds: 0,
            record_kib: 4_194_304,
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

    fn sidebar(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let colors = palette(ui.ctx());
        let width = Filter::ALL
            .iter()
            .map(|f| measure(ui, f.label(), 14.) + 96.)
            .fold(192., f32::max)
            .min(280.)
            .min(ui.available_width() * 0.44);
        (if locale::rtl() {
            egui::Panel::right("library")
        } else {
            egui::Panel::left("library")
        })
        .resizable(false)
        .exact_size(width)
        .frame(egui::Frame::new().fill(colors.side).inner_margin(16))
        .show(ui, |ui| {
            let sidebar_height = ui.available_height().max(568.);
            egui::ScrollArea::vertical()
                .id_salt("library-scroll")
                .show(ui, |ui| {
                    ui.set_height(sidebar_height);
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 7, colors.accent);
                        let p = rect.min;
                        ui.painter().line(
                            vec![
                                p + egui::vec2(18.0, 8.0),
                                p + egui::vec2(18.0, 21.0),
                                p + egui::vec2(12.0, 15.0),
                                p + egui::vec2(18.0, 21.0),
                                p + egui::vec2(24.0, 15.0),
                            ],
                            (2.0, colors.ink),
                        );
                        ui.painter().line(
                            vec![
                                p + egui::vec2(10.0, 23.0),
                                p + egui::vec2(10.0, 28.0),
                                p + egui::vec2(26.0, 28.0),
                                p + egui::vec2(26.0, 23.0),
                            ],
                            (2.0, colors.ink),
                        );
                        ui.label(RichText::new("Drift").size(28.0).strong());
                    });
                    if queue::portable::root().is_some() {
                        ui.colored_label(colors.accent, "Portable");
                    } else {
                        ui.add_space(28.0);
                    }
                    ui.label(
                        RichText::new(tr("LIBRARY"))
                            .size(11.0)
                            .strong()
                            .color(colors.muted),
                    );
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
                    ui.add_enabled_ui(
                        !self.closing && self.pending.is_none() && self.dialog.is_none(),
                        |ui| {
                            ui.menu_button("Queue actions", |ui| {
                                ui.strong(self.queue_filter.as_deref().unwrap_or("All queues"));
                                ui.label(tr("Includes jobs hidden by search or status."));
                                for (start, label) in
                                    [(false, "Pause all"), (true, "Resume all paused")]
                                {
                                    if ui.button(label).clicked() {
                                        if let Ok(queue) = &self.queue {
                                            self.pending =
                                                Some(queue.request_queue(
                                                    self.queue_filter.clone(),
                                                    start,
                                                ));
                                        }
                                        ui.close();
                                    }
                                }
                            });
                        },
                    );
                    for (filter, count) in Filter::ALL.into_iter().zip(self.history.counts) {
                        let selected = self.filter == filter;
                        let title = RichText::new(format!("{}    {count}", filter.label())).color(
                            if selected {
                                colors.accent
                            } else {
                                colors.muted
                            },
                        );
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
                        let shortcut = keys::new_download(&settings.desktop);
                        ui.label(
                            RichText::new(format!("{shortcut}  {}", tr("Add download")))
                                .size(12.0)
                                .color(colors.muted),
                        );
                        ui.add_space(7.0);
                        if settings.desktop.close != queue::desktop::CloseBehavior::Exit
                            && ui.button(tr("Quit Drift")).clicked()
                        {
                            self.closing = true;
                            self.grabber.pause();
                            ui.ctx().request_repaint();
                        }
                        if ui
                            .add_enabled(!self.closing, egui::Button::new(tr("Statistics")))
                            .clicked()
                        {
                            self.dialog = Some(Dialog::Statistics(Default::default()));
                        }
                        if ui
                            .add_enabled(
                                !self.closing,
                                egui::Button::new(tr("Queues and schedules")),
                            )
                            .clicked()
                        {
                            self.form_error.clear();
                            self.dialog = Some(Dialog::Automation(Box::new(
                                automation::Editor::new(&settings.automation),
                            )));
                        }
                        if !self.closing && self.completion.button(ui) {
                            self.dialog = Some(Dialog::Completion(Default::default()));
                        }
                        if ui
                            .add_enabled(!self.closing, egui::Button::new(tr("Setup and import")))
                            .clicked()
                        {
                            self.form_error.clear();
                            self.dialog =
                                Some(Dialog::Welcome(Box::new(welcome::Setup::new(settings))));
                        }
                        let title = if self.grabber.running() {
                            "Site grabber • Active"
                        } else {
                            tr("Site grabber")
                        };
                        if ui
                            .add_enabled(!self.closing, egui::Button::new(title))
                            .clicked()
                        {
                            self.grabber.open = true;
                        }
                        if ui
                            .add_enabled(!self.closing, egui::Button::new(tr("Settings")))
                            .clicked()
                        {
                            self.form_error.clear();
                            self.dialog = Some(Dialog::Settings {
                                startup: None,
                                capture: None,
                                report: None,
                                desktop: Box::new(settings.desktop.clone()),
                                folder: FolderField::new(&settings.folder),
                                active: settings.active,
                                connections: settings.connections,
                                watch_clipboard: settings.watch_clipboard,
                                limits: settings.automation.limits,
                            });
                        }
                    });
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
        let colors = palette(ui.ctx());
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(colors.bg).inner_margin(22))
            .show(ui, |ui| {
                let headers = history::headers();
                let layout = settings
                    .desktop
                    .history_views
                    .get(self.filter.key())
                    .copied()
                    .unwrap_or(settings.desktop.history);
                if self.active_view != Some((self.filter, layout)) {
                    if self.active_view.is_some() || self.sort.is_none() {
                        self.sort = layout.sort;
                    }
                    self.active_view = Some((self.filter, layout));
                }
                self.history.set_group(layout.group);
                let order = layout.order.indices();
                let mut widths = history::widths(layout);
                for (width, label) in widths.iter_mut().zip(headers) {
                    if *width > 0. {
                        *width = width.max(measure(ui, label, 14.) + 34.);
                    }
                }
                for label in [
                    "Downloading",
                    "Needs repair",
                    "Cancelled",
                    "Cancelling",
                    "Completed",
                    "Completed (unmerged)",
                    "Skipped",
                    "Failed",
                    "Paused",
                    "Pausing",
                    "Queued",
                ] {
                    widths[1] = widths[1].max(measure(ui, tr(label), 14.) + 10.);
                }
                if self
                    .sort
                    .is_some_and(|(column, _)| widths.get(column).is_none_or(|w| *w == 0.))
                {
                    self.sort = None;
                }
                let fixed = widths[1..].iter().sum::<f32>()
                    + 49.
                    + 4. * widths[6..].iter().filter(|w| **w > 0.).count() as f32;
                let min_width = (fixed + widths[0]).max(
                    measure(ui, self.filter.label(), 29.)
                        + measure(ui, tr("Add download"), 15.)
                        + 270.,
                );
                let mut content = |ui: &mut egui::Ui| {
                    ui.set_min_width(min_width);
                    ui.set_min_height(390.);
                    ui.horizontal(|ui| {
                        ui.heading(RichText::new(self.filter.label()).size(29.0).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(!self.closing, primary(ui, tr("Add download")))
                                .clicked()
                            {
                                self.add_dialog(settings, String::new());
                            }
                            let search = ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.search)
                                        .id(egui::Id::unique("history-search"))
                                        .desired_width(185.0)
                                        .hint_text(tr("Search files and sites")),
                                )
                                .accessible_name(tr("Search files and sites"));
                            if self.shortcut == Some(Shortcut::Search) {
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
                        ui.horizontal_wrapped(|ui| {
                            let caption = if links.lines().count() == 1 {
                                "Link copied to clipboard".into()
                            } else {
                                format!("{} links copied to clipboard", links.lines().count())
                            };
                            ui.label(RichText::new(caption).color(colors.accent));
                            if let Some(host)=crate::clipboard::single_site(&links)
                                && ui.button(format!("Ignore {host}")).on_hover_text(tr("Stop suggestions for this site and its subdomains. Undo in Settings.")).clicked(){
                                    self.pending=Some(queue.ignore_clipboard_site(host));
                                    self.clipboard.dismiss();
                                }
                            if ui.button(tr("Review links")).clicked() {
                                self.clipboard.dismiss();
                                self.add_dialog(settings, links);
                            }
                            if ui.button(tr("Dismiss")).clicked() {
                                self.clipboard.dismiss();
                            }
                        });
                    }
                    self.completion.banner(ui);
                    if let Some(message) = self.shell.message() {
                        ui.colored_label(colors.amber, message);
                    }
                    if self.shell.limit() != 0 {
                        ui.label(format!("Temporary speed cap: {} KiB/s", self.shell.limit()));
                    }
                    ui.add_space(18.0);
                    let rate = self.history.rate;
                    let completed = self.history.completed;
                    ui.columns(3, |tiles| {
                        stat(
                            &mut tiles[0],
                            tr("Downloading"),
                            &self.history.active.to_string(),
                            colors.text,
                        );
                        stat(
                            &mut tiles[1],
                            tr("Combined speed"),
                            &format!("{}/s", bytes(rate)),
                            colors.accent,
                        );
                        stat(
                            &mut tiles[2],
                            tr("Completed"),
                            &completed.to_string(),
                            colors.text,
                        );
                    });
                    ui.add_space(16.0);

                    let visible = self
                        .history
                        .rows(jobs, self.filter, &self.search, self.sort);
                    egui::Frame::new()
                        .fill(colors.panel)
                        .stroke(egui::Stroke::new(1.0, colors.line))
                        .corner_radius(6)
                        .show(ui, |ui| {
                            let height = (ui.available_height() - 65.0).max(110.0);
                            let width = ui.available_width();
                            ui.set_min_size(egui::vec2(width, height));
                            let mut columns = widths;
                            columns[0] = width - fixed;
                            egui::Frame::new()
                                .fill(colors.side)
                                .inner_margin(egui::Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    row(ui, &columns, &order, |ui, index, size| {
                                        let name = headers[index];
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
                                                    RichText::new(title)
                                                        .color(colors.muted)
                                                        .strong(),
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
                                            RichText::new(
                                                tr("Add a direct link to start downloading."),
                                            )
                                            .color(colors.muted),
                                        );
                                    }
                                });
                            } else {
                                let row_height = if settings.desktop.compact { 29.0 } else { 35.0 };
                                let stride = row_height + ui.spacing().item_spacing.y;
                                let viewport = (height - 40.).max(stride);
                                let target = self.navigation.navigate(
                                    self.shortcut,
                                    jobs,
                                    &visible,
                                    &mut self.selection,
                                    (viewport / stride).floor() as usize,
                                );
                                let mut scroll = egui::ScrollArea::vertical()
                                    .auto_shrink([false, false])
                                    .max_height(viewport);
                                if let Some(offset) =
                                    target.and_then(|i| self.navigation.reveal(i, viewport, stride))
                                {
                                    scroll = scroll.vertical_scroll_offset(offset);
                                }
                                let output =
                                    scroll.show_rows(ui, row_height, visible.len(), |ui, rows| {
                                        #[cfg(test)]
                                        {
                                            self.first_row = visible
                                                .get(rows.start)
                                                .map(|&i| jobs[i].name.clone());
                                        }
                                        for row_index in rows {
                                            let job = &jobs[visible[row_index]];
                                            let group = self.history.group;
                                            let boundary = row_index > 0
                                                && group != queue::desktop::HistoryGroup::None
                                                && history::group_key(job, group)
                                                    != history::group_key(
                                                        &jobs[visible[row_index - 1]],
                                                        group,
                                                    );
                                            if boundary {
                                                let rect = ui.available_rect_before_wrap();
                                                ui.painter().hline(
                                                    rect.x_range(),
                                                    rect.top() - 1.,
                                                    egui::Stroke::new(1., colors.accent),
                                                );
                                            }
                                            let selected = self.selection.contains(&job.id);
                                            let fill =
                                                if selected { colors.hover } else { colors.panel };
                                            egui::Frame::new()
                                                .fill(fill)
                                                .inner_margin(egui::Margin::symmetric(
                                                    8,
                                                    if settings.desktop.compact { 1 } else { 4 },
                                                ))
                                                .show(ui, |ui| {
                                                    row(ui, &columns, &order, |ui, index, size| {
                                                        if index == 0 {
                                                            let response = ui
                                                                .add_sized(
                                                                    size,
                                                                    egui::Button::selectable(
                                                                        selected, &job.name,
                                                                    )
                                                                    .truncate(),
                                                                )
                                                                .accessible_name(format!(
                                                                    "{}, {}",
                                                                    job.name,
                                                                    tr(job.status.label())
                                                                ));
                                                            self.navigation.row(
                                                                &response,
                                                                job,
                                                                target == Some(row_index),
                                                            );
                                                            if response.double_clicked()
                                                                && job.status == Status::Completed
                                                            {
                                                                self.open_path(Path::new(
                                                                    &job.path,
                                                                ));
                                                            } else if response.clicked() {
                                                                if ui.input(|input| {
                                                                    input.modifiers.command
                                                                }) {
                                                                    if !self
                                                                        .selection
                                                                        .remove(&job.id)
                                                                    {
                                                                        self.selection
                                                                            .insert(job.id.clone());
                                                                    }
                                                                } else {
                                                                    self.selection.clear();
                                                                    self.selection
                                                                        .insert(job.id.clone());
                                                                }
                                                            }
                                                            response.context_menu(|ui| {
                                                                self.job_menu(
                                                                    ui, job, settings, queue,
                                                                )
                                                            });
                                                            response.on_hover_text(&job.name);
                                                            return;
                                                        }
                                                        if index == 2 {
                                                            if let Some(total) = job
                                                                .total
                                                                .filter(|total| *total != 0)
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
                                                                    .fill(colors.accent),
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
                                                                    egui::Label::new(text)
                                                                        .truncate(),
                                                                );
                                                            }
                                                            return;
                                                        }
                                                        let (value, color) = match index {
                                                            1 => (
                                                                tr(job.status.label()).to_owned(),
                                                                status_color(job.status, colors),
                                                            ),
                                                            3 => (
                                                                job.total.map_or_else(
                                                                    || "—".into(),
                                                                    |size| bytes(size as f64),
                                                                ),
                                                                colors.muted,
                                                            ),
                                                            4 if job.rate > 0.0 => (
                                                                format!("{}/s", bytes(job.rate)),
                                                                colors.text,
                                                            ),
                                                            5 => (eta(job), colors.muted),
                                                            6 => (
                                                                job.queue().to_owned(),
                                                                colors.text,
                                                            ),
                                                            7 => (
                                                                job.options
                                                                    .category
                                                                    .clone()
                                                                    .unwrap_or_else(|| "—".into()),
                                                                colors.text,
                                                            ),
                                                            8 => (
                                                                job.options.priority.to_string(),
                                                                colors.muted,
                                                            ),
                                                            9 => (
                                                                bytes(job.received as f64),
                                                                colors.muted,
                                                            ),
                                                            10 if job.options.network.limit > 0 => {
                                                                (
                                                                    format!(
                                                                        "{}/s",
                                                                        bytes(
                                                                            job.options
                                                                                .network
                                                                                .limit
                                                                                as f64
                                                                        )
                                                                    ),
                                                                    colors.muted,
                                                                )
                                                            }
                                                            11 => (
                                                                job.folder.display().to_string(),
                                                                colors.muted,
                                                            ),
                                                            12 => (
                                                                history::site(job).to_string(),
                                                                colors.text,
                                                            ),
                                                            13 => (
                                                                job.options.description.clone(),
                                                                colors.muted,
                                                            ),
                                                            14 | 15 => (
                                                                (if index == 14 {
                                                                    job.added_at
                                                                } else {
                                                                    job.completed_at
                                                                })
                                                                .map_or_else(
                                                                    || "—".into(),
                                                                    |t| {
                                                                        t.strftime("%Y-%m-%d %H:%M")
                                                                            .to_string()
                                                                    },
                                                                ),
                                                                colors.muted,
                                                            ),
                                                            _ => ("—".into(), colors.muted),
                                                        };
                                                        ui.add_sized(
                                                            size,
                                                            egui::Label::new(
                                                                RichText::new(&value)
                                                                    .size(12.0)
                                                                    .color(color),
                                                            )
                                                            .truncate(),
                                                        )
                                                        .on_hover_text(value);
                                                    });
                                                });
                                        }
                                    });
                                self.navigation.offset = output.state.clamped_offset().y;
                            }
                        });
                    ui.add_space(8.0);
                    if self.shortcut == Some(Shortcut::All) {
                        self.selection = visible.iter().map(|&i| jobs[i].id.clone()).collect();
                    }
                    let selected: Vec<_> = if self.selection.is_empty() {
                        Vec::new()
                    } else {
                        visible
                            .iter()
                            .map(|&i| &jobs[i])
                            .filter(|job| self.selection.contains(&job.id))
                            .collect()
                    };
                    let statuses = |status| selected.iter().any(|job| job.status == status);
                    let stable = !self.closing && self.dialog.is_none() && self.pending.is_none();
                    let ids = || {
                        selected
                            .iter()
                            .map(|job| job.id.clone())
                            .collect::<Vec<_>>()
                    };
                    if stable && !selected.is_empty() {
                        match self.shortcut {
                            Some(Shortcut::Toggle)
                                if statuses(Status::Queued) || statuses(Status::Downloading) =>
                            {
                                self.act(queue, &ids(), Action::Pause)
                            }
                            Some(Shortcut::Toggle) => {
                                let ready = selected
                                    .iter()
                                    .filter(|job| !job.awaiting_browser())
                                    .map(|job| job.id.clone())
                                    .collect::<Vec<_>>();
                                if !ready.is_empty() {
                                    self.act(queue, &ready, Action::Resume)
                                }
                            }
                            Some(Shortcut::Remove) => {
                                let available = selected
                                    .iter()
                                    .filter(|job| !job.status.busy())
                                    .map(|j| j.id.clone())
                                    .collect::<Vec<_>>();
                                if !available.is_empty() {
                                    self.dialog = Some(Dialog::Remove(available));
                                }
                            }
                            Some(Shortcut::Rename) if selected.len() == 1 => {
                                let job = selected[0];
                                self.form_error.clear();
                                self.dialog =
                                    Some(Dialog::Rename(job.id.clone(), job.name.clone()));
                            }
                            _ => (),
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(
                                stable
                                    && (statuses(Status::Queued) || statuses(Status::Downloading)),
                                egui::Button::new(tr("Pause")),
                            )
                            .clicked()
                        {
                            self.act(queue, &ids(), Action::Pause);
                        }
                        if ui
                            .add_enabled(
                                stable
                                    && (statuses(Status::Paused)
                                        || statuses(Status::Unmerged)
                                        || statuses(Status::Failed)
                                        || statuses(Status::Cancelled)),
                                egui::Button::new(tr("Resume / Retry")),
                            )
                            .clicked()
                        {
                            self.act(queue, &ids(), Action::Resume);
                        }
                        if let [job] = selected.as_slice()
                            && job.status == Status::Completed
                            && ui
                                .add_enabled(stable, egui::Button::new(tr("Properties")))
                                .clicked()
                        {
                            self.dialog =
                                Some(Dialog::Properties(job.id.clone(), Default::default()));
                        }
                        if let [job] = selected.as_slice()
                            && job.options.record_seconds.is_some()
                            && job.status == Status::Downloading
                            && ui
                                .add_enabled(stable, egui::Button::new(tr("Finish recording")))
                                .on_hover_text(tr("Save complete segments to MP4 now"))
                                .clicked()
                        {
                            self.act(queue, &ids(), Action::FinishRecording);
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
                            .add_enabled(stable && cancellable, egui::Button::new(tr("Cancel")))
                            .clicked()
                        {
                            self.dialog = Some(Dialog::Cancel(ids()));
                        }
                        if ui
                            .add_enabled(
                                stable && selected.len() == 1 && statuses(Status::Completed),
                                egui::Button::new(tr("Open file")),
                            )
                            .clicked()
                        {
                            self.open_path(Path::new(&selected[0].path));
                        }
                        if ui
                            .add_enabled(
                                stable && selected.len() == 1,
                                egui::Button::new(tr("Open folder")),
                            )
                            .clicked()
                        {
                            self.open_path(&selected[0].folder);
                        }
                        if ui
                            .add_enabled(
                                stable && selected.iter().any(|job| !job.status.busy()),
                                egui::Button::new(tr("Remove")),
                            )
                            .clicked()
                        {
                            self.dialog = Some(Dialog::Remove(
                                selected
                                    .iter()
                                    .filter(|j| !j.status.busy())
                                    .map(|j| j.id.clone())
                                    .collect(),
                            ));
                        }
                    });

                    ui.add_space(5.0);
                    let detail = if !save_error.is_empty() {
                        save_error.to_owned()
                    } else if self.closing {
                        "Pausing transfers before closing…".into()
                    } else if let [job] = selected.as_slice() {
                        if let Some(notice) = job.retry_notice() {
                            notice
                        } else if job.storage_paused {
                            storage_message().to_owned()
                        } else if job.error.is_empty() {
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
                                "{}{host}   ·   {} received   ·   {path}",
                                job.range_notice()
                                    .map(|s| format!("{s}  "))
                                    .unwrap_or_default(),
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
                        egui::Label::new(RichText::new(&detail).size(12.0).color(colors.muted))
                            .truncate(),
                    )
                    .on_hover_text(detail);
                };
                let scroll = [
                    ui.available_width() < min_width,
                    ui.available_height() < 390.,
                ];
                if scroll.into_iter().any(|v| v) {
                    egui::ScrollArea::new(scroll)
                        .id_salt("small-screen")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width().max(min_width));
                            ui.set_height(ui.available_height().max(390.));
                            content(ui);
                        });
                } else {
                    content(ui);
                }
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
                    Some(
                        Dialog::Automation(..)
                            | Dialog::Welcome(..)
                            | Dialog::Add { .. }
                            | Dialog::Settings { .. }
                            | Dialog::Rename(..)
                            | Dialog::Refresh(..)
                            | Dialog::HttpSettings(..)
                            | Dialog::Speed(..)
                    )
                ) {
                    self.form_error = error;
                } else {
                    self.dialog = Some(Dialog::Message(error));
                }
            }
            Ok(Ok(())) => match self.dialog.take() {
                Some(Dialog::Welcome(setup)) => {
                    let settings = self.events.as_ref().unwrap().borrow().settings.clone();
                    self.clipboard.configure(
                        settings
                            .watch_clipboard
                            .then(|| settings.desktop.clipboard.clone()),
                    );
                    if let Some(links) = setup.links {
                        self.add_dialog(&settings, links);
                        if let Some(Dialog::Add { later, .. }) = &mut self.dialog {
                            *later = true;
                        }
                    }
                }
                Some(Dialog::Add { .. }) => {
                    self.clipboard.dismiss();
                    self.filter = Filter::All;
                    self.queue_filter = None;
                    self.search.clear();
                    self.selection.clear();
                }
                Some(Dialog::Settings {
                    watch_clipboard,
                    desktop,
                    ..
                }) => self
                    .clipboard
                    .configure(watch_clipboard.then_some(desktop.clipboard)),
                None => {
                    let event = self.events.as_ref().unwrap().borrow();
                    self.clipboard.configure(
                        event
                            .settings
                            .watch_clipboard
                            .then(|| event.settings.desktop.clipboard.clone()),
                    );
                }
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
                ui.label(if matches!(self.dialog, Some(Dialog::Refresh(..))) {
                    "Checking file size and validator…"
                } else {
                    "Saving changes…"
                });
            });
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut keep = true;
        let is_close_error = matches!(dialog, Dialog::CloseError(_));
        let colors = palette(ctx);
        let modal = egui::Modal::new(egui::Id::unique("drift-dialog")).show(ctx, |ui| {
            let mut body = |ui: &mut egui::Ui| {
            ui.set_width(510.0);
            match &mut dialog {
                Dialog::Automation(editor)=>{
                    keep=editor.show(ui,queue,&mut self.pending,&mut self.form_error);
                }
                Dialog::Welcome(setup)=>{
                    let settings=self.events.as_ref().unwrap().borrow().settings.clone();
                    keep=setup.show(ui,queue,&settings,&mut self.pending,&self.form_error);
                }
                Dialog::Add {
                    links,
                    access,
                    folder,
                    checksum,
                    description,
                    name,
                    collision,
                    stream,
                    record_seconds,
                    record_kib,
                    height,
                    queue_name,
                    queue_names,
                    priority,
                    limit,
                    later,
                } => {
                    let links_label = ui.heading(tr("Download links"));
                    if access.browser_target.is_some() {
                        ui.label(tr("Browser review · Check the site referrer and user agent below. Choose a saved HTTPS login if needed. Changing the link clears these fields."));
                    }
                    ui.label(
                        RichText::new(tr("Paste one file or YouTube video link per line."))
                            .color(colors.muted),
                    );
                    let entry = ui.add(
                        egui::TextEdit::multiline(links)
                            .desired_rows(6)
                            .desired_width(490.0),
                    ).labelled_by(links_label.id);
                    if std::mem::take(&mut self.focus_links) {
                        entry.request_focus();
                    }
                    if ui.button(tr("Paste from clipboard")).clicked() {
                        entry.request_focus();
                        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                    }
                    ui.horizontal(|ui| {
                        if links.contains('*') {
                            ui.label(tr("* from"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.wildcard[0])
                                    .desired_width(50.0),
                            ).accessible_name(tr("First wildcard number"));
                            ui.label(tr("to"));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.wildcard[1])
                                    .desired_width(50.0),
                            ).accessible_name(tr("Last wildcard number"));
                        }
                        if ui
                            .button(tr("Expand batch"))
                            .on_hover_ui(|ui| {
                                ui.label(tr("Preview patterns in the link list"));
                                ui.monospace("[001-100]  [a-z]  {1..12}  *");
                            })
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
                    if !*stream {
                        access.remote_files(ui,links);
                    }else{access.ftp_active=false;access.ftp_ascii=false;}
                    ui.add_space(9.0);
                    ui.horizontal(|ui| {
                        use queue::Collision;
                        ui.add(
                            egui::TextEdit::singleline(name)
                                .desired_width(265.0)
                                .hint_text(tr("Filename for a single download")),
                        ).accessible_name(tr("Filename for a single download"));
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
                            }).response.accessible_name(tr("File collision policy"));
                    });
                    if *collision == queue::Collision::Replace {
                        ui.colored_label(
                            colors.red,
                            "The named file will be replaced after a successful download.",
                        );
                    }
                    ui.add(
                        egui::TextEdit::singleline(description).char_limit(256)
                            .desired_width(490.0).hint_text(tr("Optional description")),
                    ).accessible_name(tr("Download description"));
                    ui.add(
                        egui::TextEdit::singleline(checksum)
                            .desired_width(490.0)
                            .hint_text(tr("Optional checksum for one file, e.g. sha256:…")),
                    ).accessible_name(tr("File checksum"));
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("route")
                            .selected_text(queue_name.as_deref().unwrap_or(tr("Automatic")))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(queue_name, None, tr("Automatic"));
                                for name in queue_names.iter() {
                                    ui.selectable_value(queue_name, Some(name.clone()), name);
                                }
                            }).response.accessible_name(tr("Download queue"));
                        ui.label(tr("Priority"));
                        ui.add(egui::DragValue::new(priority).range(0..=10)).accessible_name(tr("Priority"));
                        ui.label(tr("Limit"));
                        ui.add(
                            egui::DragValue::new(limit)
                                .range(0..=1048576)
                                .suffix(" KiB/s"),
                        )
                        .accessible_name(tr("Limit")).on_hover_text(tr("0 for unlimited"));
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(stream, tr("Capture HLS or DASH (FFmpeg)"));
                        if *stream {
                            ui.label(tr("Maximum video height"));
                            ui.add(egui::DragValue::new(height).range(0..=16384))
                                .accessible_name(tr("Maximum video height")).on_hover_text(tr("0 for highest quality"));
                        }
                    });
                    if *stream {
                        access.quality(ui,links,height);
                    }else{
                        access.preview=None;
                    }
                    if *stream{
                        ui.horizontal_wrapped(|ui|{
                            ui.label(tr("Live HLS or DASH recording (s)"));
                            ui.add(egui::DragValue::new(record_seconds).range(0..=7200)).accessible_name(tr("Live HLS or DASH recording (s)"));
                            ui.label(tr("0 for on-demand video. Live requires an HLS media playlist or a dynamic DASH timeline."));
                        });
                    }
                    if *stream && *record_seconds>0 {
                        ui.horizontal_wrapped(|ui|{
                            ui.label(tr("Maximum recorded payload (KiB)"));
                            ui.add(egui::DragValue::new(record_kib).range(1..=4_194_304)).accessible_name(tr("Maximum recorded payload (KiB)"));
                            ui.label(tr("Complete segments before muxing"));
                        });
                    }
                    if access.browser_target.as_ref().is_some_and(|target| target!=links) {
                        access.browser_target=None;
                        access.login.clear();
                        access.referer.clear();
                        access.user_agent.clear();
                    }
                    let sftp=links.lines().any(|url|url.trim_start().get(..7).is_some_and(|s|s.eq_ignore_ascii_case("sftp://")));
                    let direct=!*stream && links.lines().filter(|line| !line.trim().is_empty()).all(|line|
                        queue::validate_url(line.trim()).is_ok_and(|url|!crate::video::youtube_host(&url)));
                    if sftp || access.host_review.active() {
                        access.host_review.render(ui, links, &mut access.ssh_host_key);
                    }
                    access.edit(ui,sftp,direct);
                    if direct {
                        ui.collapsing(tr("Alternate download links"),|ui|{
                            ui.label(tr("For one file only. Enter a trusted SHA-256 checksum above and one mirror per line. Site logins cannot be used with mirrors."));
                            ui.add(egui::TextEdit::multiline(&mut access.mirrors).desired_rows(2).desired_width(460.)).accessible_name(tr("Alternate download links"));
                            ui.checkbox(&mut access.fastest_mirror,tr("Compare source speeds before downloading")).on_hover_text(tr("Requests up to 128 KiB from the primary link and each of up to seven mirrors. All sources must offer the same file."));
                        });
                    }
                    ui.checkbox(later, tr("Save paused for later"));
                    folder.render(ui);
                    if direct && name.trim().is_empty(){
                        access.check_links(ui,links,folder.path.trim(),queue_name,&self.events.as_ref().unwrap().borrow().settings);
                    } else {
                        access.checks=None;
                    }
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui
                            .add(primary(ui, if *later {
                                tr("Save downloads")
                            } else {
                                tr("Start downloads")
                            }))
                            .clicked()
                        {
                            let options = queue::JobOptions {
                                collision: *collision,
                                connections: if direct {access.connections()} else {None},
                                fastest_mirror: direct && access.fastest_mirror,
                                mirrors: if direct {access.mirrors.lines().map(str::trim).filter(|s|!s.is_empty()).map(str::to_owned).collect()} else {Vec::new()},
                                description: description.trim().to_owned(),
                                name: (!name.is_empty()).then(|| name.clone()),
                                stream: *stream,
                                max_height: (*stream && *height>0).then_some(*height),
                                record_kib:(*stream && *record_seconds>0).then_some(*record_kib),
                                record_seconds:(*stream && *record_seconds>0).then_some(*record_seconds),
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
                        if ui.button(tr("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Settings {
                    startup,capture,desktop,report,
                    folder,
                    active,
                    connections,
                    watch_clipboard,
                    limits,
                } => {
                    ui.heading(tr("Settings"));
                    locale::editor(ui,desktop);
                    ui.collapsing(tr("History columns and grouping"),|ui| history::editor(ui,desktop,self.filter));
                    ui.collapsing(tr("About and updates"), |ui| self.updates.show(ui));
                    ui.collapsing(tr("Desktop integration"),|ui|{
                        drift_ui::integration(ui,desktop);
                        ui.separator();
                        let state=capture.get_or_insert_with(||drift_browser_host::automatic_capture(&queue::data_dir(),None).map_err(|e|e.to_string()));
                        match state {
                            Ok(enabled) => {
                                if ui.checkbox(enabled,tr("Browser capture")).changed() {
                                    *capture=Some(drift_browser_host::automatic_capture(&queue::data_dir(),Some(*enabled)).map_err(|e|e.to_string()));
                                }
                            }
                            Err(error) => {error_text(ui,error);}
                        }
                        ui.label(tr("Applies immediately to all browsers. Manual downloads remain available."));
                        ui.separator();
                        ui.checkbox(&mut desktop.prevent_sleep, tr("Keep the computer awake during downloads"))
                            .on_hover_text(tr("The screen may still turn off."));
                        ui.separator();
                        ui.label(tr("Changes to startup apply immediately to this account."));
                        let state=startup.get_or_insert_with(||drift_platform::startup(None).map_err(|e|e.to_string()));
                        match state{
                            Ok(enabled)=>{
                                let action=if *enabled{tr("Disable start at login")}else{tr("Enable start at login")};
                                if ui.button(action).clicked(){
                                    *startup=Some(drift_platform::startup(Some(!*enabled)).map_err(|e|e.to_string()));
                                }
                            }
                            Err(e)=>{ui.label(e.as_str());}
                        }
                    });
                    ui.collapsing(tr("Privacy and diagnostics"),|ui|{
                        ui.checkbox(&mut desktop.panic_reports,tr("Save a local report after a Rust panic"));
                        ui.label(tr("After saving settings, only the first panic is recorded. Nothing is sent. Turning this off keeps existing reports."));
                        ui.collapsing(tr("Example report"),|ui|{
                            ui.monospace(crate::diagnostics::example());
                        });
                        if ui.button(tr("Refresh saved report")).clicked() {
                            *report=None;
                        }
                        let body=report.get_or_insert_with(crate::diagnostics::preview);
                        ui.monospace(body.as_str());
                        if ui.button(tr("Clear local report now")).clicked(){
                            *body=match crate::diagnostics::clear(){ Ok(())=>crate::diagnostics::preview(),Err(e)=>e.to_string() };
                        }
                        ui.label(tr("Save a reviewed copy"));
                        ui.monospace("drift diagnostics save FILE");
                    });
                    ui.collapsing(tr("Appearance"),|ui|drift_ui::appearance(ui,desktop));
                    ui.collapsing(tr("Keyboard shortcuts"),|ui|keys::editor(ui,desktop));
                    folder.render(ui);
                    ui.add_space(9.0);
                    ui.horizontal_wrapped(|ui| {
                        let active_label=ui.label(tr("Simultaneous downloads"));
                        ui.add(egui::DragValue::new(active).range(1..=5)).labelled_by(active_label.id);
                    });
                    ui.horizontal_wrapped(|ui| {
                        let connections_label=ui.label(tr("Connections per file"));
                        ui.add(egui::DragValue::new(connections).range(1..=32)).labelled_by(connections_label.id);
                    });
                    welcome::video_preference(ui, &mut desktop.video_helper);
                    ui.checkbox(watch_clipboard, tr("Detect links on the clipboard"));
                    if *watch_clipboard {
                        ui.collapsing(tr("Clipboard filters"), |ui|{
                            let rules=&mut desktop.clipboard;
                            ui.label(tr("Manual paste ignores these filters."));
                            ui.checkbox(&mut rules.https_only,tr("Only suggest HTTPS links"));
                            ui.checkbox(&mut rules.skip_query,tr("Skip links with a query or fragment"));
                            ui.horizontal_wrapped(|ui|{
                                let label=ui.label(tr("Minimum matching links"));
                                ui.add(egui::DragValue::new(&mut rules.minimum_links).range(1..=500)).labelled_by(label.id);
                            });
                            ui.label(tr("Leave blank to allow all."));
                            let sites=ui.label(tr("Allowed sites and subdomains"));
                            ui.add(egui::TextEdit::singleline(&mut rules.included_sites).desired_width(430.).hint_text("example.org")).labelled_by(sites.id);
                            let extensions=ui.label(tr("Allowed file extensions"));
                            ui.add(egui::TextEdit::singleline(&mut rules.extensions).desired_width(430.).hint_text("pdf, zip, tar.gz")).labelled_by(extensions.id);
                            let ignored=ui.label(tr("Ignored sites and subdomains"));
                            ui.add(egui::TextEdit::singleline(&mut rules.excluded_sites).desired_width(430.).hint_text("example.org, example.net")).labelled_by(ignored.id);
                            if let Err(error)=rules.validate(){error_text(ui,error);}
                        });
                    }
                    ui.separator();
                    ui.strong(tr("Shared limits"));
                    ui.label(tr("Pause active jobs first. A speed of 0 is unlimited."));
                    egui::Grid::new("shared-limits").spacing([20.0,6.0]).show(ui,|ui|{
                        ui.label(tr("Scope"));
                        ui.label(tr("Connections"));
                        ui.label(format!("{} (KiB/s)",tr("Speed")));
                        ui.end_row();
                        ui.label(tr("All downloads"));
                        ui.add(egui::DragValue::new(&mut limits.global_connections).range(1..=128));
                        ui.add(egui::DragValue::new(&mut limits.global_kib).range(0..=1_048_576));
                        ui.end_row();
                        ui.label(tr("Per origin"));
                        ui.add(egui::DragValue::new(&mut limits.host_connections).range(1..=32));
                        ui.add(egui::DragValue::new(&mut limits.host_kib).range(0..=1_048_576));
                        ui.end_row();
                    });
                    if let Some(events)=&self.events {
                        let event=events.borrow();
                        let profiles=&event.settings.automation.rate_profiles;
                        if !profiles.is_empty() {
                            let active=queue::automation::scheduled_rate(profiles,queue::automation::now(),limits.global_kib);
                            let label=if active==0 {tr("Unlimited").into()} else {format!("{active} KiB/s")};
                            ui.label(format!("{} · {label}", tr("Global speed with schedules applied")));
                        }
                    }
                    error_text(ui, &self.form_error);
                    ui.horizontal(|ui| {
                        if ui.add(primary(ui, tr("Save settings"))).clicked() {
                            if let Err(error)=keys::validate(desktop){
                                self.form_error=error;
                                return;
                            }
                            self.pending = Some(queue.request_settings(
                                PathBuf::from(folder.path.trim()),
                                *active,
                                *connections,
                                *watch_clipboard,
                                *limits,
                                desktop.as_ref().clone(),
                            ));
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Statistics(panel)=>{
                    let event=self.events.as_ref().unwrap().borrow().clone();
                    keep = !panel.show(ui, &event, &self.graph, self.history.rate);
                }
                Dialog::Completion(draft)=>{
                    let event=self.events.as_ref().unwrap().borrow().clone();
                    keep=self.completion.editor(ui,draft,&event,self.queue_filter.as_deref(),queue);
                }
                Dialog::Properties(id,review)=>{
                    let event=self.events.as_ref().unwrap().borrow().clone();
                    if let Some(job)=event.jobs.iter().find(|j|j.id==*id) {
                        job_menu::properties(ui,job);
                        review.render(ui,job);
                    }else{ui.label(tr("This entry was removed."));}
                    keep = !ui.button(tr("Close")).clicked();
                }
                Dialog::HttpSettings(id,priority,access)=>{
                    ui.heading(tr("Transfer settings"));
                    ui.label(tr("Changes apply when you resume. Existing partial data stays in place."));
                    ui.horizontal(|ui|{
                        ui.label(tr("Priority"));
                        ui.add(egui::DragValue::new(priority).range(0..=10));
                    });
                    access.edit(ui,false,true);
                    error_text(ui,&self.form_error);
                    ui.horizontal(|ui|{
                        if ui.button(tr("Apply")).clicked(){
                            self.pending=Some(queue.request_http_settings(id.clone(), *priority, access.connections(), access.network(false,0)));
                        }
                        if ui.button(tr("Cancel")).clicked(){keep=false;}
                    });
                }
                Dialog::Speed(id,limit)=>{
                    ui.heading(tr("Limit speed"));
                    ui.label(tr("Use 0 for no job limit. Global and site limits still apply."));
                    ui.add(egui::DragValue::new(limit).range(0..=1048576).suffix(" KiB/s"));
                    error_text(ui,&self.form_error);
                    ui.horizontal(|ui|{
                        if ui.button(tr("Apply")).clicked(){self.pending=Some(queue.request_speed(id.clone(),*limit));}
                        if ui.button(tr("Cancel")).clicked(){keep=false;}
                    });
                }
                Dialog::Refresh(id,address)=>{
                    ui.heading(tr("Refresh download address"));
                    ui.label(tr("Paste a new link for the same site and file path. Drift checks the size and validator before saving it. The job stays paused."));
                    ui.add(egui::TextEdit::singleline(address).password(true).desired_width(490.).hint_text(tr("New signed URL")));
                    error_text(ui,&self.form_error);
                    ui.horizontal(|ui|{
                        if ui.add_enabled(!address.is_empty(),egui::Button::new(tr("Verify and save"))).clicked(){
                            self.pending=Some(queue.request_refresh(id.clone(),address.clone()));
                        }
                        if ui.button(tr("Cancel")).clicked(){keep=false;}
                    });
                }
                Dialog::Rename(id,name)=>{
                    ui.heading(tr("Rename pending download"));
                    ui.label(tr("The new name will be numbered if a file already exists."));
                    ui.text_edit_singleline(name);
                    error_text(ui,&self.form_error);
                    ui.horizontal(|ui|{
                        if ui.button(tr("Rename")).clicked(){
                            self.pending=Some(queue.request_rename(id.clone(),name.clone()));
                        }
                        if ui.button(tr("Cancel")).clicked(){keep=false}
                    });
                }
                Dialog::Remove(ids)=>{
                    ui.heading(format!("Remove {} entries?",ids.len()));
                    ui.label(tr("Drift will delete partial data and keep completed files."));
                    ui.horizontal(|ui|{
                        if ui.button(tr("Remove")).clicked(){
                            self.act(queue,ids,Action::Remove);
                            keep=false;
                        }
                        if ui.button(tr("Keep entries")).clicked(){keep=false;}
                    });
                }
                Dialog::Cancel(ids) => {
                    ui.heading(tr("Cancel downloads?"));
                    ui.label(tr("Drift will delete partial data for the selected downloads."));
                    ui.horizontal(|ui| {
                        if ui.add(primary(ui, tr("Cancel downloads"))).clicked() {
                            self.act(queue, ids, Action::Cancel);
                            keep = false;
                        }
                        if ui.button(tr("Keep downloads")).clicked() {
                            keep = false;
                        }
                    });
                }
                Dialog::Help(shortcuts) => keep=help::show(ui, shortcuts),
                Dialog::Message(message) => {
                    ui.heading("Drift");
                    ui.label(&*message);
                    if ui.button(tr("OK")).clicked() {
                        keep = false;
                    }
                }
                Dialog::CloseError(message) => {
                    ui.heading(tr("Could not save the queue"));
                    ui.label(&*message);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Retry")).clicked() {
                            keep = false;
                        }
                        if ui.button(tr("Close Drift")).clicked() {
                            keep = false;
                            self.ready_to_close = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                }
            }
            };
            egui::ScrollArea::both().max_width(530_f32.min(ctx.content_rect().width()*0.9)).max_height(ctx.content_rect().height()*0.8).show(ui,&mut body);
        });
        if keep && (self.pending.is_some() || is_close_error || !modal.should_close()) {
            self.dialog = Some(dialog);
        }
    }
}

impl eframe::App for Drift {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.system(ctx);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render(ui);
        ui.ctx().output(|out| {
            if let Some(text) = out.commands.iter().rev().find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            }) {
                self.clipboard.copied(text);
            }
        });
    }
}
impl Drift {
    fn render(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let queue = match &self.queue {
            Ok(queue) => queue.clone(),
            Err(error) => {
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.heading(tr("Could not open Drift"));
                    ui.label(error);
                });
                return;
            }
        };
        self.poll_command(&ctx);
        let event = self.events.as_ref().unwrap().borrow().clone();
        let settings = &event.settings;
        self.clipboard.sync_rules(
            settings
                .watch_clipboard
                .then_some(&settings.desktop.clipboard),
        );
        locale::select(&ctx, &settings.desktop.language, &mut self.language);
        let theme = Palette::new(
            &settings.desktop,
            ctx.system_theme() == Some(egui::Theme::Light),
        );
        let zoom = settings.desktop.zoom.clamp(100, 200);
        if self.appearance != Some((theme, zoom)) {
            theme.apply(&ctx);
            ctx.set_zoom_factor(f32::from(zoom) / 100.);
            self.appearance = Some((theme, zoom));
        }
        self.shortcut = None;
        let jobs = &event.jobs;
        self.external_review(settings);
        if ctx.input(|input| input.viewport().close_requested()) && !self.ready_to_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.closing && !self.shell.hide(&ctx, settings.desktop.close) {
                self.closing = true;
                self.grabber.pause();
                self.dialog = None;
            }
        }
        if self.dialog.is_none() && self.pending.is_none() {
            if self.closing && !self.ready_to_close {
                self.close(&ctx, queue.clone());
            } else if !self.closing && !self.grabber.open {
                let editing = ctx.memory(|m| m.has_focus(egui::Id::unique("history-search")));
                if !editing {
                    self.shortcut =
                        keys::command(&ctx, &settings.desktop, self.navigation.focused(&ctx));
                }
                let paste = (!editing)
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
                } else if self.shortcut == Some(Shortcut::Help) {
                    self.dialog = Some(Dialog::Help(keys::help(&settings.desktop)));
                } else if self.shortcut == Some(Shortcut::Quit) {
                    self.closing = true;
                    self.grabber.pause();
                    ctx.request_repaint();
                } else if matches!(self.shortcut, Some(Shortcut::Batch | Shortcut::Paste)) {
                    self.add_dialog(settings, String::new());
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                } else if self.shortcut == Some(Shortcut::New)
                    || !editing
                        && self.shortcut.is_none()
                        && ctx.input_mut(|input| {
                            input.consume_key(egui::Modifiers::COMMAND, egui::Key::L)
                        })
                {
                    self.add_dialog(settings, String::new());
                }
            }
        }
        if self.pending.is_some() || self.closing && self.dialog.is_none() {
            ui.disable();
        }
        self.history.update(&event, &self.queue_filter);
        self.graph
            .sample(std::time::Instant::now(), self.history.rate);
        self.sidebar(ui, settings);
        self.history.update(&event, &self.queue_filter);
        self.main_panel(ui, jobs, settings, &event.error, &queue);
        if !self.closing
            && let Some(path) = self.grabber.render(&ctx)
            && path.is_dir()
        {
            self.open_path(&path);
        }
        self.drops(&ctx, settings);
        self.show_dialog(&ctx, &queue, &settings.folder);
        let blocked = self.grabber.running()
            || self.grabber.open
            || self.dialog.is_some()
            || self.pending.is_some()
            || !event.error.is_empty()
            || ctx
                .input(|i| i.viewport().minimized == Some(true) || i.viewport().close_requested());
        if !self.closing && self.completion.tick(&ctx, jobs, blocked, &queue) {
            self.closing = true;
            ctx.request_repaint();
        }
        self.allocation_notice |= crate::transfer::take_allocation_notice();
        if self.history.storage_warning.is_some() {
            egui::Area::new(egui::Id::unique("storage-warning"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -36.0])
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.colored_label(theme.red, storage_message());
                        ui.label(tr("Drift checks for space every 30 seconds."));
                    });
                });
        } else if self.allocation_notice && !blocked {
            egui::Area::new(egui::Id::unique("allocation-notice"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -36.0])
                .show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width(420.0);
                        ui.label(crate::transfer::ALLOCATION_MESSAGE);
                        if ui.button(tr("Close")).clicked() {
                            self.allocation_notice = false;
                        }
                    });
                });
        }
        if self.closing || self.history.busy {
            ctx.request_repaint_after(Duration::from_millis(220));
        }
    }
}

fn storage_message() -> &'static str {
    tr("Downloads paused. Free disk space or increase your storage quota to resume.")
}

fn measure(ui: &egui::Ui, text: &str, size: f32) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_string(),
            egui::FontId::proportional(size),
            Color32::WHITE,
        )
        .size()
        .x
        .ceil()
}
fn row(
    ui: &mut egui::Ui,
    columns: &[f32],
    order: &[usize],
    mut cell: impl FnMut(&mut egui::Ui, usize, egui::Vec2),
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for &index in order {
            let width = &columns[index];
            if *width == 0. {
                continue;
            }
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

fn primary<'a>(ui: &egui::Ui, text: &'a str) -> egui::Button<'a> {
    let colors = palette(ui.ctx());
    egui::Button::new(RichText::new(text).color(colors.ink).strong())
        .fill(colors.accent)
        .min_size(egui::vec2(127.0, 30.0))
}

fn stat(ui: &mut egui::Ui, title: &str, value: &str, color: Color32) {
    let colors = palette(ui.ctx());
    let width = ui.available_width();
    egui::Frame::new()
        .fill(colors.panel)
        .stroke(egui::Stroke::new(1.0, colors.line))
        .corner_radius(6)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_min_width((width - 26.0).max(35.0));
            ui.label(RichText::new(title).color(colors.muted));
            ui.label(RichText::new(value).size(23.0).color(color).strong());
        });
}

fn error_text(ui: &mut egui::Ui, error: &str) {
    ui.add_space(8.0);
    if !error.is_empty() {
        let colors = palette(ui.ctx());
        ui.label(RichText::new(error).color(colors.red));
    }
}

fn status_color(status: Status, colors: Palette) -> Color32 {
    match status {
        Status::Downloading => colors.blue,
        Status::Completed | Status::Unmerged => colors.accent,
        Status::Paused => colors.amber,
        Status::Failed | Status::NeedsRepair => colors.red,
        _ => colors.muted,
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
