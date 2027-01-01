//! Desktop integration. OS launches may only focus the window or prefill a review form.
pub mod clipboard;
use drift_core::validate_url;
use std::io;
use url::Url;

#[derive(Debug, PartialEq, Eq)]
pub enum Launch {
    Focus,
    Add {
        url: String,
        referer: Option<String>,
    },
    BrowserReview {
        url: String,
        referer: String,
        user_agent: String,
    },
    Grab(String),
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Expected drift://add?url=… or drift://grab?url=… with one encoded HTTP(S) URL.",
    )
}

pub fn parse_launch(raw: Option<&str>) -> io::Result<Launch> {
    let Some(raw) = raw else {
        return Ok(Launch::Focus);
    };
    if raw.len() > 16384
        || !raw.is_ascii()
        || raw.bytes().any(|b| {
            b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'"' | b'\\' | b'#')
        })
    {
        return Err(invalid());
    }
    let (command, _) = raw.split_once('?').ok_or_else(invalid)?;
    let grab = match command.to_ascii_lowercase().as_str() {
        "drift://grab" | "drift://grab/" => true,
        "drift://add" | "drift://add/" => false,
        _ => return Err(invalid()),
    };
    let uri = Url::parse(raw).map_err(|_| invalid())?;
    let (mut url, mut referer) = (None, None);
    for (key, value) in uri.query_pairs() {
        if value
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'"' | b'\\'))
        {
            return Err(invalid());
        }
        let parsed = validate_url(&value).map_err(|_| invalid())?;
        match key.as_ref() {
            "url" if url.is_none() => url = Some(parsed.to_string()),
            "referer"
                if !grab
                    && referer.is_none()
                    && parsed.query().is_none()
                    && parsed.fragment().is_none() =>
            {
                referer = Some(parsed.to_string())
            }
            _ => return Err(invalid()),
        }
    }
    let url = url.ok_or_else(invalid)?;
    Ok(if grab {
        Launch::Grab(url)
    } else {
        Launch::Add { url, referer }
    })
}

#[test]
fn only_prefill_review_fields() {
    assert_eq!(parse_launch(None).unwrap(), Launch::Focus);
    assert_eq!(parse_launch(Some("drift://add?url=https%3A%2F%2Fexample.org%2Fdoc%3Fa%3D1%26b%3D2&referer=https%3A%2F%2Fexample.org%2F")).unwrap(),Launch::Add{url:"https://example.org/doc?a=1&b=2".into(),referer:Some("https://example.org/".into())});
    assert_eq!(
        parse_launch(Some("drift://grab/?url=https://example.org")).unwrap(),
        Launch::Grab("https://example.org/".into())
    );
    for bad in [
        "drift://grab?url=file:///secret",
        "drift://add?url=https://u:p@example.org",
        "drift://add?url=https://a&url=https://b",
        "drift://add?url=https://a&later=0",
        "drift://add?url=https://a&folder=x",
        "drift://grab?url=https://a&referer=https://b",
        "drift://add?url=https://a%0Ahttps://b",
        "drift://add?url=https://a&referer=https://a/%3Fx=secret",
        "drift://add?url=https://a#extra",
        "drift://add?url=ftp://a",
        "drift://add?url=https://a&login=work",
        "drift://add?url=https://a&collision=replace",
        "drift://remove?url=https://a",
        "drift://add/x/..?url=https://a",
    ] {
        assert!(parse_launch(Some(bad)).is_err());
    }
    assert!(
        parse_launch(Some(&format!(
            "drift://add?url=https://a/{}",
            "a".repeat(16384)
        )))
        .is_err()
    );
}

mod tray;
pub use tray::{Tray, TrayAction, TrayLabels};

pub struct NotificationLabels {
    pub title: &'static str,
    pub show: &'static str,
    pub folder: &'static str,
}

/// Offload desktop IPC and bound the number of outstanding native listeners.
/// Some notification hosts never send a dismissal event.
pub fn notify(
    labels: NotificationLabels,
    failed: bool,
    count: usize,
    sound: bool,
    activate: impl FnOnce(bool) + Send + 'static,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let active = LIVE.fetch_add(1, Ordering::Relaxed);
    let slot = Slot;
    if active >= 4 {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("drift-notification".into())
        .spawn(move || {
            let _slot = slot;
            let title = format!("{} ({count})", labels.title);
            let mut notice = notify_rust::Notification::new();
            notice
                .appname("Drift")
                .summary(&title)
                .timeout(8000)
                .action("show", labels.show);
            let offer_folder = !failed && count == 1;
            if offer_folder {
                notice.action("folder", labels.folder);
            }
            #[cfg(target_os = "linux")]
            {
                notice.icon("io.github.hassanraza_ai.Drift");
                if sound {
                    notice.sound_name(if failed { "dialog-warning" } else { "complete" });
                } else {
                    notice.hint(notify_rust::Hint::SuppressSound(true));
                }
            }
            #[cfg(target_os = "windows")]
            if sound {
                notice.sound_name("Default");
            }
            #[cfg(target_os = "macos")]
            if sound {
                notice.sound_name("Glass");
            }
            if let Ok(handle) = notice.show() {
                handle.wait_for_action(move |action| match action {
                    text if offer_folder && (text == "folder" || text == labels.folder) => {
                        activate(true)
                    }
                    "show" | "default" => activate(false),
                    text if text == labels.show => activate(false),
                    _ => (),
                });
            }
        });
}
mod shortcut;
pub use shortcut::shortcut_uri;
mod startup;
pub use startup::startup;

pub mod completion;

mod power;
pub use power::IdleGuard;
