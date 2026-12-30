//! What is kept of a find, the rules by which a later mail may change one, and what shows.
//! Anybody can send a mail, so a mail changes an appointment only if it is by the same sender
//! and organizer and is newer. Everything else waits for the person.

use std::collections::{BTreeMap, HashMap, HashSet};

use jiff::ToSpan as _;
use serde::{Deserialize, Serialize};
use todo_hub_calendars::{Change, Instance, Record, When};
use uuid::Uuid;

/// Appointments to come that one sender may add without being asked.
pub const PER_SENDER: usize = 20;
/// The same for all senders of one mailbox together: a sender's address is easy to invent.
pub const PER_MAILBOX: usize = 100;
/// Finds kept of one mailbox. Beyond it, past ones are dropped and no new one is taken.
pub const KEPT: usize = 1000;
/// Finds of one sender that may wait for review at a time.
const WAITING_PER_SENDER: usize = 10;
/// Finds of one mailbox that may wait for review at a time.
const WAITING: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// A calendar invitation.
    Invite,
    /// Booking data in the mail.
    Booking,
    /// A date in ordinary text.
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// An appointment, unless the person removed it.
    Shown,
    /// Nothing until the person adds it.
    Review,
    /// Taken back by its sender.
    Cancelled,
}

/// One find. Of the mail only the sender, subject and message ID are here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Find {
    pub kind: Kind,
    pub state: State,
    /// What tells this appointment apart: its UID, or its booking number.
    pub key: String,
    /// The one date of a series it is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<When>,
    #[serde(default)]
    pub cancels: bool,
    /// The find this one asks to change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub record: Record,
    #[serde(default)]
    pub sequence: i64,
    #[serde(default)]
    pub stamp: String,
    #[serde(default)]
    pub organizer: String,
    /// The sender's address in lower case; empty if the mail does not name exactly one.
    pub sender: String,
    pub name: String,
    pub subject: String,
    pub message_id: String,
    /// When ToDo-Hub found it, milliseconds since 1970.
    pub found_at: i64,
}

impl Find {
    /// The appointment itself, or the one changed date.
    pub fn instance(&self) -> Option<&Instance> {
        self.record
            .main
            .as_ref()
            .or_else(|| self.record.changes.iter().find_map(|c| c.to.as_ref()))
    }

    /// Who the person sees it is from.
    pub fn from_words(&self) -> &str {
        if self.name.is_empty() {
            &self.sender
        } else {
            &self.name
        }
    }
}

/// The same on every computer, so that a decision holds wherever the find turns up again.
pub fn find_id(mailbox: &str, parts: &[&str]) -> String {
    let mut key = format!("mail\0{mailbox}");
    for part in parts {
        key.push('\0');
        key.push_str(part);
    }
    Uuid::new_v5(&Uuid::NAMESPACE_URL, key.as_bytes()).to_string()
}

fn when_words(when: Option<&When>) -> String {
    when.map(|w| serde_json::to_string(w).unwrap_or_default())
        .unwrap_or_default()
}

fn main_id(mailbox: &str, find: &Find, date: Option<&When>) -> String {
    let kind = format!("{:?}", find.kind);
    find_id(mailbox, &[&kind, &find.key, &when_words(date)])
}

fn trusted(old: &Find, new: &Find) -> bool {
    !new.sender.is_empty() && old.sender == new.sender && old.organizer == new.organizer
}

fn newer(old: &Find, new: &Find) -> bool {
    (new.sequence, &new.stamp) > (old.sequence, &old.stamp)
}

/// The record with one date replaced.
fn with_change(record: &Record, change: Change) -> Record {
    let mut record = record.clone();
    record.changes.retain(|c| c.at != change.at);
    record.changes.push(change);
    if record.changes.len() > 500 {
        record.changes.remove(0);
    }
    record
}

fn starts_on(find: &Find) -> Option<jiff::civil::Date> {
    match &find.instance()?.start {
        When::Day(day) => Some(*day),
        When::At { local, .. } => Some(local.date()),
    }
}

/// Whether a record can still show on `today` or later. It looks at the dates and at when a
/// series ends without working the series out, so that asking is cheap.
pub fn still_coming(record: &Record, today: jiff::civil::Date) -> bool {
    let first_day = |when: &When| match when {
        When::Day(day) => *day,
        When::At { local, .. } => local.date(),
    };
    let ends_late = |instance: &Instance| {
        let days = match instance.start {
            When::Day(_) => instance.length.saturating_sub(1),
            When::At { .. } => instance.length / 86_400 + 1,
        };
        first_day(&instance.start)
            .checked_add(days.clamp(0, 3660).days())
            .is_ok_and(|last| last >= today)
    };
    let endless = record.rules.iter().any(|rule| {
        let rule = rule.to_ascii_uppercase();
        let until = rule
            .split_once("UNTIL=")
            .and_then(|(_, rest)| rest.get(..8))
            .and_then(|day| jiff::civil::Date::strptime("%Y%m%d", day).ok());
        until.is_none_or(|until| until >= today)
    });
    record
        .main
        .as_ref()
        .is_some_and(|main| endless || ends_late(main))
        || record.extra.iter().any(|when| first_day(when) >= today)
        || record
            .changes
            .iter()
            .any(|change| change.to.as_ref().is_some_and(ends_late))
}

/// Whether one more appointment to come may show without being asked. `id` is the find it is
/// for, which does not count against itself.
fn fits(
    all: &BTreeMap<String, Find>,
    id: &str,
    new: &Find,
    record: &Record,
    today: jiff::civil::Date,
) -> bool {
    if !still_coming(record, today) {
        return true;
    }
    let coming: Vec<&Find> = all
        .iter()
        .filter(|(other, f)| {
            *other != id && f.state == State::Shown && still_coming(&f.record, today)
        })
        .map(|(_, f)| f)
        .collect();
    coming.len() < PER_MAILBOX
        && coming.iter().filter(|f| f.sender == new.sender).count() < PER_SENDER
}

/// Whether this one is already among those that came by themselves.
fn counted(old: &Find, today: jiff::civil::Date) -> bool {
    old.state == State::Shown && still_coming(&old.record, today)
}

/// The finds that still ask the person something: not decided, and not over. A cancellation
/// has no date of its own.
fn unanswered<'a>(
    all: &'a BTreeMap<String, Find>,
    choices: &'a HashMap<String, Choice>,
    today: jiff::civil::Date,
) -> impl Iterator<Item = &'a Find> + Clone {
    all.iter()
        .filter(move |(id, f)| {
            f.state == State::Review
                && !choices.get(*id).is_some_and(|c| c.added || c.ignored)
                && (f.cancels || still_coming(&f.record, today))
        })
        .map(|(_, f)| f)
}

/// Keeps what waits for the person, within the limits.
fn waits(
    mailbox: &str,
    all: &BTreeMap<String, Find>,
    choices: &HashMap<String, Choice>,
    today: jiff::civil::Date,
    target: Option<String>,
    mut new: Find,
) -> Vec<(String, Find)> {
    let record = serde_json::to_string(&new.record).unwrap_or_default();
    let kind = format!("{:?}", new.kind);
    let cancels = if new.cancels { "cancel" } else { "" };
    let id = find_id(
        mailbox,
        &[
            "review",
            &kind,
            &new.key,
            &when_words(new.date.as_ref()),
            &new.sender,
            &record,
            cancels,
        ],
    );
    let pending = unanswered(all, choices, today);
    if all.contains_key(&id)
        || pending.clone().count() >= WAITING
        || pending.filter(|f| f.sender == new.sender).count() >= WAITING_PER_SENDER
    {
        return Vec::new();
    }
    new.state = State::Review;
    new.target = target;
    vec![(id, new)]
}

/// What a find from a new mail changes among those of its mailbox. `today` bounds how many
/// coming appointments one sender adds on their own.
pub fn merge(
    mailbox: &str,
    all: &BTreeMap<String, Find>,
    mut new: Find,
    choices: &HashMap<String, Choice>,
    today: jiff::civil::Date,
) -> Vec<(String, Find)> {
    // One date of a series that is known here.
    if let Some(date) = new.date.clone() {
        let series = main_id(mailbox, &new, None);
        if let Some(old) = all.get(&series) {
            let to = if new.cancels {
                None
            } else {
                new.instance().cloned()
            };
            let changed = with_change(&old.record, Change { at: date, to });
            if changed
                .changes
                .iter()
                .all(|c| old.record.changes.contains(c))
            {
                return Vec::new();
            }
            if !trusted(old, &new) {
                return waits(mailbox, all, choices, today, Some(series), new);
            }
            if new.sequence < old.sequence {
                return Vec::new();
            }
            if old.state == State::Shown
                && !counted(old, today)
                && !fits(all, &series, old, &changed, today)
            {
                return waits(mailbox, all, choices, today, Some(series), new);
            }
            let mut old = old.clone();
            old.record = changed;
            return vec![(series, old)];
        }
    }
    let id = main_id(mailbox, &new, new.date.as_ref());
    let Some(old) = all.get(&id) else {
        if new.cancels {
            return Vec::new();
        }
        let kept = all
            .values()
            .filter(|f| f.state == State::Cancelled || still_coming(&f.record, today))
            .count();
        if kept >= KEPT {
            return Vec::new();
        }
        if new.state == State::Shown && !fits(all, &id, &new, &new.record, today) {
            return waits(mailbox, all, choices, today, None, new);
        }
        if new.state == State::Review {
            let pending = unanswered(all, choices, today);
            if pending.clone().count() >= WAITING
                || pending.filter(|f| f.sender == new.sender).count() >= WAITING_PER_SENDER
            {
                return Vec::new();
            }
        }
        return vec![(id, new)];
    };
    // A date written in text says nothing about another mail's.
    if new.kind == Kind::Text {
        return Vec::new();
    }
    if new.cancels {
        if old.state == State::Cancelled {
            return Vec::new();
        }
        if !trusted(old, &new) {
            return waits(mailbox, all, choices, today, Some(id), new);
        }
        if (new.sequence, &new.stamp) < (old.sequence, &old.stamp) {
            return Vec::new();
        }
        let mut old = old.clone();
        old.state = State::Cancelled;
        old.sequence = new.sequence;
        old.stamp = new.stamp;
        return vec![(id, old)];
    }
    if old.record == new.record && old.state != State::Cancelled {
        return Vec::new();
    }
    if !trusted(old, &new) {
        return waits(mailbox, all, choices, today, Some(id), new);
    }
    if !newer(old, &new) {
        return Vec::new();
    }
    new.state = match old.state {
        State::Cancelled => State::Shown,
        state => state,
    };
    new.found_at = old.found_at;
    let asked = new.clone();
    // Changed single dates stay, unless the new version says otherwise.
    if old.record.rules == new.record.rules {
        for change in &old.record.changes {
            if !new.record.changes.iter().any(|c| c.at == change.at) {
                new.record.changes.push(change.clone());
            }
        }
    }
    // A moved or revived appointment counts like a new one.
    if new.state == State::Shown
        && !counted(old, today)
        && !fits(all, &id, &new, &new.record, today)
    {
        return waits(mailbox, all, choices, today, Some(id), asked);
    }
    vec![(id, new)]
}

/// What a person decided about a find.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub added: bool,
    pub ignored: bool,
    pub title: Option<String>,
    pub day: Option<jiff::civil::Date>,
    pub time: Option<jiff::civil::Time>,
}

/// An appointment from mail.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    /// The find, and others that say the same: a decision goes to all of them.
    pub ids: Vec<String>,
    pub key: String,
    pub record: Record,
    pub find: Find,
}

/// The appointment as the person wrote it.
fn edited(record: &Record, choice: &Choice) -> Record {
    let Some(day) = choice.day else {
        return record.clone();
    };
    let old = record
        .main
        .clone()
        .or_else(|| record.changes.iter().find_map(|c| c.to.clone()));
    let (start, length) = match choice.time {
        Some(time) => (
            When::At {
                local: day.to_datetime(time),
                zone: None,
            },
            0,
        ),
        None => (When::Day(day), 1),
    };
    let old = old.unwrap_or(Instance {
        start: start.clone(),
        length,
        title: String::new(),
        place: String::new(),
        link: None,
    });
    Record {
        main: Some(Instance {
            title: choice.title.clone().unwrap_or_else(|| old.title.clone()),
            start,
            length,
            ..old
        }),
        ..Record::default()
    }
}

/// The appointments that show, from the finds of every mailbox.
pub fn shown(finds: &BTreeMap<String, Find>, choices: &HashMap<String, Choice>) -> Vec<Shown> {
    let none = Choice::default();
    let choice = |id: &str| choices.get(id).unwrap_or(&none);
    let visible = |id: &str, find: &Find| {
        !choice(id).ignored
            && match find.state {
                State::Shown => true,
                State::Review => choice(id).added,
                State::Cancelled => false,
            }
    };
    // What the person accepted as a change to another find.
    let mut replaced = HashSet::new();
    let mut overtaken = HashSet::new();
    let mut changes: HashMap<&str, Vec<Change>> = HashMap::new();
    for (id, find) in finds {
        let Some(target) = find.target.as_deref().filter(|_| visible(id, find)) else {
            continue;
        };
        // A newer version from the sender itself overtakes what was accepted before it.
        if finds.get(target).is_some_and(|old| newer(find, old)) {
            overtaken.insert(id.as_str());
            continue;
        }
        match &find.date {
            Some(at) => changes.entry(target).or_default().push(Change {
                at: at.clone(),
                to: find.instance().filter(|_| !find.cancels).cloned(),
            }),
            None => {
                replaced.insert(target);
            }
        }
    }
    let mut out: Vec<Shown> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (id, find) in finds {
        let part = find.date.is_some() && find.target.is_some();
        if overtaken.contains(id.as_str()) {
            continue;
        }
        if !visible(id, find) || find.cancels || part || replaced.contains(id.as_str()) {
            continue;
        }
        let mut record = edited(&find.record, choice(id));
        for change in changes.remove(id.as_str()).unwrap_or_default() {
            record = with_change(&record, change);
        }
        // The same invitation in two mailboxes is one appointment.
        let same = serde_json::to_string(&(&find.key, &record)).unwrap_or_default();
        match seen.get(&same) {
            Some(at) => out[*at].ids.push(id.clone()),
            None => {
                seen.insert(same, out.len());
                out.push(Shown {
                    ids: vec![id.clone()],
                    key: find.key.clone(),
                    record,
                    find: find.clone(),
                });
            }
        }
    }
    out
}

/// The finds that wait for the person.
pub fn review<'a>(
    finds: &'a BTreeMap<String, Find>,
    choices: &HashMap<String, Choice>,
) -> Vec<(&'a String, &'a Find)> {
    let mut waiting: Vec<_> = finds
        .iter()
        .filter(|(id, find)| {
            find.state == State::Review && !choices.get(*id).is_some_and(|c| c.added || c.ignored)
        })
        .collect();
    waiting.sort_by_key(|(_, find)| starts_on(find));
    waiting
}
