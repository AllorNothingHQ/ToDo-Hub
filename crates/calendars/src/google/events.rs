//! Turns Google's events into the records ToDo-Hub keeps, one per series. A changed date of a
//! series arrives as an event of its own, often without the series, so it is added to what is
//! kept.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde_json::Value;

use super::{MAX_ID, text};
use crate::fetch::Event;
use crate::ics::{Change, Instance, MAX_DAYS, Record, When, parse, safe_link};
use crate::zones;

const TITLE_LIMIT: usize = 500;
const MAX_CHANGES: usize = 500;
const MAX_RULE_LINES: usize = 20;
const MAX_RULE: usize = 20_000;
const MAX_RECORD: usize = 64 * 1024;

pub(super) struct Series {
    /// Every series that was touched and is still there.
    pub changed: Vec<Event>,
    /// Those that are gone.
    pub removed: Vec<String>,
}

/// An offset as `+05:30`, from the end of an RFC 3339 time.
fn offset(time: &str) -> Option<String> {
    if time.ends_with(['Z', 'z']) {
        return Some("UTC".to_owned());
    }
    let tail = time.get(time.len().checked_sub(6)?..)?;
    tail.starts_with(['+', '-']).then(|| tail.to_owned())
}

/// `{"date": ...}` or `{"dateTime": ..., "timeZone": ...}`.
fn when(value: &Value) -> Option<When> {
    if let Some(day) = text(value, "date") {
        let day: Date = day.parse().ok()?;
        return (1900..=2200)
            .contains(&day.year())
            .then_some(When::Day(day));
    }
    let time = text(value, "dateTime")?;
    let named = text(value, "timeZone").and_then(|name| {
        let zone = zones::time_zone(name)?;
        Some((name.to_owned(), zone))
    });
    // Without an offset the time is a wall clock in the named zone.
    let (local, zone) = match (time.parse::<Timestamp>(), named) {
        (Ok(at), Some((name, zone))) => (at.to_zoned(zone).datetime(), Some(name)),
        (Ok(at), None) => {
            let zone = offset(time)?;
            let shown = zones::time_zone(&zone).unwrap_or(TimeZone::UTC);
            (at.to_zoned(shown).datetime(), Some(zone))
        }
        (Err(_), named) => (time.parse().ok()?, named.map(|(name, _)| name)),
    };
    (1900..=2200)
        .contains(&local.year())
        .then_some(When::At { local, zone })
}

/// Days of an all-day event, seconds of a timed one.
fn length(start: &When, end: Option<When>) -> i64 {
    match (start, end) {
        (When::Day(first), Some(When::Day(end))) => {
            i64::from((end - *first).get_days()).clamp(1, MAX_DAYS)
        }
        (When::Day(_), _) => 1,
        (
            When::At { local, zone },
            Some(When::At {
                local: to,
                zone: to_zone,
            }),
        ) => {
            let at = |local, zone: &Option<String>| {
                crate::ics::instant(local, zone.as_deref(), &TimeZone::UTC)
            };
            match (at(*local, zone), at(to, &to_zone)) {
                (Some(from), Some(to)) => {
                    (to.as_second() - from.as_second()).clamp(0, MAX_DAYS * 86_400)
                }
                _ => 0,
            }
        }
        (When::At { .. }, _) => 0,
    }
}

fn words(item: &Value, name: &str) -> String {
    text(item, name)
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(TITLE_LIMIT)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn instance(item: &Value) -> Option<Instance> {
    let start = when(&item["start"])?;
    let length = length(&start, when(&item["end"]));
    Some(Instance {
        start,
        length,
        title: words(item, "summary"),
        place: words(item, "location"),
        link: text(item, "htmlLink").and_then(safe_link),
    })
}

/// The rules of a series, read by the iCalendar reader Apple's events go through.
fn rules(item: &Value, start: &When) -> Option<Record> {
    let lines: Vec<&str> = item["recurrence"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|line| {
            ["RRULE:", "EXDATE", "RDATE"]
                .iter()
                .any(|kind| line.starts_with(kind))
                && line.len() <= MAX_RULE
                && !line.chars().any(char::is_control)
        })
        .take(MAX_RULE_LINES)
        .collect();
    let start = match start {
        When::Day(day) => format!("DTSTART;VALUE=DATE:{}", day.strftime("%Y%m%d")),
        When::At { local, zone } => format!(
            "DTSTART;TZID=\"{}\":{}",
            zone.as_deref().unwrap_or("UTC"),
            local.strftime("%Y%m%dT%H%M%S")
        ),
    };
    parse(&format!(
        "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:series\r\n{start}\r\n{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
        lines.join("\r\n")
    ))
}

/// Whether the person said no to the invitation.
fn declined(item: &Value) -> bool {
    item["attendees"].as_array().is_some_and(|all| {
        all.iter().any(|a| {
            a["self"].as_bool() == Some(true) && text(a, "responseStatus") == Some("declined")
        })
    })
}

/// Whether there is nothing to show: cancelled, or only where someone works that day.
fn hidden(item: &Value) -> bool {
    text(item, "status") == Some("cancelled") || text(item, "eventType") == Some("workingLocation")
}

/// Sets one date of a series, replacing what was known of it.
fn change(record: &mut Record, at: When, to: Option<Instance>) {
    record.changes.retain(|change| change.at != at);
    record.changes.push(Change { at, to });
    if record.changes.len() > MAX_CHANGES {
        record.changes.remove(0);
    }
}

fn fits(record: &Record) -> bool {
    serde_json::to_string(record).is_ok_and(|json| json.len() <= MAX_RECORD)
}

/// What `items` make of the series `kept` holds, by their IDs.
pub(super) fn assemble(items: &[Value], kept: &HashMap<String, String>) -> Series {
    let mut touched: HashMap<String, (String, String, Record)> = HashMap::new();
    let mut order = Vec::new();
    let mut gone = HashSet::new();
    // The series first, so that a cancelled one takes its changed dates with it.
    let (dates, series): (Vec<&Value>, Vec<&Value>) = items
        .iter()
        .partition(|item| item.get("recurringEventId").is_some());
    for item in series.into_iter().chain(dates) {
        let id = text(item, "id").unwrap_or_default();
        let parent = text(item, "recurringEventId");
        let key = parent.unwrap_or(id);
        if key.is_empty() || key.len() > MAX_ID || gone.contains(key) {
            continue;
        }
        // A cancelled event of its own, or a cancelled series.
        if parent.is_none() && text(item, "status") == Some("cancelled") {
            gone.insert(key.to_owned());
            continue;
        }
        let (etag, uid, record) = touched.entry(key.to_owned()).or_insert_with(|| {
            order.push(key.to_owned());
            let record = kept
                .get(key)
                .and_then(|json| serde_json::from_str(json).ok())
                .unwrap_or_default();
            (String::new(), String::new(), record)
        });
        text(item, "etag").unwrap_or_default().clone_into(etag);
        if let Some(known) = text(item, "iCalUID").filter(|uid| uid.len() <= MAX_ID) {
            known.clone_into(uid);
        }
        if parent.is_some() {
            if let Some(at) = when(&item["originalStartTime"]) {
                let to = (!hidden(item) && !declined(item))
                    .then(|| instance(item))
                    .flatten();
                change(record, at, to);
            }
            continue;
        }
        let main = (!hidden(item) && !declined(item))
            .then(|| instance(item))
            .flatten();
        let rules = main
            .as_ref()
            .and_then(|main| rules(item, &main.start))
            .unwrap_or_default();
        record.main = main;
        record.rules = rules.rules;
        record.extra = rules.extra;
        record.skipped = rules.skipped;
    }
    let changed = order
        .into_iter()
        .filter_map(|key| {
            let (etag, uid, record) = touched.remove(&key)?;
            let shows = record.main.is_some() || record.changes.iter().any(|c| c.to.is_some());
            // A record without anything to show is kept too while a series may still need its
            // cancelled dates.
            let keep = shows || !record.changes.is_empty();
            Some(Event {
                href: key,
                etag,
                uid,
                record: (keep && fits(&record)).then_some(record),
            })
        })
        .collect();
    Series {
        changed,
        removed: gone.into_iter().collect(),
    }
}
