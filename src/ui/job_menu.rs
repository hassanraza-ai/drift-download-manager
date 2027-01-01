//! Job commands use the ID of the clicked row even when other rows are selected.
use super::*;

impl Drift {
    pub(super) fn job_menu(
        &mut self,
        ui: &mut egui::Ui,
        job: &Job,
        settings: &Settings,
        queue: &Queue,
    ) {
        if self.closing || self.pending.is_some() || self.dialog.is_some() {
            ui.close();
            return;
        }
        let pending = matches!(
            job.status,
            Status::Paused | Status::Failed | Status::Cancelled | Status::Unmerged
        );
        let ready = !job.status.busy() && !job.awaiting_browser() && !job.storage_paused;
        let id = &job.id;
        let ids = std::slice::from_ref(id);
        if ui
            .add_enabled(
                matches!(job.status, Status::Completed | Status::Unmerged),
                egui::Button::new(tr("Open file")),
            )
            .clicked()
        {
            self.open_path(Path::new(&job.path));
            ui.close();
        }
        if ui.button(tr("Open folder")).clicked() {
            self.open_path(&job.folder);
            ui.close();
        }
        if ui
            .button(tr("Copy URL"))
            .on_hover_text(tr(
                "Includes the full query. Treat signed links as private.",
            ))
            .clicked()
        {
            ui.ctx().copy_text(job.url.clone());
            ui.close();
        }
        if ui.button(tr("Properties")).clicked() {
            self.dialog = Some(Dialog::Properties(id.clone(), Default::default()));
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(
                matches!(job.status, Status::Queued | Status::Downloading),
                egui::Button::new(tr("Pause")),
            )
            .clicked()
        {
            self.act(queue, ids, Action::Pause);
            ui.close();
        }
        if ui
            .add_enabled(pending, egui::Button::new(tr("Resume / Retry")))
            .clicked()
        {
            self.act(queue, ids, Action::Resume);
            ui.close();
        }
        if ui
            .add_enabled(ready && pending, egui::Button::new(tr("Rename")))
            .clicked()
        {
            self.form_error.clear();
            self.dialog = Some(Dialog::Rename(id.clone(), job.name.clone()));
            ui.close();
        }
        if ui
            .add_enabled(
                queue::can_edit_http(job),
                egui::Button::new(tr("Transfer settings")),
            )
            .clicked()
        {
            self.form_error.clear();
            self.dialog = Some(Dialog::HttpSettings(
                id.clone(),
                job.options.priority,
                Box::new(Access::from_job(job)),
            ));
            ui.close();
        }
        let refresh = ready
            && matches!(job.status, Status::Paused | Status::Failed)
            && !job.single_stream
            && !job.options.stream
            && job.options.mirrors.is_empty()
            && queue::validate_url(&job.url).is_ok();
        if ui
            .add_enabled(refresh, egui::Button::new(tr("Refresh address")))
            .clicked()
        {
            self.form_error.clear();
            self.dialog = Some(Dialog::Refresh(id.clone(), String::new()));
            ui.close();
        }
        if ui
            .add_enabled(
                !matches!(
                    job.status,
                    Status::Completed | Status::Unmerged | Status::Skipped
                ),
                egui::Button::new(tr("Limit speed")),
            )
            .clicked()
        {
            self.form_error.clear();
            self.dialog = Some(Dialog::Speed(id.clone(), job.options.network.limit / 1024));
            ui.close();
        }
        ui.add_enabled_ui(ready, |ui| {
            ui.menu_button("Move to queue", |ui| {
                ui.label(tr("The destination folder stays the same."));
                for name in std::iter::once("Main")
                    .chain(settings.automation.queues.keys().map(String::as_str))
                {
                    if ui
                        .add_enabled(name != job.queue(), egui::Button::new(name))
                        .clicked()
                    {
                        self.pending = Some(queue.request_move(id.clone(), name.into()));
                        ui.close();
                    }
                }
            });
        });
        ui.separator();
        if ui
            .add_enabled(
                matches!(
                    job.status,
                    Status::Downloading | Status::Paused | Status::Queued | Status::Failed
                ),
                egui::Button::new(tr("Cancel")),
            )
            .clicked()
        {
            self.dialog = Some(Dialog::Cancel(ids.to_vec()));
            ui.close();
        }
        if ui
            .add_enabled(
                !job.status.busy(),
                egui::Button::new(tr("Remove from list")),
            )
            .clicked()
        {
            self.dialog = Some(Dialog::Remove(ids.to_vec()));
            ui.close();
        }
    }
}

pub(super) fn properties(ui: &mut egui::Ui, job: &Job) {
    ui.heading(tr("Properties"));
    ui.strong(&job.name);
    ui.label(tr(job.status.label()));
    if let Ok(url) = Url::parse(&job.url) {
        ui.label(format!("Site   {}", url.host_str().unwrap_or_default()));
    }
    ui.label(format!(
        "Queue   {}   ·   Priority {}",
        job.queue(),
        job.options.priority
    ));
    if !job.options.stream
        && queue::validate_url(&job.url).is_ok_and(|url| !crate::video::youtube_host(&url))
    {
        let connections = job
            .options
            .connections
            .map_or_else(|| "App default".into(), |n| n.to_string());
        ui.label(format!(
            "Connections   {connections}   ·   Mirrors {}",
            job.options.mirrors.len()
        ));
        if job.options.fastest_mirror {
            if job.options.mirror_order.is_empty() {
                ui.label(tr("Compare speeds before starting"));
            } else {
                let names = job
                    .options
                    .mirror_order
                    .iter()
                    .map(|i| {
                        if *i == 0 {
                            "Primary".to_owned()
                        } else {
                            format!("Mirror {i}")
                        }
                    })
                    .collect::<Vec<_>>();
                ui.label(format!("Source order   {}", names.join(" → ")));
            }
        }
    }
    ui.label(format!("Folder   {}", job.folder.display()));
    ui.label(format!(
        "Received   {} / {}",
        bytes(job.received as f64),
        job.total
            .map(|size| bytes(size as f64))
            .unwrap_or_else(|| "Unknown".into())
    ));
    if let Some(checksum) = job.options.checksum.as_deref() {
        ui.monospace(checksum);
    }
    if let Some(notice) = job.retry_notice() {
        ui.label(notice);
    }
    if let Some(notice) = job.range_notice() {
        ui.label(notice);
    }
    if job.storage_paused {
        ui.label(storage_message());
    } else if !job.error.is_empty() {
        ui.label(&job.error);
    }
    ui.monospace(&job.id);
}
