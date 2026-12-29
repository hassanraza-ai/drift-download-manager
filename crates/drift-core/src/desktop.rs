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
    pub theme: Theme,
    pub accent: Accent,
    pub compact: bool,
    pub zoom: u16,
    pub shortcuts: BTreeMap<String, String>,
}
impl Default for Desktop {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            accent: Accent::Mint,
            compact: false,
            zoom: 100,
            shortcuts: Default::default(),
        }
    }
}
