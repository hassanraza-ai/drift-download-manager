use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Column {
    File,
    Status,
    Progress,
    Size,
    Speed,
    TimeLeft,
}

impl Column {
    pub const DEFAULT_ORDER: [Self; 6] = [
        Self::File,
        Self::Status,
        Self::Progress,
        Self::Size,
        Self::Speed,
        Self::TimeLeft,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Status => "Status",
            Self::Progress => "Progress",
            Self::Size => "Size",
            Self::Speed => "Speed",
            Self::TimeLeft => "Time left",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Layout {
    pub columns: [Column; 6],
    pub sort: Option<Sort>,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            columns: Column::DEFAULT_ORDER,
            sort: None,
        }
    }
}

impl Layout {
    pub fn valid(self) -> bool {
        Column::DEFAULT_ORDER
            .iter()
            .all(|column| self.columns.contains(column))
    }

    pub fn sort_by(&mut self, column: Column) {
        self.sort = Some(Sort {
            column,
            descending: self
                .sort
                .is_some_and(|sort| sort.column == column && !sort.descending),
        });
    }
}
