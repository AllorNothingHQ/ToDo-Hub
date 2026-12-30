//! Dates in ordinary English text. A guess: what is found only waits for the person.

use jiff::ToSpan;
use jiff::civil::{Date, Time, Weekday};

/// Finds in one mail, at most.
const MAX_FOUND: usize = 2;
const MAX_WORDS: usize = 4000;
/// How far around a date its time is looked for, in words.
const NEAR: usize = 8;
/// How far ahead a date still counts.
const DAYS_AHEAD: i32 = 550;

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
const WEEKDAYS: [(&str, Weekday); 7] = [
    ("monday", Weekday::Monday),
    ("tuesday", Weekday::Tuesday),
    ("wednesday", Weekday::Wednesday),
    ("thursday", Weekday::Thursday),
    ("friday", Weekday::Friday),
    ("saturday", Weekday::Saturday),
    ("sunday", Weekday::Sunday),
];
/// Words that say an appointment is meant, so that a date without a time counts.
const CUES: [&str; 30] = [
    "appointment",
    "meeting",
    "reservation",
    "booking",
    "booked",
    "interview",
    "visit",
    "service",
    "dinner",
    "lunch",
    "breakfast",
    "party",
    "event",
    "evening",
    "conference",
    "class",
    "lesson",
    "check-in",
    "delivery",
    "deadline",
    "due",
    "rsvp",
    "invite",
    "invited",
    "invitation",
    "join",
    "see you",
    "scheduled",
    "viewing",
    "concert",
];

fn month(word: &str) -> Option<i8> {
    let word = word.trim_end_matches('.');
    if word.len() < 3 {
        return None;
    }
    let at = MONTHS
        .iter()
        .position(|m| *m == word || (word.len() <= 4 && m.starts_with(word)))?;
    i8::try_from(at + 1).ok()
}

fn weekday(word: &str) -> Option<Weekday> {
    WEEKDAYS.iter().find(|(w, _)| *w == word).map(|(_, d)| *d)
}

/// `14`, `14th`, `1st`.
fn day_number(word: &str) -> Option<(i8, bool)> {
    let digits: String = word.chars().take_while(char::is_ascii_digit).collect();
    let rest = &word[digits.len()..];
    let ordinal = matches!(rest, "st" | "nd" | "rd" | "th");
    if digits.is_empty() || digits.len() > 2 || !(rest.is_empty() || ordinal) {
        return None;
    }
    let day: i8 = digits.parse().ok()?;
    (1..=31).contains(&day).then_some((day, ordinal))
}

fn year(word: &str) -> Option<i16> {
    let year: i16 = word.parse().ok()?;
    (word.len() == 4 && (2000..=2100).contains(&year)).then_some(year)
}

/// The next such day from `from` on.
fn coming(month: i8, day: i8, year: Option<i16>, from: Date) -> Option<Date> {
    match year {
        Some(year) => Date::new(year, month, day).ok(),
        None => [from.year(), from.year() + 1]
            .into_iter()
            .filter_map(|year| Date::new(year, month, day).ok())
            .find(|date| *date >= from),
    }
}

/// A date that starts at `words[at]`, and how many words it takes.
fn date_at(words: &[String], at: usize, from: Date) -> Option<(Date, usize)> {
    let word = |i: usize| words.get(i).map_or("", String::as_str);
    let first = word(at);
    if first.len() == 10
        && let Ok(date) = first.parse::<Date>()
    {
        return Some((date, 1));
    }
    if first == "tomorrow" {
        return Some((from.tomorrow().ok()?, 1));
    }
    // "14 January 2027", "14th of January"
    if let Some((day, _)) = day_number(first) {
        let of = usize::from(word(at + 1) == "of");
        if let Some(month) = month(word(at + 1 + of)) {
            let year = year(word(at + 2 + of));
            let used = 2 + of + usize::from(year.is_some());
            return Some((coming(month, day, year, from)?, used));
        }
    }
    // "January 14th, 2027"
    if let Some(month) = month(first)
        && let Some((day, _)) = day_number(word(at + 1))
    {
        let year = year(word(at + 2));
        let used = 2 + usize::from(year.is_some());
        return Some((coming(month, day, year, from)?, used));
    }
    // "on the 14th"
    if first == "the"
        && at > 0
        && word(at - 1) == "on"
        && let Some((day, true)) = day_number(word(at + 1))
        && month(word(at + 2)).is_none()
        && word(at + 2) != "of"
    {
        let mut year = from.year();
        let mut month = from.month();
        for _ in 0..3 {
            if let Ok(date) = Date::new(year, month, day)
                && date >= from
            {
                return Some((date, 2));
            }
            (year, month) = if month == 12 {
                (year + 1, 1)
            } else {
                (year, month + 1)
            };
        }
        return None;
    }
    // "next Friday", "on Friday", unless a date follows.
    if let Some(day) = weekday(first)
        && at > 0
        && matches!(word(at - 1), "next" | "on" | "this")
        && date_at(words, at + 1, from).is_none()
    {
        let mut date = from.tomorrow().ok()?;
        while date.weekday() != day {
            date = date.tomorrow().ok()?;
        }
        return Some((date, 1));
    }
    None
}

/// `8:30`, `08.30pm`, `8pm`, or a number followed by `am` or `pm`.
fn time_at(words: &[String], at: usize) -> Option<Time> {
    let word = words.get(at)?.as_str();
    let next = words.get(at + 1).map_or("", String::as_str);
    let half = |w: &str| match w {
        "am" | "a.m" => Some(false),
        "pm" | "p.m" => Some(true),
        _ => None,
    };
    let (number, mut suffix) = match word.find(|c: char| c.is_ascii_alphabetic()) {
        Some(cut) => (&word[..cut], Some(half(&word[cut..])?)),
        None => (word, None),
    };
    suffix = suffix.or_else(|| half(next));
    let (hour, minute) = match number.split_once([':', '.']) {
        // "8.30" alone may be a price.
        Some((h, m)) if m.len() == 2 && (number.contains(':') || suffix.is_some()) => (h, m),
        None if suffix.is_some() => (number, "00"),
        _ => return None,
    };
    if hour.is_empty() || hour.len() > 2 {
        return None;
    }
    let mut hour: i8 = hour.parse().ok()?;
    let minute: i8 = minute.parse().ok()?;
    if let Some(pm) = suffix {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + if pm { 12 } else { 0 };
    }
    Time::new(hour, minute, 0, 0).ok()
}

/// The words of the mail itself, without what it quotes from earlier ones.
fn own_part(text: &str) -> String {
    let mut own = String::new();
    for line in text.lines() {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        if line.starts_with("-----") && lower.contains("message")
            || (lower.starts_with("on ") && lower.ends_with("wrote:"))
        {
            break;
        }
        if !line.starts_with('>') {
            own.push_str(line);
            own.push('\n');
        }
    }
    own
}

/// Coming dates in a mail written on `from`, each with its time if one stands near.
pub(crate) fn dates(subject: &str, body: &str, from: Date) -> Vec<(Date, Option<Time>)> {
    let text = format!("{subject}\n{}", own_part(body)).to_lowercase();
    let words: Vec<String> = text
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')' | '!' | '?'))
        .map(|w| w.trim_matches(['.', ':', '"', '\'', '*', '-']).to_owned())
        .filter(|w| !w.is_empty())
        .take(MAX_WORDS)
        .collect();
    let cued = CUES.iter().any(|cue| text.contains(cue));
    let until = from.saturating_add(DAYS_AHEAD.days());
    let mut found: Vec<(Date, Option<Time>)> = Vec::new();
    let mut at = 0;
    while at < words.len() && found.len() < MAX_FOUND {
        let Some((date, used)) = date_at(&words, at, from) else {
            at += 1;
            continue;
        };
        // After the date first: "14 January at 8:30".
        let time = (at + used..(at + used + NEAR).min(words.len()))
            .chain((at.saturating_sub(NEAR)..at).rev())
            .find_map(|i| time_at(&words, i));
        at += used;
        if date <= from || date > until || (!cued && time.is_none()) {
            continue;
        }
        if !found.iter().any(|(d, _)| *d == date) {
            found.push((date, time));
        }
    }
    found
}
