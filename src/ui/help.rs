//! F1 uses the same translated reference as the offline manual. The embedded
//! index contains only static message keys and the three platform names.
use super::{egui, tr};
use std::{collections::HashMap, sync::LazyLock};

type Term = (&'static str, Vec<&'static str>);
type Topic = (&'static str, Vec<Term>);

static TOPICS: LazyLock<Vec<Topic>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../crates/drift-ui/topics.json"))
        .expect("validated help index")
});

fn label(key: &str) -> &'static str {
    static ENGLISH: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
        include_str!("../../crates/drift-ui/locales/en.ftl")
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .chain([
                ("Windows", "Windows"),
                ("macOS", "macOS"),
                ("Linux", "Linux"),
            ])
            .collect()
    });
    tr(ENGLISH[key])
}

pub(super) fn show(ui: &mut egui::Ui, shortcuts: &str) -> bool {
    ui.set_width(510_f32.min(ui.ctx().content_rect().width() * 0.82));
    let close = ui
        .horizontal(|ui| {
            ui.heading("Drift");
            ui.button(tr("Close")).clicked()
        })
        .inner;
    if close {
        return false;
    }
    egui::CollapsingHeader::new(tr("Keyboard shortcuts"))
        .default_open(true)
        .show(ui, |ui| {
            ui.label(shortcuts);
        });
    for (topic, terms) in TOPICS.iter() {
        egui::CollapsingHeader::new(label(topic))
            .id_salt(("manual", topic))
            .show(ui, |ui| {
                for (term, notes) in terms {
                    ui.add_space(6.0);
                    ui.strong(label(term));
                    for note in notes {
                        ui.label(label(note));
                    }
                    if *term == "expand-batch" {
                        ui.monospace("[001-100]  [a-z]  {1..12}  *");
                    }
                }
            });
    }
    true
}

#[test]
fn every_topic_and_explanation_has_a_display_label() {
    assert_eq!(TOPICS.len(), 15);
    for (topic, terms) in TOPICS.iter() {
        assert!(!label(topic).is_empty() && !terms.is_empty());
        for (term, notes) in terms {
            assert!(!label(term).is_empty() && !notes.is_empty());
            assert!(notes.iter().all(|key| !label(key).is_empty()));
        }
    }
}
