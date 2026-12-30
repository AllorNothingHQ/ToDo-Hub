//! Fetching the linked calendar accounts, and placing what was fetched on days. See
//! docs/calendars.md.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use todo_hub_calendars::{Client, Error, Fetched, Known, Occurrence, Record, fetch, occurrences};
use todo_hub_store::{CalendarAccount, FetchedCalendar, FetchedEvent, MAX_ACCOUNTS, Store};

use crate::App;

/// How old a fetch may be before the next one.
const EVERY_MS: i64 = 15 * 60 * 1000;
/// How often it is looked whether one is due.
const LOOK: Duration = Duration::from_secs(30);
/// Appointments shown on one page, at most.
const MAX_SHOWN: usize = 5000;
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
            unchanged: calendar.unchanged,
            present: calendar.present,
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
        })
        .collect())
}

impl App {
    /// The server a connected app syncs with.
    pub(crate) fn server_address(&self) -> Option<String> {
        self.desktop.as_ref()?.link.status().server
    }

    /// Reads this computer's own accounts: those that are due, or all of them. Blocks.
    pub fn fetch_calendars(&self, all: bool) -> anyhow::Result<()> {
        let _one = self.fetching.lock().unwrap_or_else(PoisonError::into_inner);
        let now = jiff::Timestamp::now().as_millisecond();
        let accounts = self.store().calendar_accounts()?;
        let due = |a: &&CalendarAccount| {
            let old = a
                .fetched_at
                .is_none_or(|at| now.saturating_sub(at) >= EVERY_MS || at > now);
            !a.server && !a.paused && (all || old)
        };
        for account in accounts.iter().filter(due) {
            self.fetch_account(account)?;
        }
        Ok(())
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
            Ok(found) => {
                let store = self.store();
                match store.apply_fetch(&account.id, &kept(found)) {
                    Ok(()) => {}
                    Err(todo_hub_store::Error::TooLarge) => {
                        store.calendar_problem(&account.id, NOT_KEPT, false)?;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) => {
                tracing::warn!(%error, "a calendar account was not fetched");
                self.store().calendar_problem(
                    &account.id,
                    &error.to_string(),
                    error == Error::Refused,
                )?;
            }
        }
        Ok(())
    }

    /// Adds an account after Apple took the password. Blocks. The error is for the person.
    pub(crate) fn add_apple_account(&self, address: &str, password: &str) -> Result<(), String> {
        let failed = |error: &dyn std::fmt::Display| {
            tracing::error!(%error, "an account was not added");
            "Something went wrong. The log says what.".to_owned()
        };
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
        let _one = self.fetching.lock().unwrap_or_else(PoisonError::into_inner);
        let (id, others) = {
            let store = self.store();
            let id = store.calendar_account_id(address).map_err(|e| failed(&e))?;
            let accounts = store.calendar_accounts().map_err(|e| failed(&e))?;
            let others = accounts.iter().filter(|a| a.id != id).count();
            (id, others)
        };
        if others >= MAX_ACCOUNTS {
            return Err(format!("ToDo-Hub links at most {MAX_ACCOUNTS} accounts."));
        }
        let client = Client::new(self.calendars.clone(), address, &password);
        let found = fetch(&client, &[]).map_err(|error| error.to_string())?;
        let sealed = self
            .sealer
            .seal(&password, &owner(&id))
            .map_err(|e| failed(&e))?;
        let store = self.store();
        store
            .save_calendar_account(&id, "apple", address, &sealed)
            .map_err(|e| failed(&e))?;
        match store.apply_fetch(&id, &kept(found)) {
            Ok(()) => Ok(()),
            Err(todo_hub_store::Error::TooLarge) => {
                store.remove_calendar_account(&id).map_err(|e| failed(&e))?;
                Err(NOT_KEPT.to_owned())
            }
            Err(error) => Err(failed(&error)),
        }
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

/// What shows between `from` and `to`, both included, in the order of days and times.
pub fn appointments(
    store: &Store,
    from: Date,
    to: Date,
    zone: &TimeZone,
) -> anyhow::Result<Vec<Appointment>> {
    let calendars = store.calendars()?;
    let mut found = Vec::new();
    for event in store.calendar_records()? {
        let Some(calendar) = calendars.iter().find(|c| c.id == event.calendar_id) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Record>(&event.record) else {
            continue;
        };
        found.extend(
            occurrences(&record, from, to, zone)
                .into_iter()
                .map(|what| Appointment {
                    what,
                    calendar: calendar.name.clone(),
                    color: calendar.color,
                }),
        );
        if found.len() >= MAX_SHOWN {
            break;
        }
    }
    found.truncate(MAX_SHOWN);
    found.sort_by(|a, b| {
        (a.what.first, a.what.start, &a.what.title).cmp(&(
            b.what.first,
            b.what.start,
            &b.what.title,
        ))
    });
    Ok(found)
}
