//! SQLite storage. Every write to lists and tasks goes through [`write`], which records each
//! changed field with its time and device, so that sync can be added without rewriting tables.

mod accounts;
mod calendars;
mod mail;
mod reminders;
mod sync;
mod tasks;
mod vault;

use std::path::Path;
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use uuid::Uuid;

pub use accounts::{Device, User};
pub use calendars::{
    CALENDAR_COLORS, CalendarAccount, CalendarInfo, CalendarRecord, CalendarSnapshot,
    CalendarState, FetchedCalendar, FetchedEvent, KnownCalendar, MAX_ACCOUNTS, Read,
};
pub use mail::{MAX_MAILBOXES, MailAccount, MailChoice, MailCursor, MailFind};
pub use sync::{PROTOCOL, Record, SyncAnswer, SyncRequest};
pub use tasks::{List, Task, TaskData};
pub use vault::{
    Answer, Ask, Asked, LineState, Request, Seen, VaultInfo, VaultMeta, VaultTask, vault_task_id,
};

/// The migrations in order. Never change one that was released: add the next.
const MIGRATIONS: [&str; 7] = [
    include_str!("../migrations/0001.sql"),
    include_str!("../migrations/0002.sql"),
    include_str!("../migrations/0003.sql"),
    include_str!("../migrations/0004.sql"),
    include_str!("../migrations/0005.sql"),
    include_str!("../migrations/0006.sql"),
    include_str!("../migrations/0007.sql"),
];

#[derive(Debug)]
pub enum Error {
    Database(rusqlite::Error),
    /// The file was written by a newer ToDo-Hub.
    TooNew(i64),
    /// A record from another installation that cannot be stored.
    BadRecord,
    /// More calendar data than is kept.
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Database(error) => write!(f, "database error: {error}"),
            Self::TooNew(version) => write!(
                f,
                "the database is at version {version}, which is newer than this program; update ToDo-Hub"
            ),
            Self::BadRecord => write!(f, "a change that cannot be stored"),
            Self::TooLarge => write!(f, "more calendar data than ToDo-Hub keeps"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// One change of one field, as recorded.
#[derive(Debug)]
pub struct Change {
    pub value: String,
    pub at: i64,
    pub device: String,
}

pub struct Store {
    db: Connection,
    device: String,
}

pub(crate) fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        // Removed appointments and passwords are overwritten, not only forgotten.
        db.pragma_update(None, "secure_delete", true)?;
        // The container's root file system is read-only.
        db.pragma_update(None, "temp_store", "MEMORY")?;

        let tx = Transaction::new_unchecked(&db, TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let done = usize::try_from(version).unwrap_or(usize::MAX);
        if done > MIGRATIONS.len() {
            return Err(Error::TooNew(version));
        }
        for (number, sql) in MIGRATIONS.iter().enumerate().skip(done) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", number as i64 + 1)?;
        }
        // A server that was updated may hold records from before it knew their kind.
        if done < 6 {
            sync::settle_stored(&tx)?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO settings (name, value) VALUES ('device_id', ?1)",
            [Uuid::now_v7().to_string()],
        )?;
        tx.commit()?;

        let device = db.query_row(
            "SELECT value FROM settings WHERE name = 'device_id'",
            [],
            |row| row.get(0),
        )?;
        Ok(Self { db, device })
    }

    pub fn setting(&self, name: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT value FROM settings WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, name: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO settings (name, value) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET value = ?2",
            [name, value],
        )?;
        Ok(())
    }

    /// The recorded values of one field, oldest first.
    pub fn history(&self, id: &str, field: &str) -> Result<Vec<Change>> {
        let mut query = self.db.prepare(
            "SELECT value, at, device FROM changes WHERE entity_id = ?1 AND field = ?2
             ORDER BY at, device, value",
        )?;
        let changes = query.query_map([id, field], |row| {
            Ok(Change {
                value: row.get(0)?,
                at: row.get(1)?,
                device: row.get(2)?,
            })
        })?;
        Ok(changes.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn transaction(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(
            &self.db,
            TransactionBehavior::Immediate,
        )?)
    }
}

/// The time for the next change: this computer's clock, corrected towards the server's, and never
/// the same or an older stamp than one already stored, even if a clock steps back.
pub(crate) fn stamp(tx: &Transaction<'_>) -> Result<i64> {
    let offset: i64 = tx
        .query_row(
            "SELECT value FROM settings WHERE name = 'clock_offset'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    let last: i64 = tx.query_row("SELECT IFNULL(MAX(at), 0) FROM changes", [], |row| {
        row.get(0)
    })?;
    Ok(now_ms().saturating_add(offset).max(last.saturating_add(1)))
}

/// Sets fields of one synced row, creating the row if needed. Unchanged values are not recorded.
/// `table` and the field names come from this crate only, never from input.
pub(crate) fn write(
    tx: &Transaction<'_>,
    device: &str,
    table: &'static str,
    id: &str,
    fields: &[(&'static str, Value)],
) -> Result<()> {
    let at = stamp(tx)?;
    write_at(tx, device, table, id, fields, Stamp::person(at))
}

/// How a change is recorded.
#[derive(Clone, Copy)]
pub(crate) struct Stamp {
    at: i64,
    /// The program made the value: a person's change wins over it.
    derived: bool,
    /// Record it even if the value stays the same, so that it wins over an older one elsewhere.
    always: bool,
}

impl Stamp {
    pub(crate) fn person(at: i64) -> Self {
        Self {
            at,
            derived: false,
            always: false,
        }
    }

    pub(crate) fn derived(at: i64) -> Self {
        Self {
            derived: true,
            ..Self::person(at)
        }
    }

    pub(crate) fn always(at: i64) -> Self {
        Self {
            always: true,
            ..Self::person(at)
        }
    }
}

pub(crate) fn write_at(
    tx: &Transaction<'_>,
    device: &str,
    table: &'static str,
    id: &str,
    fields: &[(&'static str, Value)],
    stamp: Stamp,
) -> Result<()> {
    let created = tx.execute(
        &format!("INSERT OR IGNORE INTO {table} (id) VALUES (?1)"),
        [id],
    )? == 1;
    for (field, value) in fields {
        let same: bool = tx.query_row(
            &format!("SELECT {field} IS ?2 FROM {table} WHERE id = ?1"),
            params![id, value],
            |row| row.get(0),
        )?;
        if same && !created && !stamp.always {
            continue;
        }
        let json = match value {
            Value::Null => serde_json::Value::Null,
            Value::Integer(number) => (*number).into(),
            Value::Real(number) => (*number).into(),
            Value::Text(text) => text.as_str().into(),
            Value::Blob(bytes) => bytes.as_slice().into(),
        };
        tx.execute(
            "INSERT OR IGNORE INTO changes (entity, entity_id, field, value, at, device, derived)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                table,
                id,
                field,
                json.to_string(),
                stamp.at,
                device,
                stamp.derived
            ],
        )?;
        sync::settle(tx, table, id, field)?;
    }
    Ok(())
}
