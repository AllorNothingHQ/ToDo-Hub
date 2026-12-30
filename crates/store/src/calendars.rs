//! Calendar accounts and what was fetched from them. None of it goes into the change log, so that
//! removing an account removes its appointments for good. Only which calendars show, and their
//! colors, are synced like other items. See docs/calendars.md.

use std::collections::{HashMap, HashSet};

use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::mail::{MailAccount, MailFind, drop_mirrored, mirror};
use crate::{Error, Result, Store, now_ms, write};

/// The colors a calendar can have, numbered from 1.
pub const CALENDAR_COLORS: i64 = 6;
pub const MAX_ACCOUNTS: usize = 10;
const MAX_CALENDARS: usize = 500;
const MAX_EVENTS: i64 = 20_000;
const MAX_RECORD: usize = 64 * 1024;
/// All kept events together, so that a connected PC can take them in one answer.
const MAX_BYTES: i64 = 12 * 1024 * 1024;
const REV: &str = "calendar_rev";
const MIRRORED: &str = "calendar_mirrored_rev";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarAccount {
    pub id: String,
    /// The kind of account: `apple` or `google`.
    pub source: String,
    pub address: String,
    /// Fetched by the connected server, not here.
    #[serde(default, skip_serializing)]
    pub server: bool,
    /// Never leaves this computer.
    #[serde(default, skip_serializing, skip_deserializing)]
    pub sealed: String,
    #[serde(default)]
    pub problem: String,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing)]
    pub fetched_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarInfo {
    pub id: String,
    pub account_id: String,
    pub name: String,
    #[serde(default, skip_serializing)]
    pub shown: bool,
    #[serde(default, skip_serializing)]
    pub color: i64,
}

/// One kept event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarRecord {
    pub calendar_id: String,
    pub href: String,
    pub record: String,
    /// The event's iCalendar UID. Older servers leave it out.
    #[serde(default)]
    pub uid: String,
}

/// How far a fetch read one calendar, which says what may be removed from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// Not looked into: nothing of it changes.
    Nothing,
    /// The whole calendar: what is not in `present` is gone.
    All,
    /// What changed since the marker: what is in `removed` is gone.
    Changes,
    /// Some of it: nothing is gone, and the old marker stays.
    Part,
}

/// What a fetch found in one calendar.
#[derive(Debug, Clone)]
pub struct FetchedCalendar {
    pub href: String,
    pub name: String,
    pub marker: Option<String>,
    pub read: Read,
    pub present: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<FetchedEvent>,
}

#[derive(Debug, Clone)]
pub struct FetchedEvent {
    pub href: String,
    pub etag: String,
    pub uid: String,
    pub record: Option<String>,
}

/// What a calendar already holds, for the next fetch.
#[derive(Debug, Clone)]
pub struct KnownCalendar {
    pub href: String,
    pub marker: Option<String>,
    pub events: HashMap<String, String>,
    /// What is kept of each event that shows something.
    pub records: HashMap<String, String>,
}

/// All a server hands to a connected PC. No password is in it.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct CalendarSnapshot {
    pub rev: String,
    pub accounts: Vec<CalendarAccount>,
    pub calendars: Vec<CalendarInfo>,
    pub events: Vec<CalendarRecord>,
    /// Mailboxes and what was found in them. Older servers leave them out.
    #[serde(default)]
    pub mail_accounts: Vec<MailAccount>,
    #[serde(default)]
    pub mail_finds: Vec<MailFind>,
}

/// What each sync answer says about calendars.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CalendarState {
    /// Differs from the PC's copy: fetch the snapshot.
    pub rev: String,
    /// When each account was last fetched.
    pub fetched: Vec<(String, i64)>,
}

fn calendar_id(account: &str, href: &str) -> String {
    let key = format!("{account}\0{href}");
    Uuid::new_v5(&Uuid::NAMESPACE_URL, key.as_bytes()).to_string()
}

pub(crate) fn changed(tx: &Transaction<'_>) -> Result<()> {
    set(tx, REV, &Uuid::now_v7().to_string())
}

fn set(tx: &Transaction<'_>, name: &str, value: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO settings (name, value) VALUES (?1, ?2)
         ON CONFLICT (name) DO UPDATE SET value = ?2",
        [name, value],
    )?;
    Ok(())
}

fn delete_calendar(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute("DELETE FROM calendar_events WHERE calendar_id = ?1", [id])?;
    tx.execute("DELETE FROM calendars WHERE id = ?1", [id])?;
    Ok(())
}

fn delete_account(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute(
        "DELETE FROM calendar_events WHERE calendar_id IN
         (SELECT id FROM calendars WHERE account_id = ?1)",
        [id],
    )?;
    tx.execute("DELETE FROM calendars WHERE account_id = ?1", [id])?;
    tx.execute("DELETE FROM calendar_accounts WHERE id = ?1", [id])?;
    Ok(())
}

/// Keeps what a fetch of one account found. Does nothing if the account is gone. `whole`: every
/// calendar of the account is in `found`, so one that is missing is gone.
fn keep(tx: &Transaction<'_>, account: &str, found: &[FetchedCalendar], whole: bool) -> Result<()> {
    let there = tx.execute(
        "UPDATE calendar_accounts SET fetched_at = CASE WHEN ?3 THEN ?2 ELSE fetched_at END
             WHERE id = ?1 AND server = 0",
        params![account, now_ms(), whole],
    )?;
    if there == 0 {
        return Ok(());
    }
    let mut differs = tx.execute(
        "UPDATE calendar_accounts SET problem = '', paused = 0
             WHERE id = ?1 AND (problem <> '' OR paused)",
        [account],
    )? > 0;
    let ids: HashSet<String> = found
        .iter()
        .map(|c| calendar_id(account, &c.href))
        .collect();
    let old: Vec<String> = tx
        .prepare("SELECT id FROM calendars WHERE account_id = ?1")?
        .query_map([account], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in old.iter().filter(|id| whole && !ids.contains(*id)) {
        delete_calendar(tx, id)?;
        differs = true;
    }
    for calendar in found {
        let id = calendar_id(account, &calendar.href);
        differs |= tx.execute(
            "INSERT INTO calendars (id, account_id, href, name)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (id) DO UPDATE SET name = ?4 WHERE name <> ?4",
            params![id, account, calendar.href, calendar.name],
        )? > 0;
        if calendar.read == Read::Nothing {
            continue;
        }
        if calendar.read != Read::Part {
            tx.execute(
                "UPDATE calendars SET marker = ?2 WHERE id = ?1",
                params![id, calendar.marker],
            )?;
        }
        let gone: Vec<String> = match calendar.read {
            Read::All => {
                let present: HashSet<&str> = calendar.present.iter().map(String::as_str).collect();
                let kept: Vec<String> = tx
                    .prepare("SELECT href FROM calendar_events WHERE calendar_id = ?1")?
                    .query_map([&id], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                kept.into_iter()
                    .filter(|href| !present.contains(href.as_str()))
                    .collect()
            }
            Read::Changes => calendar.removed.clone(),
            Read::Nothing | Read::Part => Vec::new(),
        };
        for href in &gone {
            differs |= tx.execute(
                "DELETE FROM calendar_events WHERE calendar_id = ?1 AND href = ?2",
                [&id, href],
            )? > 0;
        }
        for event in &calendar.changed {
            let record = event
                .record
                .as_deref()
                .filter(|record| record.len() <= MAX_RECORD)
                .unwrap_or_default();
            let same: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM calendar_events
                     WHERE calendar_id = ?1 AND href = ?2 AND record = ?3)",
                params![id, event.href, record],
                |row| row.get(0),
            )?;
            differs |= !same;
            tx.execute(
                "INSERT INTO calendar_events (calendar_id, href, etag, record, uid)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (calendar_id, href)
                     DO UPDATE SET etag = ?3, record = ?4, uid = ?5",
                params![id, event.href, event.etag, record, event.uid],
            )?;
        }
    }
    let (events, bytes): (i64, i64) = tx.query_row(
        "SELECT COUNT(*), IFNULL(SUM(length(CAST(record AS BLOB)) + length(CAST(href AS BLOB))), 0) FROM calendar_events",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if events > MAX_EVENTS || bytes > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    if differs {
        changed(tx)?;
    }
    Ok(())
}

fn save_account(
    tx: &Transaction<'_>,
    id: &str,
    source: &str,
    address: &str,
    sealed: &str,
) -> Result<()> {
    tx.execute(
        "INSERT INTO calendar_accounts (id, source, address, sealed) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (id) DO UPDATE SET address = ?3, sealed = ?4, problem = '', paused = 0",
        params![id, source, address, sealed],
    )?;
    changed(tx)
}

impl Store {
    pub fn calendar_accounts(&self) -> Result<Vec<CalendarAccount>> {
        let mut query = self.db.prepare(
            "SELECT id, source, address, server, sealed, problem, paused, fetched_at
             FROM calendar_accounts ORDER BY server DESC, lower(address), id",
        )?;
        let found = query.query_map([], |row| {
            Ok(CalendarAccount {
                id: row.get(0)?,
                source: row.get(1)?,
                address: row.get(2)?,
                server: row.get(3)?,
                sealed: row.get(4)?,
                problem: row.get(5)?,
                paused: row.get(6)?,
                fetched_at: row.get(7)?,
            })
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// The id of this computer's own account of that kind and address, or a new one.
    pub fn calendar_account_id(&self, source: &str, address: &str) -> Result<String> {
        let known: Option<String> = self
            .db
            .query_row(
                "SELECT id FROM calendar_accounts
                 WHERE server = 0 AND source = ?1 AND lower(address) = lower(?2)",
                [source, address],
                |row| row.get(0),
            )
            .optional()?;
        Ok(known.unwrap_or_else(|| Uuid::now_v7().to_string()))
    }

    /// Adds an account, or gives an existing one a new password.
    pub fn save_calendar_account(
        &self,
        id: &str,
        source: &str,
        address: &str,
        sealed: &str,
    ) -> Result<()> {
        let tx = self.transaction()?;
        save_account(&tx, id, source, address, sealed)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds an account with what its first fetch found, both or nothing.
    pub fn add_calendar_account(
        &self,
        id: &str,
        source: &str,
        address: &str,
        sealed: &str,
        found: &[FetchedCalendar],
    ) -> Result<()> {
        let tx = self.transaction()?;
        save_account(&tx, id, source, address, sealed)?;
        keep(&tx, id, found, true)?;
        tx.commit()?;
        Ok(())
    }

    /// Removes this computer's own account with everything fetched from it.
    pub fn remove_calendar_account(&self, id: &str) -> Result<()> {
        let tx = self.transaction()?;
        let own: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM calendar_accounts WHERE id = ?1 AND server = 0)",
            [id],
            |row| row.get(0),
        )?;
        if !own {
            return Ok(());
        }
        delete_account(&tx, id)?;
        changed(&tx)?;
        tx.commit()?;
        self.scrub();
        Ok(())
    }

    /// Takes removed data out of the write-ahead file too. Deleted pages are zeroed already.
    pub(crate) fn scrub(&self) {
        // Another connection in the middle of a read only delays it to the next checkpoint.
        let _ = self
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    }

    pub fn known_calendars(&self, account: &str) -> Result<Vec<KnownCalendar>> {
        let mut query = self.db.prepare(
            "SELECT id, href, marker FROM calendars WHERE account_id = ?1 ORDER BY href",
        )?;
        let calendars: Vec<(String, String, Option<String>)> = query
            .query_map([account], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut events = self
            .db
            .prepare("SELECT href, etag, record FROM calendar_events WHERE calendar_id = ?1")?;
        calendars
            .into_iter()
            .map(|(id, href, marker)| {
                let rows: Vec<(String, String, String)> = events
                    .query_map([&id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                let records = rows
                    .iter()
                    .filter(|(_, _, record)| !record.is_empty())
                    .map(|(href, _, record)| (href.clone(), record.clone()))
                    .collect();
                Ok(KnownCalendar {
                    href,
                    marker,
                    events: rows
                        .into_iter()
                        .map(|(href, etag, _)| (href, etag))
                        .collect(),
                    records,
                })
            })
            .collect()
    }

    /// Keeps what a fetch of one account found. Does nothing if the account is gone.
    pub fn apply_fetch(&self, account: &str, found: &[FetchedCalendar]) -> Result<()> {
        let tx = self.transaction()?;
        keep(&tx, account, found, true)?;
        tx.commit()?;
        Ok(())
    }

    /// Keeps what a fetch that stopped on the way had read. No calendar is removed by it.
    pub fn apply_partial_fetch(&self, account: &str, found: &[FetchedCalendar]) -> Result<()> {
        let tx = self.transaction()?;
        keep(&tx, account, found, false)?;
        tx.commit()?;
        Ok(())
    }

    /// A new sealed secret for this computer's own account.
    pub fn set_calendar_secret(&self, account: &str, sealed: &str) -> Result<()> {
        self.db.execute(
            "UPDATE calendar_accounts SET sealed = ?2 WHERE id = ?1 AND server = 0",
            params![account, sealed],
        )?;
        Ok(())
    }

    /// Why the latest fetch of an account did not work. `pause`: the password was refused.
    pub fn calendar_problem(&self, account: &str, problem: &str, pause: bool) -> Result<()> {
        let tx = self.transaction()?;
        let differs = tx.execute(
            "UPDATE calendar_accounts SET problem = ?2, paused = ?3
             WHERE id = ?1 AND server = 0 AND (problem <> ?2 OR paused <> ?3)",
            params![account, problem, pause],
        )? > 0;
        // Tried, so the next try waits its turn.
        tx.execute(
            "UPDATE calendar_accounts SET fetched_at = ?2 WHERE id = ?1 AND server = 0",
            params![account, now_ms()],
        )?;
        if differs {
            changed(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Every calendar, with whether it shows and its color.
    pub fn calendars(&self) -> Result<Vec<CalendarInfo>> {
        let mut query = self.db.prepare(
            "SELECT c.id, c.account_id, c.name, IFNULL(k.shown, 1), IFNULL(k.color, 0)
             FROM calendars c
             JOIN calendar_accounts a ON a.id = c.account_id
             LEFT JOIN calendar_choices k ON k.id = c.id
             ORDER BY a.server DESC, lower(a.address), a.id, lower(c.name), c.id",
        )?;
        let found = query.query_map([], |row| {
            Ok(CalendarInfo {
                id: row.get(0)?,
                account_id: row.get(1)?,
                name: row.get(2)?,
                shown: row.get(3)?,
                color: row.get(4)?,
            })
        })?;
        let mut all: Vec<CalendarInfo> = found.collect::<rusqlite::Result<_>>()?;
        for (place, calendar) in all.iter_mut().enumerate() {
            if !(1..=CALENDAR_COLORS).contains(&calendar.color) {
                calendar.color = place as i64 % CALENDAR_COLORS + 1;
            }
        }
        Ok(all)
    }

    pub fn set_calendar_choice(&self, calendar: &str, shown: bool, color: i64) -> Result<()> {
        if !self.calendars()?.iter().any(|c| c.id == calendar) {
            return Ok(());
        }
        let tx = self.transaction()?;
        write(
            &tx,
            &self.device,
            "calendar_choices",
            calendar,
            &[
                ("shown", Value::Integer(shown.into())),
                ("color", Value::Integer(color.clamp(1, CALENDAR_COLORS))),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The events of the calendars that show.
    pub fn calendar_records(&self) -> Result<Vec<CalendarRecord>> {
        let mut query = self.db.prepare(
            "SELECT e.calendar_id, e.href, e.record, e.uid FROM calendar_events e
             LEFT JOIN calendar_choices k ON k.id = e.calendar_id
             WHERE e.record <> '' AND IFNULL(k.shown, 1) <> 0",
        )?;
        let found = query.query_map([], |row| {
            Ok(CalendarRecord {
                calendar_id: row.get(0)?,
                href: row.get(1)?,
                record: row.get(2)?,
                uid: row.get(3)?,
            })
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// Changes whenever accounts, calendars or events do.
    pub fn calendar_rev(&self) -> Result<String> {
        Ok(self.setting(REV)?.unwrap_or_default())
    }

    pub fn calendar_state(&self) -> Result<CalendarState> {
        Ok(CalendarState {
            rev: self.calendar_rev()?,
            fetched: self
                .calendar_accounts()?
                .into_iter()
                .filter(|a| !a.server)
                .filter_map(|a| Some((a.id, a.fetched_at?)))
                .chain(
                    self.mail_accounts()?
                        .into_iter()
                        .filter(|a| !a.server)
                        .filter_map(|a| Some((a.id, a.checked_at?))),
                )
                .collect(),
        })
    }

    /// The server's side: this computer's own accounts and what was fetched from them.
    pub fn calendar_snapshot(&self) -> Result<CalendarSnapshot> {
        let tx = self.transaction()?;
        let rev = self.calendar_rev()?;
        let accounts: Vec<CalendarAccount> = self
            .calendar_accounts()?
            .into_iter()
            .filter(|a| !a.server)
            .collect();
        let own: HashSet<&str> = accounts.iter().map(|a| a.id.as_str()).collect();
        let calendars: Vec<CalendarInfo> = self
            .calendars()?
            .into_iter()
            .filter(|c| own.contains(c.account_id.as_str()))
            .collect();
        let ids: HashSet<&str> = calendars.iter().map(|c| c.id.as_str()).collect();
        let events = tx
            .prepare(
                "SELECT calendar_id, href, record, uid FROM calendar_events WHERE record <> ''",
            )?
            .query_map([], |row| {
                Ok(CalendarRecord {
                    calendar_id: row.get(0)?,
                    href: row.get(1)?,
                    record: row.get(2)?,
                    uid: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|e| ids.contains(e.calendar_id.as_str()))
            .collect();
        let mail_accounts: Vec<MailAccount> = self
            .mail_accounts()?
            .into_iter()
            .filter(|a| !a.server)
            .collect();
        let mail_finds = self
            .mail_finds()?
            .into_iter()
            .filter(|f| mail_accounts.iter().any(|a| a.id == f.account_id))
            .collect();
        Ok(CalendarSnapshot {
            rev,
            accounts,
            calendars,
            events,
            mail_accounts,
            mail_finds,
        })
    }

    /// The server's copy as it was last taken over.
    pub fn mirrored_rev(&self) -> Result<Option<String>> {
        self.setting(MIRRORED)
    }

    /// The PC's side: replaces the copy of the server's calendars. An own account that the
    /// server has too is removed with its password, so that it is fetched once.
    pub fn apply_calendar_snapshot(&self, snapshot: &CalendarSnapshot) -> Result<()> {
        if snapshot.accounts.len() > MAX_ACCOUNTS
            || snapshot.calendars.len() > MAX_CALENDARS
            || snapshot.events.len() > MAX_EVENTS as usize
        {
            return Err(Error::TooLarge);
        }
        let tx = self.transaction()?;
        let theirs: Vec<String> = tx
            .prepare("SELECT id FROM calendar_accounts WHERE server = 1")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in theirs {
            delete_account(&tx, &id)?;
        }
        for account in &snapshot.accounts {
            let twins: Vec<String> = tx
                .prepare(
                    "SELECT id FROM calendar_accounts
                     WHERE id = ?1
                        OR (server = 0 AND source = ?2 AND lower(address) = lower(?3))",
                )?
                .query_map([&account.id, &account.source, &account.address], |row| {
                    row.get(0)
                })?
                .collect::<rusqlite::Result<_>>()?;
            for id in twins {
                delete_account(&tx, &id)?;
            }
            tx.execute(
                "INSERT INTO calendar_accounts (id, source, address, server, problem, paused)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5)",
                params![
                    account.id,
                    account.source,
                    account.address,
                    account.problem,
                    account.paused
                ],
            )?;
        }
        for calendar in &snapshot.calendars {
            tx.execute(
                "INSERT OR REPLACE INTO calendars (id, account_id, name) VALUES (?1, ?2, ?3)",
                params![calendar.id, calendar.account_id, calendar.name],
            )?;
        }
        for event in snapshot
            .events
            .iter()
            .filter(|e| e.record.len() <= MAX_RECORD)
        {
            tx.execute(
                "INSERT OR REPLACE INTO calendar_events (calendar_id, href, etag, record, uid)
                 VALUES (?1, ?2, '', ?3, ?4)",
                params![event.calendar_id, event.href, event.record, event.uid],
            )?;
        }
        mirror(&tx, &snapshot.mail_accounts, &snapshot.mail_finds)?;
        set(&tx, MIRRORED, &snapshot.rev)?;
        changed(&tx)?;
        tx.commit()?;
        self.scrub();
        Ok(())
    }

    /// When the server last fetched its accounts, for the PC's screens.
    pub fn set_server_fetched(&self, fetched: &[(String, i64)]) -> Result<()> {
        for (id, at) in fetched {
            self.db.execute(
                "UPDATE calendar_accounts SET fetched_at = ?2 WHERE id = ?1 AND server = 1",
                params![id, at],
            )?;
            self.db.execute(
                "UPDATE mail_accounts SET checked_at = ?2 WHERE id = ?1 AND server = 1",
                params![id, at],
            )?;
        }
        Ok(())
    }

    /// On disconnecting: the server's calendars leave this computer.
    pub fn drop_server_calendars(&self) -> Result<()> {
        let tx = self.transaction()?;
        let theirs: Vec<String> = tx
            .prepare("SELECT id FROM calendar_accounts WHERE server = 1")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in &theirs {
            delete_account(&tx, id)?;
        }
        drop_mirrored(&tx)?;
        tx.execute("DELETE FROM settings WHERE name = ?1", [MIRRORED])?;
        changed(&tx)?;
        tx.commit()?;
        self.scrub();
        Ok(())
    }
}
