//! One desktop draft across all settings pages. Workflows with their own
//! validation (schedules, site projects and individual downloads) open only
//! after the queue confirms the save. Their edits stay scoped to that workflow.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Page {
    General,
    Downloads,
    Connections,
    Proxy,
    Logins,
    Categories,
    Folder,
    Schedule,
    Grabber,
    Browser,
    Sounds,
    Network,
    Advanced,
    Updates,
    Privacy,
}

impl Page {
    pub(super) const ALL: [Self; 15] = [
        Self::General,
        Self::Downloads,
        Self::Connections,
        Self::Proxy,
        Self::Logins,
        Self::Categories,
        Self::Folder,
        Self::Schedule,
        Self::Grabber,
        Self::Browser,
        Self::Sounds,
        Self::Network,
        Self::Advanced,
        Self::Updates,
        Self::Privacy,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::General => tr("Desktop integration"),
            Self::Downloads => tr("All downloads"),
            Self::Connections => tr("Connections"),
            Self::Proxy => tr("Proxy"),
            Self::Logins => tr("Site logins"),
            Self::Categories => tr("Category"),
            Self::Folder => tr("Save to"),
            Self::Schedule => tr("Schedules"),
            Self::Grabber => tr("Site grabber"),
            Self::Browser => tr("Browser capture"),
            Self::Sounds => tr("Notifications and sounds"),
            Self::Network => tr("Shared limits"),
            Self::Advanced => tr("Advanced"),
            Self::Updates => tr("About and updates"),
            Self::Privacy => tr("Privacy and diagnostics"),
        }
    }
    fn destination(self) -> Option<&'static str> {
        match self {
            Self::Categories | Self::Schedule => Some(tr("Queues and schedules")),
            Self::Grabber => Some(tr("Site grabber")),
            Self::Proxy | Self::Logins => Some(tr("Add download")),
            _ => None,
        }
    }
}

pub(super) struct Editor {
    original: queue::Preferences,
    pub(super) page: Page,
    startup: Option<Result<bool, String>>,
    capture: Option<Result<bool, String>>,
    report: Option<String>,
    desktop: Desktop,
    folder: FolderField,
    active: usize,
    connections: usize,
    watch_clipboard: bool,
    limits: queue::automation::Limits,
    access: Box<Access>,
    crawl: Option<grabber::Limits>,
}
impl Editor {
    #[cfg(test)]
    pub(super) fn fixture(s: &Settings, page: Page) -> Self {
        Self {
            page,
            startup: Some(Ok(false)),
            capture: Some(Ok(true)),
            report: Some(String::new()),
            ..Self::new(s)
        }
    }
    pub(super) fn new(s: &Settings) -> Self {
        Self {
            original: queue::Preferences::from(s),
            page: Page::General,
            startup: None,
            capture: None,
            report: None,
            desktop: s.desktop.clone(),
            folder: FolderField::new(&s.folder),
            active: s.active,
            connections: s.connections,
            watch_clipboard: s.watch_clipboard,
            limits: s.automation.limits,
            access: Default::default(),
            crawl: None,
        }
    }
}

impl Drift {
    pub(super) fn after_preferences(&mut self, editor: Editor) {
        let event = self.events.as_ref().unwrap().borrow().clone();
        let settings = &event.settings;
        match editor.page {
            Page::Categories | Page::Schedule => {
                let tab = if editor.page == Page::Categories {
                    automation::Tab::Categories
                } else {
                    automation::Tab::Schedules
                };
                self.dialog = Some(Dialog::Automation(Box::new(automation::Editor::on_tab(
                    &settings.automation,
                    tab,
                ))));
            }
            Page::Grabber => {
                if let Some(limits) = editor.crawl {
                    self.grabber.use_limits(limits);
                }
                self.grabber.open = true;
            }
            Page::Proxy | Page::Logins => {
                self.add_dialog(settings, String::new());
                if let Some(Dialog::Add { access, .. }) = &mut self.dialog {
                    *access = editor.access;
                }
            }
            _ => (),
        }
    }

    pub(super) fn edit_preferences(
        &mut self,
        ui: &mut egui::Ui,
        queue: &Queue,
        editor: &mut Editor,
    ) -> bool {
        ui.heading(tr("Settings"));
        ui.horizontal_wrapped(|ui| {
            for choice in Page::ALL {
                ui.selectable_value(&mut editor.page, choice, choice.label());
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt(("settings-page", editor.page))
            .max_height((ui.ctx().content_rect().height() * 0.42).max(130.))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_min_height(116.);
                self.preference_page(ui, editor);
            });
        ui.separator();
        let Editor {
            page,
            original,
            folder,
            active,
            connections,
            watch_clipboard,
            limits,
            desktop,
            ..
        } = editor;
        error_text(ui, &self.form_error);
        ui.horizontal_wrapped(|ui| {
            let save = tr("Save settings");
            let label = page
                .destination()
                .map_or_else(|| save.to_owned(), |next| format!("{save} → {next}"));
            if ui.add(primary(ui, &label)).clicked() {
                if let Err(error) = keys::validate(desktop) {
                    self.form_error = error;
                    *page = Page::Advanced;
                } else if let Err(error) = desktop.clipboard.validate() {
                    self.form_error = error.to_string();
                    *page = Page::Downloads;
                } else {
                    self.form_error.clear();
                    self.pending = Some(queue.save_draft(
                        original.clone(),
                        queue::Preferences {
                            folder: PathBuf::from(folder.path.trim()),
                            active: *active,
                            connections: *connections,
                            watch_clipboard: *watch_clipboard,
                            limits: *limits,
                            desktop: desktop.clone(),
                        },
                    ));
                }
            }
            !ui.button(tr("Cancel")).clicked()
        })
        .inner
    }

    fn preference_page(&mut self, ui: &mut egui::Ui, editor: &mut Editor) {
        let Editor {
            page,
            startup,
            capture,
            report,
            desktop,
            folder,
            active,
            connections,
            watch_clipboard,
            limits,
            access,
            crawl,
            ..
        } = editor;
        match *page {
            Page::General => {
                locale::editor(ui, desktop);
                ui.collapsing(tr("Appearance"), |ui| drift_ui::appearance(ui, desktop));
                drift_ui::integration(ui, desktop);
                ui.separator();
                ui.checkbox(
                    &mut desktop.prevent_sleep,
                    tr("Keep the computer awake during downloads"),
                )
                .on_hover_text(tr("The screen may still turn off."));
                ui.separator();
                ui.label(tr("Changes to startup apply immediately to this account."));
                let state = startup.get_or_insert_with(|| {
                    drift_platform::startup(None).map_err(|e| e.to_string())
                });
                match state {
                    Ok(enabled) => {
                        let action = if *enabled {
                            tr("Disable start at login")
                        } else {
                            tr("Enable start at login")
                        };
                        if ui.button(action).clicked() {
                            *startup = Some(
                                drift_platform::startup(Some(!*enabled)).map_err(|e| e.to_string()),
                            );
                        }
                    }
                    Err(e) => {
                        ui.label(e.as_str());
                    }
                }
            }
            Page::Downloads => {
                ui.horizontal_wrapped(|ui| {
                    let active_label = ui.label(tr("Simultaneous downloads"));
                    ui.add(egui::DragValue::new(active).range(1..=queue::MAX_ACTIVE_JOBS))
                        .labelled_by(active_label.id);
                });
                welcome::video_preference(ui, &mut desktop.video_helper);
                ui.checkbox(watch_clipboard, tr("Detect links on the clipboard"));
                if *watch_clipboard {
                    ui.collapsing(tr("Clipboard filters"), |ui| {
                        let rules = &mut desktop.clipboard;
                        ui.label(tr("Manual paste ignores these filters."));
                        ui.checkbox(&mut rules.https_only, tr("Only suggest HTTPS links"));
                        ui.checkbox(
                            &mut rules.skip_query,
                            tr("Skip links with a query or fragment"),
                        );
                        ui.horizontal_wrapped(|ui| {
                            let label = ui.label(tr("Minimum matching links"));
                            ui.add(egui::DragValue::new(&mut rules.minimum_links).range(1..=500))
                                .labelled_by(label.id);
                        });
                        ui.label(tr("Leave blank to allow all."));
                        let sites = ui.label(tr("Allowed sites and subdomains"));
                        ui.add(
                            egui::TextEdit::singleline(&mut rules.included_sites)
                                .desired_width(430.)
                                .hint_text("example.org"),
                        )
                        .labelled_by(sites.id);
                        let extensions = ui.label(tr("Allowed file extensions"));
                        ui.add(
                            egui::TextEdit::singleline(&mut rules.extensions)
                                .desired_width(430.)
                                .hint_text("pdf, zip, tar.gz"),
                        )
                        .labelled_by(extensions.id);
                        let ignored = ui.label(tr("Ignored sites and subdomains"));
                        ui.add(
                            egui::TextEdit::singleline(&mut rules.excluded_sites)
                                .desired_width(430.)
                                .hint_text("example.org, example.net"),
                        )
                        .labelled_by(ignored.id);
                        if let Err(error) = rules.validate() {
                            error_text(ui, error);
                        }
                    });
                }
            }
            Page::Connections => {
                ui.horizontal_wrapped(|ui| {
                    let connections_label = ui.label(tr("Connections per file"));
                    ui.add(egui::DragValue::new(connections).range(1..=32))
                        .labelled_by(connections_label.id);
                });
                ui.label(tr("Pause active jobs first. A speed of 0 is unlimited."));

                let label = ui.label(tr("All downloads"));
                ui.add(egui::DragValue::new(&mut limits.global_connections).range(1..=128))
                    .labelled_by(label.id);
                let label = ui.label(tr("Per origin"));
                ui.add(egui::DragValue::new(&mut limits.host_connections).range(1..=32))
                    .labelled_by(label.id);
            }
            Page::Folder => folder.render(ui),
            Page::Updates => self.updates.show(ui),
            Page::Browser => {
                let state = capture.get_or_insert_with(|| {
                    drift_browser_host::automatic_capture(&queue::data_dir(), None)
                        .map_err(|e| e.to_string())
                });
                match state {
                    Ok(enabled) => {
                        if ui.checkbox(enabled, tr("Browser capture")).changed() {
                            *capture = Some(
                                drift_browser_host::automatic_capture(
                                    &queue::data_dir(),
                                    Some(*enabled),
                                )
                                .map_err(|e| e.to_string()),
                            );
                        }
                    }
                    Err(error) => {
                        error_text(ui, error);
                    }
                }
                ui.label(tr(
                    "Applies immediately to all browsers. Manual downloads remain available.",
                ));

                ui.label(tr("Install the matching extension to capture downloads. Use Recent in its popup to review browser history."));
                ui.monospace("drift browser-capture status|enable|disable");
            }
            Page::Privacy => {
                ui.checkbox(
                    &mut desktop.panic_reports,
                    tr("Save a local report after a Rust panic"),
                );
                ui.label(tr("After saving settings, only the first panic is recorded. Nothing is sent. Turning this off keeps existing reports."));
                ui.collapsing(tr("Example report"), |ui| {
                    ui.monospace(crate::diagnostics::example());
                });
                if ui.button(tr("Refresh saved report")).clicked() {
                    *report = None;
                }
                let body = report.get_or_insert_with(crate::diagnostics::preview);
                ui.monospace(body.as_str());
                if ui.button(tr("Clear local report now")).clicked() {
                    *body = match crate::diagnostics::clear() {
                        Ok(()) => crate::diagnostics::preview(),
                        Err(e) => e.to_string(),
                    };
                }
                ui.label(tr("Save a reviewed copy"));
                ui.monospace("drift diagnostics save FILE");
            }
            Page::Sounds => drift_ui::notifications(ui, desktop),
            Page::Advanced => {
                ui.collapsing(tr("History columns and grouping"), |ui| {
                    history::editor(ui, desktop, self.filter)
                });
                ui.collapsing(tr("Keyboard shortcuts"), |ui| keys::editor(ui, desktop));
            }
            Page::Network => {
                ui.strong(tr("Shared limits"));
                ui.label(tr("Pause active jobs first. A speed of 0 is unlimited."));

                for (label, field) in [
                    (tr("All downloads"), &mut limits.global_kib),
                    (tr("Per origin"), &mut limits.host_kib),
                ] {
                    ui.horizontal_wrapped(|ui| {
                        let text = ui.label(format!("{label} · {}", tr("Speed")));
                        ui.add(
                            egui::DragValue::new(field)
                                .range(0..=1 << 30)
                                .suffix(" KiB/s"),
                        )
                        .labelled_by(text.id);
                    });
                }
                if let Some(events) = &self.events {
                    let event = events.borrow();
                    let profiles = &event.settings.automation.rate_profiles;
                    if !profiles.is_empty() {
                        let active = queue::automation::scheduled_rate(
                            profiles,
                            queue::automation::now(),
                            limits.global_kib,
                        );
                        let label = if active == 0 {
                            tr("Unlimited").into()
                        } else {
                            format!("{active} KiB/s")
                        };
                        ui.label(format!(
                            "{} · {label}",
                            tr("Global speed with schedules applied")
                        ));
                    }
                }
            }
            Page::Categories | Page::Schedule => {
                let event = self.events.as_ref().unwrap().borrow();
                let config = &event.settings.automation;
                if *page == Page::Categories {
                    ui.strong(format!("{} · {}", tr("Category"), config.categories.len()));
                    for rule in &config.categories {
                        ui.label(format!(
                            "{} · {} → {}",
                            rule.name,
                            rule.extensions.join(", "),
                            rule.queue
                        ));
                    }
                } else {
                    ui.strong(format!("{} · {}", tr("Schedules"), config.schedules.len()));
                    for (name, schedule) in &config.schedules {
                        ui.label(format!("{name} · {}", schedule.timezone));
                    }
                }
            }
            Page::Grabber => {
                ui.label(tr("Save public documentation you have permission to copy."));
                ui.label(tr(
                    "Only listed sites are allowed. Drift checks robots.txt for each site.",
                ));
                ui.add_enabled_ui(!self.grabber.running(), |ui| {
                    crawl.get_or_insert_with(|| self.grabber.limits()).edit(ui);
                });
            }
            Page::Logins => {
                ui.label(tr("For the next download only."));
                for (label, field) in [
                    (tr("HTTPS login"), &mut access.login),
                    (tr("SFTP login"), &mut access.ssh_login),
                ] {
                    let text = ui.label(label);
                    ui.text_edit_singleline(field).labelled_by(text.id);
                }
                ui.label(tr(
                    "Use the name from drift login set. Never paste passwords here.",
                ));
            }
            Page::Proxy => {
                ui.label(tr("For the next download only."));
                for (label, field, hint) in [
                    (
                        tr("Proxy"),
                        &mut access.proxy,
                        tr("HTTP, HTTPS or SOCKS URL without credentials"),
                    ),
                    (
                        tr("Proxy login"),
                        &mut access.proxy_login,
                        tr("Saved proxy_basic name for HTTPS only"),
                    ),
                    (
                        tr("Exceptions"),
                        &mut access.no_proxy,
                        "localhost, .example.org",
                    ),
                ] {
                    let text = ui.label(label);
                    ui.add(
                        egui::TextEdit::singleline(field)
                            .hint_text(hint)
                            .desired_width(430.),
                    )
                    .labelled_by(text.id);
                }
                let pac = ui.label(tr("Proxy auto-configuration (PAC)"));
                ui.label(tr("Paste simple FindProxyForURL host rules. Leave manual proxy fields blank. Saved with this job."));
                ui.text_edit_multiline(&mut access.pac).labelled_by(pac.id);
            }
        }
    }
}

#[test]
fn opening_new_download_from_settings_never_reuses_a_previous_profile() {
    super::tests::with_desktop(|app, _, dir| {
        let queue = app.queue.as_ref().unwrap().clone();
        queue.configure(dir, 2, 4, true).unwrap();
        let saved = queue.snapshot().1;
        for page in [Page::Proxy, Page::Logins] {
            let mut editor = Editor::fixture(&saved, page);
            editor.access.proxy = "http://proxy.invalid:8080".into();
            editor.access.login = "example".into();
            app.after_preferences(editor);
            let Some(Dialog::Add { access, links, .. }) = app.dialog.take() else {
                panic!("missing review")
            };
            assert!(links.is_empty());
            assert_eq!(access.proxy, "http://proxy.invalid:8080");
            assert_eq!(access.login, "example");
            app.add_dialog(&saved, String::new());
            let Some(Dialog::Add { access, .. }) = app.dialog.take() else {
                panic!("missing new form")
            };
            assert!(access.proxy.is_empty() && access.login.is_empty());
            assert!(queue.snapshot().0.is_empty());
        }
        let original = queue::Preferences::from(&saved);
        let mut stale = original.clone();
        stale.watch_clipboard = false;
        queue
            .preferences(|s| {
                s.active = 5;
                Ok(true)
            })
            .unwrap();
        assert!(queue.save_draft(original, stale).recv().unwrap().is_err());
        let current = queue.snapshot().1;
        assert_eq!(current.active, 5);
        assert!(current.watch_clipboard);
    });
}
