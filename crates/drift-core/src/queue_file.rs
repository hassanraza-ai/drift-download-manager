use std::path::Path;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum Format {
    #[default]
    Auto,
    Text,
    Json,
    Csv,
    Html,
}

impl Format {
    pub const VALUES: [Self; 5] = [Self::Auto, Self::Text, Self::Json, Self::Csv, Self::Html];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "From filename",
            Self::Text => "Text",
            Self::Json => "JSON",
            Self::Csv => "CSV",
            Self::Html => "HTML",
        }
    }

    pub fn from_extension(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "txt" => Some(Self::Text),
            "json" => Some(Self::Json),
            "csv" => Some(Self::Csv),
            "html" | "htm" => Some(Self::Html),
            _ => None,
        }
    }

    pub fn resolve(self, path: &Path) -> Self {
        match self {
            Self::Auto => Self::from_extension(path).unwrap_or(Self::Text),
            explicit => explicit,
        }
    }
}
