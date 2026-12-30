//! Mailboxes and what was found in them. Like calendars, none of it goes into the change log, so
//! that removing a mailbox removes its appointments for good. Only what a person decided about a
//! find is synced, and that holds no words of a mail. See docs/mail.md.

use std::collections::HashMap;

use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::calendars::changed;
use crate::{Result, Store, now_ms, write};

pub const MAX_MAILBOXES: usize = 10;
/// Finds kept of one mailbox; the oldest go first.
const MAX_FINDS: i64 = 1000;
const MAX_FIND: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailAccount {
    pub id: String,
    /// `apple` or `google`.
    pub source: String,
    pub address: String,
    /// Read by the connected server, not here.
    #[serde(default, skip_serializing)]
    pub server: bool,
    /// Never leaves this computer.
    #[serde(default, skip_serializing, skip_deserializing)]
    pub sealed: String,
    /// Switched on.
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub problem: String,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, skip_serializing)]
    pub checked_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailFind {
    pub id: String,
    pub account_id: String,
    pub found_at: i64,
    /// What the mail crate keeps of it, as JSON.
    pub data: String,
}

/// How far one folder was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailCursor {
    pub validity: u32,
    pub last_uid: u32,
    pub days: u32,
    pub checked_at: i64,
}

/// What a person decided about a find.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailChoice {
    /// `added`, `ignored`, or empty.
    pub choice: String,
    pub title: Option<String>,
    pub day: Option<String>,
    pub time: Option<String>,
}

pub(crate) fn delete_mailbox(tx: &Transaction<'_>, id: &str) -> Result<()> {
    tx.execute("DELETE FROM mail_finds WHERE account_id = ?1", [id])?;
    tx.execute("DELETE FROM mail_folders WHERE account_id = ?1", [id])?;
    tx.execute("DELETE FROM mail_accounts WHERE id = ?1", [id])?;
    Ok(())
}

fn put_find(tx: &Transaction<'_>, find: &MailFind) -> Result<()> {
    if find.data.len() > MAX_FIND {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO mail_finds (id, account_id, found_at, data) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (id) DO UPDATE SET data = ?4",
        params![find.id, find.account_id, find.found_at, find.data],
    )?;
    Ok(())
}

/// The PC's side of a snapshot: the server's mailboxes replace the copy.
pub(crate) fn mirror(
    tx: &Transaction<'_>,
    accounts: &[MailAccount],
    finds: &[MailFind],
) -> Result<()> {
    drop_mirrored(tx)?;
    for account in accounts.iter().take(MAX_MAILBOXES) {
        // An own mailbox that the server reads too goes, with its password.
        let twins: Vec<String> = tx
            .prepare(
                "SELECT id FROM mail_accounts
                 WHERE id = ?1
                    OR (server = 0 AND ?4 AND source = ?2 AND lower(address) = lower(?3))",
            )?
            .query_map(
                params![account.id, account.source, account.address, account.active],
                |row| row.get(0),
            )?
            .collect::<rusqlite::Result<_>>()?;
        for id in twins {
            delete_mailbox(tx, &id)?;
        }
        tx.execute(
            "INSERT INTO mail_accounts (id, source, address, server, active, problem, paused)
             VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)",
            params![
                account.id,
                account.source,
                account.address,
                account.active,
                account.problem,
                account.paused
            ],
        )?;
    }
    for find in finds.iter().take(MAX_MAILBOXES * MAX_FINDS as usize) {
        put_find(tx, find)?;
    }
    Ok(())
}

pub(crate) fn drop_mirrored(tx: &Transaction<'_>) -> Result<()> {
    let theirs: Vec<String> = tx
        .prepare("SELECT id FROM mail_accounts WHERE server = 1")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in theirs {
        delete_mailbox(tx, &id)?;
    }
    Ok(())
}

impl Store {
    pub fn mail_accounts(&self) -> Result<Vec<MailAccount>> {
        let mut query = self.db.prepare(
            "SELECT id, source, address, server, sealed, active, problem, paused, checked_at
             FROM mail_accounts ORDER BY server DESC, lower(address), id",
        )?;
        let found = query.query_map([], |row| {
            Ok(MailAccount {
                id: row.get(0)?,
                source: row.get(1)?,
                address: row.get(2)?,
                server: row.get(3)?,
                sealed: row.get(4)?,
                active: row.get(5)?,
                problem: row.get(6)?,
                paused: row.get(7)?,
                checked_at: row.get(8)?,
            })
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// The id of this computer's own mailbox of that kind and address, or a new one.
    pub fn mail_account_id(&self, source: &str, address: &str) -> Result<String> {
        let known: Option<String> = self
            .db
            .query_row(
                "SELECT id FROM mail_accounts
                 WHERE server = 0 AND source = ?1 AND lower(address) = lower(?2)",
                [source, address],
                |row| row.get(0),
            )
            .optional()?;
        Ok(known.unwrap_or_else(|| Uuid::now_v7().to_string()))
    }

    /// Adds a mailbox, or gives an existing one a new password, and switches it on.
    pub fn save_mail_account(
        &self,
        id: &str,
        source: &str,
        address: &str,
        sealed: &str,
    ) -> Result<()> {
        let tx = self.transaction()?;
        tx.execute(
            "INSERT INTO mail_accounts (id, source, address, sealed) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE
             SET address = ?3, sealed = ?4, active = 1, problem = '', paused = 0",
            params![id, source, address, sealed],
        )?;
        changed(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_mail_active(&self, id: &str, active: bool) -> Result<()> {
        let tx = self.transaction()?;
        tx.execute(
            "UPDATE mail_accounts SET active = ?2, checked_at = NULL WHERE id = ?1 AND server = 0",
            params![id, active],
        )?;
        changed(&tx)?;
        tx.commit()?;
        Ok(())
    }

    /// Removes this computer's own mailbox with everything found in it.
    pub fn remove_mail_account(&self, id: &str) -> Result<()> {
        let tx = self.transaction()?;
        let own: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM mail_accounts WHERE id = ?1 AND server = 0)",
            [id],
            |row| row.get(0),
        )?;
        if !own {
            return Ok(());
        }
        delete_mailbox(&tx, id)?;
        changed(&tx)?;
        tx.commit()?;
        self.scrub();
        Ok(())
    }

    /// Why the latest look did not work. `pause`: the password was refused.
    pub fn mail_problem(&self, account: &str, problem: &str, pause: bool) -> Result<()> {
        let tx = self.transaction()?;
        let differs = tx.execute(
            "UPDATE mail_accounts SET problem = ?2, paused = ?3
             WHERE id = ?1 AND server = 0 AND (problem <> ?2 OR paused <> ?3)",
            params![account, problem, pause],
        )? > 0;
        tx.execute(
            "UPDATE mail_accounts SET checked_at = ?2 WHERE id = ?1 AND server = 0",
            params![account, now_ms()],
        )?;
        if differs {
            changed(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn mail_cursor(&self, account: &str, folder: &str) -> Result<Option<MailCursor>> {
        Ok(self
            .db
            .query_row(
                "SELECT validity, last_uid, days, checked_at FROM mail_folders
                 WHERE account_id = ?1 AND folder = ?2",
                [account, folder],
                |row| {
                    Ok(MailCursor {
                        validity: row.get(0)?,
                        last_uid: row.get(1)?,
                        days: row.get(2)?,
                        checked_at: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Keeps what some mails gave together with how far the folder was read, both or nothing.
    /// Does nothing if the mailbox is gone.
    pub fn keep_mail(
        &self,
        account: &str,
        folder: &str,
        cursor: MailCursor,
        finds: &[MailFind],
    ) -> Result<()> {
        let tx = self.transaction()?;
        let there = tx.execute(
            "UPDATE mail_accounts SET checked_at = ?2 WHERE id = ?1 AND server = 0",
            params![account, now_ms()],
        )?;
        if there == 0 {
            return Ok(());
        }
        tx.execute(
            "INSERT OR REPLACE INTO mail_folders
                 (account_id, folder, validity, last_uid, days, checked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                account,
                folder,
                cursor.validity,
                cursor.last_uid,
                cursor.days,
                cursor.checked_at
            ],
        )?;
        for find in finds.iter().filter(|f| f.account_id == account) {
            put_find(&tx, find)?;
        }
        tx.execute(
            "DELETE FROM mail_finds WHERE account_id = ?1 AND id NOT IN
             (SELECT id FROM mail_finds WHERE account_id = ?1
              ORDER BY found_at DESC, id LIMIT ?2)",
            params![account, MAX_FINDS],
        )?;
        if !finds.is_empty() {
            changed(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// A good look: the problem, if there was one, is over.
    pub fn mail_checked(&self, account: &str) -> Result<()> {
        let tx = self.transaction()?;
        let differs = tx.execute(
            "UPDATE mail_accounts SET problem = '', paused = 0
             WHERE id = ?1 AND server = 0 AND (problem <> '' OR paused)",
            [account],
        )? > 0;
        tx.execute(
            "UPDATE mail_accounts SET checked_at = ?2 WHERE id = ?1 AND server = 0",
            params![account, now_ms()],
        )?;
        if differs {
            changed(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets finds, to keep their number bounded.
    pub fn drop_mail_finds(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM mail_finds WHERE id = ?1", [id])?;
        }
        changed(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn mail_finds(&self) -> Result<Vec<MailFind>> {
        let mut query = self
            .db
            .prepare("SELECT id, account_id, found_at, data FROM mail_finds ORDER BY id")?;
        let found = query.query_map([], |row| {
            Ok(MailFind {
                id: row.get(0)?,
                account_id: row.get(1)?,
                found_at: row.get(2)?,
                data: row.get(3)?,
            })
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub fn mail_choices(&self) -> Result<HashMap<String, MailChoice>> {
        let mut query = self
            .db
            .prepare("SELECT id, choice, title, day, time FROM mail_choices")?;
        let found = query.query_map([], |row| {
            Ok((
                row.get(0)?,
                MailChoice {
                    choice: row.get(1)?,
                    title: row.get(2)?,
                    day: row.get(3)?,
                    time: row.get(4)?,
                },
            ))
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// The same decision for every one of `ids`.
    pub fn set_mail_choice(&self, ids: &[String], choice: &MailChoice) -> Result<()> {
        let text = |value: &Option<String>| value.clone().map_or(Value::Null, Value::Text);
        let tx = self.transaction()?;
        for id in ids {
            write(
                &tx,
                &self.device,
                "mail_choices",
                id,
                &[
                    ("choice", Value::Text(choice.choice.clone())),
                    ("title", text(&choice.title)),
                    ("day", text(&choice.day)),
                    ("time", text(&choice.time)),
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The UIDs of every linked calendar's events, so that their invitations are not shown again.
    pub fn calendar_uids(&self) -> Result<std::collections::HashSet<String>> {
        let mut query = self
            .db
            .prepare("SELECT DISTINCT uid FROM calendar_events WHERE uid <> ''")?;
        let found = query.query_map([], |row| row.get(0))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }
}
