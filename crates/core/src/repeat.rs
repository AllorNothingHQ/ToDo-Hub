//! Repeat rules such as "every 3 days".

use jiff::ToSpan;
use jiff::civil::{Date, Weekday, date};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Day,
    Week,
    Weekday,
    Month,
    Year,
}

impl Unit {
    const ALL: [Self; 5] = [
        Self::Day,
        Self::Week,
        Self::Weekday,
        Self::Month,
        Self::Year,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Weekday => "weekday",
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        let word = word.strip_suffix('s').unwrap_or(word);
        Self::ALL.into_iter().find(|unit| unit.word() == word)
    }
}

/// How often a to-do comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Repeat {
    pub every: i16,
    pub unit: Unit,
    /// Day of the month the rule started on, so 31 January does not drift to the 28th. 0: not used.
    anchor: i8,
}

/// The largest step a rule may take.
const MAX_EVERY: i16 = 999;

impl Repeat {
    pub fn new(every: i16, unit: Unit) -> Option<Self> {
        let every = if unit == Unit::Weekday { 1 } else { every };
        (1..=MAX_EVERY).contains(&every).then_some(Self {
            every,
            unit,
            anchor: 0,
        })
    }

    /// Reads "every day", "every 2 weeks" and so on.
    pub fn parse(text: &str) -> Option<Self> {
        let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["every", unit] => Self::new(1, Unit::from_word(unit)?),
            ["every", count, unit] => Self::new(count.parse().ok()?, Unit::from_word(unit)?),
            _ => None,
        }
    }

    /// The rule tied to its first due date.
    pub fn anchored(self, due: Date) -> Self {
        let anchor = match self.unit {
            Unit::Month | Unit::Year => due.day(),
            _ => 0,
        };
        Self { anchor, ..self }
    }

    /// The text stored in the database.
    pub fn code(&self) -> String {
        format!("{}:{}:{}", self.unit.word(), self.every, self.anchor)
    }

    pub fn from_code(code: &str) -> Option<Self> {
        let mut parts = code.split(':');
        let unit = Unit::from_word(parts.next()?)?;
        let every = parts.next()?.parse().ok()?;
        let anchor = parts.next()?.parse().ok()?;
        Some(Self {
            anchor,
            ..Self::new(every, unit)?
        })
    }

    pub fn words(&self) -> String {
        match self.every {
            1 => format!("Every {}", self.unit.word()),
            every => format!("Every {every} {}s", self.unit.word()),
        }
    }

    /// The first date of the series that is after both `due` and `today`.
    pub fn next(&self, due: Date, today: Date) -> Date {
        let after = due.max(today);
        let every = i64::from(self.every);
        match self.unit {
            Unit::Weekday => {
                let mut day = after;
                loop {
                    day = day.saturating_add(1.day());
                    if !matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday) {
                        return day;
                    }
                }
            }
            Unit::Day | Unit::Week => {
                let step = if self.unit == Unit::Week {
                    every * 7
                } else {
                    every
                };
                let passed = i64::from((after - due).get_days());
                due.saturating_add(((passed / step + 1) * step).days())
            }
            Unit::Month | Unit::Year => {
                let step = if self.unit == Unit::Year {
                    every * 12
                } else {
                    every
                };
                let start = i64::from(due.year()) * 12 + i64::from(due.month()) - 1;
                let mut month = start;
                loop {
                    month += step;
                    let first = date((month / 12).min(9999) as i16, (month % 12) as i8 + 1, 1);
                    let wanted = if self.anchor > 0 {
                        self.anchor
                    } else {
                        due.day()
                    };
                    let day = date(
                        first.year(),
                        first.month(),
                        wanted.min(first.days_in_month()),
                    );
                    if day > after || first.year() == 9999 {
                        return day;
                    }
                }
            }
        }
    }
}
