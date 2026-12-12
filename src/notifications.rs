use drift_engine::{DesktopNotice, EngineHandle};
use std::{io, thread};
use tokio::sync::broadcast::error::RecvError;

pub(crate) fn start(engine: &EngineHandle, portable: bool) -> io::Result<()> {
    let mut events = engine.subscribe_desktop_notices();
    thread::Builder::new()
        .name("drift-notifications".into())
        .spawn(move || {
            let mut reported_failure = false;
            loop {
                match events.blocking_recv() {
                    Ok(notice) => {
                        let failed = send(&notice, portable).is_err();
                        if failed && !reported_failure {
                            eprintln!("Drift could not deliver a desktop notification.");
                        }
                        reported_failure = failed;
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
        })?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn send(notice: &DesktopNotice, _: bool) -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::HashMap;
    use zbus::{
        blocking::{Connection, Proxy},
        zvariant::Value,
    };

    let connection = Connection::session()?;
    let proxy = Proxy::new(
        &connection,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )?;
    let mut hints = HashMap::from([(
        "desktop-entry",
        Value::from("io.github.hassanraza_ai.Drift"),
    )]);
    hints.insert("suppress-sound", Value::from(true));
    let _: u32 = proxy.call(
        "Notify",
        &(
            "Drift",
            0_u32,
            "io.github.hassanraza_ai.Drift",
            notice.title,
            escape_markup(&notice.message),
            Vec::<String>::new(),
            hints,
            -1_i32,
        ),
    )?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn escape_markup(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(any(target_os = "macos", windows))]
fn send(notice: &DesktopNotice, portable: bool) -> Result<(), Box<dyn std::error::Error>> {
    let mut notification = notify_rust::Notification::new();
    notification.summary(notice.title).body(&notice.message);
    #[cfg(windows)]
    {
        if portable {
            return Ok(());
        }
        notification.app_id("io.github.hassanraza_ai.Drift");
    }
    #[cfg(target_os = "macos")]
    let _ = portable;
    notification.show()?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn send(_: &DesktopNotice, _: bool) -> Result<(), Box<dyn std::error::Error>> {
    Ok(())
}
