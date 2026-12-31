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
}

pub struct Clipboard(Arc<Mutex<ClipboardState>>);

impl Clipboard {
    pub fn start(rules: Option<ClipboardRules>, repaint: impl Fn() + Send + 'static) -> Self {
        let state = Self(Arc::default());
        state.configure(rules);
        let shared = Arc::downgrade(&state.0);
        thread::spawn(move || {
            let mut clipboard = None;
            let mut previous = None;
            let mut active = None;
            while let Some(state) = shared.upgrade() {
                let rules = state.lock().unwrap().rules.clone();
                if let Some(rules) = rules {
                    if !active.as_ref().is_some_and(|old| Arc::ptr_eq(old, &rules)) {
                        previous = None;
                        active = Some(rules.clone());
                    }
                    // Never hold the UI lock across an OS clipboard request.
                    let clipboard = clipboard.get_or_insert_with(|| arboard::Clipboard::new().ok());
                    let links = clipboard
                        .as_mut()
                        .and_then(|c| c.get_text().ok())
                        .and_then(|text| filtered(&text, Some(&rules)));
                    if links != previous {
                        previous.clone_from(&links);
                        let mut current = state.lock().unwrap();
                        if current
                            .rules
                            .as_ref()
                            .is_some_and(|now| Arc::ptr_eq(now, &rules))
                        {
                            current.links = links;
                            drop(current);
                            repaint();
                        }
                    }
                } else {
                    clipboard = None;
                    previous = None;
                    active = None;
                }
                drop(state);
                thread::sleep(Duration::from_millis(750));
            }
        });
        state
    }

    pub fn configure(&self, rules: Option<ClipboardRules>) {
        let mut state = self.0.lock().unwrap();
        let rules = rules.filter(|r| r.validate().is_ok());
        if state.rules.as_deref() != rules.as_ref() {
            state.rules = rules.map(Arc::new);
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
    (!links.is_empty()).then(|| links.join("\n"))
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
