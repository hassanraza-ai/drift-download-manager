use super::*;
use egui::{Pos2, ViewportBuilder, ViewportCommand, ViewportId};
use std::sync::mpsc;

#[derive(Default)]
pub(super) struct DropZone {
    enabled: bool,
    visible: bool,
    active: bool,
    position: Option<Pos2>,
    loaded: bool,
    dirty: bool,
    read: Option<mpsc::Receiver<Result<String, String>>>,
    paste: Option<String>,
}
impl DropZone {
    fn toggle(&mut self, enabled: bool, active: bool) {
        if !enabled {
            self.visible = false;
        } else if !self.enabled || (!self.active && active) {
            self.visible = true;
        } else if self.active && !active {
            self.visible = false;
        }
        self.enabled = enabled;
        self.active = active;
    }

    fn read_file(&mut self, ctx: &egui::Context) {
        if self.read.is_some() {
            return;
        }
        let files = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        if files.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.read = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = if let [file] = files.as_slice() {
                drift_platform::shortcut_uri(file.path())
                    .and_then(|s| drift_platform::parse_launch(Some(&s)))
                    .map(|launch| match launch {
                        Launch::Add { url, .. } => url,
                        _ => unreachable!(),
                    })
                    .map_err(|e| e.to_string())
            } else {
                Err("Drop one link file at a time.".to_owned())
            };
            let _ = tx.send(result);
            ctx.request_repaint_of(ViewportId::ROOT);
        });
    }
    fn display(&mut self, ctx: &egui::Context, rate: f64) {
        if !self.visible {
            return;
        }
        if !self.loaded {
            self.loaded = true;
            let stored: Option<[f32; 2]> =
                crate::transfer::read_json(&queue::data_dir().join("floating.json")).ok();
            self.position = stored
                .filter(|p| p.iter().all(|v| v.is_finite()))
                .map(Pos2::from);
        }
        let mut builder = ViewportBuilder::default()
            .with_title("Drift")
            .with_inner_size([250., 102.])
            .with_always_on_top()
            .with_resizable(false);
        if let Some(pos) = self.position {
            builder = builder.with_position(pos);
        }
        ctx.show_viewport_immediate(ViewportId::from_hash_of("drift-drop"), builder, |ui, _| {
            let viewport = ui.ctx().clone();
            if viewport.input(|i| i.viewport().close_requested()) {
                self.visible = false;
                return;
            }
            if let Some(pos) = viewport.input(|i| i.viewport().outer_rect.map(|r| r.min))
                && self.position != Some(pos)
            {
                self.position = Some(pos);
                self.dirty = true;
            }
            self.read_file(&viewport);
            if let Some(text) = viewport.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Paste(text) => Some(text.clone()),
                    _ => None,
                })
            }) {
                self.paste = Some(text);
                ctx.request_repaint();
            }
            egui::CentralPanel::default().show(ui, |ui| {
                ui.strong(format!("Drift   •   {}/s", bytes(rate)));
                ui.label(tr("Drop a web shortcut or link file"));
                ui.horizontal(|ui| {
                    if ui.button(tr("Paste links")).clicked() {
                        viewport.send_viewport_cmd(ViewportCommand::RequestPaste);
                    }
                    if ui.button(tr("Show Drift")).clicked() {
                        shell::show(ctx);
                    }
                });
            });
        });
    }
}
impl Drop for DropZone {
    fn drop(&mut self) {
        if self.dirty
            && let Some(pos) = self.position
        {
            let _ = crate::transfer::write_json(
                &queue::data_dir().join("floating.json"),
                &[pos.x, pos.y],
            );
        }
    }
}

impl Drift {
    pub(super) fn drops(&mut self, ctx: &egui::Context, settings: &Settings) {
        if self.closing {
            return;
        }
        let zone = &mut self.drop_zone;
        zone.toggle(settings.desktop.floating, self.history.busy);
        if let Some(Dialog::Welcome(setup)) = &mut self.dialog {
            let files = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
            if let [file] = files.as_slice() {
                setup.set_path(file.path());
            }
            return;
        }
        zone.read_file(ctx);
        zone.display(ctx, self.history.rate);
        if self.dialog.is_some() || self.pending.is_some() || self.grabber.open {
            return;
        }
        let result = if let Some(rx) = &zone.read {
            match rx.try_recv() {
                Ok(result) => {
                    zone.read = None;
                    result
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => {
                    zone.read = None;
                    Err("The link could not be read.".into())
                }
            }
        } else if let Some(text) = zone.paste.take() {
            crate::clipboard::links_in(&text)
                .ok_or_else(|| "Copy one HTTP(S) link per line.".to_owned())
        } else {
            return;
        };
        shell::show(ctx);
        match result {
            Ok(links) => self.add_dialog(settings, links),
            Err(message) => self.dialog = Some(Dialog::Message(message)),
        }
    }
}

#[test]
fn floating_window_hides_on_completion_and_respects_manual_close() {
    let mut zone = DropZone::default();
    zone.toggle(true, false);
    assert!(zone.visible);
    zone.toggle(true, true);
    zone.visible = false;
    zone.toggle(true, true);
    assert!(!zone.visible);
    zone.toggle(true, false);
    assert!(!zone.visible);
    zone.toggle(true, true);
    assert!(zone.visible);
    zone.toggle(true, false);
    assert!(!zone.visible);
}
