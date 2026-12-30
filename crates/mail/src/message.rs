//! One mail to what it may say about appointments.

use std::time::{Duration, Instant};

use jiff::civil::Date;
use jiff::{Timestamp, ToSpan as _};
use mail_parser::{MessageParser, MessagePart};
use todo_hub_calendars::{Instance, Record, When, invitations};

use crate::booking::bookings;
use crate::finds::{Find, Kind, State};
use crate::{html, text};

/// The time one mail gets.
const TIME: Duration = Duration::from_secs(2);
const MAX_CALENDAR: usize = 256 * 1024;
const MAX_HTML: usize = 384 * 1024;
const MAX_TEXT: usize = 40_000;
const MAX_CALENDARS: usize = 4;
const MAX_PAGES: usize = 2;
const MAX_FINDS: usize = 12;
const MAX_WORDS: usize = 200;

/// Text of a mail as one line.
fn line(value: &str) -> String {
    value
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        // Characters that turn the reading direction would make one name look like another.
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(MAX_WORDS)
        .collect()
}

fn part_text(part: &MessagePart<'_>, limit: usize) -> Option<String> {
    // Decoding costs what the part weighs, which the fetch already bounds.
    let text = part
        .text()
        .map(|t| t.into_owned())
        .or_else(|| String::from_utf8(part.decoded().into_owned()).ok())?;
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Some(text[..end].to_owned())
}

fn is_calendar(part: &MessagePart<'_>) -> bool {
    part.is_content_type("text", "calendar")
        || part.is_content_type("application", "ics")
        || part
            .attachment_name()
            .is_some_and(|name| name.to_ascii_lowercase().ends_with(".ics"))
}

/// Without "Re:" and "Fwd:" in front.
fn plain_subject(subject: &str) -> &str {
    let mut rest = subject.trim();
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(cut) = ["re:", "fwd:", "fw:", "reminder:"]
            .iter()
            .find(|p| lower.starts_with(*p))
        else {
            return rest;
        };
        rest = rest[cut.len()..].trim_start();
    }
}

/// What one mail may say. `now` is when it is read.
pub fn read(raw: &[u8], now: i64) -> Vec<Find> {
    let until = Instant::now() + TIME;
    let parser = MessageParser::new()
        .max_depth(10)
        .max_parts(100)
        .max_encoded_nesting(3)
        .max_headers(200)
        .max_header_size(64 * 1024);
    let Some(message) = parser.parse(raw) else {
        return Vec::new();
    };
    let message = message.root();
    let headers = message.headers();
    // A sender is trusted only if the mail names exactly one.
    let mut from = headers.all_from().flat_map(|list| list.mailboxes());
    let first = from.next();
    let single = first.is_some() && from.next().is_none();
    let sender = first
        .as_ref()
        .and_then(|m| m.address())
        .map(|a| line(a).to_lowercase())
        .unwrap_or_default();
    let name = first
        .as_ref()
        .and_then(|m| m.name())
        .map(line)
        .unwrap_or_default();
    let sender = if single { sender } else { String::new() };
    let subject = line(headers.subject().unwrap_or_default());
    let message_id = line(headers.message_id().unwrap_or_default());
    let sent = headers
        .date()
        .map(|d| d.to_timestamp())
        .and_then(|s| s.checked_mul(1000))
        .filter(|ms| (0..4_102_444_800_000).contains(ms))
        .unwrap_or(now)
        .min(now);
    let bulk = ["List-Unsubscribe", "List-Id"]
        .iter()
        .any(|h| headers.contains(*h))
        || headers.get("Precedence").is_some_and(|h| {
            let value = String::from_utf8_lossy(h.raw_value()).to_ascii_lowercase();
            ["bulk", "list", "junk"].iter().any(|w| value.contains(w))
        });
    let blank = |kind, key: String, record| Find {
        kind,
        state: if sender.is_empty() {
            State::Review
        } else {
            State::Shown
        },
        key,
        date: None,
        cancels: false,
        target: None,
        record,
        sequence: 0,
        stamp: String::new(),
        organizer: String::new(),
        sender: sender.clone(),
        name: name.clone(),
        subject: subject.clone(),
        message_id: message_id.clone(),
        found_at: now,
    };

    let mut finds: Vec<Find> = Vec::new();
    let parts: Vec<MessagePart<'_>> = message.parts().take(100).collect();
    for part in parts.iter().filter(|p| is_calendar(p)).take(MAX_CALENDARS) {
        let Some(source) = part_text(part, MAX_CALENDAR) else {
            continue;
        };
        for invite in invitations(&source) {
            // The same invitation often stands in the text and as a file.
            if finds.len() >= MAX_FINDS
                || finds
                    .iter()
                    .any(|f| f.key == invite.uid && f.date == invite.date)
            {
                continue;
            }
            let mut find = blank(Kind::Invite, invite.uid, invite.record);
            find.date = invite.date;
            find.cancels = invite.cancelled;
            find.sequence = invite.sequence;
            find.stamp = invite.stamp;
            find.organizer = invite.organizer;
            finds.push(find);
        }
    }

    let mut words = String::new();
    for part in message.html_body().take(MAX_PAGES) {
        if !part.is_content_type("text", "html") {
            continue;
        }
        let Some(source) = part_text(&part, MAX_HTML) else {
            continue;
        };
        let page = html::read(&source, until);
        for booking in bookings(&page.data) {
            if finds.len() >= MAX_FINDS || finds.iter().any(|f| f.key == booking.key) {
                continue;
            }
            let record = Record {
                main: Some(booking.instance),
                ..Record::default()
            };
            let mut find = blank(Kind::Booking, booking.key, record);
            find.cancels = booking.cancelled;
            find.stamp = format!("{sent:020}");
            find.organizer = booking.organizer;
            if booking.bare && bulk {
                find.state = State::Review;
            }
            finds.push(find);
        }
        if words.is_empty() {
            words = page.text;
        }
    }

    // Guesses only from mail that carries nothing sure and was written to a person.
    if !finds.is_empty() || bulk || parts.iter().any(is_calendar) {
        return finds;
    }
    let plain = message
        .text_body()
        .filter(|p| p.is_content_type("text", "plain") || p.content_type().is_none())
        .find_map(|p| part_text(&p, MAX_TEXT));
    let body = plain.unwrap_or(words);
    // "Tomorrow" is the sender's: the date as the mail writes it, in its own time zone.
    let written = headers.date().and_then(|d| {
        Date::new(
            i16::try_from(d.year).ok()?,
            i8::try_from(d.month).ok()?,
            i8::try_from(d.day).ok()?,
        )
        .ok()
    });
    let arrived: Date = Timestamp::from_millisecond(now)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(jiff::tz::TimeZone::UTC)
        .date();
    let day = written
        .filter(|d| (1970..2100).contains(&d.year()) && *d <= arrived.saturating_add(1.days()))
        .unwrap_or(arrived);
    let title = plain_subject(&subject);
    let title = if title.is_empty() {
        "Appointment"
    } else {
        title
    };
    for (date, time) in text::dates(&subject, &body, day) {
        let (start, length) = match time {
            Some(time) => (
                When::At {
                    local: date.to_datetime(time),
                    zone: None,
                },
                0,
            ),
            None => (When::Day(date), 1),
        };
        let key = format!("{sender}|{title}|{date}|{time:?}");
        let record = Record {
            main: Some(Instance {
                start,
                length,
                title: title.to_owned(),
                place: String::new(),
                link: None,
            }),
            ..Record::default()
        };
        let mut find = blank(Kind::Text, key, record);
        find.state = State::Review;
        finds.push(find);
    }
    finds
}
