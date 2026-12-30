//! Reading the mailboxes, keeping what was found, and what of it shows. Nothing of a mail but the
//! sender, subject and message ID is kept, and none of those goes into the log. See docs/mail.md.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{catch_unwind, set_hook, take_hook};
use std::sync::{Arc, Once};
use std::time::Duration;

use jiff::tz::TimeZone;
use todo_hub_mail::{
    Choice, Cursor, Error, Find, KEPT, Session, Source, State, merge, read, read_folder, shown,
    still_coming,
};
use todo_hub_store::{MAX_MAILBOXES, MailAccount, MailChoice, MailCursor, MailFind, Store};

use crate::App;
use crate::calendars::Turn;

const EVERY_MS: i64 = 15 * 60 * 1000;
pub(crate) const DAYS_SETTING: &str = "mail_days";
pub(crate) const FOLDERS_SETTING: &str = "mail_folders";
pub(crate) const FIRST_DAYS: u32 = 90;
const MAX_FOLDERS: usize = 5;
const NOT_OPENED: &str =
    "The saved password cannot be read, because the key file changed. Add the mailbox again.";

fn owner(account: &str) -> String {
    format!("mail-account:{account}")
}

thread_local! {
    static READING: Cell<bool> = const { Cell::new(false) };
}

/// A mail that trips up the reader is passed over; it must not hold up the rest. What a panic
/// says could quote the mail, so it does not reach the log.
fn read_quietly(mail: &[u8], now: i64) -> Vec<Find> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let others = take_hook();
        set_hook(Box::new(move |info| {
            if READING.get() {
                tracing::warn!("a mail could not be read and was passed over");
            } else {
                others(info);
            }
        }));
    });
    READING.set(true);
    let found = catch_unwind(|| read(mail, now));
    READING.set(false);
    found.unwrap_or_default()
}

/// What a decision is bound to, the same on every computer.
fn mailbox_key(account: &MailAccount) -> String {
    format!("{}:{}", account.source, account.address.to_lowercase())
}

pub(crate) fn days(store: &Store) -> anyhow::Result<u32> {
    Ok(store
        .setting(DAYS_SETTING)?
        .and_then(|text| text.parse().ok())
        .filter(|days| (1..=3650).contains(days))
        .unwrap_or(FIRST_DAYS))
}

/// The folders to read, one per line; the inbox unless something else was written.
pub(crate) fn folders(store: &Store) -> anyhow::Result<Vec<String>> {
    let text = store.setting(FOLDERS_SETTING)?.unwrap_or_default();
    let mut folders: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|f| !f.is_empty() && f.len() <= 200 && f.bytes().all(|b| (0x20..0x7f).contains(&b)))
        .take(MAX_FOLDERS)
        .map(str::to_owned)
        .collect();
    if folders.is_empty() {
        folders.push("INBOX".to_owned());
    }
    Ok(folders)
}

/// Everything found, with what was decided about it.
pub(crate) struct Finds {
    pub finds: BTreeMap<String, Find>,
    pub choices: HashMap<String, Choice>,
}

fn choice(kept: MailChoice) -> Choice {
    Choice {
        added: kept.choice == "added",
        ignored: kept.choice == "ignored",
        title: kept.title,
        day: kept.day.and_then(|d| d.parse().ok()),
        time: kept.time.and_then(|t| t.parse().ok()),
    }
}

pub(crate) fn finds(store: &Store) -> anyhow::Result<Finds> {
    Ok(Finds {
        finds: store
            .mail_finds()?
            .into_iter()
            .filter_map(|f| Some((f.id, serde_json::from_str(&f.data).ok()?)))
            .collect(),
        choices: store
            .mail_choices()?
            .into_iter()
            .map(|(id, kept)| (id, choice(kept)))
            .collect(),
    })
}

/// Keeps what some mails of one folder gave. The rules run against what is kept now.
fn keep(
    store: &Store,
    account: &MailAccount,
    folder: &str,
    cursor: Cursor,
    found: Vec<Find>,
    today: jiff::civil::Date,
) -> anyhow::Result<()> {
    let mut mine: BTreeMap<String, Find> = if found.is_empty() {
        BTreeMap::new()
    } else {
        store
            .mail_finds()?
            .into_iter()
            .filter(|f| f.account_id == account.id)
            .filter_map(|f| Some((f.id, serde_json::from_str(&f.data).ok()?)))
            .collect()
    };
    let choices = if found.is_empty() {
        HashMap::new()
    } else {
        finds(store)?.choices
    };
    let mut changed = BTreeMap::new();
    for find in found {
        for (id, find) in merge(&mailbox_key(account), &mine, find, &choices, today) {
            mine.insert(id.clone(), find.clone());
            changed.insert(id, find);
        }
    }
    let rows = changed
        .into_iter()
        .map(|(id, find)| {
            Ok(MailFind {
                id,
                account_id: account.id.clone(),
                found_at: find.found_at,
                data: serde_json::to_string(&find)?,
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    // Past finds, the longest known first, make room. What was decided about them stays.
    let dropped = if mine.len() > KEPT {
        let mut past: Vec<(&String, &Find)> = mine
            .iter()
            .filter(|(_, f)| f.state != State::Cancelled && !still_coming(&f.record, today))
            .collect();
        past.sort_by_key(|(_, f)| f.found_at);
        past.into_iter()
            .take(mine.len() - KEPT)
            .map(|(id, _)| id.clone())
            .collect()
    } else {
        Vec::new()
    };
    let rows: Vec<MailFind> = rows
        .into_iter()
        .filter(|row| !dropped.contains(&row.id))
        .collect();
    let cursor = MailCursor {
        validity: cursor.validity,
        last_uid: cursor.last_uid,
        days: cursor.days,
        checked_at: cursor.checked_at,
    };
    store.keep_mail(&account.id, folder, cursor, &rows, &dropped)?;
    Ok(())
}

impl App {
    /// Starts the mailboxes that are due, or all of them, and returns which.
    pub(crate) fn start_mail(self: &Arc<Self>, all: bool) -> anyhow::Result<Vec<String>> {
        let now = jiff::Timestamp::now().as_millisecond();
        let accounts = self.store().mail_accounts()?;
        Ok(accounts
            .into_iter()
            .filter(|a| {
                let old = a
                    .checked_at
                    .is_none_or(|at| now.saturating_sub(at) >= EVERY_MS || at > now);
                !a.server && a.active && !a.paused && (all || old)
            })
            .map(|account| {
                self.start_mail_read(&account.id);
                account.id
            })
            .collect())
    }

    fn start_mail_read(self: &Arc<Self>, account: &str) {
        if !self.mailing.claim(account) {
            return;
        }
        let app = self.clone();
        let id = account.to_owned();
        std::thread::spawn(move || {
            let _turn = Turn(&app.mailing, id.clone());
            // Once more for each new password that came while it was reading.
            loop {
                let renewals = app.mailing.renewals(&id);
                if let Err(error) = app.read_mailbox(&id) {
                    tracing::error!(error = %format!("{error:#}"), "a mailbox was not read");
                }
                if renewals == app.mailing.renewals(&id) {
                    break;
                }
            }
        });
    }

    fn read_mailbox(&self, id: &str) -> anyhow::Result<()> {
        let renewals = self.mailing.renewals(id);
        let (account, days, folders, zone) = {
            let store = self.store();
            let Some(account) = store.mail_accounts()?.into_iter().find(|a| a.id == id) else {
                return Ok(());
            };
            (
                account,
                days(&store)?,
                folders(&store)?,
                crate::time_zone(&store)?,
            )
        };
        let Some(source) = Source::parse(&account.source) else {
            return Ok(());
        };
        if self.mailing.held(id) || !account.active {
            return Ok(());
        }
        // Nothing is written for a mailbox whose password changed or that was switched off.
        let current = || {
            let store = self.store();
            (self.mailing.renewals(id) == renewals).then_some(store)
        };
        let Ok(secret) = self.sealer.open(&account.sealed, &owner(id)) else {
            if let Some(store) = current() {
                store.mail_problem(id, NOT_OPENED, true)?;
            }
            return Ok(());
        };
        let result = self.read_folders(&account, source, &secret, days, &folders, &zone, renewals);
        let Some(store) = current() else {
            return Ok(());
        };
        match result? {
            Ok(()) => {
                self.mailing.release(id);
                store.mail_checked(id)?;
            }
            Err(error) => {
                let mut words = error.to_string();
                if error == Error::Busy {
                    let minutes = self.mailing.hold(id, 0).as_secs().div_ceil(60);
                    words = format!(
                        "The mail server is asking to wait. ToDo-Hub tries again in about {minutes} min."
                    );
                }
                tracing::warn!(error = %words, "a mailbox was not read");
                store.mail_problem(id, &words, error == Error::Refused)?;
            }
        }
        Ok(())
    }

    /// The outer error is this program's, the inner one the mail server's.
    #[allow(clippy::too_many_arguments)]
    fn read_folders(
        &self,
        account: &MailAccount,
        source: Source,
        secret: &str,
        days: u32,
        folders: &[String],
        zone: &TimeZone,
        renewals: u64,
    ) -> anyhow::Result<Result<(), Error>> {
        let mut session = match Session::open(source, &account.address, secret, &self.mail) {
            Ok(session) => session,
            Err(error) => return Ok(Err(error)),
        };
        let mut failed = None;
        let mut first = Ok(());
        for folder in folders {
            let known = self
                .store()
                .mail_cursor(&account.id, folder)?
                .map(|c| Cursor {
                    validity: c.validity,
                    last_uid: c.last_uid,
                    days: c.days,
                    checked_at: c.checked_at,
                });
            let now = jiff::Timestamp::now().as_millisecond();
            let today = crate::today(zone);
            let looked = read_folder(
                &mut session,
                folder,
                known,
                days,
                now,
                &mut |mails, cursor| {
                    // Read outside the lock: a mail may take a while.
                    // A mail that trips up the reader is passed over; it must not hold up the rest.
                    let found: Vec<Find> = mails
                        .iter()
                        .flat_map(|mail| read_quietly(mail, now))
                        .collect();
                    let store = self.store();
                    if self.mailing.renewals(&account.id) != renewals {
                        return false;
                    }
                    match keep(&store, account, folder, cursor, found, today) {
                        Ok(()) => true,
                        Err(error) => {
                            failed = Some(error);
                            false
                        }
                    }
                },
            );
            if let Some(error) = failed.take() {
                return Err(error);
            }
            match looked {
                Ok(()) => {}
                // A missing folder does not keep the others from being read.
                Err(Error::NoFolder) => first = Err(Error::NoFolder),
                Err(error) => return Ok(Err(error)),
            }
        }
        session.logout();
        Ok(first)
    }

    /// Adds a mailbox after the server took the password. Blocks. The error is for the person.
    pub(crate) fn add_mailbox(
        self: &Arc<Self>,
        source: &str,
        address: &str,
        password: &str,
    ) -> Result<(), String> {
        if self.server_address().is_some() {
            return Err(
                "This computer is connected to a server. Add the mailbox there.".to_owned(),
            );
        }
        let Some(kind) = Source::parse(source) else {
            return Err("Choose Google or Apple.".to_owned());
        };
        let address = address.trim();
        let plain = address.len() <= 254
            && address.contains('@')
            && address
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\');
        if !plain {
            return Err("Enter the email address of the mailbox.".to_owned());
        }
        // App passwords are often copied with spaces.
        let password: String = password.chars().filter(|c| !c.is_whitespace()).collect();
        if password.is_empty() || password.len() > 200 {
            return Err("Enter the app password.".to_owned());
        }
        Session::open(kind, address, &password, &self.mail)
            .map_err(|error| error.to_string())?
            .logout();
        let failed = |error: &dyn std::fmt::Display| {
            tracing::error!(%error, "a mailbox was not added");
            "Something went wrong. The log says what.".to_owned()
        };
        let id = {
            let store = self.store();
            let id = store
                .mail_account_id(source, address)
                .map_err(|e| failed(&e))?;
            let accounts = store.mail_accounts().map_err(|e| failed(&e))?;
            if accounts.iter().filter(|a| a.id != id).count() >= MAX_MAILBOXES {
                return Err(format!("ToDo-Hub links at most {MAX_MAILBOXES} mailboxes."));
            }
            let sealed = self
                .sealer
                .seal(&password, &owner(&id))
                .map_err(|e| failed(&e))?;
            store
                .save_mail_account(&id, source, address, &sealed)
                .map_err(|e| failed(&e))?;
            self.mailing.renewed(&id);
            id
        };
        self.start_mail_read(&id);
        self.mailing.wait(&[id], Duration::from_secs(20));
        Ok(())
    }

    /// Switches mail on for an Apple calendar account, with the password saved for it. Only a
    /// person's click comes here.
    pub(crate) fn mail_for_calendar_account(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let found = self
            .store()
            .calendar_accounts()
            .map_err(|_| "Something went wrong.".to_owned())?
            .into_iter()
            .find(|a| a.id == id && a.source == "apple" && !a.server);
        let Some(account) = found else {
            return Err("That account is not here any more.".to_owned());
        };
        let secret = self
            .sealer
            .open(&account.sealed, &format!("calendar-account:{id}"))
            .map_err(|_| NOT_OPENED.to_owned())?;
        self.add_mailbox("apple", &account.address, &secret)
    }

    /// Switches one mailbox on or off.
    pub(crate) fn set_mail_active(self: &Arc<Self>, id: &str, on: bool) -> anyhow::Result<()> {
        {
            let store = self.store();
            store.set_mail_active(id, on)?;
            self.mailing.renewed(id);
        }
        if on {
            self.start_mail_read(id);
        }
        Ok(())
    }

    /// The same decision for a find and for those that show as the same appointment.
    pub(crate) fn decide(&self, id: &str, decision: MailChoice) -> anyhow::Result<bool> {
        let store = self.store();
        let kept = finds(&store)?;
        if !kept.finds.contains_key(id) {
            return Ok(false);
        }
        let mut ids: HashSet<String> = shown(&kept.finds, &kept.choices)
            .into_iter()
            .find(|s| s.ids.iter().any(|i| i == id))
            .map(|s| s.ids.into_iter().collect())
            .unwrap_or_default();
        ids.insert(id.to_owned());
        store.set_mail_choice(&ids.into_iter().collect::<Vec<_>>(), &decision)?;
        Ok(true)
    }
}

/// Whether a find came on its own, without a click.
pub(crate) fn came_by_itself(find: &Find) -> bool {
    find.state == State::Shown
}
