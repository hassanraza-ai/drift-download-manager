use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Appearance {
    pub theme: Theme,
    pub accent: Accent,
    pub high_contrast: bool,
    pub density: Density,
    pub scale: Scale,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Light,
    #[default]
    Dark,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    #[default]
    Mint,
    Blue,
    Amber,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Comfortable,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Scale {
    #[default]
    #[serde(rename = "100")]
    Normal,
    #[serde(rename = "125")]
    Large,
    #[serde(rename = "150")]
    Larger,
    #[serde(rename = "175")]
    ExtraLarge,
    #[serde(rename = "200")]
    Double,
}

impl Scale {
    pub fn percent(self) -> u16 {
        match self {
            Self::Normal => 100,
            Self::Large => 125,
            Self::Larger => 150,
            Self::ExtraLarge => 175,
            Self::Double => 200,
        }
    }
}
