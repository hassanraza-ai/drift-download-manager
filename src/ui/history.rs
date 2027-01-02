//! Reuse counts and row order while scrolling the same immutable queue event.
use super::tr;
use super::{Filter, Job, Status, queue::EngineEvent};
use super::{
    egui,
    queue::desktop::{Desktop, HISTORY_COLUMNS, HistoryGroup, HistoryOptions},
};
use std::{
    collections::HashSet,
    rc::Rc,
    sync::{Arc, Weak},
};

/// User choices persist by ID even when filtering hides a selected download.
/// The action bar must only operate on the current visible subset.
#[derive(Default)]
pub(super) struct Selection {
    ids: HashSet<String>,
    cached: Option<(std::rc::Weak<Vec<usize>>, Rc<SelectedRows>)>,
}

#[derive(Default)]
pub(super) struct SelectedRows {
    pub indices: Vec<usize>,
    pub statuses: Vec<Status>,
}

impl Selection {
    pub fn ids(&self) -> &HashSet<String> {
        &self.ids
    }

    pub fn edit(&mut self) -> &mut HashSet<String> {
        self.cached = None;
        &mut self.ids
    }

    pub fn visible(&mut self, jobs: &[Job], rows: &Rc<Vec<usize>>) -> Rc<SelectedRows> {
        // History::rows allocates a new order on every event, sort or filter
        // change. A weak reference prevents reuse of its address until invalidated.
        if let Some((previous, selected)) = &self.cached
            && previous.as_ptr() == Rc::as_ptr(rows)
        {
            return selected.clone();
        }
        let mut selected = SelectedRows::default();
        if !self.ids.is_empty() {
            for &index in rows.iter() {
                let job = &jobs[index];
                if self.ids.contains(&job.id) {
                    selected.indices.push(index);
                    if !selected.statuses.contains(&job.status) {
                        selected.statuses.push(job.status);
                    }
                    if selected.indices.len() == self.ids.len() {
                        break;
                    }
                }
            }
        }
        let selected = Rc::new(selected);
        self.cached = Some((Rc::downgrade(rows), selected.clone()));
        selected
    }
}

type Sort = Option<(usize, bool)>;
#[derive(Default)]
pub(super) struct History {
    event: Weak<EngineEvent>,
    queue: Option<String>,
    pub group: HistoryGroup,
    pub counts: [usize; 6],
    pub completed: usize,
    pub active: usize,
    pub rate: f64,
    pub busy: bool,
    pub storage_warning: Option<usize>,
    order: Option<(Filter, String, Sort, Rc<Vec<usize>>)>,
}

impl History {
    fn in_queue(&self, job: &Job) -> bool {
        self.queue.as_ref().is_none_or(|q| job.queue() == q)
    }
    pub fn update(&mut self, event: &Arc<EngineEvent>, queue: &Option<String>) {
        if self.event.as_ptr() == Arc::as_ptr(event) && self.queue == *queue {
            return;
        }
        *self = Self {
            event: Arc::downgrade(event),
            queue: queue.clone(),
            group: event.settings.desktop.history.group,
            ..Default::default()
        };
        for (i, job) in event.jobs.iter().enumerate() {
            if job.storage_paused {
                self.storage_warning.get_or_insert(i);
            }
            self.busy |= job.status.busy();
            if job.status == Status::Downloading {
                self.active += 1;
                self.rate += job.rate;
            }
            if matches!(job.status, Status::Completed | Status::Unmerged) {
                self.completed += 1;
            }
            if self.in_queue(job) {
                for (n, filter) in self.counts.iter_mut().zip(Filter::ALL) {
                    *n += usize::from(filter.contains(job.status));
                }
            }
        }
    }
    pub fn set_group(&mut self, group: HistoryGroup) {
        if self.group != group {
            self.group = group;
            self.order = None;
        }
    }
    pub fn rows(
        &mut self,
        jobs: &[Job],
        filter: Filter,
        search: &str,
        sort: Sort,
    ) -> Rc<Vec<usize>> {
        if let Some((previous, text, ordering, rows)) = &self.order
            && *previous == filter
            && text == search
            && *ordering == sort
        {
            return rows.clone();
        }
        let query = search.trim().to_lowercase();
        let mut visible: Vec<_> = (0..jobs.len())
            .rev()
            .filter(|&index| {
                let job = &jobs[index];
                filter.contains(job.status) && self.in_queue(job)
            })
            .filter(|&index| {
                let job = &jobs[index];
                query.is_empty()
                    || job.name.to_lowercase().contains(&query)
                    || job.queue().to_lowercase().contains(&query)
                    || job.options.description.to_lowercase().contains(&query)
                    || job
                        .options
                        .category
                        .as_ref()
                        .is_some_and(|v| v.to_lowercase().contains(&query))
                    || job
                        .url
                        .split(['?', '#'])
                        .next()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&query)
            })
            .collect();
        if let Some((column, reverse)) = sort {
            let progress = |j: &Job| j.received as f64 / j.total.unwrap_or(0).max(1) as f64;
            let time_left = |j: &Job| {
                if j.rate > 0.0 {
                    j.total.unwrap_or(u64::MAX).saturating_sub(j.received) as f64 / j.rate
                } else {
                    f64::INFINITY
                }
            };
            visible.sort_by(|&left, &right| {
                let (a, b) = (&jobs[left], &jobs[right]);
                let order = match column {
                    0 => a.name.cmp(&b.name),
                    1 => a.status.label().cmp(b.status.label()),
                    2 => progress(a).total_cmp(&progress(b)),
                    3 => a.total.cmp(&b.total),
                    4 => a.rate.total_cmp(&b.rate),
                    5 => time_left(a).total_cmp(&time_left(b)),
                    6 => a.queue().cmp(b.queue()),
                    7 => a.options.category.cmp(&b.options.category),
                    8 => a.options.priority.cmp(&b.options.priority),
                    9 => a.received.cmp(&b.received),
                    10 => a.options.network.limit.cmp(&b.options.network.limit),
                    11 => a.folder.cmp(&b.folder),
                    12 => site(a).cmp(site(b)),
                    13 => a.options.description.cmp(&b.options.description),
                    14 => a.added_at.cmp(&b.added_at),
                    _ => a.completed_at.cmp(&b.completed_at),
                };
                if reverse { order.reverse() } else { order }
            });
        }

        if self.group != HistoryGroup::None {
            // Stable grouping preserves the selected sort order inside each group.
            visible.sort_by_key(|&index| group_key(&jobs[index], self.group));
        }
        let rows = Rc::new(visible);
        self.order = Some((filter, search.to_owned(), sort, rows.clone()));
        rows
    }
}

// Job URLs are normalized when enqueued. Borrow the authority so sorting
// thousands of rows never reparses URLs or displays user info or queries.
pub(super) fn site(job: &Job) -> &str {
    job.url
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .and_then(|authority| authority.rsplit('@').next())
        .unwrap_or_default()
}

pub(super) fn group_key(job: &Job, group: HistoryGroup) -> &str {
    match group {
        HistoryGroup::None => "",
        HistoryGroup::Site => site(job),
        HistoryGroup::Status => job.status.label(),
        HistoryGroup::Queue => job.queue(),
        HistoryGroup::Category => job.options.category.as_deref().unwrap_or_default(),
    }
}

pub(super) fn headers() -> [&'static str; HISTORY_COLUMNS] {
    [
        tr("File"),
        tr("Status"),
        tr("Progress"),
        tr("Size"),
        tr("Speed"),
        tr("Time left"),
        tr("Queue"),
        tr("Category"),
        tr("Priority"),
        tr("Received"),
        tr("Speed limit"),
        tr("Folder"),
        tr("Site"),
        tr("Description"),
        tr("Added (UTC)"),
        tr("Completed (UTC)"),
    ]
}

pub(super) fn editor(ui: &mut egui::Ui, desktop: &mut Desktop, filter: Filter) {
    let key = filter.key();
    let mut custom = desktop.history_views.contains_key(key);
    if ui
        .checkbox(
            &mut custom,
            format!("{} · {}", tr("Customize this view only"), filter.label()),
        )
        .changed()
        && !custom
    {
        desktop.history_views.remove(key);
    }
    let settings = if custom {
        desktop
            .history_views
            .entry(key.to_owned())
            .or_insert(desktop.history)
    } else {
        &mut desktop.history
    };
    if !custom {
        ui.label(tr(
            "These settings apply to all views without their own layout.",
        ));
    }
    ui.label(tr("Group rows by"));
    ui.horizontal_wrapped(|ui| {
        for (value, label) in [
            (HistoryGroup::None, tr("None")),
            (HistoryGroup::Site, tr("Site")),
            (HistoryGroup::Status, tr("Status")),
            (HistoryGroup::Queue, tr("Queue")),
            (HistoryGroup::Category, tr("Category")),
        ] {
            ui.selectable_value(&mut settings.group, value, label);
        }
    });
    ui.label(tr("Extra columns. The grouping column is always visible."));
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut settings.queue, tr("Queue"));
        ui.checkbox(&mut settings.category, tr("Category"));
        ui.checkbox(&mut settings.priority, tr("Priority"));
        ui.checkbox(&mut settings.received, tr("Received"));
        ui.checkbox(&mut settings.limit, tr("Speed limit"));
        ui.checkbox(&mut settings.folder, tr("Folder"));
        ui.checkbox(&mut settings.site, tr("Site"));
        ui.checkbox(&mut settings.description, tr("Description"));
        ui.checkbox(&mut settings.added, tr("Added (UTC)"));
        ui.checkbox(&mut settings.finished, tr("Completed (UTC)"));
    });
    let labels = headers();
    let sizes = widths(*settings);
    let visible: Vec<_> = settings
        .order
        .indices()
        .into_iter()
        .enumerate()
        .filter(|(_, i)| sizes[*i] > 0.)
        .collect();
    if settings
        .sort
        .is_some_and(|(i, _)| sizes.get(i).is_none_or(|w| *w == 0.))
    {
        settings.sort = None;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Default sort"));
        let mut sort = settings.sort.map(|(i, _)| i);
        egui::ComboBox::from_id_salt("history-sort")
            .selected_text(sort.map_or(tr("Newest first"), |i| labels[i]))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut sort, None, tr("Newest first"));
                for &(_, i) in &visible {
                    ui.selectable_value(&mut sort, Some(i), labels[i]);
                }
            });
        let mut desc = settings.sort.is_some_and(|(_, desc)| desc);
        if sort.is_some() {
            ui.checkbox(&mut desc, tr("Descending"));
        }
        settings.sort = sort.map(|i| (i, desc));
    });
    ui.collapsing(tr("Column order"), |ui| {
        for (n, &(pos, i)) in visible.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(n > 0, egui::Button::new("←"))
                    .accessible_name(format!("{} · {}", tr("Move left"), labels[i]))
                    .clicked()
                {
                    settings.order.exchange(pos, visible[n - 1].0);
                }
                if ui
                    .add_enabled(n + 1 < visible.len(), egui::Button::new("→"))
                    .accessible_name(format!("{} · {}", tr("Move right"), labels[i]))
                    .clicked()
                {
                    settings.order.exchange(pos, visible[n + 1].0);
                }
                ui.label(labels[i]);
            });
        }
        if ui.button(tr("Restore column order")).clicked() {
            settings.order = Default::default();
        }
    });
}

pub(super) fn widths(settings: HistoryOptions) -> [f32; HISTORY_COLUMNS] {
    let mut widths = [0.; HISTORY_COLUMNS];
    widths[..6].copy_from_slice(&[130., 91., 113., 69., 92., 68.]);
    for (column, (show, width)) in widths[6..].iter_mut().zip([
        (
            settings.queue || settings.group == HistoryGroup::Queue,
            116.,
        ),
        (
            settings.category || settings.group == HistoryGroup::Category,
            110.,
        ),
        (settings.priority, 78.),
        (settings.received, 90.),
        (settings.limit, 112.),
        (settings.folder, 210.),
        (settings.site || settings.group == HistoryGroup::Site, 160.),
        (settings.description, 210.),
        (settings.added, 152.),
        (settings.finished, 152.),
    ]) {
        if show {
            *column = width;
        }
    }
    widths
}
