//! Stage related edits together, then let the engine validate and save them
//! atomically. The timer cursor belongs to the scheduler, never the editor.
use super::{Queue, egui, error_text, primary, queue, tr};
use queue::automation::{
    self, Automation, Category, Operation, QueueRule, RateProfile, Schedule, Trigger,
};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tab {
    Schedules,
    Queues,
    Categories,
    Rates,
}

pub(super) struct Editor {
    original: Automation,
    draft: Automation,
    tab: Tab,
    queue_name: String,
    schedule_name: String,
    times: BTreeMap<String, String>,
    error: String,
}

fn field(ui: &mut egui::Ui, label: &str, text: &mut String) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(text).desired_width(290.));
    });
}
fn folder(ui: &mut egui::Ui, target: &mut Option<PathBuf>) {
    let mut path = target
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Save to"));
        if ui
            .add(
                egui::TextEdit::singleline(&mut path)
                    .desired_width(300.)
                    .hint_text(tr("Absolute folder or leave blank to inherit")),
            )
            .changed()
        {
            *target = (!path.is_empty()).then(|| PathBuf::from(path));
        }
    });
}

fn select_queue(ui: &mut egui::Ui, names: &[String], selected: &mut String) {
    egui::ComboBox::from_label(tr("Queue"))
        .selected_text(&*selected)
        .show_ui(ui, |ui| {
            for name in names {
                ui.selectable_value(selected, name.clone(), name);
            }
        });
}
const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

impl Editor {
    pub fn new(current: &Automation) -> Self {
        Self {
            original: current.clone(),
            draft: current.clone(),
            tab: Tab::Schedules,
            queue_name: String::new(),
            schedule_name: String::new(),
            times: BTreeMap::new(),
            error: String::new(),
        }
    }

    pub(super) fn on_tab(current: &Automation, tab: Tab) -> Self {
        Self {
            tab,
            ..Self::new(current)
        }
    }

    fn prepared(&self) -> Result<Automation, String> {
        let mut result = self.draft.clone();
        for category in &mut result.categories {
            category.mime_prefix = category
                .mime_prefix
                .as_ref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            if self
                .original
                .categories
                .iter()
                .any(|old| old.name == category.name && old.extensions == category.extensions)
            {
                continue;
            }
            category.extensions = category
                .extensions
                .iter()
                .flat_map(|s| s.split_ascii_whitespace())
                .map(|s| s.trim_start_matches('.').to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        for (name, entry) in &mut result.schedules {
            if let Trigger::Once(time) = &mut entry.trigger
                && let Some(value) = self.times.get(name)
            {
                *time = value
                    .trim()
                    .parse()
                    .map_err(|_| format!("Enter a timestamp with a UTC offset for {name}."))?;
            }
        }
        result.initialize_edit(automation::now(), Some(&self.original))?;
        Ok(result)
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        queue: &Queue,
        pending: &mut Option<queue::Reply>,
        server_error: &mut String,
    ) -> bool {
        ui.heading(tr("Queues and schedules"));
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (Tab::Schedules, "Schedules"),
                (Tab::Queues, "Queues"),
                (Tab::Categories, "Categories"),
                (Tab::Rates, "Speed profiles"),
            ] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
        ui.separator();
        let names: Vec<_> = std::iter::once("Main".to_string())
            .chain(self.draft.queues.keys().cloned())
            .collect();
        egui::ScrollArea::vertical()
            .id_salt(("rules", self.tab as u8))
            .max_height(380.)
            .auto_shrink([false, true])
            .show(ui, |ui| match self.tab {
                Tab::Schedules => self.schedules(ui, &names),
                Tab::Queues => self.queues(ui),
                Tab::Categories => self.categories(ui, &names),
                Tab::Rates => self.profiles(ui),
            });
        ui.separator();
        error_text(ui, &self.error);
        error_text(ui, server_error);
        ui.horizontal(|ui| {
            if ui.add(primary(ui, tr("Save changes"))).clicked() {
                self.error.clear();
                server_error.clear();
                match self.prepared() {
                    Ok(config) => {
                        *pending = Some(queue.request_automation(self.original.clone(), config))
                    }
                    Err(e) => self.error = e,
                }
            }
            !ui.button(tr("Cancel")).clicked()
        })
        .inner
    }

    fn queues(&mut self, ui: &mut egui::Ui) {
        ui.label(tr("Main follows the global concurrency limit. A named queue can use up to five of those slots."));
        ui.horizontal_wrapped(|ui| {
            field(ui, tr("New queue"), &mut self.queue_name);
            let name = self.queue_name.trim();
            if ui
                .add_enabled(
                    !name.is_empty()
                        && !name.eq_ignore_ascii_case("Main")
                        && !self.draft.has_queue(name),
                    egui::Button::new(tr("Add")),
                )
                .clicked()
            {
                self.draft.queues.insert(
                    name.into(),
                    QueueRule {
                        folder: None,
                        active: 1,
                        fifo: false,
                        limit_kib: 0,
                    },
                );
                self.queue_name.clear();
            }
        });
        self.draft.queues.retain(|name, rule| {
            ui.push_id(name, |ui| {
                ui.separator();
                ui.strong(name);
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Simultaneous jobs"));
                    ui.add(
                        egui::DragValue::new(&mut rule.active).range(1..=queue::MAX_ACTIVE_JOBS),
                    );
                    ui.checkbox(&mut rule.fifo, tr("First in, first out"));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Combined speed"));
                    ui.add(
                        egui::DragValue::new(&mut rule.limit_kib)
                            .range(0..=1_048_576)
                            .suffix(" KiB/s"),
                    );
                    ui.label(tr("0 for unlimited"));
                });
                folder(ui, &mut rule.folder);
                !ui.button(tr("Remove queue")).clicked()
            })
            .inner
        });
    }

    fn categories(&mut self, ui: &mut egui::Ui, names: &[String]) {
        ui.label(tr(
            "First matching extension or MIME prefix wins. Separate extensions with commas.",
        ));
        if ui.button(tr("Add category")).clicked() {
            self.draft.categories.push(Category {
                name: String::new(),
                mime_prefix: None,
                extensions: vec![],
                queue: "Main".into(),
                folder: None,
            });
        }
        let mut remove = None;
        let mut earlier = None;
        for (index, item) in self.draft.categories.iter_mut().enumerate() {
            ui.push_id(("cat", index), |ui| {
                ui.separator();
                field(ui, tr("Category"), &mut item.name);
                let mut text = item.extensions.join(",");
                let before = text.clone();
                field(ui, tr("Extensions"), &mut text);
                if text != before {
                    item.extensions = text.split(',').map(String::from).collect();
                }
                let mut prefix = item.mime_prefix.clone().unwrap_or_default();
                field(ui, tr("MIME prefix (e.g. video/)"), &mut prefix);
                item.mime_prefix = (!prefix.is_empty()).then_some(prefix);
                select_queue(ui, names, &mut item.queue);
                folder(ui, &mut item.folder);
                ui.horizontal(|ui| {
                    if index > 0 && ui.button(tr("Move up")).clicked() {
                        earlier = Some(index);
                    }
                    if ui.button(tr("Remove category")).clicked() {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(i) = remove {
            self.draft.categories.remove(i);
        } else if let Some(i) = earlier {
            self.draft.categories.swap(i - 1, i);
        }
    }

    fn profiles(&mut self, ui: &mut egui::Ui) {
        ui.label(tr("First matching window wins. Times use a 24-hour clock. Pause active jobs before changing profiles."));
        if ui.button(tr("Add speed profile")).clicked() {
            self.draft.rate_profiles.push(RateProfile {
                name: String::new(),
                days: DAYS.map(String::from).to_vec(),
                from: "09:00".into(),
                to: "17:00".into(),
                timezone: "UTC".into(),
                global_kib: 1024,
            });
        }
        let mut remove = None;
        let mut earlier = None;
        for (index, item) in self.draft.rate_profiles.iter_mut().enumerate() {
            ui.push_id(("rate", index), |ui| {
                ui.separator();
                field(ui, tr("Profile"), &mut item.name);
                field(ui, tr("Time zone"), &mut item.timezone);
                ui.horizontal_wrapped(|ui| {
                    for day in DAYS {
                        let mut active = item.days.iter().any(|s| s == day);
                        if ui.checkbox(&mut active, day).changed() {
                            item.days.retain(|s| s != day);
                            if active {
                                item.days.push(day.into());
                            }
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (label, time) in [("From", &mut item.from), ("To", &mut item.to)] {
                        ui.label(label);
                        ui.add(egui::TextEdit::singleline(time).desired_width(60.));
                    }
                    ui.label(tr("Total"));
                    ui.add(
                        egui::DragValue::new(&mut item.global_kib)
                            .range(0..=1_048_576)
                            .suffix(" KiB/s"),
                    );
                });
                ui.horizontal(|ui| {
                    if index > 0 && ui.button(tr("Move up")).clicked() {
                        earlier = Some(index);
                    }
                    if ui.button(tr("Remove profile")).clicked() {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(i) = remove {
            self.draft.rate_profiles.remove(i);
        } else if let Some(i) = earlier {
            self.draft.rate_profiles.swap(i - 1, i);
        }
    }

    fn schedules(&mut self, ui: &mut egui::Ui, names: &[String]) {
        ui.label(tr("Keep Drift running. A start action also resumes manually paused jobs. New schedules start disabled."));
        ui.horizontal_wrapped(|ui| {
            field(ui, tr("New schedule"), &mut self.schedule_name);
            let name = self.schedule_name.trim();
            if ui
                .add_enabled(
                    !name.is_empty() && !self.draft.schedules.contains_key(name),
                    egui::Button::new(tr("Add")),
                )
                .clicked()
            {
                self.draft.schedules.insert(
                    name.into(),
                    Schedule {
                        trigger: Trigger::Every(3600),
                        action: Operation::StartQueue,
                        queue: Some("Main".into()),
                        max_late_seconds: None,
                        timezone: "UTC".into(),
                        disabled: true,
                        next: None,
                    },
                );
                self.schedule_name.clear();
            }
        });
        self.draft.schedules.retain(|name, entry| {
            ui.push_id(("schedule", name), |ui| {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.strong(name);
                    let mut enabled = !entry.disabled;
                    if ui.checkbox(&mut enabled, tr("Enabled")).changed() {
                        entry.disabled = !enabled;
                    }
                });
                if let Some(next) = entry.next
                    && !entry.disabled
                {
                    ui.label(format!("Last saved next run   {next}"));
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .selectable_label(matches!(entry.trigger, Trigger::Every(_)), "Interval")
                        .clicked()
                        && !matches!(entry.trigger, Trigger::Every(_))
                    {
                        entry.trigger = Trigger::Every(3600);
                    }
                    if ui
                        .selectable_label(matches!(entry.trigger, Trigger::Cron(_)), "Cron")
                        .clicked()
                        && !matches!(entry.trigger, Trigger::Cron(_))
                    {
                        entry.trigger = Trigger::Cron("0 0 8 * * MON-FRI".into());
                    }
                    if ui
                        .selectable_label(matches!(entry.trigger, Trigger::Once(_)), "Once")
                        .clicked()
                        && !matches!(entry.trigger, Trigger::Once(_))
                    {
                        entry.trigger = Trigger::Once(automation::now());
                    }
                });
                match &mut entry.trigger {
                    Trigger::Every(seconds) => {
                        ui.add(
                            egui::DragValue::new(seconds)
                                .range(1..=u32::MAX)
                                .suffix(" seconds"),
                        );
                    }
                    Trigger::Cron(pattern) => {
                        field(ui, tr("Cron with seconds"), pattern);
                        field(ui, tr("Time zone"), &mut entry.timezone);
                        ui.label(tr("Use a zone such as Europe/Berlin or Asia/Karachi."));
                    }
                    Trigger::Once(when) => {
                        field(
                            ui,
                            tr("Timestamp"),
                            self.times
                                .entry(name.clone())
                                .or_insert_with(|| when.to_string()),
                        );
                        ui.label(tr(
                            "Include the UTC offset, for example 2030-06-01T08:00:00+05:00.",
                        ));
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    for (action, label) in [
                        (Operation::StartQueue, "Start queue"),
                        (Operation::PauseQueue, "Pause queue"),
                        (Operation::ResumeAll, "Resume all"),
                        (Operation::PauseAll, "Pause all"),
                    ] {
                        if ui
                            .selectable_value(&mut entry.action, action, label)
                            .changed()
                            && matches!(action, Operation::ResumeAll | Operation::PauseAll)
                        {
                            entry.queue = None;
                        }
                    }
                });
                if matches!(entry.action, Operation::StartQueue | Operation::PauseQueue) {
                    let mut choice = entry.queue.clone().unwrap_or_else(|| "Main".into());
                    select_queue(ui, names, &mut choice);
                    if choice != entry.queue.as_deref().unwrap_or("Main") {
                        entry.queue = Some(choice);
                    }
                }
                let mut limited = entry.max_late_seconds.is_some();
                if ui
                    .checkbox(&mut limited, tr("Skip if overdue by more than"))
                    .changed()
                {
                    entry.max_late_seconds = limited.then_some(3600);
                }
                if let Some(late) = &mut entry.max_late_seconds {
                    ui.add(
                        egui::DragValue::new(late)
                            .range(0..=u32::MAX)
                            .suffix(" seconds"),
                    );
                }
                if ui.button(tr("Remove schedule")).clicked() {
                    self.times.remove(name);
                    return false;
                }
                true
            })
            .inner
        });
    }
}

#[test]
fn unchanged_rules_keep_the_current_clock_and_stale_drafts_do_not_overwrite_edits() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
    let queue = Queue::open_idle(&dir).unwrap();
    let config: Automation = serde_json::from_value(serde_json::json!({
        "categories":[{"name":"Old","queue":"Main","extensions":["ZIP"]}],
        "schedules":{"Daily":{"trigger":{"every":86400},"action":"pause_queue"}}
    }))
    .unwrap();
    queue.automation(config).unwrap();
    let mut original = queue.snapshot().1.automation;
    let anchor = original.schedules["Daily"].next;
    assert!(anchor.is_some());
    // Simulate editing a form opened before the scheduler advanced.
    original.schedules.get_mut("Daily").unwrap().next = None;
    let mut editor = Editor::new(&original);
    editor.draft.queues.insert(
        "Docs".into(),
        QueueRule {
            folder: None,
            active: 1,
            fifo: true,
            limit_kib: 512,
        },
    );
    editor.draft.categories.push(Category {
        name: "Reading".into(),
        mime_prefix: None,
        extensions: vec![".PDF".into(), " epub ".into()],
        queue: "Docs".into(),
        folder: None,
    });
    editor.draft.rate_profiles.push(RateProfile {
        name: "Evening".into(),
        days: vec!["Sat".into()],
        from: "21:00".into(),
        to: "01:00".into(),
        timezone: "Asia/Karachi".into(),
        global_kib: 512,
    });
    editor.draft.schedules.insert(
        "New".into(),
        Schedule {
            trigger: Trigger::Once(automation::now()),
            action: Operation::StartQueue,
            queue: Some("Docs".into()),
            max_late_seconds: None,
            timezone: "UTC".into(),
            disabled: true,
            next: None,
        },
    );
    editor.times.insert("New".into(), "bad date".into());
    assert!(editor.prepared().is_err());
    editor
        .times
        .insert("New".into(), "2035-01-01T08:30:00+05:00".into());
    let ctx = egui::Context::default();
    for tab in [Tab::Queues, Tab::Categories, Tab::Rates, Tab::Schedules] {
        editor.tab = tab;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            editor.show(ui, &queue, &mut None, &mut String::new());
        });
        output.textures_delta.clear();
    }
    let draft = editor.prepared().unwrap();
    assert_eq!(draft.categories[0].extensions, ["ZIP"]);
    assert_eq!(draft.categories[1].extensions, ["pdf", "epub"]);
    assert_eq!(draft.schedules["Daily"].queue, None);
    queue
        .request_automation(original.clone(), draft.clone())
        .recv()
        .unwrap()
        .unwrap();
    let saved = queue.snapshot().1.automation;
    assert_eq!(saved.schedules["Daily"].next, anchor);
    assert!(saved.same_rules(&draft));
    assert!(
        queue
            .request_automation(original, Default::default())
            .recv()
            .unwrap()
            .is_err()
    );
    drop(queue);
    let reopened = Queue::open_idle(&dir).unwrap();
    assert_eq!(reopened.snapshot().1.automation, saved);
    drop(reopened);
    std::fs::remove_dir_all(dir).unwrap();
}
