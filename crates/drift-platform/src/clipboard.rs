use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

#[derive(Default)]
struct ClipboardState {
    enabled: AtomicBool,
    links: Mutex<Option<String>>,
}

pub struct Clipboard(Arc<ClipboardState>);

impl Clipboard {
    pub fn start(
        enabled: bool,
        links_in: impl Fn(&str) -> Option<String> + Send + 'static,
        repaint: impl Fn() + Send + 'static,
    ) -> Self {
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
                        *state.links.lock().unwrap() = links;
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
}
