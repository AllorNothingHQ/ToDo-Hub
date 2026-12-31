//! Fetching the linked calendar accounts, and placing what was fetched on days. See
//! docs/calendars.md.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use todo_hub_calendars::google::{self, Credentials};
use todo_hub_calendars::{
    Client, Error, Fetched, Known, Occurrence, Read, Record, fetch, look, occurrences,
};
use todo_hub_store::{
    CalendarAccount, CalendarInfo, CalendarRecord, FetchedCalendar, FetchedEvent, MAX_ACCOUNTS,
    Store,
};

use crate::App;

/// How old a fetch may be before the next one.
const EVERY_MS: i64 = 15 * 60 * 1000;
/// How often it is looked whether one is due.
const LOOK: Duration = Duration::from_secs(30);
/// How long a request waits for a fetch it started. A longer one goes on without it.
const WAIT: Duration = Duration::from_secs(20);
/// Appointments shown on one page, at most.
const MAX_SHOWN: usize = 5000;
/// The same for appointments from mail.
const MAX_SHOWN_MAIL: usize = 1000;
const EXPAND_FOR_MAIL: Duration = Duration::from_secs(1);
/// The time one page spends on placing appointments, at most.
const EXPAND_FOR: Duration = Duration::from_secs(2);
const ADDRESS_LIMIT: usize = 254;
const PASSWORD_LIMIT: usize = 200;
/// The first wait after "too many requests"; each further one is twice as long.
const FIRST_WAIT: Duration = Duration::from_secs(60);
const LONGEST_WAIT: Duration = Duration::from_secs(6 * 3600);
const NOT_KEPT: &str = "The calendars are larger than ToDo-Hub keeps. Nothing was changed.";
const NOT_OPENED: &str =
    "The saved password cannot be read, because the key file changed. Add the account again.";

/// What a sealed password is bound to.
fn owner(account: &str) -> String {
    format!("calendar-account:{account}")
}

fn kept(found: Vec<Fetched>) -> Vec<FetchedCalendar> {
    found
        .into_iter()
        .map(|calendar| FetchedCalendar {
            href: calendar.href,
            name: calendar.name,
            marker: calendar.marker,
            read: match calendar.read {
                Read::Nothing => todo_hub_store::Read::Nothing,
                Read::All => todo_hub_store::Read::All,
                Read::Changes => todo_hub_store::Read::Changes,
                Read::Part => todo_hub_store::Read::Part,
            },
            present: calendar.present,
            removed: calendar.removed,
            changed: calendar
                .changed
                .into_iter()
                .map(|event| FetchedEvent {
                    href: event.href,
                    etag: event.etag,
                    uid: event.uid,
                    record: event
                        .record
                        .and_then(|record| serde_json::to_string(&record).ok()),
                })
                .collect(),
        })
        .collect()
}

/// Keeps what a fetch found, also if it broke off on the way.
fn take(store: &Store, account: &str, found: Vec<Fetched>, whole: bool) -> anyhow::Result<()> {
    let kept = kept(found);
    let applied = if whole {
        store.apply_fetch(account, &kept)
    } else {
        store.apply_partial_fetch(account, &kept)
    };
    match applied {
        Ok(()) => {}
        Err(todo_hub_store::Error::TooLarge) => {
            store.calendar_problem(account, NOT_KEPT, false)?;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn known(store: &Store, account: &str) -> anyhow::Result<Vec<Known>> {
    Ok(store
        .known_calendars(account)?
        .into_iter()
        .map(|calendar| Known {
            href: calendar.href,
            marker: calendar.marker,
            events: calendar.events,
            records: calendar.records,
        })
        .collect())
}

/// Why a fetch did not work, whoever was asked.
struct Problem {
    words: String,
    /// No further try until the person does something.
    pause: bool,
    /// "Too many requests", with the wait asked for in seconds.
    wait: Option<u32>,
    from: &'static str,
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self {
            words: error.to_string(),
            pause: error == Error::Refused,
            wait: matches!(error, Error::Status(429 | 503)).then_some(0),
            from: "Apple",
        }
    }
}

impl From<google::Error> for Problem {
    fn from(error: google::Error) -> Self {
        Self {
            words: error.to_string(),
            pause: error.needs_person(),
            wait: match error {
                google::Error::Busy(seconds) => Some(seconds),
                _ => None,
            },
            from: "Google",
        }
    }
}

/// Which accounts are being read right now. Each has a thread of its own, so that a slow one
/// holds up no other.
#[derive(Default)]
pub(crate) struct Fetching {
    busy: Mutex<HashSet<String>>,
    done: Condvar,
    /// Accounts that were told to wait: until when, and how often in a row.
    waits: Mutex<HashMap<String, (Instant, u32)>>,
    /// How often an account's access was renewed. A fetch that began before the latest
    /// renewal keeps nothing.
    renewals: Mutex<HashMap<String, u64>>,
}

impl Fetching {
    /// Takes an account for reading, unless it is taken.
    pub(crate) fn claim(&self, account: &str) -> bool {
        lock(&self.busy).insert(account.to_owned())
    }

    pub(crate) fn reads(&self, account: &str) -> bool {
        lock(&self.busy).contains(account)
    }

    /// Whether the account still has to wait before it is asked again.
    pub(crate) fn held(&self, account: &str) -> bool {
        lock(&self.waits)
            .get(account)
            .is_some_and(|(until, _)| Instant::now() < *until)
    }

    /// Notes another "too many requests" and returns how long to wait now.
    pub(crate) fn hold(&self, account: &str, asked: u32) -> Duration {
        let mut waits = lock(&self.waits);
        let tries = waits.get(account).map_or(0, |(_, tries)| *tries);
        let grown = FIRST_WAIT.saturating_mul(1u32 << tries.min(12));
        let wait = grown
            .max(Duration::from_secs(asked.into()))
            .min(LONGEST_WAIT);
        waits.insert(account.to_owned(), (Instant::now() + wait, tries + 1));
        wait
    }

    pub(crate) fn renewals(&self, account: &str) -> u64 {
        lock(&self.renewals)
            .get(account)
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn renewed(&self, account: &str) {
        *lock(&self.renewals).entry(account.to_owned()).or_default() += 1;
        self.release(account);
    }

    pub(crate) fn release(&self, account: &str) {
        lock(&self.waits).remove(account);
    }

    pub(crate) fn wait(&self, accounts: &[String], limit: Duration) {
        let busy = lock(&self.busy);
        let _ = self
            .done
            .wait_timeout_while(busy, limit, |busy| {
                accounts.iter().any(|a| busy.contains(a))
            })
            .unwrap_or_else(PoisonError::into_inner);
    }
}

/// Lets go of an account, also if the fetch panics.
pub(crate) struct Turn<'a>(pub &'a Fetching, pub String);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        lock(&self.0.busy).remove(&self.1);
        self.0.done.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    /// The server a connected app syncs with.
    pub(crate) fn server_address(&self) -> Option<String> {
        self.desktop.as_ref()?.link.status().server
    }

    /// Reads this computer's own accounts: those that are due, or all of them. When all are
    /// asked for, a person is waiting: this returns when they are read, or after [`WAIT`].
    pub fn fetch_calendars(self: &Arc<Self>, all: bool) -> anyhow::Result<()> {
        let now = jiff::Timestamp::now().as_millisecond();
        let accounts = self.store().calendar_accounts()?;
        let due = |a: &&CalendarAccount| {
            let old = a
                .fetched_at
                .is_none_or(|at| now.saturating_sub(at) >= EVERY_MS || at > now);
            !a.server && !a.paused && (all || old)
        };
        let started: Vec<String> = accounts
            .iter()
            .filter(due)
            .map(|account| {
                self.start_fetch(&account.id);
                account.id.clone()
            })
            .collect();
        let mail = self.start_mail(all)?;
        if all {
            self.fetching.wait(&started, WAIT);
            self.mailing.wait(&mail, WAIT);
        }
        Ok(())
    }

    /// Reads one account on a thread of its own, unless it is being read already.
    fn start_fetch(self: &Arc<Self>, account: &str) {
        if !lock(&self.fetching.busy).insert(account.to_owned()) {
            return;
        }
        let app = self.clone();
        let id = account.to_owned();
        std::thread::spawn(move || {
            let _turn = Turn(&app.fetching, id.clone());
            // Once more for each new access that came while it was reading.
            loop {
                match app.fetch_account(&id) {
                    Ok(renewals) if renewals != app.fetching.renewals(&id) => continue,
                    Ok(_) => {}
                    Err(error) => {
                        tracing::error!(error = %format!("{error:#}"), "calendars were not fetched");
                    }
                }
                break;
            }
        });
    }

    /// Reads one account and returns how often its access had been renewed at the start.
    fn fetch_account(&self, id: &str) -> anyhow::Result<u64> {
        let (renewals, account, known) = {
            let store = self.store();
            let renewals = self.fetching.renewals(id);
            let account = store.calendar_accounts()?.into_iter().find(|a| a.id == id);
            let Some(account) = account else {
                return Ok(renewals);
            };
            let known = known(&store, id)?;
            (renewals, account, known)
        };
        if self.fetching.held(id) {
            return Ok(renewals);
        }
        // What was found is written only if the access is still the one it was read with.
        let current = || {
            let store = self.store();
            (self.fetching.renewals(id) == renewals).then_some(store)
        };
        let not_opened = || -> anyhow::Result<u64> {
            if let Some(store) = current() {
                store.calendar_problem(id, NOT_OPENED, true)?;
            }
            Ok(renewals)
        };
        let Ok(secret) = self.sealer.open(&account.sealed, &owner(id)) else {
            return not_opened();
        };
        // The database is free while Apple or Google is asked.
        match account.source.as_str() {
            "apple" => {
                let client = Client::new(self.calendars.clone(), &account.address, &secret);
                let found = fetch(&client, &known);
                let Some(store) = current() else {
                    return Ok(renewals);
                };
                match found {
                    Ok(found) => {
                        let stopped = found.stopped;
                        take(&store, id, found.calendars, stopped.is_none())?;
                        self.after(&store, id, stopped.map(Problem::from))?;
                    }
                    Err(error) => self.after(&store, id, Some(error.into()))?,
                }
            }
            "google" => {
                let Ok(credentials) = serde_json::from_str::<Credentials>(&secret) else {
                    return not_opened();
                };
                let looked = google::fetch(&self.google_endpoints, &credentials, &known);
                let Some(store) = current() else {
                    return Ok(renewals);
                };
                match looked {
                    Ok(looked) => {
                        if let Some(refresh_token) = looked.refresh_token {
                            let secret = serde_json::to_string(&Credentials {
                                refresh_token,
                                ..credentials
                            })?;
                            let sealed = self.sealer.seal(&secret, &owner(id))?;
                            store.set_calendar_secret(id, &sealed)?;
                        }
                        let stopped = looked.found.stopped;
                        take(&store, id, looked.found.calendars, stopped.is_none())?;
                        self.after(&store, id, stopped.map(Problem::from))?;
                    }
                    Err(error) => self.after(&store, id, Some(error.into()))?,
                }
            }
            other => tracing::warn!(source = other, "an account of an unknown kind"),
        }
        Ok(renewals)
    }

    fn after(&self, store: &Store, account: &str, problem: Option<Problem>) -> anyhow::Result<()> {
        let Some(mut problem) = problem else {
            self.fetching.release(account);
            return Ok(());
        };
        if let Some(asked) = problem.wait {
            let wait = self.fetching.hold(account, asked);
            let minutes = wait.as_secs().div_ceil(60);
            problem.words = format!(
                "{} is asking to wait. ToDo-Hub tries again in about {minutes} min.",
                problem.from
            );
        }
        tracing::warn!(error = %problem.words, "a calendar account was not fetched");
        store.calendar_problem(account, &problem.words, problem.pause)?;
        Ok(())
    }

    /// Adds an account after Apple took the password. Blocks. The error is for the person.
    pub(crate) fn add_apple_account(
        self: &Arc<Self>,
        address: &str,
        password: &str,
    ) -> Result<(), String> {
        if self.server_address().is_some() {
            return Err(
                "This computer is connected to a server. Add the account there.".to_owned(),
            );
        }
        let address = address.trim();
        let plain = address.len() <= ADDRESS_LIMIT
            && address.contains('@')
            && !address
                .chars()
                .any(|c| c == ':' || c.is_whitespace() || c.is_control());
        if !plain {
            return Err("Enter the email address of your Apple Account.".to_owned());
        }
        // Copying often brings spaces along.
        let password: String = password.chars().filter(|c| !c.is_whitespace()).collect();
        if password.is_empty() || password.len() > PASSWORD_LIMIT {
            return Err("Enter the app-specific password.".to_owned());
        }
        let client = Client::new(self.calendars.clone(), address, &password);
        let found = look(&client).map_err(|error| error.to_string())?;
        self.keep_account("apple", address, &password, found, true)
    }

    /// Saves an account whose access works, then reads its calendars.
    pub(crate) fn keep_account(
        self: &Arc<Self>,
        source: &str,
        address: &str,
        secret: &str,
        calendars: Vec<Fetched>,
        wait: bool,
    ) -> Result<(), String> {
        let failed = |error: &dyn std::fmt::Display| {
            tracing::error!(%error, "an account was not added");
            "Something went wrong. The log says what.".to_owned()
        };
        let id = {
            let store = self.store();
            let id = store
                .calendar_account_id(source, address)
                .map_err(|e| failed(&e))?;
            let accounts = store.calendar_accounts().map_err(|e| failed(&e))?;
            if accounts.iter().filter(|a| a.id != id).count() >= MAX_ACCOUNTS {
                return Err(format!("ToDo-Hub links at most {MAX_ACCOUNTS} accounts."));
            }
            let sealed = self
                .sealer
                .seal(secret, &owner(&id))
                .map_err(|e| failed(&e))?;
            store
                .save_calendar_account(&id, source, address, &sealed)
                .map_err(|e| failed(&e))?;
            store
                .apply_partial_fetch(&id, &kept(calendars))
                .map_err(|e| failed(&e))?;
            // Under the same lock: a new access may be asked at once, and an older fetch keeps
            // nothing.
            self.fetching.renewed(&id);
            id
        };
        self.start_fetch(&id);
        if wait {
            self.fetching.wait(&[id], WAIT);
        }
        Ok(())
    }

    /// Fetches in the background for as long as the program runs.
    pub fn start_calendar_fetching(self: &Arc<Self>) {
        let app = self.clone();
        std::thread::spawn(move || {
            loop {
                if let Err(error) = app.fetch_calendars(false) {
                    tracing::error!(error = %format!("{error:#}"), "calendars were not fetched");
                }
                std::thread::sleep(LOOK);
            }
        });
    }
}

/// An appointment on its days, with its calendar.
pub struct Appointment {
    pub what: Occurrence,
    pub calendar: String,
    /// The calendar's color; 0 for one from mail.
    pub color: i64,
    /// Found in email: who sent it.
    pub mail: Option<String>,
    /// Which appointment this is, the same in every calendar and on every computer.
    pub key: String,
}

/// What is kept of the calendars that show, read from the database at once.
pub struct Kept {
    calendars: Vec<CalendarInfo>,
    records: Vec<CalendarRecord>,
    mail: Vec<todo_hub_mail::Shown>,
}

pub fn load(store: &Store) -> anyhow::Result<Kept> {
    let mail = crate::mail::finds(store)?;
    let linked = store.calendar_uids()?;
    let mail = todo_hub_mail::shown(&mail.finds, &mail.choices)
        .into_iter()
        // An invitation that a linked calendar has is shown from there.
        .filter(|s| s.find.kind != todo_hub_mail::Kind::Invite || !linked.contains(&s.key))
        .collect();
    Ok(Kept {
        calendars: store.calendars()?,
        records: store.calendar_records()?,
        mail,
    })
}

/// What shows between `from` and `to`, both included, in the order of days and times. Needs no
/// database, and stops after [`EXPAND_FOR`] whatever the rules ask.
pub fn appointments(kept: &Kept, from: Date, to: Date, zone: &TimeZone) -> Vec<Appointment> {
    let started = Instant::now();
    let mut found = Vec::new();
    // A page shows an appointment on each of its days, so days are what is counted.
    let mut shown = 0;
    'events: for event in &kept.records {
        let Some(calendar) = kept.calendars.iter().find(|c| c.id == event.calendar_id) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Record>(&event.record) else {
            continue;
        };
        for what in occurrences(&record, from, to, zone) {
            let days = what.first.max(from).until(what.last.min(to));
            shown += days.map_or(1, |span| span.get_days().max(0) as usize + 1);
            if shown > MAX_SHOWN {
                break 'events;
            }
            found.push(Appointment {
                calendar: calendar.name.clone(),
                color: calendar.color,
                mail: None,
                key: if event.uid.is_empty() {
                    what.title.clone()
                } else {
                    event.uid.clone()
                },
                what,
            });
        }
        if started.elapsed() >= EXPAND_FOR {
            tracing::warn!("too many repeats: some appointments are left off this page");
            break;
        }
    }
    from_mail(&kept.mail, from, to, zone, &mut found);
    found.sort_by(|a, b| {
        (a.what.first, a.what.start, &a.what.title).cmp(&(
            b.what.first,
            b.what.start,
            &b.what.title,
        ))
    });
    found
}

/// Adds what mail gave, within limits of its own, so that no mail can push a calendar's
/// appointments off a page. One that is in a calendar already is left out.
fn from_mail(
    mail: &[todo_hub_mail::Shown],
    from: Date,
    to: Date,
    zone: &TimeZone,
    found: &mut Vec<Appointment>,
) {
    let started = Instant::now();
    let key = |what: &Occurrence| (what.first, what.start, what.title.to_lowercase());
    let calendars: HashSet<_> = found.iter().map(|a| key(&a.what)).collect();
    let mut shown = 0;
    for item in mail {
        for what in occurrences(&item.record, from, to, zone) {
            let days = what.first.max(from).until(what.last.min(to));
            shown += days.map_or(1, |span| span.get_days().max(0) as usize + 1);
            if shown > MAX_SHOWN_MAIL {
                return;
            }
            if calendars.contains(&key(&what)) {
                continue;
            }
            found.push(Appointment {
                what,
                calendar: "From email".to_owned(),
                color: 0,
                mail: Some(item.find.from_words().to_owned()),
                key: item.key.clone(),
            });
        }
        if started.elapsed() >= EXPAND_FOR_MAIL {
            tracing::warn!("too many repeats: some appointments from mail are left off this page");
            return;
        }
    }
}
