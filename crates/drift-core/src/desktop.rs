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
    pub clipboard: ClipboardRules,
    pub history: HistoryOptions,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub history_views: BTreeMap<String, HistoryOptions>,
    pub setup_pending: bool,
    pub language: String,
    pub prevent_sleep: bool,
    pub panic_reports: bool,
    pub video_helper: bool,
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
            clipboard: Default::default(),
            history: Default::default(),
            history_views: Default::default(),
            setup_pending: false,
            language: "en".into(),
            close: Default::default(),
            prevent_sleep: false,
            panic_reports: false,
            video_helper: false,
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

/// Applies to automatic suggestions only. Explicit paste always opens review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardRules {
    pub extensions: String,
    pub included_sites: String,
    pub minimum_links: usize,
    pub excluded_sites: String,
    pub https_only: bool,
    pub skip_query: bool,
}

impl Default for ClipboardRules {
    fn default() -> Self {
        Self {
            extensions: String::new(),
            included_sites: String::new(),
            excluded_sites: String::new(),
            https_only: false,
            skip_query: false,
            minimum_links: 1,
        }
    }
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
}

impl ClipboardRules {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=500).contains(&self.minimum_links) {
            return Err("Choose a minimum of 1 to 500 links.");
        }
        if self.extensions.len() > 2048
            || self.excluded_sites.len() > 4096
            || self.included_sites.len() > 4096
        {
            return Err("Shorten the clipboard filters.");
        }
        for item in tokens(&self.extensions) {
            let ext = item.strip_prefix('.').unwrap_or(item);
            if ext.is_empty()
                || ext.len() > 64
                || ext.split('.').any(|part| part.is_empty())
                || !ext
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c))
            {
                return Err("Enter file extensions such as pdf, zip or tar.gz.");
            }
        }
        for item in tokens(&self.excluded_sites).chain(tokens(&self.included_sites)) {
            let host = domain(item);
            if host.len() > 253
                || host.split('.').any(|label| {
                    label.is_empty()
                        || label.len() > 63
                        || label.starts_with('-')
                        || label.ends_with('-')
                        || !label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                })
            {
                return Err("Enter site names such as example.org, without a URL, path or port.");
            }
        }
        Ok(())
    }

    pub fn allows(&self, url: &url::Url) -> bool {
        if (self.https_only && url.scheme() != "https")
            || (self.skip_query && (url.query().is_some() || url.fragment().is_some()))
        {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = host.trim_end_matches('.');
        let matches_host = |item: &str| {
            let site = domain(item).to_ascii_lowercase();
            host == site
                || host
                    .strip_suffix(&site)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        };
        let mut allowed = tokens(&self.included_sites).peekable();
        if tokens(&self.excluded_sites).any(matches_host)
            || (allowed.peek().is_some() && !allowed.any(matches_host))
        {
            return false;
        }
        let mut types = tokens(&self.extensions).peekable();
        if types.peek().is_none() {
            return true;
        }
        let path = url.path().to_ascii_lowercase();
        types.any(|ext| {
            path.ends_with(&format!(
                ".{}",
                ext.trim_start_matches('.').to_ascii_lowercase()
            ))
        })
    }
}

fn domain(item: &str) -> &str {
    item.strip_prefix("*.")
        .unwrap_or(item)
        .trim_end_matches('.')
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryOptions {
    pub group: HistoryGroup,
    pub queue: bool,
    pub category: bool,
    pub priority: bool,
    pub received: bool,
    pub limit: bool,
    pub folder: bool,
    pub site: bool,
    pub description: bool,
    pub added: bool,
    pub finished: bool,
    pub order: ColumnOrder,
    pub sort: Option<(usize, bool)>,
}

pub const HISTORY_COLUMNS: usize = 16;

impl HistoryOptions {
    /// Group labels need their column even if it was previously hidden.
    pub fn visible(&self, column: usize) -> bool {
        match column {
            0..=5 => true,
            6 => self.queue || self.group == HistoryGroup::Queue,
            7 => self.category || self.group == HistoryGroup::Category,
            8 => self.priority,
            9 => self.received,
            10 => self.limit,
            11 => self.folder,
            12 => self.site || self.group == HistoryGroup::Site,
            13 => self.description,
            14 => self.added,
            15 => self.finished,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnOrder([u8; HISTORY_COLUMNS]);

impl Default for ColumnOrder {
    fn default() -> Self {
        Self(std::array::from_fn(|i| i as u8))
    }
}

impl ColumnOrder {
    pub fn is_valid(self) -> bool {
        self.0.map(usize::from) == self.indices()
    }

    pub fn indices(self) -> [usize; HISTORY_COLUMNS] {
        let mut seen = [false; HISTORY_COLUMNS];
        for i in self.0.map(usize::from) {
            if i >= HISTORY_COLUMNS || seen[i] {
                return std::array::from_fn(|i| i);
            }
            seen[i] = true;
        }
        self.0.map(usize::from)
    }

    pub fn exchange(&mut self, left: usize, right: usize) {
        if left < HISTORY_COLUMNS && right < HISTORY_COLUMNS {
            self.0 = self.indices().map(|i| i as u8);
            self.0.swap(left, right);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryGroup {
    #[default]
    None,
    Queue,
    Category,
    Site,
    Status,
}
