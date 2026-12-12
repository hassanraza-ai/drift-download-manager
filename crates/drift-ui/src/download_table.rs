use drift_core::{
    Job, Status,
    table::{Column, Layout, Sort},
};
use eframe::egui::{self, RichText};
use std::cmp::Reverse;

pub(super) fn sort(jobs: &mut [&Job], order: Sort) {
    if order.column == Column::File {
        if order.descending {
            jobs.sort_by_cached_key(|job| Reverse(job.name.to_lowercase()));
        } else {
            jobs.sort_by_cached_key(|job| job.name.to_lowercase());
        }
        return;
    }
    jobs.sort_by(|a, b| {
        let ordering = match order.column {
            Column::File => unreachable!(),
            Column::Status => (a.status as u8).cmp(&(b.status as u8)),
            Column::Size => a.total.cmp(&b.total),
            Column::Speed => a.rate.total_cmp(&b.rate),
            Column::Progress => progress(a).total_cmp(&progress(b)),
            Column::TimeLeft => seconds_left(a).total_cmp(&seconds_left(b)),
        };
        if order.descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
}

fn progress(job: &Job) -> f64 {
    if job.status == Status::Completed {
        1.0
    } else {
        job.total
            .filter(|total| *total > 0)
            .map_or(0.0, |total| job.received as f64 / total as f64)
    }
}

fn seconds_left(job: &Job) -> f64 {
    job.total
        .filter(|_| job.rate > 0.0)
        .map_or(f64::INFINITY, |total| {
            total.saturating_sub(job.received) as f64 / job.rate
        })
}

pub(super) fn widths(layout: Layout, width: f32) -> [f32; 6] {
    layout.columns.map(|column| match column {
        Column::File => (width - 482.0).max(130.0),
        Column::Status => 91.0,
        Column::Progress => 113.0,
        Column::Size => 69.0,
        Column::Speed => 92.0,
        Column::TimeLeft => 68.0,
    })
}

pub(super) fn column_header(
    ui: &mut egui::Ui,
    layout: Layout,
    index: usize,
    size: egui::Vec2,
    enabled: bool,
) -> Option<Layout> {
    let column = layout.columns[index];
    let sorted = layout.sort.filter(|sort| sort.column == column);
    let label = sorted.map_or_else(
        || column.label().to_owned(),
        |sort| {
            format!(
                "{} {}",
                column.label(),
                if sort.descending { "↓" } else { "↑" }
            )
        },
    );
    let mut next = None;
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            ui.add_sized(
                size,
                egui::Button::selectable(sorted.is_some(), RichText::new(label).strong())
                    .truncate(),
            )
        })
        .inner;
    if response.clicked() {
        let mut sorted = layout;
        sorted.sort_by(column);
        next = Some(sorted);
    }
    if enabled {
        response.context_menu(|ui| {
            for (target, label) in [
                (index.checked_sub(1), "Move left"),
                (
                    Some(index + 1).filter(|target| *target < layout.columns.len()),
                    "Move right",
                ),
            ] {
                if let Some(target) = target
                    && ui.button(label).clicked()
                {
                    let mut reordered = layout;
                    reordered.columns.swap(index, target);
                    next = Some(reordered);
                    ui.close();
                }
            }
            if ui.button("Reset this view").clicked() {
                next = Some(Layout::default());
                ui.close();
            }
        });
    }
    next
}
