//! Initial setup never starts an import, download or helper on its own.
use super::*;
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(super) struct Setup {
    folder: FolderField,
    watch: bool,
    video_helper: bool,
    path: String,
    pending: Option<Receiver<Result<String, String>>>,
    pub links: Option<String>,
    message: String,
    detection: Receiver<(bool, bool, bool)>,
    tools: Option<(bool, bool, bool)>,
}

fn read(path: &Path) -> Result<String, String> {
    if !path.is_absolute() || !path.is_file() {
        return Err("Choose a local file using its full path.".into());
    }
    let links = drift_cli::import_links(path, None)
        .map_err(|_| "Cannot read this list. Check the format, size and permissions.")?;
    if links.is_empty()
        || links
            .iter()
            .any(|s| s.len() > 8192 || queue::transfer_url(s).is_err())
    {
        return Err("Choose a nonempty list of direct URLs without embedded credentials.".into());
    }
    let text = links.join("\n");
    if text.len() > 1024 * 1024 {
        return Err(
            "Split the list into smaller files for review, or use drift import --later.".into(),
        );
    }
    Ok(text)
}

impl Setup {
    pub fn new(settings: &Settings) -> Self {
        let (send, detection) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("drift-detect".into())
            .spawn(move || {
                let _ = send.send((
                    crate::video::ffmpeg().is_some(),
                    crate::video::ffprobe().is_some(),
                    crate::video::tool().is_ok(),
                ));
            });
        Self {
            folder: FolderField::new(&settings.folder),
            watch: settings.watch_clipboard,
            video_helper: settings.desktop.video_helper,
            path: String::new(),
            pending: None,
            links: None,
            message: String::new(),
            detection,
            tools: None,
        }
    }
    pub fn set_path(&mut self, path: &Path) {
        self.path = path.display().to_string();
        self.pending = None;
        self.links = None;
        self.message.clear();
    }
    fn load(&mut self) {
        let path = PathBuf::from(self.path.trim());
        let (send, reply) = mpsc::channel();
        self.pending = Some(reply);
        self.message.clear();
        self.links = None;
        let _ = std::thread::Builder::new()
            .name("drift-import".into())
            .spawn(move || {
                let _ = send.send(read(&path));
            });
    }
    pub(super) fn save(&self, queue: &Queue, settings: &Settings) -> queue::Reply {
        let mut desktop = settings.desktop.clone();
        desktop.setup_pending = false;
        desktop.video_helper = self.video_helper;
        queue.request_settings(
            PathBuf::from(self.folder.path.trim()),
            settings.active,
            settings.connections,
            self.watch,
            settings.automation.limits,
            desktop,
        )
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        queue: &Queue,
        settings: &Settings,
        pending: &mut Option<queue::Reply>,
        error: &str,
    ) -> bool {
        ui.heading(if settings.desktop.setup_pending {
            "Welcome to Drift"
        } else {
            "Setup and import"
        });
        ui.label(tr(
            "Choose where to save new downloads. You can change this later in Settings.",
        ));
        self.folder.render(ui);
        ui.checkbox(
            &mut self.watch,
            tr("Offer to review links copied to the clipboard"),
        );
        ui.separator();
        ui.strong(tr("Browser capture"));
        ui.label(tr("Install the matching extension to capture downloads. Use Recent in its popup to review browser history."));
        ui.hyperlink_to("Open browser installation guide","https://github.com/hassanraza-ai/drift-download-manager/blob/parity/engine/docs/browser.md");
        ui.separator();
        ui.strong(tr("Optional video tools"));
        if self.tools.is_none() {
            match self.detection.try_recv() {
                Ok(found) => self.tools = Some(found),
                Err(TryRecvError::Empty) => {
                    ui.spinner();
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
                Err(TryRecvError::Disconnected) => {
                    ui.label(tr("Detection unavailable"));
                }
            }
        }
        if let Some((ffmpeg, ffprobe, provider)) = self.tools {
            let state = |available| if available { "Found" } else { "Not found" };
            ui.label(format!(
                "FFmpeg {}   ·   ffprobe {}   ·   yt-dlp {}",
                state(ffmpeg),
                state(ffprobe),
                state(provider)
            ));
            ui.label(tr(
                "Drift checks local paths without running these programs.",
            ));
            if !ffmpeg || !ffprobe {
                ui.label(tr("For stream capture, install FFmpeg with ffprobe and add both tools to PATH. You can retry packaging after installation."));
            }
        }
        ui.separator();
        video_preference(ui, &mut self.video_helper);
        ui.separator();
        ui.strong(tr("Import links"));
        ui.label(tr("Drop a text, Drift JSON, CSV, HTML or IDM export here, or paste its full path. You will review the links before anything is added."));
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.pending.is_none(),
                    egui::TextEdit::singleline(&mut self.path)
                        .desired_width(338.)
                        .hint_text(tr("Optional list file")),
                )
                .accessible_name(tr("Optional list file"))
                .changed()
            {
                self.message.clear();
                self.links = None;
            }
            if ui
                .add_enabled(
                    self.pending.is_none() && !self.path.trim().is_empty(),
                    egui::Button::new(tr("Read list")),
                )
                .clicked()
            {
                self.load();
            }
            if ui.button(tr("Clear")).clicked() {
                self.set_path(Path::new(""));
            }
        });
        if let Some(reply) = &self.pending {
            match reply.try_recv() {
                Ok(Ok(links)) => {
                    self.message = format!("{} links ready for review", links.lines().count());
                    self.links = Some(links);
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => {
                    ui.spinner();
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                }
                failure => {
                    self.message = if let Ok(Err(e)) = failure {
                        e
                    } else {
                        "Could not load the file.".into()
                    };
                    self.pending = None;
                }
            }
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        error_text(ui, error);
        ui.horizontal(|ui| {
            let label = if self.links.is_some() {
                "Save and review links"
            } else {
                "Save and finish"
            };
            if ui
                .add_enabled(
                    self.pending.is_none() && (self.links.is_some() || self.path.trim().is_empty()),
                    primary(ui, label),
                )
                .clicked()
            {
                *pending = Some(self.save(queue, settings));
            }
            !ui.button(tr("Later")).clicked()
        })
        .inner
    }
}

#[test]
fn list_review_rejects_invalid_links_and_understands_drift_and_idm() {
    let path = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
    fs::create_dir(&path).unwrap();
    for (name, body) in [
        ("list.json", r#"["https://example.org/file"]"#),
        ("list.ef2", "<\nhttps://example.org/file\n>"),
        ("list.csv", "url,title\nhttps://example.org/file,demo"),
        (
            "list.html",
            r#"<a href="https://example.org/file">demo</a>"#,
        ),
        ("list.txt", "# Note\nhttps://example.org/file"),
    ] {
        let list = path.join(name);
        fs::write(&list, body).unwrap();
        assert_eq!(read(&list).unwrap(), "https://example.org/file");
    }
    let list = path.join("list.txt");
    fs::write(&list, "https://user:password@example.org/file").unwrap();
    assert!(!read(&list).unwrap_err().contains("password"));
    fs::remove_dir_all(path).unwrap();
}

pub(super) fn video_preference(ui: &mut egui::Ui, enabled: &mut bool) {
    ui.checkbox(enabled, tr("Enable YouTube downloads with yt-dlp"));
    ui.label(tr("This external tool receives the video link. Only save videos you have permission to download under the site’s terms."));
}
