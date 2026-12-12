use drift_core::clipboard::{MAX_LINKS, Rules};
use eframe::egui;

pub(super) struct Form {
    minimum: u16,
    files_only: bool,
    allow: String,
    ignore: String,
}

impl Form {
    pub(super) fn new(rules: &Rules) -> Self {
        Self {
            minimum: rules.minimum,
            files_only: rules.files_only,
            allow: rules.allow.join(", "),
            ignore: rules.ignore.join(", "),
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        ui.collapsing("Clipboard filters", |ui| {
            ui.horizontal(|ui| {
                ui.label("Minimum links to prompt");
                ui.add(egui::DragValue::new(&mut self.minimum).range(1..=MAX_LINKS));
            });
            ui.checkbox(&mut self.files_only, "Require a filename extension");
            let allowed = ui.label("Allowed hosts");
            ui.add(
                egui::TextEdit::singleline(&mut self.allow)
                    .hint_text("All hosts")
                    .desired_width(380.0),
            )
            .labelled_by(allowed.id);
            let ignored = ui.label("Ignored hosts");
            ui.add(
                egui::TextEdit::singleline(&mut self.ignore)
                    .hint_text("example.com, *.example.org")
                    .desired_width(380.0),
            )
            .labelled_by(ignored.id);
        });
    }

    pub(super) fn rules(&self) -> Result<Rules, String> {
        Rules::from_input(self.minimum, self.files_only, &self.allow, &self.ignore)
    }
}
