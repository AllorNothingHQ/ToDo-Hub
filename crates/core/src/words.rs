//! Dates as short words.

use jiff::civil::{Date, Time};

/// "Friday 8 January".
pub fn long_day_words(day: Date) -> String {
    day.strftime("%A %-d %B").to_string()
}

/// "Today", "Friday", "14 January".
pub fn short_day_words(day: Date, today: Date) -> String {
    let days = (day - today).get_days();
    match days {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        -1 => "Yesterday".to_owned(),
        -6..=6 => day.strftime("%A").to_string(),
        _ if day.year() == today.year() => day.strftime("%-d %B").to_string(),
        _ => day.strftime("%-d %B %Y").to_string(),
    }
}

/// The date on a task row, with "Overdue" in front when it has passed.
pub fn due_words(day: Date, time: Option<Time>, today: Date) -> String {
    let mut words = short_day_words(day, today);
    if let Some(time) = time {
        words.push_str(&time.strftime(" %H:%M").to_string());
    }
    if day < today {
        words.insert_str(0, "Overdue, ");
    }
    words
}
