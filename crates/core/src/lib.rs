//! Tasks, dates, repeat rules and quick entry. No network or files.

pub mod agenda;
pub mod place;
mod quick;
pub mod remind;
mod repeat;
mod words;

pub use quick::{Quick, parse_quick, resolve_hashes};
pub use repeat::{Repeat, Unit};
pub use words::{due_words, long_day_words, short_day_words};

/// How urgent a to-do is. The number is what gets stored.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Priority {
    #[default]
    None,
    High,
    Medium,
    Low,
}

impl Priority {
    pub const ALL: [Self; 4] = [Self::None, Self::High, Self::Medium, Self::Low];

    pub fn number(self) -> i64 {
        self as i64
    }

    pub fn from_number(number: i64) -> Self {
        Self::ALL
            .into_iter()
            .find(|p| p.number() == number)
            .unwrap_or_default()
    }

    /// The word shown in the task list, empty for no priority.
    pub fn word(self) -> &'static str {
        match self {
            Self::None => "",
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }
}
