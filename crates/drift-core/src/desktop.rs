//! User interface settings kept independent from the renderer.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
    Contrast,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    #[default]
    Mint,
    Blue,
    Amber,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Desktop {
    pub setup_pending: bool,
    pub language: String,
    pub panic_reports: bool,
    pub floating: bool,
    pub close: CloseBehavior,
    pub tray: bool,
    pub notify_finished: bool,
    pub notify_failed: bool,
    pub sound_finished: bool,
    pub sound_failed: bool,
    pub theme: Theme,
    pub accent: Accent,
    pub compact: bool,
    pub zoom: u16,
    pub shortcuts: BTreeMap<String, String>,
}
impl Default for Desktop {
    fn default() -> Self {
        Self {
            setup_pending: false,
            language: "en".into(),
            close: Default::default(),
            panic_reports: false,
            floating: false,
            tray: false,
            notify_finished: false,
            notify_failed: false,
            sound_finished: false,
            sound_failed: false,
            theme: Theme::Dark,
            accent: Accent::Mint,
            compact: false,
            zoom: 100,
            shortcuts: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior {
    #[default]
    Exit,
    Minimize,
    Tray,
}
