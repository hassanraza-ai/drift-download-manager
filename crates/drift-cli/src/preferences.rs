//! Local profile preferences. Never forward a file name to the desktop.
//! One allowlist drives the JSON display and the writable keys. In particular,
//! neither a raw desktop object nor a queue/configuration dump is accepted.
use super::{Command, Queue, Result, usage};
use drift_engine::queue::{Settings, desktop::CloseBehavior, portable};
use serde_json::{Map, Value};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

pub(super) type Fields = Map<String, Value>;
const MAX: usize = 65536;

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
        _ => Err(usage("Use settings show or settings apply FILE.")),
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
