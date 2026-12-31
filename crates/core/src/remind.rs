//! When a reminder is due, and what it says. The clock is always given.

use std::collections::HashSet;

use jiff::civil::{Date, Time, time};
use jiff::{SignedDuration, Timestamp, Zoned};

/// A reminder missed by more than this is left to the daily summary.
const MISSED_AT_MOST: SignedDuration = SignedDuration::from_hours(24);
/// After a start or a sleep, what the app itself reads again gets this long.
const SETTLE: SignedDuration = SignedDuration::from_secs(8);
/// And a sync with the server this long.
const SYNC_WAIT: SignedDuration = SignedDuration::from_secs(30);
/// Titles named in one combined notification.
const NAMED: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub todo: bool,
    pub appointment: bool,
    pub summary: bool,
    /// Minutes before the due time of a to-do.
    pub todo_before: u32,
    /// Minutes before a timed appointment.
    pub appointment_before: u32,
    pub summary_at: Time,
    /// Notifications can show on the lock screen: say only how many.
    pub hide_titles: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            todo: true,
            appointment: true,
            summary: true,
            todo_before: 0,
            appointment_before: 15,
            summary_at: time(9, 0, 0, 0),
            hide_titles: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Todo,
    Appointment,
}

/// Something that has a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// What this reminder is remembered by: a new time gives a new key.
    pub key: String,
    pub kind: Kind,
    pub id: String,
    pub title: String,
    /// When it is due or starts.
    pub event: Timestamp,
    /// How long before that to remind.
    pub before: SignedDuration,
    /// When a person set this time, if known.
    pub set_at: Option<Timestamp>,
    /// The day and time as the person reads them.
    pub day: Date,
    pub time: Time,
}

/// The reminders that are due and were not given. `since` is when reminding started on this
/// computer: nothing from before it comes.
pub fn due(
    now: Timestamp,
    since: Timestamp,
    candidates: &[Candidate],
    sent: &HashSet<String>,
) -> Vec<Candidate> {
    let mut seen = HashSet::new();
    let mut found: Vec<Candidate> = candidates
        .iter()
        .filter(|c| {
            let fire = c.event.saturating_sub(c.before).unwrap_or(c.event);
            fire <= now
                && fire >= since
                && now.duration_since(fire) <= MISSED_AT_MOST
                // Set after its time had passed: the person knows.
                && c.set_at.is_none_or(|set| set <= c.event)
                && !sent.contains(&c.key)
        })
        // The same appointment in two calendars is one.
        .filter(|c| seen.insert(c.key.as_str()))
        .cloned()
        .collect();
    found.sort_by_key(|c| c.event);
    found
}

pub fn summary_key(day: Date) -> String {
    format!("summary:{day}")
}

/// The day whose summary is due now, if it has not been given.
pub fn summary_day(
    now: &Zoned,
    at: Time,
    since: Timestamp,
    sent: &HashSet<String>,
) -> Option<Date> {
    let day = now.date();
    let moment = day
        .to_datetime(at)
        .to_zoned(now.time_zone().clone())
        .ok()?
        .timestamp();
    (moment <= now.timestamp() && moment >= since && !sent.contains(&summary_key(day)))
        .then_some(day)
}

/// What is due without a time today, and what is late.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub today: usize,
    pub overdue: usize,
}

/// One notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: String,
    pub body: String,
    /// The page a click opens.
    pub path: String,
    /// The to-do its "Done" button ticks.
    pub done: Option<String>,
}

/// One notification for everything that is due now.
pub fn message(
    due: &[Candidate],
    summary: Option<Summary>,
    settings: &Settings,
) -> Option<Message> {
    let summary = summary.filter(|s| s.today + s.overdue > 0);
    let words = summary.map(|s| {
        let parts = [(s.today, "due today"), (s.overdue, "overdue")];
        let parts: Vec<String> = parts
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{count} {what}"))
            .collect();
        parts.join(", ")
    });
    let message = |title: String, body: String, path: &str| Message {
        title,
        body,
        path: path.to_owned(),
        done: None,
    };
    Some(match (due, words) {
        ([], None) => return None,
        ([], Some(words)) => message("To-dos".to_owned(), words, "/"),
        ([one], None) => {
            let todo = one.kind == Kind::Todo;
            let title = match (settings.hide_titles, todo) {
                (true, true) => "1 to-do is due".to_owned(),
                (true, false) => "1 appointment soon".to_owned(),
                (false, _) if one.title.is_empty() => "(No title)".to_owned(),
                (false, _) => one.title.clone(),
            };
            let body = if settings.hide_titles {
                String::new()
            } else {
                let what = if todo { "Due" } else { "Starts" };
                format!("{what} {}", one.time.strftime("%H:%M"))
            };
            Message {
                done: todo.then(|| one.id.clone()),
                path: if todo {
                    format!("/tasks/{}", one.id)
                } else {
                    format!("/calendar?view=month&date={}", one.day)
                },
                title,
                body,
            }
        }
        (many, words) => {
            let count = many.len() + usize::from(words.is_some());
            let mut lines = Vec::new();
            if !settings.hide_titles {
                lines.extend(many.iter().take(NAMED).map(|c| c.title.clone()));
                if many.len() > NAMED {
                    lines.push(format!("and {} more", many.len() - NAMED));
                }
            }
            lines.extend(words);
            message(format!("{count} reminders"), lines.join("\n"), "/")
        }
    })
}

/// Whether enough has been read since `woke` to know what is still open.
pub fn ready(
    now: Timestamp,
    woke: Timestamp,
    has_server: bool,
    last_sync: Option<Timestamp>,
) -> bool {
    let waited = now.duration_since(woke);
    if waited < SETTLE {
        return false;
    }
    !has_server || last_sync.is_some_and(|at| at >= woke) || waited > SYNC_WAIT
}
