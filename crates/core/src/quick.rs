//! Quick entry: "buy milk Monday 9:00 #errands".

use jiff::ToSpan;
use jiff::civil::{Date, Time, Weekday};

use crate::{Priority, Repeat, Unit};

/// What one line of quick entry says.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Quick {
    pub title: String,
    pub due_date: Option<Date>,
    pub due_time: Option<Time>,
    pub repeat: Option<Repeat>,
    pub priority: Priority,
    /// `#word`: a list of that name, or else a tag.
    pub hashes: Vec<String>,
    /// `@word`: always a tag.
    pub tags: Vec<String>,
}

/// A date or time after one of these words belongs to the title: "pick it up before 17:00".
const LIMIT_WORDS: [&str; 6] = ["before", "after", "until", "by", "from", "till"];

const WEEKDAYS: [(&str, Weekday); 7] = [
    ("monday", Weekday::Monday),
    ("tuesday", Weekday::Tuesday),
    ("wednesday", Weekday::Wednesday),
    ("thursday", Weekday::Thursday),
    ("friday", Weekday::Friday),
    ("saturday", Weekday::Saturday),
    ("sunday", Weekday::Sunday),
];

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

pub fn parse_quick(text: &str, today: Date) -> Quick {
    let original: Vec<&str> = text.split_whitespace().collect();
    let plain: Vec<String> = original
        .iter()
        .map(|w| w.trim_end_matches([',', '.', ';']).to_lowercase())
        .collect();
    let mut quick = Quick::default();
    let mut title = Vec::new();
    let mut at = 0;
    while at < original.len() {
        let word = original[at].trim_end_matches([',', '.', ';']);
        let rest: Vec<&str> = plain[at..].iter().map(String::as_str).collect();
        let limited = at > 0 && LIMIT_WORDS.contains(&plain[at - 1].as_str());

        if let Some(name) = word.strip_prefix('#').filter(|n| !n.is_empty()) {
            quick.hashes.push(name.to_owned());
        } else if let Some(name) = word.strip_prefix('@').filter(|n| !n.is_empty()) {
            quick.tags.push(name.to_owned());
        } else if let Some(priority) = priority(rest[0]) {
            quick.priority = priority;
        } else if let Some((repeat, first, used)) = (quick.repeat.is_none())
            .then(|| repeating(&rest, today))
            .flatten()
        {
            quick.repeat = Some(repeat);
            quick.due_date = quick.due_date.or(first);
            at += used;
            continue;
        } else if let Some((day, used)) = (!limited && quick.due_date.is_none())
            .then(|| day(&rest, today))
            .flatten()
        {
            quick.due_date = Some(day);
            at += used;
            continue;
        } else if let Some((time, used)) = (!limited && quick.due_time.is_none())
            .then(|| clock(&rest))
            .flatten()
        {
            quick.due_time = Some(time);
            at += used;
            continue;
        } else {
            title.push(original[at]);
        }
        at += 1;
    }
    quick.title = title.join(" ");
    if quick.due_date.is_none() && (quick.due_time.is_some() || quick.repeat.is_some()) {
        quick.due_date = Some(today);
    }
    // "every weekday" said on a weekend starts on Monday.
    if let (Some(repeat), Some(day)) = (quick.repeat, quick.due_date)
        && repeat.unit == Unit::Weekday
        && matches!(day.weekday(), Weekday::Saturday | Weekday::Sunday)
    {
        quick.due_date = next_weekday("monday", day);
    }
    quick.repeat = quick
        .repeat
        .map(|r| r.anchored(quick.due_date.unwrap_or(today)));
    quick
}

/// Which list the `#words` pick, and which of them are tags.
pub fn resolve_hashes(hashes: &[String], lists: &[String]) -> (Option<usize>, Vec<String>) {
    let mut chosen = None;
    let mut tags = Vec::new();
    for hash in hashes {
        let found = lists
            .iter()
            .position(|name| name.to_lowercase() == hash.to_lowercase());
        match found {
            Some(index) if chosen.is_none() => chosen = Some(index),
            _ => tags.push(hash.clone()),
        }
    }
    (chosen, tags)
}

fn priority(word: &str) -> Option<Priority> {
    match word {
        "!high" | "!1" => Some(Priority::High),
        "!medium" | "!2" => Some(Priority::Medium),
        "!low" | "!3" => Some(Priority::Low),
        _ => None,
    }
}

/// The next such weekday after today.
fn next_weekday(word: &str, today: Date) -> Option<Date> {
    let weekday = WEEKDAYS.iter().find(|(name, _)| *name == word)?.1;
    today.nth_weekday(1, weekday).ok()
}

/// "every …": the rule, the first date if the words name one, and how many words it took.
fn repeating(words: &[&str], today: Date) -> Option<(Repeat, Option<Date>, usize)> {
    if words.first() != Some(&"every") {
        return None;
    }
    let second = *words.get(1)?;
    if let Some(first) = next_weekday(second, today) {
        return Some((Repeat::new(1, Unit::Week)?, Some(first), 2));
    }
    if let Some(unit) = Unit::from_word(second) {
        return Some((Repeat::new(1, unit)?, None, 2));
    }
    let unit = Unit::from_word(words.get(2)?)?;
    Some((Repeat::new(second.parse().ok()?, unit)?, None, 3))
}

/// A date at the start of `words`, and how many words it took.
fn day(words: &[&str], today: Date) -> Option<(Date, usize)> {
    let first = *words.first()?;
    let second = words.get(1).copied();
    match first {
        "today" => return Some((today, 1)),
        "tomorrow" => return Some((today.tomorrow().ok()?, 1)),
        "on" | "next" => {
            if let Some(day) = second.and_then(|w| next_weekday(w, today)) {
                return Some((day, 2));
            }
            if first == "next" && second == Some("week") {
                return Some((next_weekday("monday", today)?, 2));
            }
        }
        "in" => {
            let count: i32 = second?.parse().ok().filter(|n| (1..=999).contains(n))?;
            let span = match *words.get(2)? {
                "day" | "days" => count.days(),
                "week" | "weeks" => count.weeks(),
                "month" | "months" => count.months(),
                _ => return None,
            };
            return Some((today.checked_add(span).ok()?, 3));
        }
        _ => {}
    }
    if let Some(day) = next_weekday(first, today) {
        return Some((day, 1));
    }
    if first.len() == 10
        && let Ok(day) = first.parse::<Date>()
    {
        return Some((day, 1));
    }
    let second = second?;
    let (number, month) = match (first.parse::<i8>(), month(second)) {
        (Ok(number), Some(month)) => (number, month),
        _ => (second.parse::<i8>().ok()?, month(first)?),
    };
    // The next time that date comes; 29 February can be eight years away.
    (today.year()..=today.year() + 8)
        .filter_map(|year| Date::new(year, month, number).ok())
        .find(|day| *day >= today)
        .map(|day| (day, 2))
}

fn month(word: &str) -> Option<i8> {
    let index = MONTHS
        .iter()
        .position(|name| *name == word || (word.len() == 3 && name.starts_with(word)))?;
    Some(index as i8 + 1)
}

/// A time at the start of `words`: "17:30", "9am", "at 9:00".
fn clock(words: &[&str]) -> Option<(Time, usize)> {
    let (word, used) = match words {
        ["at", next, ..] => (*next, 2),
        [word, ..] => (*word, 1),
        [] => return None,
    };
    let (digits, half) = if let Some(digits) = word.strip_suffix("am") {
        (digits, Some(0))
    } else if let Some(digits) = word.strip_suffix("pm") {
        (digits, Some(12))
    } else {
        (word, None)
    };
    let (hour, minute) = match digits.split_once(':') {
        Some((hour, minute)) if minute.len() == 2 => (hour, minute),
        Some(_) => return None,
        None if half.is_some() => (digits, "00"),
        None => return None,
    };
    let number = |text: &str| {
        (!text.is_empty() && text.len() <= 2 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<i8>().ok())
            .flatten()
    };
    let mut hour = number(hour)?;
    if let Some(add) = half {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + add;
    }
    Time::new(hour, number(minute)?, 0, 0)
        .ok()
        .map(|time| (time, used))
}
