use super::*;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, Submenu},
};

pub struct Tray {
    icon: TrayIcon,
    status: MenuItem,
    labels: TrayLabels,
    show: MenuItem,
    pause: MenuItem,
    limits: Submenu,
    configured: MenuItem,
    quit: MenuItem,
}
impl Tray {
    pub fn new(labels: TrayLabels, send: SendAction) -> Option<Self> {
        let menu = Menu::new();
        let status = MenuItem::new("Drift", false, None);
        menu.append(&status).ok()?;
        let mut actions = Vec::new();
        let mut item = |label: &str, action: TrayAction| {
            let entry = MenuItem::new(label, true, None);
            actions.push((entry.id().clone(), action));
            entry
        };
        let show = item(labels.show, TrayAction::Show);
        let pause = item(labels.pause, TrayAction::Pause);
        let limits = Submenu::new(labels.cap, true);
        let configured = item(labels.configured, TrayAction::Limit(0));
        let quit = item(labels.quit, TrayAction::Quit);
        menu.append(&show).ok()?;
        menu.append(&pause).ok()?;
        limits.append(&configured).ok()?;
        for (label, n) in labels.limits().into_iter().skip(1) {
            limits.append(&item(label, TrayAction::Limit(n))).ok()?;
        }
        menu.append(&limits).ok()?;
        menu.append(&quit).ok()?;
        let icon = TrayIconBuilder::new()
            .with_icon(Icon::from_rgba(icon(), 32, 32).ok()?)
            .with_tooltip("Drift")
            .with_menu(Box::new(menu))
            .build()
            .ok()?;
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            if let Some((_, action)) = actions.iter().find(|(id, _)| id == event.id()) {
                send(*action);
            }
        })));
        Some(Self {
            icon,
            status,
            labels,
            show,
            pause,
            limits,
            configured,
            quit,
        })
    }
    pub fn available(&self) -> bool {
        true
    }
    pub fn update(&mut self, label: &str, labels: TrayLabels) {
        if self.labels != labels {
            self.show.set_text(labels.show);
            self.pause.set_text(labels.pause);
            self.limits.set_text(labels.cap);
            self.configured.set_text(labels.configured);
            self.quit.set_text(labels.quit);
            self.labels = labels;
        }
        let _ = self.icon.set_tooltip(Some(label));
        self.status.set_text(label);
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(None);
    }
}
