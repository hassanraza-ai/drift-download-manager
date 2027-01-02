//! Local profile preferences. Never forward a file name to the desktop.
//! One allowlist drives the JSON display and the writable keys. In particular,
//! neither a raw desktop object nor a queue/configuration dump is accepted.
use super::{Command, Queue, Result, usage};
use drift_engine::queue::{
    Settings,
    desktop::{CloseBehavior, HistoryOptions},
    portable,
};
use serde_json::{Map, Value};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

pub(super) type Fields = Map<String, Value>;
const MAX: usize = 65536;
const VIEWS: [&str; 6] = [
    "all",
    "active",
    "paused",
    "completed",
    "failed",
    "cancelled",
];

pub(super) fn choices() -> Value {
    let columns: [&str; drift_engine::queue::desktop::HISTORY_COLUMNS] = [
        "file",
        "status",
        "progress",
        "size",
        "speed",
        "time_left",
        "queue",
        "category",
        "priority",
        "received",
        "limit",
        "folder",
        "site",
        "description",
        "added",
        "finished",
    ];
    serde_json::json!({
        "languages": drift_core::languages::TAGS,
        "default_shortcuts": drift_core::shortcuts::defaults().collect::<std::collections::BTreeMap<_,_>>(),
        "history_views": VIEWS,
        "history_columns": columns,
    })
}

pub(super) fn parse(args: &[String]) -> Result<Command> {
    match args {
        [verb] if verb == "show" => Ok(Command::Preferences(None)),
        [verb, file] if verb == "apply" => {
            let path = Path::new(file);
            portable::check(path).map_err(usage)?;
            let mut bytes = Vec::new();
            File::open(path)
                .map_err(usage)?
                .take(MAX as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(usage)?;
            if bytes.len() > MAX {
                return Err(usage("Settings file exceeds 64 KiB."));
            }
            let fields: Fields = serde_json::from_slice(&bytes).map_err(usage)?;
            Ok(Command::Preferences(Some(fields)))
        }
        _ => Err(usage(
            "Use settings choices, settings show or settings apply FILE.",
        )),
    }
}

// Apply a partial layout to the saved view. Deserializing a sparse object
// directly would reset all omitted columns to their defaults.
fn layout(saved: HistoryOptions, value: Value) -> io::Result<HistoryOptions> {
    let Value::Object(changes) = value else {
        return Err(io::Error::other("Supply a history layout object."));
    };
    let mut current = serde_json::to_value(saved)?;
    for (key, value) in changes {
        *current
            .get_mut(&key)
            .ok_or_else(|| io::Error::other("Unknown history field."))? = value;
    }
    let next: HistoryOptions =
        serde_json::from_value(current).map_err(|_| io::Error::other("Invalid history layout."))?;
    if !next.order.is_valid() {
        return Err(io::Error::other(
            "Use each history column numbered 0–15 exactly once.",
        ));
    }
    if next.sort.is_some_and(|(i, _)| !next.visible(i)) {
        return Err(io::Error::other(
            "Choose a visible sort column or set sort to null.",
        ));
    }
    Ok(next)
}

fn entries(value: Value) -> io::Result<Fields> {
    match value {
        Value::Object(map) => Ok(map),
        _ => Err(io::Error::other("Supply an object of changes.")),
    }
}

fn fields(s: &mut Settings, mut patch: Fields) -> io::Result<Fields> {
    let d = &mut s.desktop;
    let c = &mut d.clipboard;
    let l = &mut s.automation.limits;
    let mut result = Fields::new();
    macro_rules! field {
        ($key:literal, $target:expr) => {
            if let Some(value) = patch.remove($key) {
                $target = serde_json::from_value(value)
                    .map_err(|_| io::Error::other(concat!("Invalid setting: ", $key)))?;
            }
            result.insert($key.to_owned(), serde_json::to_value(&$target)?);
        };
    }
    field!("folder", s.folder);
    field!("active", s.active);
    field!("connections", s.connections);
    field!("global_connections", l.global_connections);
    field!("host_connections", l.host_connections);
    field!("global_kib", l.global_kib);
    field!("host_kib", l.host_kib);
    field!("watch_clipboard", s.watch_clipboard);
    field!("clipboard_extensions", c.extensions);
    field!("clipboard_included_sites", c.included_sites);
    field!("clipboard_excluded_sites", c.excluded_sites);
    field!("clipboard_minimum_links", c.minimum_links);
    field!("clipboard_https_only", c.https_only);
    field!("clipboard_skip_query", c.skip_query);
    let language_changed = patch.contains_key("language");
    field!("language", d.language);
    if language_changed && !drift_core::languages::TAGS.contains(&d.language.as_str()) {
        return Err(io::Error::other("Unknown desktop language."));
    }
    if let Some(value) = patch.remove("shortcuts") {
        for (key, value) in entries(value)? {
            if !drift_core::shortcuts::defaults().any(|(name, _)| name == key) {
                return Err(io::Error::other("Unknown keyboard command."));
            }
            if value.is_null() {
                d.shortcuts.remove(&key);
            } else {
                let shortcut = value
                    .as_str()
                    .ok_or_else(|| io::Error::other("Specify a shortcut or null."))?;
                d.shortcuts.insert(key, shortcut.into());
            }
        }
        drift_core::shortcuts::validate(d).map_err(io::Error::other)?;
    }
    result.insert("shortcuts".into(), serde_json::to_value(&d.shortcuts)?);
    if let Some(value) = patch.remove("history") {
        d.history = layout(d.history, value)?;
    }
    result.insert("history".into(), serde_json::to_value(d.history)?);
    if let Some(value) = patch.remove("history_views") {
        for (key, value) in entries(value)? {
            if !VIEWS.contains(&key.as_str()) {
                return Err(io::Error::other("Unknown history view."));
            }
            if value.is_null() {
                d.history_views.remove(&key);
            } else {
                let previous = d.history_views.get(&key).copied().unwrap_or(d.history);
                d.history_views.insert(key, layout(previous, value)?);
            }
        }
    }
    result.insert(
        "history_views".into(),
        serde_json::to_value(&d.history_views)?,
    );
    field!("theme", d.theme);
    field!("accent", d.accent);
    field!("compact", d.compact);
    field!("zoom", d.zoom);
    field!("floating", d.floating);
    field!("tray", d.tray);
    field!("close", d.close);
    field!("notify_finished", d.notify_finished);
    field!("notify_failed", d.notify_failed);
    field!("sound_finished", d.sound_finished);
    field!("sound_failed", d.sound_failed);
    field!("prevent_sleep", d.prevent_sleep);
    field!("panic_reports", d.panic_reports);
    if !patch.is_empty() {
        return Err(io::Error::other(
            "Unknown setting. Use settings show for supported fields.",
        ));
    }
    Ok(result)
}

pub(super) fn execute(queue: &Queue, patch: Option<Fields>) -> Result<Fields> {
    let mut saved = queue
        .preferences(move |draft| {
            let Some(changes) = patch else {
                return Ok(false);
            };
            if changes.is_empty() || serde_json::to_vec(&changes)?.len() > MAX {
                return Err(io::Error::other(
                    "Supply a nonempty settings object up to 64 KiB.",
                ));
            }
            let changing_folder = changes.contains_key("folder");
            fields(draft, changes)?;
            if changing_folder && !draft.folder.is_absolute() {
                return Err(io::Error::other("Choose an absolute download folder."));
            }
            if draft.desktop.close == CloseBehavior::Tray && !draft.desktop.tray {
                return Err(io::Error::other(
                    "Enable the tray before choosing tray on close.",
                ));
            }
            Ok(true)
        })
        .map_err(usage)?;
    fields(&mut saved, Fields::new()).map_err(usage)
}
