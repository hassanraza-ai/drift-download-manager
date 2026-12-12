use drift_core::validate_download_url;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
struct ClipboardState {
    enabled: AtomicBool,
    links: Mutex<Option<String>>,
    own_copy: Mutex<Option<(String, Instant)>>,
}

pub struct Clipboard(Arc<ClipboardState>);

impl Clipboard {
    pub fn start(enabled: bool, repaint: impl Fn() + Send + 'static) -> Self {
        let state = Arc::new(ClipboardState::default());
        state.enabled.store(enabled, Relaxed);
        let shared = Arc::downgrade(&state);
        thread::spawn(move || {
            let mut clipboard = None;
            let mut previous = None;
            while let Some(state) = shared.upgrade() {
                if state.enabled.load(Relaxed) {
                    let clipboard = clipboard.get_or_insert_with(|| arboard::Clipboard::new().ok());
                    let links = clipboard
                        .as_mut()
                        .and_then(|clipboard| clipboard.get_text().ok())
                        .and_then(|text| links_in(&text));
                    if links != previous {
                        previous.clone_from(&links);
                        let mut own_copy = state.own_copy.lock().unwrap();
                        let copied_by_drift = own_copy.as_ref().is_some_and(|(value, expires)| {
                            Instant::now() <= *expires && links.as_ref() == Some(value)
                        });
                        if copied_by_drift
                            || own_copy
                                .as_ref()
                                .is_some_and(|(_, expires)| Instant::now() > *expires)
                        {
                            own_copy.take();
                        }
                        *state.links.lock().unwrap() = if copied_by_drift { None } else { links };
                        repaint();
                    }
                } else {
                    clipboard = None;
                    previous = None;
                }
                drop(state);
                thread::sleep(Duration::from_millis(750));
            }
        });
        Self(state)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.0.enabled.store(enabled, Relaxed);
        if !enabled {
            self.dismiss();
        }
    }

    pub fn links(&self) -> Option<String> {
        self.0.links.lock().unwrap().clone()
    }

    pub fn dismiss(&self) {
        self.0.links.lock().unwrap().take();
    }

    pub fn copied_from_app(&self, text: &str) {
        *self.0.own_copy.lock().unwrap() =
            links_in(text).map(|links| (links, Instant::now() + Duration::from_secs(3)));
        self.dismiss();
    }
}

pub fn links_in(text: &str) -> Option<String> {
    if text.len() > 16 * 1024 {
        return None;
    }
    let links = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            validate_download_url(line)
                .and_then(drift_core::youtube::normalize)
                .map(|url| url.to_string())
        })
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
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
