use super::*;
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, Submenu},
};

pub struct Tray {
    icon: TrayIcon,
    status: MenuItem,
}
impl Tray {
    pub fn new(send: SendAction) -> Option<Self> {
        let menu = Menu::new();
        let status = MenuItem::new("Drift", false, None);
        menu.append(&status).ok()?;
        let mut actions = Vec::new();
        let mut item = |label: &str, action: TrayAction| {
            let entry = MenuItem::new(label, true, None);
            actions.push((entry.id().clone(), action));
            entry
        };
        menu.append(&item("Show Drift", TrayAction::Show)).ok()?;
        menu.append(&item("Pause all", TrayAction::Pause)).ok()?;
        let limits = Submenu::new("Session speed cap", true);
        for (label, n) in LIMITS {
            limits.append(&item(label, TrayAction::Limit(n))).ok()?;
        }
        menu.append(&limits).ok()?;
        menu.append(&item("Quit", TrayAction::Quit)).ok()?;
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
        Some(Self { icon, status })
    }
    pub fn available(&self) -> bool {
        true
    }
    pub fn update(&self, label: &str) {
        let _ = self.icon.set_tooltip(Some(label));
        self.status.set_text(label);
    }
}
impl Drop for Tray {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(None);
    }
}
