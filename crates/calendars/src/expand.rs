//! Places a record on the days a person sees: repeats, exceptions and time zones.

use std::collections::HashSet;

use chrono::{Datelike, TimeZone as _, Timelike};
use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use crate::ics::{Instance, MAX_DAYS, Record, When, instant, safe_link};
use crate::zones;

/// Dates of one series looked at, at most, also those before the window.
const MAX_STEPS: usize = 100_000;
/// Dates of one series shown in one window, at most.
const MAX_SHOWN: usize = 1000;

/// An appointment on the days it covers, in the reader's zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub first: Date,
    pub last: Date,
    /// `None` for an all-day appointment.
    pub start: Option<Time>,
    pub end: Option<Time>,
    pub title: String,
    pub place: String,
    pub link: Option<String>,
}

#[derive(PartialEq, Eq, Hash)]
enum Key {
    Day(Date),
    At(Timestamp),
}

fn key(when: &When, reader: &TimeZone) -> Option<Key> {
    Some(match when {
        When::Day(day) => Key::Day(*day),
        When::At { local, zone } => Key::At(instant(*local, zone.as_deref(), reader)?),
    })
}

/// The occurrence of `what`, if it starts at `start`, shows between `from` and `to`.
fn place(
    what: &Instance,
    start: &When,
    from: Date,
    to: Date,
    reader: &TimeZone,
) -> Option<Occurrence> {
    // A record may come from another computer: its numbers and link are checked again.
    let length = what.length.clamp(0, MAX_DAYS * 86_400);
    let (first, last, begins, ends) = match start {
        When::Day(day) => {
            let last = day
                .checked_add((length.clamp(1, MAX_DAYS) - 1).days())
                .ok()?;
            (*day, last, None, None)
        }
        When::At { local, zone } => {
            let at = instant(*local, zone.as_deref(), reader)?;
            let start = at.to_zoned(reader.clone());
            let end = Timestamp::from_second(at.as_second().checked_add(length)?)
                .ok()?
                .to_zoned(reader.clone());
            let mut last = end.date();
            // Ending at midnight does not reach into the next day.
            if last > start.date() && end.time() == Time::midnight() {
                last = last.yesterday().ok()?;
            }
            let ends = (length > 0).then(|| end.time());
            (start.date(), last, Some(start.time()), ends)
        }
    };
    (first <= to && last >= from).then(|| Occurrence {
        first,
        last,
        start: begins,
        end: ends,
        title: what.title.clone(),
        place: what.place.clone(),
        link: what.link.as_deref().and_then(safe_link),
    })
}

/// The most times of one day a rule may name.
const MAX_PER_DAY: usize = 24;

/// A rule with its `UNTIL` as a wall-clock time of the series, marked `Z` like the start is for
/// the calculation. `None` for a rule that is not followed.
fn wall_rule(rule: &str, zone: Option<&str>, all_day: bool, reader: &TimeZone) -> Option<String> {
    let mut parts = Vec::new();
    let mut known = false;
    // The calculation builds a whole year or month of these before it gives the first one.
    let mut per_day = 1usize;
    for part in rule.split(';').filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=')?;
        let name = name.to_ascii_uppercase();
        let mut value = value.to_ascii_uppercase();
        match name.as_str() {
            // Every second or minute is not an appointment, and costs too much.
            "FREQ" => {
                known = matches!(
                    value.as_str(),
                    "HOURLY" | "DAILY" | "WEEKLY" | "MONTHLY" | "YEARLY"
                );
            }
            "BYHOUR" | "BYMINUTE" | "BYSECOND" => {
                per_day = per_day.saturating_mul(value.split(',').count());
                if per_day > MAX_PER_DAY {
                    return None;
                }
            }
            "INTERVAL" if value.parse::<u16>().is_ok_and(|n| n == 0) => return None,
            "UNTIL" => {
                let day = value.get(..8)?.to_owned();
                value = if all_day {
                    format!("{day}T000000Z")
                } else if value.len() == 8 {
                    format!("{day}T235959Z")
                } else if let Some(utc) = value.strip_suffix('Z') {
                    let until = DateTime::strptime("%Y%m%dT%H%M%S", utc).ok()?;
                    let zone = zone
                        .and_then(zones::time_zone)
                        .unwrap_or_else(|| reader.clone());
                    let at = until.to_zoned(TimeZone::UTC).ok()?.with_time_zone(zone);
                    format!("{}Z", at.datetime().strftime("%Y%m%dT%H%M%S"))
                } else {
                    format!("{value}Z")
                };
            }
            _ => {}
        }
        parts.push(format!("{name}={value}"));
    }
    known.then(|| parts.join(";"))
}

/// Like [`walk`]. A rule that trips a bug in the calculation gives nothing instead of taking the
/// page with it.
fn series(start: DateTime, rule: &str, end: Date) -> Vec<DateTime> {
    std::panic::catch_unwind(|| walk(start, rule, end)).unwrap_or_default()
}

/// The wall-clock starts of one rule, oldest first, up to `end`.
fn walk(start: DateTime, rule: &str, end: Date) -> Vec<DateTime> {
    let Some(start) = rrule::Tz::UTC
        .with_ymd_and_hms(
            i32::from(start.year()),
            start.month().unsigned_abs().into(),
            start.day().unsigned_abs().into(),
            start.hour().unsigned_abs().into(),
            start.minute().unsigned_abs().into(),
            start.second().unsigned_abs().into(),
        )
        .single()
    else {
        return Vec::new();
    };
    let Ok(rule) = rule.parse::<rrule::RRule<rrule::Unvalidated>>() else {
        return Vec::new();
    };
    let Ok(set) = rule.build(start) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for date in set.limit().into_iter().take(MAX_STEPS) {
        let (Ok(year), Ok(month), Ok(day)) = (
            i16::try_from(date.year()),
            i8::try_from(date.month()),
            i8::try_from(date.day()),
        ) else {
            break;
        };
        let time = |n: u32| i8::try_from(n).unwrap_or(0);
        let Ok(at) = DateTime::new(
            year,
            month,
            day,
            time(date.hour()),
            time(date.minute()),
            time(date.second()),
            0,
        ) else {
            break;
        };
        if at.date() > end {
            break;
        }
        found.push(at);
    }
    found
}

/// Everything of a record that shows between `from` and `to`, both included.
pub fn occurrences(record: &Record, from: Date, to: Date, reader: &TimeZone) -> Vec<Occurrence> {
    let mut found = Vec::new();
    let changed: HashSet<Key> = record
        .changes
        .iter()
        .filter_map(|change| key(&change.at, reader))
        .collect();
    for change in &record.changes {
        if let Some(to_what) = &change.to {
            found.extend(place(to_what, &to_what.start, from, to, reader));
        }
    }
    let Some(main) = &record.main else {
        return found;
    };
    let skipped: HashSet<Key> = record
        .skipped
        .iter()
        .filter_map(|when| key(when, reader))
        .collect();

    let mut starts: Vec<When> = vec![main.start.clone()];
    if !record.rules.is_empty() {
        // Zones differ by less than two days.
        let end = to.saturating_add(2.days());
        let (wall, zone) = match &main.start {
            When::Day(day) => (day.to_datetime(Time::midnight()), None),
            When::At { local, zone } => (*local, zone.as_deref()),
        };
        let all_day = matches!(main.start, When::Day(_));
        let days = if all_day {
            main.length
        } else {
            main.length / 86_400
        }
        .clamp(0, MAX_DAYS);
        let early = from.saturating_sub((days + 2).days());
        for rule in record.rules.iter().take(4) {
            let Some(rule) = wall_rule(rule, zone, all_day, reader) else {
                continue;
            };
            for at in series(wall, &rule, end) {
                if at.date() < early {
                    continue;
                }
                starts.push(if all_day {
                    When::Day(at.date())
                } else {
                    When::At {
                        local: at,
                        zone: zone.map(str::to_owned),
                    }
                });
            }
        }
    }
    starts.extend(record.extra.iter().cloned());

    let mut seen = HashSet::new();
    let mut shown = 0;
    for start in &starts {
        let Some(at) = key(start, reader) else {
            continue;
        };
        let day_skipped = match start {
            When::At { local, .. } => skipped.contains(&Key::Day(local.date())),
            When::Day(_) => false,
        };
        if day_skipped || skipped.contains(&at) || changed.contains(&at) || !seen.insert(at) {
            continue;
        }
        if let Some(occurrence) = place(main, start, from, to, reader) {
            found.push(occurrence);
            shown += 1;
            if shown >= MAX_SHOWN {
                break;
            }
        }
    }
    found.sort_by(|a, b| (a.first, a.start, &a.title).cmp(&(b.first, b.start, &b.title)));
    found
}
