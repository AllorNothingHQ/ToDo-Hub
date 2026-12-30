//! Fetching the linked calendar accounts, and placing what was fetched on days. See
//! docs/calendars.md.

use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use todo_hub_calendars::{
    Client, Error, Fetched, Found, Known, Occurrence, Read, Record, fetch, look, occurrences,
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
/// The time one page spends on placing appointments, at most.
const EXPAND_FOR: Duration = Duration::from_secs(2);
const ADDRESS_LIMIT: usize = 254;
const PASSWORD_LIMIT: usize = 200;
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
                    record: event
                        .record
                        .and_then(|record| serde_json::to_string(&record).ok()),
                })
                .collect(),
        })
        .collect()
}

fn known(store: &Store, account: &str) -> anyhow::Result<Vec<Known>> {
    Ok(store
        .known_calendars(account)?
        .into_iter()
        .map(|calendar| Known {
            href: calendar.href,
            marker: calendar.marker,
            events: calendar.events,
            records: Default::default(),
        })
        .collect())
}

/// Which accounts are being read right now. Each has a thread of its own, so that a slow one
/// holds up no other.
#[derive(Default)]
pub(crate) struct Fetching {
    busy: Mutex<HashSet<String>>,
    done: Condvar,
}

impl Fetching {
    pub(crate) fn reads(&self, account: &str) -> bool {
        lock(&self.busy).contains(account)
    }

    fn wait(&self, accounts: &[String], limit: Duration) {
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
struct Turn<'a>(&'a Fetching, String);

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
                self.start_fetch(account.clone());
                account.id.clone()
            })
            .collect();
        if all {
            self.fetching.wait(&started, WAIT);
        }
        Ok(())
    }

    /// Reads one account on a thread of its own, unless it is being read already.
    fn start_fetch(self: &Arc<Self>, account: CalendarAccount) {
        if !lock(&self.fetching.busy).insert(account.id.clone()) {
            return;
        }
        let app = self.clone();
        std::thread::spawn(move || {
            let _turn = Turn(&app.fetching, account.id.clone());
            if let Err(error) = app.fetch_account(&account) {
                tracing::error!(error = %format!("{error:#}"), "calendars were not fetched");
            }
        });
    }

    fn fetch_account(&self, account: &CalendarAccount) -> anyhow::Result<()> {
        let Ok(password) = self.sealer.open(&account.sealed, &owner(&account.id)) else {
            self.store()
                .calendar_problem(&account.id, NOT_OPENED, true)?;
            return Ok(());
        };
        let known = known(&self.store(), &account.id)?;
        let client = Client::new(self.calendars.clone(), &account.address, &password);
        // The database is free while Apple is asked.
        match fetch(&client, &known) {
            Ok(found) => self.take(&account.id, found)?,
            Err(error) => self.failed(&account.id, &error)?,
        }
        Ok(())
    }

    /// Keeps what a fetch found, also if it broke off on the way.
    fn take(&self, account: &str, found: Found) -> anyhow::Result<()> {
        let kept = kept(found.calendars);
        let applied = {
            let store = self.store();
            match found.stopped {
                None => store.apply_fetch(account, &kept),
                Some(_) => store.apply_partial_fetch(account, &kept),
            }
        };
        match applied {
            Ok(()) => {}
            Err(todo_hub_store::Error::TooLarge) => {
                self.store().calendar_problem(account, NOT_KEPT, false)?;
            }
            Err(error) => return Err(error.into()),
        }
        if let Some(error) = found.stopped {
            self.failed(account, &error)?;
        }
        Ok(())
    }

    fn failed(&self, account: &str, error: &Error) -> anyhow::Result<()> {
        tracing::warn!(%error, "a calendar account was not fetched");
        self.store()
            .calendar_problem(account, &error.to_string(), *error == Error::Refused)?;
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
        self.keep_account("apple", address, &password, found)
    }

    /// Saves an account whose access works, then reads its calendars.
    pub(crate) fn keep_account(
        self: &Arc<Self>,
        source: &str,
        address: &str,
        secret: &str,
        calendars: Vec<Fetched>,
    ) -> Result<(), String> {
        let failed = |error: &dyn std::fmt::Display| {
            tracing::error!(%error, "an account was not added");
            "Something went wrong. The log says what.".to_owned()
        };
        let account = {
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
            store
                .calendar_accounts()
                .map_err(|e| failed(&e))?
                .into_iter()
                .find(|a| a.id == id)
        };
        if let Some(account) = account {
            let id = account.id.clone();
            self.start_fetch(account);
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
    pub color: i64,
}

/// What is kept of the calendars that show, read from the database at once.
pub struct Kept {
    calendars: Vec<CalendarInfo>,
    records: Vec<CalendarRecord>,
}

pub fn load(store: &Store) -> anyhow::Result<Kept> {
    Ok(Kept {
        calendars: store.calendars()?,
        records: store.calendar_records()?,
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
                what,
                calendar: calendar.name.clone(),
                color: calendar.color,
            });
        }
        if started.elapsed() >= EXPAND_FOR {
            tracing::warn!("too many repeats: some appointments are left off this page");
            break;
        }
    }
    found.sort_by(|a, b| {
        (a.what.first, a.what.start, &a.what.title).cmp(&(
            b.what.first,
            b.what.start,
            &b.what.title,
        ))
    });
    found
}
