//! Shortcuts are stored as platform-neutral key names. Ctrl maps to Command on macOS.
use drift_core::desktop::Desktop;
use egui::{Context, Key, Modifiers, Ui};
use std::collections::HashSet;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    New,
    Paste,
    Batch,
    Toggle,
    Remove,
    Search,
    Rename,
    All,
    Quit,
    Help,
    Previous,
    Next,
    First,
    Last,
    PageBack,
    PageForward,
    ExtendUp,
    ExtendDown,
}
impl Command {
    pub fn navigation(self) -> bool {
        matches!(
            self,
            Previous | Next | First | Last | PageBack | PageForward | ExtendUp | ExtendDown
        )
    }
}
use Command::*;
const DEFAULTS: [(Command, &str, &str); 18] = [
    (New, "New download", "Ctrl+N"),
    (Paste, "Paste links", "Ctrl+V"),
    (Batch, "Batch links", "Ctrl+Shift+V"),
    (Toggle, "Pause or resume", "Space"),
    (Remove, "Remove", "Delete"),
    (Search, "Find downloads", "Ctrl+F"),
    (Rename, "Rename pending file", "F2"),
    (All, "Select all visible", "Ctrl+A"),
    (Quit, "Quit", "Ctrl+Q"),
    (Help, "Keyboard help", "F1"),
    (Previous, "Previous download", "Up"),
    (Next, "Next download", "Down"),
    (First, "First download", "Home"),
    (Last, "Last download", "End"),
    (PageBack, "Previous page", "PageUp"),
    (PageForward, "Next page", "PageDown"),
    (ExtendUp, "Extend selection up", "Shift+Up"),
    (ExtendDown, "Extend selection down", "Shift+Down"),
];

fn parse(raw: &str) -> Option<(Modifiers, Key)> {
    let mut parts = raw.trim().split('+').map(str::trim);
    let key = Key::from_name(parts.next_back()?)?;
    let mut m = Modifiers::NONE;
    for part in parts {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "cmd" if !m.command => m.command = true,
            "shift" if !m.shift => m.shift = true,
            "alt" if !m.alt => m.alt = true,
            _ => return None,
        }
    }
    Some((m, key))
}

fn binding<'a>(d: &'a Desktop, label: &str, default: &'a str) -> &'a str {
    d.shortcuts
        .get(label)
        .map(String::as_str)
        .unwrap_or(default)
}

pub fn new_download(d: &Desktop) -> String {
    let text = binding(d, DEFAULTS[0].1, DEFAULTS[0].2);
    if cfg!(target_os = "macos") {
        text.replace("Ctrl+", "⌘")
    } else {
        text.to_owned()
    }
}

pub fn defaults() -> impl Iterator<Item = (&'static str, &'static str)> {
    DEFAULTS
        .into_iter()
        .map(|(_, label, shortcut)| (label, shortcut))
}

pub fn validate(d: &Desktop) -> Result<(), String> {
    let mut seen = HashSet::new();
    for (_, label, default) in DEFAULTS {
        let binding = binding(d, label, default);
        let Some((m, k)) = parse(binding) else {
            return Err(format!("Check the shortcut for {label}."));
        };
        if m.command
            && !m.alt
            && !m.shift
            && (matches!(k, Key::C | Key::X) || (k == Key::V && label != DEFAULTS[1].1))
        {
            return Err("The system reserves clipboard shortcuts.".into());
        }
        if !seen.insert((m.command, m.shift, m.alt, k)) {
            return Err(format!("Duplicate shortcut for {label}."));
        }
    }
    Ok(())
}

pub fn command(ctx: &Context, d: &Desktop, list_focused: bool) -> Option<Command> {
    ctx.input_mut(|input| {
        for (action, label, default) in DEFAULTS {
            // Keep Space available to activate a focused button.
            if !list_focused && (action.navigation() || matches!(action, Toggle | Rename | Remove))
            {
                continue;
            }
            let Some((mods, key)) = parse(binding(d, label, default)) else {
                continue;
            };
            // A quick chord can be pressed and released before the next
            // frame. Match the modifiers at key-down, not at render time.
            if let Some(index) = input.events.iter().position(|e| {
                matches!(e, egui::Event::Key {
                    key: k, pressed: true, repeat, modifiers: m, ..
                } if *k == key && (!repeat || action.navigation())
                    && (m.command, m.alt, m.shift) == (mods.command, mods.alt, mods.shift))
            }) {
                input.events.remove(index);
                return Some(action);
            }
        }
        None
    })
}

pub fn editor(ui: &mut Ui, d: &mut Desktop) {
    ui.label("Use Ctrl, Shift or Alt with a key name. Ctrl maps to Command on macOS.");
    egui::Grid::new("shortcut-map").show(ui, |ui| {
        for (_, label, default) in DEFAULTS {
            ui.label(label);
            let mut value = binding(d, label, default).to_string();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut value)
                        .desired_width(145.0)
                        .char_limit(40),
                )
                .accessible_name(format!("Shortcut for {label}"))
                .changed()
            {
                d.shortcuts.insert(label.into(), value);
            }
            ui.end_row();
        }
    });
    if ui.button("Restore default shortcuts").clicked() {
        d.shortcuts.clear();
    }
}
pub fn help(d: &Desktop) -> String {
    DEFAULTS
        .iter()
        .map(|(_, label, default)| format!("{}    {label}", binding(d, label, default)))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn defaults_are_distinct_and_invalid_edits_do_not_pass() {
    let mut settings = Desktop::default();
    validate(&settings).unwrap();
    settings.shortcuts.insert("Quit".into(), "Cmd+N".into());
    assert!(validate(&settings).is_err());
    settings.shortcuts.insert("Quit".into(), "Alt+F4".into());
    validate(&settings).unwrap();
    assert!(parse("Control+Foo").is_none());
    assert!(parse("Shift+Shift+V").is_none());
}

#[test]
fn each_command_dispatches_once_with_default_and_custom_bindings() {
    use egui::{Event, RawInput};
    for (action, label, default) in DEFAULTS {
        for shortcut in [default, "Alt+Shift+F9"] {
            let ctx = Context::default();
            let mut desktop = Desktop::default();
            desktop.shortcuts.insert(label.into(), shortcut.to_owned());
            validate(&desktop).unwrap();
            let (modifiers, key) = parse(shortcut).unwrap();
            let mut output = ctx.run_ui(
                RawInput {
                    events: vec![
                        Event::ModifiersChanged(modifiers),
                        Event::Key {
                            key,
                            physical_key: None,
                            modifiers,
                            pressed: true,
                            repeat: false,
                        },
                        Event::ModifiersChanged(Modifiers::NONE),
                    ],
                    ..Default::default()
                },
                |_| {
                    if action.navigation() || matches!(action, Toggle | Rename | Remove) {
                        assert!(command(&ctx, &desktop, false).is_none());
                    }
                    assert_eq!(command(&ctx, &desktop, true), Some(action), "{shortcut}");
                    assert!(command(&ctx, &desktop, true).is_none());
                },
            );
            output.textures_delta.clear();
        }
    }
}
