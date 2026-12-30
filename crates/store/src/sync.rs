//! Exchange of change records between a PC and a server, and which value wins. See docs/sync.md.

use std::collections::HashSet;

use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::{CalendarState, Error, Result, Store, now_ms};

pub const PROTOCOL: u32 = 1;
/// The most records in one request or answer.
const BATCH: usize = 500;
/// A batch ends once its values are this large.
const BATCH_BYTES: usize = 1_000_000;
/// The largest value, as JSON. Notes of 20 000 characters fit.
const MAX_VALUE: usize = 200_000;
/// The first moment of the year 2100. A later stamp is refused: it would push every clock ahead.
const MAX_AT: i64 = 4_102_444_800_000;
const MAX_NAME: usize = 64;

/// One change of one field.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub entity: String,
    pub id: String,
    pub field: String,
    pub value: serde_json::Value,
    pub at: i64,
    pub device: String,
    #[serde(default)]
    pub derived: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SyncRequest {
    pub protocol: u32,
    pub device: String,
    /// The last line of the server's records this PC has, and what was there.
    pub cursor: i64,
    pub mark: Option<String>,
    pub changes: Vec<Record>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SyncAnswer {
    /// The server's clock.
    pub time: i64,
    pub device: String,
    /// The server does not have what the PC has read: start again from the beginning.
    #[serde(default)]
    pub reset: bool,
    pub changes: Vec<Record>,
    pub cursor: i64,
    pub mark: Option<String>,
    pub more: bool,
    /// What the server holds of calendars. Older servers leave it out.
    #[serde(default)]
    pub calendars: Option<CalendarState>,
}

/// What a column of a synced table holds.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    TextOrNull,
    Number,
    NumberOrNull,
}

/// The table and column for a record, if this version knows them.
fn column(entity: &str, field: &str) -> Option<(&'static str, &'static str, Kind)> {
    use Kind::{Number, NumberOrNull, Text, TextOrNull};
    const LISTS: [(&str, Kind); 3] = [
        ("name", Text),
        ("created_at", NumberOrNull),
        ("deleted_at", NumberOrNull),
    ];
    const TASKS: [(&str, Kind); 13] = [
        ("list_id", TextOrNull),
        ("title", Text),
        ("notes", Text),
        ("priority", Number),
        ("due_date", TextOrNull),
        ("due_time", TextOrNull),
        ("repeat", TextOrNull),
        ("tags", Text),
        ("done_at", NumberOrNull),
        ("spawned_from", TextOrNull),
        ("created_at", NumberOrNull),
        ("deleted_at", NumberOrNull),
        ("withdrawn_at", NumberOrNull),
    ];
    const VAULTS: [(&str, Kind); 2] = [("writing", Number), ("unread", Text)];
    const VAULT_TASKS: [(&str, Kind); 13] = [
        ("near", Text),
        ("vault", Text),
        ("note", Text),
        ("heading", Text),
        ("text", Text),
        ("ord", Number),
        ("equal", Number),
        ("state", Text),
        ("done_at", NumberOrNull),
        ("due_date", TextOrNull),
        ("priority", Number),
        ("tags", Text),
        ("starred", Number),
    ];
    const VAULT_REQUESTS: [(&str, Kind); 3] = [
        ("ask", Text),
        ("result", Text),
        ("dismissed_at", NumberOrNull),
    ];
    const CALENDAR_CHOICES: [(&str, Kind); 2] = [("shown", Number), ("color", Number)];
    const MAIL_CHOICES: [(&str, Kind); 4] = [
        ("choice", Text),
        ("title", TextOrNull),
        ("day", TextOrNull),
        ("time", TextOrNull),
    ];
    let (table, columns): (&'static str, &[(&'static str, Kind)]) = match entity {
        "lists" => ("lists", &LISTS),
        "tasks" => ("tasks", &TASKS),
        "vaults" => ("vaults", &VAULTS),
        "vault_tasks" => ("vault_tasks", &VAULT_TASKS),
        "vault_requests" => ("vault_requests", &VAULT_REQUESTS),
        "calendar_choices" => ("calendar_choices", &CALENDAR_CHOICES),
        "mail_choices" => ("mail_choices", &MAIL_CHOICES),
        _ => return None,
    };
    let (name, kind) = columns.iter().find(|(name, _)| *name == field)?;
    Some((table, name, *kind))
}

/// The value as the column stores it, or `None` if it is of the wrong kind.
fn stored(value: &serde_json::Value, kind: Kind) -> Option<Value> {
    use serde_json::Value as Json;
    match (value, kind) {
        (Json::String(text), Kind::Text | Kind::TextOrNull) => Some(Value::Text(text.clone())),
        (Json::Number(number), Kind::Number | Kind::NumberOrNull) => {
            number.as_i64().map(Value::Integer)
        }
        (Json::Null, Kind::TextOrNull | Kind::NumberOrNull) => Some(Value::Null),
        _ => None,
    }
}

fn check(record: &Record) -> Result<()> {
    let name = |text: &str| {
        !text.is_empty()
            && text.len() <= MAX_NAME
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let good = name(&record.entity)
        && name(&record.id)
        && name(&record.field)
        && name(&record.device)
        && (0..MAX_AT).contains(&record.at)
        && !record.value.is_object()
        && !record.value.is_array()
        && record.value.to_string().len() <= MAX_VALUE;
    if good { Ok(()) } else { Err(Error::BadRecord) }
}

/// Puts the winning value of one field into its row. See docs/sync.md for the order.
pub(crate) fn settle(tx: &Transaction<'_>, entity: &str, id: &str, field: &str) -> Result<()> {
    let Some((table, column, kind)) = column(entity, field) else {
        return Ok(());
    };
    tx.execute(
        &format!("INSERT OR IGNORE INTO {table} (id) VALUES (?1)"),
        [id],
    )?;
    let mut query = tx.prepare(
        "SELECT value FROM changes WHERE entity_id = ?1 AND field = ?2 AND entity = ?3
         ORDER BY derived, at DESC, device DESC, value DESC",
    )?;
    let mut rows = query.query([id, field, entity])?;
    while let Some(row) = rows.next()? {
        let json: String = row.get(0)?;
        let parsed = serde_json::from_str(&json).unwrap_or(serde_json::Value::Null);
        if let Some(value) = stored(&parsed, kind) {
            tx.execute(
                &format!("UPDATE {table} SET {column} = ?2 WHERE id = ?1"),
                params![id, value],
            )?;
            break;
        }
    }
    Ok(())
}

/// Puts records that an older version stored without knowing them into their rows.
pub(crate) fn settle_stored(tx: &Transaction<'_>) -> Result<()> {
    let fields: Vec<(String, String, String)> = tx
        .prepare(
            "SELECT DISTINCT entity, entity_id, field FROM changes
             WHERE entity LIKE 'vault%' OR entity IN ('calendar_choices', 'mail_choices')",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (entity, id, field) in fields {
        settle(tx, &entity, &id, &field)?;
    }
    Ok(())
}

/// Stores the records that are new and updates their rows. They are marked as known to the server.
fn apply(tx: &Transaction<'_>, records: &[Record]) -> Result<()> {
    let mut touched = HashSet::new();
    for record in records {
        check(record)?;
        let added = tx.execute(
            "INSERT OR IGNORE INTO changes (entity, entity_id, field, value, at, device, derived, sent)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1)",
            params![
                record.entity,
                record.id,
                record.field,
                record.value.to_string(),
                record.at,
                record.device,
                record.derived,
            ],
        )?;
        if added == 1 {
            touched.insert((&record.entity, &record.id, &record.field));
        }
    }
    for (entity, id, field) in touched {
        settle(tx, entity, id, field)?;
    }
    Ok(())
}

const RECORD: &str = "seq, entity, entity_id, field, value, at, device, derived";

fn read(row: &Row<'_>) -> rusqlite::Result<(i64, Record)> {
    let value: String = row.get(4)?;
    Ok((
        row.get(0)?,
        Record {
            entity: row.get(1)?,
            id: row.get(2)?,
            field: row.get(3)?,
            value: serde_json::from_str(&value).unwrap_or_default(),
            at: row.get(5)?,
            device: row.get(6)?,
            derived: row.get(7)?,
        },
    ))
}

/// The first records of `rows` that fit in one batch, and whether there are more.
fn batch(tx: &Transaction<'_>, sql: &str, after: i64) -> Result<(Vec<(i64, Record)>, bool)> {
    let mut query = tx.prepare(sql)?;
    let mut rows = query.query([after])?;
    let (mut records, mut bytes) = (Vec::new(), 0);
    while let Some(row) = rows.next()? {
        if records.len() == BATCH || bytes >= BATCH_BYTES {
            return Ok((records, true));
        }
        let record = read(row)?;
        bytes += record.1.value.to_string().len() + 200;
        records.push(record);
    }
    Ok((records, false))
}

/// What is at line `seq`, to tell a restored server apart.
fn mark_at(tx: &Transaction<'_>, seq: i64) -> Result<Option<String>> {
    let sql = format!("SELECT {RECORD} FROM changes WHERE seq = ?1");
    let found = tx.query_row(&sql, [seq], read).optional()?;
    Ok(found.map(|(_, r)| format!("{}/{}/{}/{}/{}", r.entity, r.id, r.field, r.at, r.device)))
}

fn set(tx: &Transaction<'_>, name: &str, value: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO settings (name, value) VALUES (?1, ?2)
         ON CONFLICT (name) DO UPDATE SET value = ?2",
        [name, value],
    )?;
    Ok(())
}

impl Store {
    /// The next request of a PC, and the line numbers of the records in it.
    pub fn sync_request(&self) -> Result<(SyncRequest, Vec<i64>)> {
        let cursor = self
            .setting("sync_cursor")?
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        let mark = self.setting("sync_mark")?;
        let tx = self.transaction()?;
        let sql = format!("SELECT {RECORD} FROM changes WHERE sent = 0 AND seq > ?1 ORDER BY seq");
        let (records, _) = batch(&tx, &sql, 0)?;
        let (sent, changes) = records.into_iter().unzip();
        let request = SyncRequest {
            protocol: PROTOCOL,
            device: self.device.clone(),
            cursor,
            mark,
            changes,
        };
        Ok((request, sent))
    }

    /// The server's side: saves what the PC sent and answers with what it has not read.
    pub fn serve_sync(&self, request: &SyncRequest) -> Result<SyncAnswer> {
        if request.protocol != PROTOCOL || request.changes.len() > BATCH {
            return Err(Error::BadRecord);
        }
        let tx = self.transaction()?;
        let mut answer = SyncAnswer {
            time: now_ms(),
            device: self.device.clone(),
            ..SyncAnswer::default()
        };
        if request.cursor != 0 && mark_at(&tx, request.cursor)? != request.mark {
            answer.reset = true;
            return Ok(answer);
        }
        apply(&tx, &request.changes)?;

        let sql = format!("SELECT {RECORD} FROM changes WHERE seq > ?1 ORDER BY seq");
        let (records, more) = batch(&tx, &sql, request.cursor)?;
        answer.cursor = records.last().map_or(request.cursor, |(seq, _)| *seq);
        answer.mark = mark_at(&tx, answer.cursor)?;
        answer.more = more;
        // Not back what just came in.
        let key = |r: &Record| {
            (
                r.id.clone(),
                r.field.clone(),
                r.at,
                r.device.clone(),
                r.value.to_string(),
            )
        };
        let had: HashSet<_> = request.changes.iter().map(key).collect();
        answer.changes = records
            .into_iter()
            .map(|(_, record)| record)
            .filter(|record| !had.contains(&key(record)))
            .collect();
        tx.commit()?;
        answer.calendars = Some(self.calendar_state()?);
        Ok(answer)
    }

    /// Saves the server's answer. `true`: call again, there is more to send or to read.
    pub fn finish_sync(&self, sent: &[i64], answer: &SyncAnswer) -> Result<bool> {
        if answer.reset {
            self.reset_sync()?;
            return Ok(true);
        }
        let tx = self.transaction()?;
        apply(&tx, &answer.changes)?;
        for seq in sent {
            tx.execute("UPDATE changes SET sent = 1 WHERE seq = ?1", [seq])?;
        }
        set(&tx, "sync_cursor", &answer.cursor.to_string())?;
        match &answer.mark {
            Some(mark) => set(&tx, "sync_mark", mark)?,
            None => drop(tx.execute("DELETE FROM settings WHERE name = 'sync_mark'", [])?),
        }
        if (0..MAX_AT).contains(&answer.time) {
            set(&tx, "clock_offset", &(answer.time - now_ms()).to_string())?;
        }
        let unsent: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM changes WHERE sent = 0)",
            [],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(unsent || answer.more)
    }

    /// Forgets what a server has, for a first or a repeated full exchange.
    pub fn reset_sync(&self) -> Result<()> {
        let tx = self.transaction()?;
        tx.execute("UPDATE changes SET sent = 0 WHERE sent <> 0", [])?;
        tx.execute(
            "DELETE FROM settings WHERE name IN ('sync_cursor', 'sync_mark')",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Whether there are changes the server does not have yet.
    pub fn has_unsent(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM changes WHERE sent = 0)",
            [],
            |row| row.get(0),
        )?)
    }

    /// Grows when a change from another installation arrives.
    pub fn remote_version(&self) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT IFNULL(MAX(seq), 0) FROM changes WHERE device <> ?1",
            [&self.device],
            |row| row.get(0),
        )?)
    }

    /// How far this computer's clock is behind the server's, in milliseconds.
    pub fn clock_offset(&self) -> Result<i64> {
        Ok(self
            .setting("clock_offset")?
            .and_then(|text| text.parse().ok())
            .unwrap_or(0))
    }
}
