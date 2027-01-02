//! Shortcuts are stored as platform-neutral key names. Ctrl maps to Command on macOS.
use super::desktop::Desktop;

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
pub const DEFAULTS: [(Command, &str, &str); 18] = [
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

// First token is the persisted name. Further tokens are accepted aliases.
// The UI tests verify both directions against the active keyboard backend.
pub fn key_names() -> impl Iterator<Item = (&'static str, &'static str)> {
    include_str!("key_names.txt").lines().flat_map(|line| {
        let canonical = line.split_ascii_whitespace().next().unwrap();
        line.split_ascii_whitespace()
            .map(move |name| (name, canonical))
    })
}

#[derive(Default)]
pub struct Modifiers {
    pub command: bool,
    pub alt: bool,
    pub shift: bool,
}

pub fn parse(raw: &str) -> Option<(Modifiers, &'static str)> {
    use std::{collections::HashMap, sync::LazyLock};
    static KEYS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| key_names().collect());
    let mut parts = raw.trim().split('+').map(str::trim);
    let key = *KEYS.get(parts.next_back()?)?;
    let mut m = Modifiers::default();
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

pub fn binding<'a>(d: &'a Desktop, label: &str, default: &'a str) -> &'a str {
    d.shortcuts
        .get(label)
        .map(String::as_str)
        .unwrap_or(default)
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
            && (matches!(k, "C" | "X") || (k == "V" && label != DEFAULTS[1].1))
        {
            return Err("The system reserves clipboard shortcuts.".into());
        }
        if !seen.insert((m.command, m.shift, m.alt, k)) {
            return Err(format!("Duplicate shortcut for {label}."));
        }
    }
    Ok(())
}
