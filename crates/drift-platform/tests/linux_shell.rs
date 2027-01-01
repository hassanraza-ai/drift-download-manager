//! Companion to tools/shell_probe.py. It owns both service names on a private bus.
#![cfg(target_os = "linux")]

use drift_platform::{NotificationLabels, Tray, TrayAction, TrayLabels, notify};
use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires tools/shell_probe.py and a private D-Bus session"]
fn linux_shell_roundtrip() {
    assert_eq!(
        std::env::var("DRIFT_SHELL_PROBE").as_deref(),
        Ok("isolated")
    );
    let timeout = Duration::from_secs(10);
    let (send, events) = mpsc::channel();
    let first = TrayLabels {
        show: "Show",
        pause: "Pause",
        cap: "Speed",
        configured: "Reset",
        quit: "Quit",
    };
    let tray = Tray::new(
        first,
        Arc::new(move |action| {
            send.send(action).unwrap();
        }),
    )
    .unwrap();
    let deadline = Instant::now() + timeout;
    while !tray.available() {
        assert!(Instant::now() < deadline, "No tray watcher");
        std::thread::sleep(Duration::from_millis(20));
    }
    tray.update("Drift · 128 KiB/s", first);
    assert_eq!(events.recv_timeout(timeout).unwrap(), TrayAction::Show);
    tray.update(
        "Drift · 512 KiB/s",
        TrayLabels {
            show: "Mostrar",
            pause: "Pausar",
            cap: "Velocidad",
            configured: "Restablecer",
            quit: "Salir",
        },
    );
    for action in [
        TrayAction::Show,
        TrayAction::Pause,
        TrayAction::Limit(256),
        TrayAction::Limit(1024),
        TrayAction::Limit(10240),
        TrayAction::Limit(0),
        TrayAction::Quit,
    ] {
        assert_eq!(events.recv_timeout(timeout).unwrap(), action);
    }
    for (failed, count, sound, folder) in [
        (false, 1, true, Some(true)),
        (true, 1, true, Some(false)),
        (false, 2, false, Some(false)),
        (false, 3, false, None),
        (true, 1, false, None),
    ] {
        let (tx, rx) = mpsc::channel();
        notify(
            NotificationLabels {
                title: if failed { "Error" } else { "Completadas" },
                show: "Mostrar",
                folder: "Carpeta",
            },
            failed,
            count,
            sound,
            move |open_folder| {
                tx.send(open_folder).unwrap();
            },
        );
        // Even if a desktop sends a stale folder action, only a single
        // successful download may ask Drift to open the destination.
        match folder {
            Some(expected) => assert_eq!(rx.recv_timeout(timeout).unwrap(), expected),
            None => assert_eq!(
                rx.recv_timeout(timeout),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ),
        }
    }
}
