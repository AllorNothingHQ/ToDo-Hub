//! Vault tasks as ToDo-Hub knows them, and what was asked for them. See docs/vault.md.

use std::collections::HashMap;

use jiff::civil::Date;
use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use todo_hub_core::Priority;
use uuid::Uuid;

use crate::{Result, Store, now_ms, write};

/// The most characters of a task or heading that are kept. A longer line is shown cut.
const LINE_LIMIT: usize = 2000;

/// A task is its note, heading, text and position among equal lines.
pub fn vault_task_id(note: &str, heading: &str, text: &str, position: u32) -> String {
    let key = format!("{note}\0{heading}\0{text}\0{position}");
    Uuid::new_v5(&Uuid::NAMESPACE_URL, key.as_bytes()).to_string()
}

/// What the PC found on a task's line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineState {
    Open,
    Done,
    /// Not in the note any more.
    Gone,
}

impl LineState {
    fn word(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Done => "done",
            Self::Gone => "gone",
        }
    }
}

/// A task line as a scan sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub note: String,
    pub heading: String,
    pub text: String,
    pub position: u32,
    /// How many equal lines there are.
    pub equal: u32,
    /// The order in its note.
    pub ord: u32,
    pub open: bool,
    /// For equal lines: a keyed fingerprint of the lines around it.
    pub near: String,
}

/// What ToDo-Hub keeps about a vault task that is not in the note.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultMeta {
    pub due: Option<Date>,
    pub priority: Priority,
    pub tags: Vec<String>,
    pub starred: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultTask {
    pub id: String,
    /// The PC that reads its note.
    pub vault: String,
    pub note: String,
    pub heading: String,
    pub text: String,
    pub ord: i64,
    pub equal: u32,
    pub near: String,
    pub state: LineState,
    pub done_at: Option<i64>,
    pub meta: VaultMeta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Asked {
    Tick,
    Note,
}

/// What a person asked for. It comes over sync, so the PC trusts none of it beyond these words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub task: String,
    pub kind: Asked,
    /// The note's words.
    #[serde(default)]
    pub words: String,
    /// The day it was written, for the note line.
    #[serde(default)]
    pub date: String,
    /// How many equal lines there were when the person saw the task.
    pub equal: u32,
    /// And what stood around it, if there were several.
    #[serde(default)]
    pub near: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Done,
    /// The line was gone or no longer unique.
    Changed,
    /// The note cannot be written.
    Failed,
    /// Writing to the vault was off.
    Off,
    /// Taken back before the PC got to it.
    Cancelled,
}

impl Answer {
    const ALL: [Self; 5] = [
        Self::Done,
        Self::Changed,
        Self::Failed,
        Self::Off,
        Self::Cancelled,
    ];

    pub fn word(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Changed => "changed",
            Self::Failed => "failed",
            Self::Off => "off",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|answer| answer.word() == word)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub ask: Ask,
    /// `None`: waiting for the PC.
    pub answer: Option<Answer>,
    pub dismissed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultInfo {
    pub writing: bool,
    /// How many notes could not be read. Their names stay on the PC.
    pub unread: usize,
}

fn cut(text: &str) -> String {
    text.chars().take(LINE_LIMIT).collect()
}

fn text(value: impl Into<String>) -> Value {
    Value::Text(value.into())
}

const TASK: &str = "id, vault, note, heading, text, ord, equal, state, done_at, due_date, \
                    priority, tags, starred, near";

fn read(row: &Row<'_>) -> rusqlite::Result<VaultTask> {
    let state: String = row.get(7)?;
    let due: Option<String> = row.get(9)?;
    let tags: String = row.get(11)?;
    Ok(VaultTask {
        id: row.get(0)?,
        vault: row.get(1)?,
        note: row.get(2)?,
        heading: row.get(3)?,
        text: row.get(4)?,
        ord: row.get(5)?,
        equal: u32::try_from(row.get::<_, i64>(6)?).unwrap_or(0),
        near: row.get(13)?,
        state: match state.as_str() {
            "open" => LineState::Open,
            "done" => LineState::Done,
            _ => LineState::Gone,
        },
        done_at: row.get(8)?,
        meta: VaultMeta {
            due: due.and_then(|d| d.parse().ok()),
            priority: Priority::from_number(row.get(10)?),
            tags: serde_json::from_str(&tags).unwrap_or_default(),
            starred: row.get::<_, i64>(12)? != 0,
        },
    })
}

impl Store {
    fn select_vault(&self, rest: &str, values: impl rusqlite::Params) -> Result<Vec<VaultTask>> {
        let sql = format!("SELECT {TASK} FROM vault_tasks WHERE {rest}");
        let mut query = self.db.prepare(&sql)?;
        let tasks = query.query_map(values, read)?;
        Ok(tasks.collect::<rusqlite::Result<_>>()?)
    }

    /// Every vault task the screens can show: open ones, and those with something asked.
    pub fn vault_tasks(&self) -> Result<Vec<VaultTask>> {
        self.select_vault(
            "state = 'open' OR id IN (
                 SELECT json_extract(ask, '$.task') FROM vault_requests
                 WHERE dismissed_at IS NULL AND json_valid(ask))
             ORDER BY note COLLATE NOCASE, note, ord, id",
            [],
        )
    }

    /// Every row of one PC's vault, shown or not.
    pub fn vault_rows(&self, vault: &str) -> Result<Vec<VaultTask>> {
        self.select_vault("vault = ?1", [vault])
    }

    pub fn vault_task(&self, id: &str) -> Result<Option<VaultTask>> {
        let sql = format!("SELECT {TASK} FROM vault_tasks WHERE id = ?1 AND note <> ''");
        Ok(self.db.query_row(&sql, [id], read).optional()?)
    }

    /// Records what a scan of vault `vault` found. `claim`: a person just chose the folder, so
    /// these tasks are this PC's now. Otherwise another PC's tasks are left to it. `missing` are
    /// tasks whose line is not in the note any more. `true`: something changed.
    pub fn save_scan(
        &self,
        vault: &str,
        claim: bool,
        seen: &[Seen],
        missing: &[String],
    ) -> Result<bool> {
        let rows: HashMap<String, VaultTask> = self
            .select_vault("1", [])?
            .into_iter()
            .map(|task| (task.id.clone(), task))
            .collect();
        let mut changes: Vec<(String, Vec<(&'static str, Value)>)> = Vec::new();
        for line in seen {
            let id = vault_task_id(&line.note, &line.heading, &line.text, line.position);
            let known = rows.get(&id);
            let mine = known.is_none_or(|row| row.vault == vault || row.vault.is_empty());
            // A ticked line nobody saw open is of no interest.
            if !(mine || claim) || (known.is_none() && !line.open) {
                continue;
            }
            let (note, heading, words) = (cut(&line.note), cut(&line.heading), cut(&line.text));
            let state = if line.open {
                LineState::Open
            } else {
                LineState::Done
            };
            // Nothing to do: the usual case, without a write.
            if known.is_some_and(|row| {
                row.vault == vault
                    && row.state == state
                    && row.note == note
                    && row.heading == heading
                    && row.text == words
                    && row.ord == i64::from(line.ord)
                    && row.equal == line.equal
                    && row.near == line.near
            }) {
                continue;
            }
            let mut fields = vec![
                ("vault", text(vault)),
                ("note", text(note)),
                ("heading", text(heading)),
                ("text", text(words)),
                ("ord", Value::Integer(line.ord.into())),
                ("equal", Value::Integer(line.equal.into())),
                ("near", text(&line.near)),
                ("state", text(state.word())),
            ];
            if line.open {
                fields.push(("done_at", Value::Null));
            } else if known.is_some_and(|row| row.state != LineState::Done) {
                fields.push(("done_at", Value::Integer(now_ms())));
            }
            changes.push((id, fields));
        }
        for id in missing {
            if rows
                .get(id)
                .is_some_and(|row| row.vault == vault && row.state != LineState::Gone)
            {
                changes.push((id.clone(), vec![("state", text(LineState::Gone.word()))]));
            }
        }
        if changes.is_empty() {
            return Ok(false);
        }
        let tx = self.transaction()?;
        for (id, fields) in &changes {
            write(&tx, &self.device, "vault_tasks", id, fields)?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn set_vault_meta(&self, id: &str, meta: &VaultMeta) -> Result<()> {
        if self.vault_task(id)?.is_none() {
            return Ok(());
        }
        let tx = self.transaction()?;
        let due = meta.due.map_or(Value::Null, |d| Value::Text(d.to_string()));
        let fields = [
            ("due_date", due),
            ("priority", Value::Integer(meta.priority.number())),
            (
                "tags",
                text(serde_json::Value::from(meta.tags.clone()).to_string()),
            ),
            ("starred", Value::Integer(meta.starred.into())),
        ];
        write(&tx, &self.device, "vault_tasks", id, &fields)?;
        tx.commit()?;
        Ok(())
    }

    /// Asks the PC to tick a task or add a note under it. `None`: there is no such task, or the
    /// same tick is waiting already.
    pub fn ask_vault(
        &self,
        task: &str,
        kind: Asked,
        words: &str,
        date: Date,
    ) -> Result<Option<String>> {
        let Some(found) = self.vault_task(task)? else {
            return Ok(None);
        };
        let waiting = |r: &Request| r.ask.task == task && r.answer.is_none();
        if found.state != LineState::Open
            || (kind == Asked::Tick
                && self
                    .vault_requests()?
                    .iter()
                    .any(|r| waiting(r) && r.ask.kind == Asked::Tick))
        {
            return Ok(None);
        }
        let ask = Ask {
            task: task.to_owned(),
            kind,
            words: words.to_owned(),
            date: date.to_string(),
            equal: found.equal,
            near: found.near,
        };
        let json = serde_json::to_string(&ask).map_err(|_| crate::Error::BadRecord)?;
        let id = Uuid::now_v7().to_string();
        let tx = self.transaction()?;
        write(
            &tx,
            &self.device,
            "vault_requests",
            &id,
            &[("ask", text(json))],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }

    /// Every request, the oldest first.
    pub fn vault_requests(&self) -> Result<Vec<Request>> {
        let mut query = self.db.prepare(
            "SELECT id, ask, result, dismissed_at IS NOT NULL FROM vault_requests ORDER BY id",
        )?;
        let rows = query.query_map([], |row| {
            let ask: String = row.get(1)?;
            let result: String = row.get(2)?;
            Ok((row.get::<_, String>(0)?, ask, result, row.get(3)?))
        })?;
        let mut requests = Vec::new();
        for row in rows {
            let (id, ask, result, dismissed) = row?;
            if let Ok(ask) = serde_json::from_str(&ask) {
                requests.push(Request {
                    id,
                    ask,
                    answer: Answer::from_word(&result),
                    dismissed,
                });
            }
        }
        Ok(requests)
    }

    pub fn answer_vault(&self, request: &str, answer: Answer) -> Result<()> {
        let tx = self.transaction()?;
        let fields = [("result", text(answer.word()))];
        write(&tx, &self.device, "vault_requests", request, &fields)?;
        tx.execute(
            "UPDATE vault_journal SET result = ?2 WHERE request = ?1",
            [request, answer.word()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Takes a task's waiting tick back.
    pub fn cancel_vault_tick(&self, task: &str) -> Result<()> {
        for request in self.vault_requests()? {
            if request.ask.task == task
                && request.ask.kind == Asked::Tick
                && request.answer.is_none()
            {
                self.answer_vault(&request.id, Answer::Cancelled)?;
            }
        }
        Ok(())
    }

    /// The person has seen what went wrong with a task.
    pub fn dismiss_vault(&self, task: &str) -> Result<()> {
        let requests = self.vault_requests()?;
        let tx = self.transaction()?;
        for request in requests {
            if request.ask.task == task && !request.dismissed && request.answer.is_some() {
                let fields = [("dismissed_at", Value::Integer(now_ms()))];
                write(&tx, &self.device, "vault_requests", &request.id, &fields)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Notes that a write is about to happen: the note's fingerprint before and after.
    pub fn journal_vault(&self, request: &str, before: u64, after: u64) -> Result<()> {
        self.db.execute(
            "INSERT INTO vault_journal (request, before, after) VALUES (?1, ?2, ?3)
             ON CONFLICT (request) DO UPDATE SET before = ?2, after = ?3, result = ''",
            [request, &before.to_string(), &after.to_string()],
        )?;
        Ok(())
    }

    /// The write did not happen.
    pub fn forget_vault_journal(&self, request: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM vault_journal WHERE request = ?1 AND result = ''",
            [request],
        )?;
        Ok(())
    }

    /// What this PC noted for a request: the answer it gave, and the note's fingerprints before and
    /// after the write it was about to make.
    pub fn vault_journal(&self, request: &str) -> Result<Option<(Option<Answer>, u64, u64)>> {
        Ok(self
            .db
            .query_row(
                "SELECT result, before, after FROM vault_journal WHERE request = ?1",
                params![request],
                |row| {
                    let result: String = row.get(0)?;
                    let before: String = row.get(1)?;
                    let after: String = row.get(2)?;
                    Ok((
                        Answer::from_word(&result),
                        before.parse().unwrap_or(0),
                        after.parse().unwrap_or(0),
                    ))
                },
            )
            .optional()?)
    }

    /// Whether this PC's vault has said anything yet.
    pub fn has_vault_info(&self, vault: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM vaults WHERE id = ?1)",
            [vault],
            |row| row.get(0),
        )?)
    }

    pub fn set_vault_info(&self, vault: &str, info: &VaultInfo) -> Result<bool> {
        let tx = self.transaction()?;
        let lines = || tx.query_row("SELECT IFNULL(MAX(seq), 0) FROM changes", [], |r| r.get(0));
        let before: i64 = lines()?;
        let fields = [
            ("writing", Value::Integer(info.writing.into())),
            ("unread", text(info.unread.to_string())),
        ];
        write(&tx, &self.device, "vaults", vault, &fields)?;
        let changed = lines()? != before;
        tx.commit()?;
        Ok(changed)
    }

    /// What each PC's vault says about itself.
    pub fn vaults(&self) -> Result<HashMap<String, VaultInfo>> {
        let mut query = self.db.prepare("SELECT id, writing, unread FROM vaults")?;
        let rows = query.query_map([], |row| {
            let unread: String = row.get(2)?;
            let info = VaultInfo {
                writing: row.get::<_, i64>(1)? != 0,
                unread: unread.parse().unwrap_or(0),
            };
            Ok((row.get(0)?, info))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
