//! SQLite storage. Every write to lists and tasks goes through [`write`], which records each
//! changed field with its time and device, so that sync can be added without rewriting tables.

mod accounts;
mod tasks;

use std::path::Path;
use std::time::Duration;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use uuid::Uuid;

pub use accounts::User;
pub use tasks::{List, Task, TaskData};

/// The migrations in order. Never change one that was released: add the next.
const MIGRATIONS: [&str; 1] = [include_str!("../migrations/0001.sql")];

#[derive(Debug)]
pub enum Error {
    Database(rusqlite::Error),
    /// The file was written by a newer ToDo-Hub.
    TooNew(i64),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Database(error) => write!(f, "database error: {error}"),
            Self::TooNew(version) => write!(
                f,
                "the database is at version {version}, which is newer than this program; update ToDo-Hub"
            ),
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
            "SELECT value, at, device FROM changes WHERE entity_id = ?1 AND field = ?2 ORDER BY seq",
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

/// Sets fields of one synced row, creating the row if needed. Unchanged values are not recorded.
/// `table` and the field names come from this crate only, never from input.
pub(crate) fn write(
    tx: &Transaction<'_>,
    device: &str,
    table: &'static str,
    id: &str,
    fields: &[(&'static str, Value)],
) -> Result<()> {
    let created = tx.execute(
        &format!("INSERT OR IGNORE INTO {table} (id) VALUES (?1)"),
        [id],
    )? == 1;
    // Never the same or an older stamp twice, even if the clock steps back.
    let last: i64 = tx.query_row("SELECT IFNULL(MAX(at), 0) FROM changes", [], |row| {
        row.get(0)
    })?;
    let at = now_ms().max(last + 1);
    for (field, value) in fields {
        let changed = tx.execute(
            &format!("UPDATE {table} SET {field} = ?2 WHERE id = ?1 AND {field} IS NOT ?2"),
            params![id, value],
        )? == 1;
        if changed || created {
            let json = match value {
                Value::Null => serde_json::Value::Null,
                Value::Integer(number) => (*number).into(),
                Value::Real(number) => (*number).into(),
                Value::Text(text) => text.as_str().into(),
                Value::Blob(bytes) => bytes.as_slice().into(),
            };
            tx.execute(
                "INSERT INTO changes (entity, entity_id, field, value, at, device)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![table, id, field, json.to_string(), at, device],
            )?;
        }
    }
    Ok(())
}
