use super::*;
use ksni::{
    blocking::TrayMethods,
    menu::{StandardItem, Submenu},
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

struct Item {
    label: String,
    send: SendAction,
    available: Arc<AtomicBool>,
}
impl Item {
    fn entry(label: &str, action: TrayAction) -> ksni::MenuItem<Self> {
        StandardItem {
            label: label.to_owned(),
            activate: Box::new(move |item: &mut Self, _| (item.send)(action)),
            ..Default::default()
        }
        .into()
    }
}
impl ksni::Tray for Item {
    fn id(&self) -> String {
        "drift".into()
    }
    fn title(&self) -> String {
        self.label.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.title(),
            ..Default::default()
        }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let mut data = icon();
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1);
        }
        vec![ksni::Icon {
            width: 32,
            height: 32,
            data,
        }]
    }
    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        (self.send)(TrayAction::Show);
    }
    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        self.available.store(false, Ordering::Release);
        (self.send)(TrayAction::Unavailable);
        true
    }
    fn tray_available(&self) {
        self.available.store(true, Ordering::Release);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.label.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            Self::entry("Show Drift", TrayAction::Show),
            Self::entry("Pause all", TrayAction::Pause),
            Submenu {
                label: "Session speed cap".into(),
                submenu: LIMITS
                    .into_iter()
                    .map(|(name, n)| Self::entry(name, TrayAction::Limit(n)))
                    .collect(),
                ..Default::default()
            }
            .into(),
            Self::entry("Quit", TrayAction::Quit),
        ]
    }
}
pub struct Tray {
    available: Arc<AtomicBool>,
    updates: mpsc::SyncSender<String>,
}
impl Tray {
    pub fn new(send: SendAction) -> Option<Self> {
        let available = Arc::new(AtomicBool::new(false));
        let item = Item {
            label: "Drift".into(),
            send: send.clone(),
            available: available.clone(),
        };
        let (updates, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("drift-tray".into())
            .spawn(move || {
                let live = item.available.clone();
                let Ok(handle) = item.spawn() else {
                    send(TrayAction::Unavailable);
                    return;
                };
                live.store(true, Ordering::Release);
                loop {
                    match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                        Ok(label) => {
                            if handle.update(|state| state.label = label).is_none() {
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) if !handle.is_stopped() => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            handle.shutdown().wait();
                            return;
                        }
                        _ => break,
                    }
                }
                live.store(false, Ordering::Release);
                send(TrayAction::Unavailable);
            })
            .ok()?;
        Some(Self { available, updates })
    }
    pub fn available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }
    pub fn update(&self, label: &str) {
        let _ = self.updates.try_send(label.to_owned());
    }
}

#[test]
#[ignore = "Run in a private D-Bus session without a StatusNotifierWatcher"]
fn missing_watcher_does_not_allow_hiding_the_window() {
    assert_eq!(std::env::var("DRIFT_ISOLATED_BUS").as_deref(), Ok("1"));
    let (tx, rx) = mpsc::channel();
    let tray = Tray::new(Arc::new(move |action| {
        let _ = tx.send(action);
    }))
    .unwrap();
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(15)).unwrap(),
        TrayAction::Unavailable
    );
    assert!(!tray.available());
}
