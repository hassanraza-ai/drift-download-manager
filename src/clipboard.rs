use crate::{queue::desktop::ClipboardRules, transfer::validate_url};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

#[derive(Default)]
struct ClipboardState {
    rules: Option<Arc<ClipboardRules>>,
    links: Option<String>,
    own_copy: Option<(String, std::time::Instant)>,
}

pub struct Clipboard(Arc<Mutex<ClipboardState>>);

impl Clipboard {
    #[cfg(test)]
    pub fn isolated() -> Self {
        Self(Arc::default())
    }

    pub fn start(rules: Option<ClipboardRules>, repaint: impl Fn() + Send + 'static) -> Self {
        let state = Self(Arc::default());
        state.configure(rules);
        let shared = Arc::downgrade(&state.0);
        thread::spawn(move || {
            let mut clipboard = None;
            let mut previous = None;
            let mut active = None;
            let mut events = None;
            let mut changed = true;
            while let Some(state) = shared.upgrade() {
                let rules = {
                    let mut state = state.lock().unwrap();
                    if state
                        .own_copy
                        .as_ref()
                        .is_some_and(|(_, when)| when.elapsed() >= Duration::from_secs(5))
                    {
                        state.own_copy = None;
                    }
                    state.rules.clone()
                };
                if let Some(rules) = rules {
                    if !active.as_ref().is_some_and(|old| Arc::ptr_eq(old, &rules)) {
                        previous = None;
                        active = Some(rules.clone());
                        events = drift_platform::clipboard::Events::listen();
                        changed = true;
                    }
                    if changed {
                        // Never hold the UI lock across an OS clipboard request.
                        if clipboard.is_none() {
                            clipboard = arboard::Clipboard::new().ok();
                        }
                        let text = clipboard.as_mut().and_then(|c| {
                            let mut result = c.get_text();
                            // A new owner may still have the Windows clipboard open.
                            if events.is_some() {
                                for _ in 0..3 {
                                    if !matches!(result, Err(arboard::Error::ClipboardOccupied)) {
                                        break;
                                    }
                                    thread::sleep(Duration::from_millis(35));
                                    result = c.get_text();
                                }
                            }
                            result.ok()
                        });
                        let links = text
                            .as_deref()
                            .and_then(|text| filtered(text, Some(&rules)));
                        if links != previous {
                            previous.clone_from(&links);
                            let mut current = state.lock().unwrap();
                            if current
                                .rules
                                .as_ref()
                                .is_some_and(|now| Arc::ptr_eq(now, &rules))
                            {
                                let own = current.own_copy.as_ref().is_some_and(|(value, when)| {
                                    Some(value) == links.as_ref()
                                        && when.elapsed() < Duration::from_secs(5)
                                });
                                current.links = if own {
                                    current.own_copy = None;
                                    None
                                } else {
                                    links
                                };
                                drop(current);
                                repaint();
                            }
                        }
                    }
                } else {
                    clipboard = None;
                    previous = None;
                    active = None;
                    events = None;
                }
                drop(state);
                changed = if let Some(listener) = &events {
                    listener.wait() || clipboard.is_none()
                } else {
                    thread::sleep(Duration::from_millis(750));
                    true
                };
            }
        });
        state
    }

    pub fn configure(&self, rules: Option<ClipboardRules>) {
        self.sync_rules(rules.as_ref());
    }

    pub fn sync_rules(&self, rules: Option<&ClipboardRules>) {
        let mut state = self.0.lock().unwrap();
        if state.rules.as_deref() == rules {
            return;
        }
        let rules = rules.filter(|r| r.validate().is_ok());
        if state.rules.as_deref() != rules {
            state.rules = rules.cloned().map(Arc::new);
            state.links = None;
            state.own_copy = None;
        }
    }

    // Called before the UI backend writes the clipboard. Retain only a
    // matching link suggestion, never arbitrary text copied from a field.
    pub fn copied(&self, text: &str) {
        let mut state = self.0.lock().unwrap();
        if let Some(rules) = &state.rules {
            state.own_copy = filtered(text, Some(rules)).map(|s| (s, std::time::Instant::now()));
            state.links = None;
        }
    }
    pub fn links(&self) -> Option<String> {
        self.0.lock().unwrap().links.clone()
    }
    pub fn dismiss(&self) {
        self.0.lock().unwrap().links = None;
    }
}

pub fn single_site(links: &str) -> Option<String> {
    let mut lines = links.lines();
    let first = validate_url(lines.next()?).ok()?;
    let host = first.host_str()?.trim_end_matches('.');
    if host.contains(':')
        || !lines.all(|line| {
            validate_url(line).is_ok_and(|url| {
                url.host_str()
                    .is_some_and(|h| h.trim_end_matches('.') == host)
            })
        })
    {
        return None;
    }
    Some(host.to_owned())
}

pub fn links_in(text: &str) -> Option<String> {
    filtered(text, None)
}

fn filtered(text: &str, rules: Option<&ClipboardRules>) -> Option<String> {
    if text.len() > 16 * 1024 {
        return None;
    }
    let mut links = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let url = validate_url(line).ok()?;
        if rules.is_some_and(|r| !r.allows(&url)) {
            continue;
        }
        let normalized = crate::video::normalize(url).ok()?;
        if rules.is_none_or(|r| r.allows(&normalized)) {
            links.push(normalized.to_string());
        }
    }
    (links.len() >= rules.map_or(1, |r| r.minimum_links)).then(|| links.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::links_in;

    #[test]
    fn recognizes_copied_urls_without_importing_other_clipboard_text() {
        assert_eq!(
            links_in("  https://youtu.be/aqz-KE-bpKQ?t=22\nhttps://example.org/my%20file"),
            Some(
                "https://www.youtube.com/watch?v=aqz-KE-bpKQ\nhttps://example.org/my%20file".into()
            )
        );
        assert_eq!(links_in("secret notes\nhttps://example.com"), None);
        assert_eq!(links_in("https://youtube.com/playlist?list=abc"), None);
        assert_eq!(links_in(""), None);
    }
}

#[test]
fn automatic_rules_filter_hosts_suffixes_and_private_links_without_changing_paste() {
    let mut rules = ClipboardRules {
        extensions: ".pdf, TAR.GZ".into(),
        excluded_sites: "*.example.org, private.test".into(),
        https_only: true,
        skip_query: true,
        ..Default::default()
    };
    rules.validate().unwrap();
    let input = "https://example.org/a.pdf\nhttps://docs.EXAMPLE.ORG./b.pdf\nhttp://example.com/c.pdf\nhttps://notexample.org/d.PDF\nhttps://other.test/z.tar.gz\nhttps://other.test/z.gz\nhttps://other.test/a.pdf?key=value\nhttps://other.test/b.pdf#fragment";
    assert_eq!(
        filtered(input, Some(&rules)).unwrap(),
        "https://notexample.org/d.PDF\nhttps://other.test/z.tar.gz"
    );
    assert_eq!(links_in(input).unwrap().lines().count(), 8);
    assert!(
        filtered(
            "private text\nhttps://example.net/download.pdf",
            Some(&rules)
        )
        .is_none()
    );
    rules.extensions.clear();
    rules.excluded_sites = "youtube.com".into();
    assert!(filtered("https://youtu.be/aqz-KE-bpKQ", Some(&rules)).is_none());
    rules.excluded_sites = "https://example.org".into();
    assert!(rules.validate().is_err());
}

#[test]
fn changing_or_disabling_rules_discards_pending_suggestions() {
    let watcher = Clipboard(Arc::default());
    watcher.configure(Some(ClipboardRules::default()));
    watcher.0.lock().unwrap().links = Some("https://example.test/a".into());
    let rules = ClipboardRules {
        skip_query: true,
        ..Default::default()
    };
    watcher.configure(Some(rules));
    assert_eq!(watcher.links(), None);
    watcher.0.lock().unwrap().links = Some("https://example.test/b".into());
    watcher.configure(None);
    assert_eq!(watcher.links(), None);
    assert!(watcher.0.lock().unwrap().rules.is_none());
}

#[test]
fn clipboard_minimum_after_filtering_and_single_host_persistence() {
    let mut rules: ClipboardRules = serde_json::from_str(r#"{"extensions":"zip"}"#).unwrap();
    assert_eq!(rules.minimum_links, 1);
    rules.minimum_links = 2;
    rules.included_sites = "example.org".into();
    rules.excluded_sites = "private.example.org".into();
    rules.validate().unwrap();
    let first = "https://www.example.org/a.zip";
    let other = "https://www.example.org/b.zip";
    let mixed = format!(
        "{first}\nhttps://private.example.org/blocked.zip\nhttps://notexample.org/spoof.zip\nhttps://www.example.org/photo.jpg"
    );
    assert!(filtered(&mixed, Some(&rules)).is_none());
    let matching = filtered(&format!("{mixed}\n{other}"), Some(&rules)).unwrap();
    assert_eq!(matching, format!("{first}\n{other}"));
    assert_eq!(single_site(&mixed), None);
    let site = single_site(&matching).unwrap();
    assert_eq!(site, "www.example.org");
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let queue = crate::queue::Queue::open_idle(&dir).unwrap();
    queue.ignore_clipboard_site(site).recv().unwrap().unwrap();
    assert!(
        queue
            .ignore_clipboard_site("a.test,b.test".into())
            .recv()
            .unwrap()
            .is_err()
    );
    drop(queue);
    let queue = crate::queue::Queue::open_idle(&dir).unwrap();
    let saved = queue.snapshot().1.desktop.clipboard;
    assert!(filtered(&matching, Some(&saved)).is_none());
    assert!(links_in(&matching).is_some());
    drop(queue);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "Only on a disposable desktop with its own clipboard"]
fn clipboard_private_desktop_ignores_own_copies_and_reconfigures() {
    assert_eq!(
        std::env::var("DRIFT_ISOLATED_CLIPBOARD").as_deref(),
        Ok("1")
    );
    let mut os = arboard::Clipboard::new().unwrap();
    let first = "https://example.org/external.zip";
    os.set_text(first).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let watcher = Clipboard::start(Some(Default::default()), move || {
        let _ = tx.send(());
    });
    let wait = || rx.recv_timeout(Duration::from_secs(6)).unwrap();
    wait();
    assert_eq!(watcher.links().as_deref(), Some(first));
    let own = "https://example.org/copied.zip";
    watcher.copied(own);
    os.set_text(own).unwrap();
    wait();
    assert!(watcher.links().is_none());
    os.set_text(first).unwrap();
    wait();
    assert_eq!(watcher.links().as_deref(), Some(first));
    watcher.configure(Some(ClipboardRules {
        minimum_links: 2,
        ..Default::default()
    }));
    assert!(watcher.links().is_none());
    let pair = format!("{first}\n{own}");
    os.set_text(pair.clone()).unwrap();
    wait();
    assert_eq!(watcher.links(), Some(pair));
    watcher.configure(None);
    assert!(watcher.links().is_none());
}
