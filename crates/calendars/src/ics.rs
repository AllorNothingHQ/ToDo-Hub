//! Reads one calendar resource (iCalendar, RFC 5545) into the small record ToDo-Hub keeps: when
//! it is, its title, place and link. Nothing else of it is stored.

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

use crate::zones;

const MAX_LINES: usize = 40_000;
const TITLE_LIMIT: usize = 500;
const LINK_LIMIT: usize = 1000;
const UID_LIMIT: usize = 1024;
const MAX_INVITATIONS: usize = 10;
const MAX_RULES: usize = 4;
const MAX_RULE: usize = 500;
const MAX_DATES: usize = 2000;
const MAX_CHANGES: usize = 500;
/// The longest a single appointment can be.
pub const MAX_DAYS: i64 = 400;
const YEARS: std::ops::RangeInclusive<i16> = 1900..=2200;

/// A moment as the calendar wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum When {
    /// An all-day date.
    Day(Date),
    /// A wall-clock time. The zone is an IANA name or an offset like `+05:30`; without one the
    /// time is meant wherever the reader is.
    At {
        local: DateTime,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zone: Option<String>,
    },
}

/// One appointment, or one changed date of a series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    pub start: When,
    /// Days of an all-day appointment, seconds of a timed one.
    pub length: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub place: String,
    /// Only `http` and `https`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// A date of a series that differs: moved or edited (`to`), or cancelled (`None`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub at: When,
    pub to: Option<Instance>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// The appointment or the series. Without it, only single dates of a series are known.
    pub main: Option<Instance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<When>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<When>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<Change>,
}

struct Property {
    name: String,
    params: Vec<(String, String)>,
    value: String,
}

impl Property {
    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Splits `NAME;KEY=value;KEY="quoted":value`.
fn property(line: &str) -> Option<Property> {
    let mut quoted = false;
    let mut parts = Vec::new();
    let mut start = 0;
    let mut value = None;
    for (at, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                parts.push(&line[start..at]);
                start = at + 1;
            }
            ':' if !quoted => {
                parts.push(&line[start..at]);
                value = Some(&line[at + 1..]);
                break;
            }
            _ => {}
        }
    }
    let value = value?.to_owned();
    let mut parts = parts.into_iter();
    let name = parts.next()?.to_ascii_uppercase();
    let params = parts
        .filter_map(|part| part.split_once('='))
        .map(|(key, value)| (key.to_ascii_uppercase(), value.trim_matches('"').to_owned()))
        .collect();
    Some(Property {
        name,
        params,
        value,
    })
}

/// Joins folded lines.
fn lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        match (raw.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => lines.push(raw.to_owned()),
        }
        if lines.len() > MAX_LINES {
            return Vec::new();
        }
    }
    lines
}

/// A TEXT value as one line of at most `limit` characters.
fn text(value: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => ' ',
                Some(other) => other,
                None => break,
            },
            c => c,
        });
    }
    out.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The address, if it is one a person can safely open.
pub fn safe_link(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() > LINK_LIMIT || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let uri: http::Uri = value.parse().ok()?;
    let web = matches!(uri.scheme_str(), Some("http" | "https"));
    let host = uri.host().is_some_and(|host| !host.is_empty());
    (web && host).then(|| value.to_owned())
}

fn number(text: &str) -> Option<i16> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

/// `20270105`
fn day(text: &str) -> Option<Date> {
    let year = number(text.get(0..4)?)?;
    let month = i8::try_from(number(text.get(4..6)?)?).ok()?;
    let day = i8::try_from(number(text.get(6..8)?)?).ok()?;
    if !YEARS.contains(&year) {
        return None;
    }
    Date::new(year, month, day).ok()
}

/// `20270105T230000`, and whether a `Z` follows.
fn moment(text: &str) -> Option<(DateTime, bool)> {
    let date = day(text.get(0..8)?)?;
    let clock = text.get(8..)?.strip_prefix('T')?;
    let (clock, utc) = match clock.strip_suffix('Z') {
        Some(clock) => (clock, true),
        None => (clock, false),
    };
    if clock.len() != 6 {
        return None;
    }
    let part = |at: usize| i8::try_from(number(clock.get(at..at + 2)?)?).ok();
    let second = part(4)?.min(59);
    let time = jiff::civil::Time::new(part(0)?, part(2)?, second, 0).ok()?;
    Some((date.to_datetime(time), utc))
}

/// `[+-]P#W` or `[+-]P#DT#H#M#S`, in seconds. Negative ones are of no use here.
fn duration(text: &str) -> Option<i64> {
    let mut rest = text.strip_prefix('+').unwrap_or(text).strip_prefix('P')?;
    let mut total: i64 = 0;
    while !rest.is_empty() {
        rest = rest.strip_prefix('T').unwrap_or(rest);
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let amount: i64 = rest.get(..digits)?.parse().ok()?;
        let unit = match rest.get(digits..digits + 1)? {
            "W" => 7 * 86_400,
            "D" => 86_400,
            "H" => 3_600,
            "M" => 60,
            "S" => 1,
            _ => return None,
        };
        total = total.checked_add(amount.checked_mul(unit)?)?;
        rest = &rest[digits + 1..];
    }
    Some(total)
}

/// The moments in a property, which may list several.
fn moments(property: &Property, zones: &zones::Zones) -> Vec<When> {
    let date_only = property.param("VALUE") == Some("DATE");
    let zone = property.param("TZID").and_then(|id| zones.resolve(id));
    property
        .value
        .split(',')
        .filter_map(|value| {
            // A PERIOD gives its start first.
            let value = value.split('/').next()?.trim();
            if date_only || value.len() == 8 {
                return day(value).map(When::Day);
            }
            let (local, utc) = moment(value)?;
            Some(When::At {
                local,
                zone: if utc {
                    Some("UTC".to_owned())
                } else {
                    zone.clone()
                },
            })
        })
        .take(MAX_DATES)
        .collect()
}

/// The instant of a wall-clock time, or in the reader's zone for one without a zone.
pub(crate) fn instant(
    local: DateTime,
    zone: Option<&str>,
    reader: &TimeZone,
) -> Option<jiff::Timestamp> {
    let zone = zone
        .and_then(zones::time_zone)
        .unwrap_or_else(|| reader.clone());
    local.to_zoned(zone).ok().map(|zoned| zoned.timestamp())
}

#[derive(Default)]
struct Event {
    uid: String,
    properties: Vec<Property>,
}

impl Event {
    fn get(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|p| p.name == name)
    }

    fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Property> {
        self.properties.iter().filter(move |p| p.name == name)
    }

    fn cancelled(&self) -> bool {
        self.get("STATUS")
            .is_some_and(|p| p.value.trim().eq_ignore_ascii_case("CANCELLED"))
    }

    fn instance(&self, zones: &zones::Zones) -> Option<Instance> {
        let start = moments(self.get("DTSTART")?, zones).into_iter().next()?;
        let end = self
            .get("DTEND")
            .and_then(|p| moments(p, zones).into_iter().next());
        let lasts = self.get("DURATION").and_then(|p| duration(p.value.trim()));
        let length = match (&start, end) {
            (When::Day(first), Some(When::Day(end))) => i64::from((end - *first).get_days()),
            (When::Day(_), _) => lasts.map_or(1, |seconds| seconds / 86_400),
            (
                When::At { local, zone },
                Some(When::At {
                    local: to,
                    zone: to_zone,
                }),
            ) => {
                // Two zones give the true length; a floating pair is compared as written.
                let reader = TimeZone::UTC;
                let from = instant(*local, zone.as_deref(), &reader)?;
                let to = instant(to, to_zone.as_deref(), &reader)?;
                to.as_second() - from.as_second()
            }
            (When::At { .. }, _) => lasts.unwrap_or(0),
        };
        let length = match start {
            When::Day(_) => length.clamp(1, MAX_DAYS),
            When::At { .. } => length.clamp(0, MAX_DAYS * 86_400),
        };
        let words = |name: &str| {
            self.get(name)
                .map_or_else(String::new, |p| text(&p.value, TITLE_LIMIT))
        };
        Some(Instance {
            start,
            length,
            title: words("SUMMARY"),
            place: words("LOCATION"),
            link: self.get("URL").and_then(|p| safe_link(&p.value)),
        })
    }
}

/// The UID of a resource's first appointment, or nothing.
pub(crate) fn uid(source: &str) -> String {
    let mut inside = false;
    for line in lines(source) {
        let Some(found) = property(&line) else {
            continue;
        };
        let value = found.value.trim();
        match found.name.as_str() {
            "BEGIN" if value.eq_ignore_ascii_case("VEVENT") => inside = true,
            "UID" if inside && value.len() <= UID_LIMIT => return value.to_owned(),
            _ => {}
        }
    }
    String::new()
}

/// The events of a resource, with the zones it defines and its METHOD.
fn read(source: &str) -> Option<(Vec<Event>, zones::Zones, String)> {
    let mut stack: Vec<String> = Vec::new();
    let mut events: Vec<Event> = Vec::new();
    let mut zones = zones::Zones::default();
    let mut method = String::new();
    for line in lines(source) {
        let Some(found) = property(&line) else {
            continue;
        };
        match found.name.as_str() {
            "BEGIN" => {
                if stack.len() >= 8 {
                    return None;
                }
                let kind = found.value.trim().to_ascii_uppercase();
                if kind == "VEVENT" && events.len() <= MAX_CHANGES {
                    events.push(Event::default());
                }
                if kind == "VTIMEZONE" {
                    zones.begin();
                }
                stack.push(kind);
            }
            "END" => {
                stack.pop();
            }
            _ => match stack.last().map(String::as_str) {
                Some("VCALENDAR") if found.name == "METHOD" => {
                    method = found.value.trim().to_ascii_uppercase();
                }
                Some("VEVENT") => {
                    if let Some(event) = events.last_mut() {
                        if found.name == "UID" {
                            event.uid.clone_from(&found.value);
                        }
                        event.properties.push(found);
                    }
                }
                Some("VTIMEZONE") if found.name == "TZID" => zones.name(&found.value),
                Some("STANDARD") if found.name == "TZOFFSETTO" => zones.offset(&found.value),
                _ => {}
            },
        }
    }
    Some((events, zones, method))
}

/// A series or single appointment with its own rules, from its first event without a
/// RECURRENCE-ID.
fn main_part(record: &mut Record, event: &Event, zones: &zones::Zones) {
    record.main = event.instance(zones);
    record.rules = event
        .all("RRULE")
        .map(|p| p.value.trim().to_owned())
        .filter(|rule| rule.len() <= MAX_RULE)
        .take(MAX_RULES)
        .collect();
    record.extra = event
        .all("RDATE")
        .flat_map(|p| moments(p, zones))
        .collect();
    record.skipped = event
        .all("EXDATE")
        .flat_map(|p| moments(p, zones))
        .collect();
    record.extra.truncate(MAX_DATES);
    record.skipped.truncate(MAX_DATES);
}

/// The record of one resource, or `None` if there is nothing to show from it.
pub fn parse(source: &str) -> Option<Record> {
    let (events, zones, _) = read(source)?;
    // One resource holds one appointment with its changed dates.
    let uid = events.first()?.uid.clone();
    let mut record = Record::default();
    for event in events.iter().filter(|event| event.uid == uid) {
        if let Some(rid) = event.get("RECURRENCE-ID") {
            let Some(at) = moments(rid, &zones).into_iter().next() else {
                continue;
            };
            let to = if event.cancelled() {
                None
            } else {
                event.instance(&zones)
            };
            record.changes.push(Change { at, to });
        } else if record.main.is_none() {
            if event.cancelled() {
                return None;
            }
            main_part(&mut record, event, &zones);
        }
    }
    let shows = record.main.is_some() || record.changes.iter().any(|c| c.to.is_some());
    shows.then_some(record)
}

/// What an invitation says about one appointment, or about one date of a series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub uid: String,
    /// The one date of a series this is about. `None`: the whole appointment.
    pub date: Option<When>,
    pub sequence: i64,
    /// `DTSTAMP`, so that two of one sequence can be told apart.
    pub stamp: String,
    /// The organizer's address in lower case.
    pub organizer: String,
    pub cancelled: bool,
    /// Empty for a cancellation.
    pub record: Record,
}

/// What the invitations in one resource ask for. Answers from guests and counter proposals are
/// not invitations.
pub fn invitations(source: &str) -> Vec<Invitation> {
    let Some((events, zones, method)) = read(source) else {
        return Vec::new();
    };
    if !matches!(method.as_str(), "" | "REQUEST" | "PUBLISH" | "CANCEL" | "ADD") {
        return Vec::new();
    }
    let mut found: Vec<Invitation> = Vec::new();
    // Whole appointments first, so that their changed dates join them.
    let (dates, whole): (Vec<&Event>, Vec<&Event>) = events
        .iter()
        .partition(|event| event.get("RECURRENCE-ID").is_some());
    for event in whole.into_iter().chain(dates) {
        let uid = event.uid.trim();
        if uid.is_empty() || uid.len() > UID_LIMIT {
            continue;
        }
        let cancelled = method == "CANCEL" || event.cancelled();
        let date = event
            .get("RECURRENCE-ID")
            .and_then(|p| moments(p, &zones).into_iter().next());
        if let (Some(at), Some(known)) = (
            &date,
            found.iter_mut().find(|i| i.uid == uid && i.date.is_none()),
        ) {
            if !known.cancelled {
                let to = if cancelled {
                    None
                } else {
                    event.instance(&zones)
                };
                known.record.changes.push(Change { at: at.clone(), to });
            }
            continue;
        }
        if found.len() >= MAX_INVITATIONS || found.iter().any(|i| i.uid == uid && i.date == date) {
            continue;
        }
        let mut record = Record::default();
        if !cancelled {
            match &date {
                Some(at) => {
                    let Some(to) = event.instance(&zones) else {
                        continue;
                    };
                    record.changes.push(Change {
                        at: at.clone(),
                        to: Some(to),
                    });
                }
                None => {
                    main_part(&mut record, event, &zones);
                    if record.main.is_none() {
                        continue;
                    }
                }
            }
        }
        let value = |name: &str| event.get(name).map_or("", |p| p.value.trim());
        found.push(Invitation {
            uid: uid.to_owned(),
            date,
            sequence: value("SEQUENCE").parse().unwrap_or(0),
            stamp: value("DTSTAMP").chars().take(32).collect(),
            organizer: value("ORGANIZER")
                .to_ascii_lowercase()
                .trim_start_matches("mailto:")
                .chars()
                .take(320)
                .collect(),
            cancelled,
            record,
        });
    }
    found
}
