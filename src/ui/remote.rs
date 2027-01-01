//! Directory listings are requested explicitly and never start downloads.
use super::tr;
use super::{Url, egui, queue};
use drift_engine::{dav, listing};
use std::{collections::HashSet, sync::mpsc, time::Duration};

struct Row {
    address: String,
    label: String,
    folder: bool,
    selected: bool,
}

impl Row {
    fn new(entry: dav::Entry) -> Option<Self> {
        let mut address = entry.url;
        if entry.collection && !address.ends_with('/') {
            address.push('/');
        }
        let url = Url::parse(address.trim_end_matches('/')).ok()?;
        let name = queue::filename(&url, None);
        if !entry.collection && (queue::transfer_url(&address).is_err() || address.ends_with('/')) {
            return None;
        }
        let label = if entry.collection {
            format!("Open folder   {name}")
        } else if let Some(size) = entry.size {
            format!("{name}    {}", super::bytes(size as f64))
        } else {
            name
        };
        Some(Self {
            address,
            label,
            folder: entry.collection,
            selected: false,
        })
    }
}

type Listing = Result<Vec<Row>, String>;
fn list(address: &str, login: &str, active: bool) -> Listing {
    let url = Url::parse(address).map_err(|_| "Enter a directory URL ending in /.")?;
    let entries = match url.scheme() {
        "ftp" | "ftps" | "ftpes" if login.is_empty() => listing::list_with_mode(address, active),
        "https" => dav::list(address, (!login.is_empty()).then(|| login.to_owned())),
        "http" if login.is_empty() => dav::list(address, None),
        "ftp" | "ftps" | "ftpes" | "http" => {
            return Err("Clear the HTTPS login before browsing an anonymous directory.".into());
        }
        _ => return Err("Use an FTP, FTPES, FTPS or WebDAV directory.".into()),
    }
    .map_err(|e| e.to_string())?;
    let mut rows: Vec<_> = entries.into_iter().filter_map(Row::new).collect();
    rows.sort_by_cached_key(|r| (!r.folder, r.label.to_lowercase()));
    Ok(rows)
}

#[derive(Default)]
pub(super) struct Browser {
    pub(super) active: bool,
    address: String,
    parents: Vec<String>,
    pending: Option<mpsc::Receiver<Listing>>,
    login: String,
    rows: Vec<Row>,
    message: String,
}

impl Browser {
    fn load(&mut self, login: &str) {
        let address = self.address.trim().to_owned();
        let profile = login.to_owned();
        let active = self.active;
        self.login.clone_from(&profile);
        self.rows.clear();
        self.message.clear();
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new()
            .name("list-directory".into())
            .spawn(move || {
                let _ = tx.send(list(&address, &profile, active));
            }) {
            Ok(_) => self.pending = Some(rx),
            Err(_) => self.message = "Could not start directory listing.".into(),
        }
    }

    fn append(&mut self, links: &mut String) {
        let existing: HashSet<_> = links.lines().map(str::trim).collect();
        let additions: Vec<_> = self
            .rows
            .iter()
            .filter(|r| r.selected && !r.folder && !existing.contains(r.address.as_str()))
            .map(|r| r.address.as_str())
            .collect();
        let added = additions.len();
        if added > 0 {
            if !links.is_empty() && !links.ends_with('\n') {
                links.push('\n');
            }
            links.push_str(&additions.join("\n"));
        }
        for row in &mut self.rows {
            row.selected = false;
        }
        self.message = format!("Added {added} new links for review.");
    }

    fn show(&mut self, ui: &mut egui::Ui, login: &str, links: &mut String) {
        ui.label(tr("Enter a folder URL ending in /. FTP is anonymous. WebDAV can use the HTTPS login below."));
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label(tr("Reading directory…"));
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return;
                }
                result => {
                    self.pending = None;
                    match result.unwrap_or_else(|_| Err("Directory listing interrupted.".into())) {
                        Ok(rows) => {
                            self.message = format!("{} entries", rows.len());
                            self.rows = rows;
                        }
                        Err(e) => self.message = e,
                    }
                }
            }
        }
        if self.login != login {
            self.rows.clear();
            self.parents.clear();
            self.message.clear();
            self.login = login.to_owned();
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.parents.is_empty(), egui::Button::new(tr("Back")))
                .clicked()
                && let Some(parent) = self.parents.pop()
            {
                self.address = parent;
                self.load(login);
            }
            if ui
                .add_enabled(
                    self.pending.is_none(),
                    egui::TextEdit::singleline(&mut self.address)
                        .desired_width(287.)
                        .hint_text("ftps://files.example/reports/"),
                )
                .accessible_name(tr("Remote folder URL"))
                .changed()
            {
                self.rows.clear();
                self.parents.clear();
                self.message.clear();
            }
            if ui
                .add_enabled(
                    self.pending.is_none() && !self.address.trim().is_empty(),
                    egui::Button::new(tr("List files")),
                )
                .clicked()
            {
                self.load(login);
            }
        });
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        if self.rows.is_empty() {
            return;
        }
        let mut open = None;
        egui::ScrollArea::vertical()
            .id_salt("remote-entries")
            .max_height(134.)
            .show_rows(ui, 22., self.rows.len(), |ui, range| {
                for row in &mut self.rows[range] {
                    let size = egui::vec2(ui.available_width(), 22.);
                    let response = if row.folder {
                        let response = ui.add_sized(size, egui::Button::new(&row.label).truncate());
                        if response.clicked() {
                            open = Some(row.address.clone());
                        }
                        response
                    } else {
                        let response = ui.add_sized(
                            size,
                            egui::Button::selectable(row.selected, &row.label).truncate(),
                        );
                        if response.clicked() {
                            row.selected = !row.selected;
                        }
                        response
                    };
                    response.on_hover_text(&row.address);
                }
            });
        if let Some(address) = open {
            self.parents
                .push(std::mem::replace(&mut self.address, address));
            self.load(login);
            return;
        }
        ui.horizontal(|ui| {
            if ui.button(tr("Select files")).clicked() {
                for row in &mut self.rows {
                    row.selected = !row.folder;
                }
            }
            if ui.button(tr("Clear selection")).clicked() {
                for row in &mut self.rows {
                    row.selected = false;
                }
            }
            let count = self.rows.iter().filter(|r| r.selected).count();
            if ui
                .add_enabled(
                    count > 0,
                    egui::Button::new(format!("Add {count} to link list")),
                )
                .clicked()
            {
                self.append(links);
            }
        });
    }
}

impl super::Access {
    pub(super) fn remote_files(&mut self, ui: &mut egui::Ui, links: &mut String) {
        let mut show_mode = false;
        ui.collapsing(tr("Browse FTP or WebDAV"), |ui| {
            show_mode = true;
            if !self.proxy.trim().is_empty() || !self.proxy_login.trim().is_empty() {
                ui.label(tr(
                    "Directory browsing does not use custom proxy settings. Clear them to browse.",
                ));
                return;
            }
            self.remote.show(ui, self.login.trim(), links);
        });
        let ftp = |url: &str| {
            url.trim().split_once("://").is_some_and(|(scheme, _)| {
                matches!(
                    scheme.to_ascii_lowercase().as_str(),
                    "ftp" | "ftpes" | "ftps"
                )
            })
        };
        let mut items = links.lines().filter(|s| !s.trim().is_empty()).peekable();
        let transfer = items.peek().is_some() && items.all(ftp);
        let browse = show_mode && ftp(&self.remote.address);
        if transfer || browse {
            ui.checkbox(
                &mut self.remote.active,
                tr("Use active FTP (allow an incoming data connection)"),
            )
            .on_hover_text(tr(
                "Passive is the default. Enable only if the server requires active FTP.",
            ));
        }
        self.ftp_active = transfer && self.remote.active;
        if transfer
            && links
                .lines()
                .filter(|s| !s.trim().is_empty())
                .all(|address| {
                    queue::transfer_url(address.trim())
                        .is_ok_and(|url| drift_engine::allows_ascii(&url))
                })
        {
            ui.checkbox(
                &mut self.ftp_ascii,
                tr("Convert FTP text line endings (ASCII mode)"),
            );
            if self.ftp_ascii {
                ui.label(tr(
                    "Converted files can differ from the original. Resume starts from zero.",
                ));
            }
        } else {
            self.ftp_ascii = false;
        }
    }
}

#[test]
fn append_only_files_preserving_url_escapes_and_existing_text() {
    let entry = |url: &str, collection| {
        Row::new(dav::Entry {
            url: url.to_owned(),
            collection,
            size: None,
            modified: None,
            etag: None,
        })
    };
    let first = "https://files.example/a%20b";
    let second = "ftpes://files.example/report%23one.pdf";
    let mut browser = Browser {
        rows: vec![
            entry(first, false).unwrap(),
            entry(second, false).unwrap(),
            entry("https://files.example/folder", true).unwrap(),
        ],
        ..Default::default()
    };
    assert_eq!(browser.rows[1].label, "report#one.pdf");
    assert!(browser.rows[2].address.ends_with('/'));
    assert!(entry("ftp://files.example/dir/", false).is_none());
    for row in &mut browser.rows {
        row.selected = true;
    }
    let mut links = first.to_owned();
    browser.append(&mut links);
    assert_eq!(links, format!("{first}\n{second}"));
    assert!(browser.rows.iter().all(|r| !r.selected));
    assert!(list("ftp://files.example/", "credential", false).is_err());
    assert!(list("http://files.example/", "credential", false).is_err());
}
