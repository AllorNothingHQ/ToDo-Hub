//! Lists and to-dos.

use jiff::civil::{Date, Time};
use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Row, params};
use todo_hub_core::{Priority, Repeat};
use uuid::Uuid;

use crate::{Result, Store, now_ms, write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    pub id: String,
    pub name: String,
}

/// What a person can edit on a to-do.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskData {
    /// `None`: the Inbox.
    pub list_id: Option<String>,
    pub title: String,
    pub notes: String,
    pub priority: Priority,
    pub due_date: Option<Date>,
    pub due_time: Option<Time>,
    pub repeat: Option<Repeat>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    pub data: TaskData,
    pub done_at: Option<i64>,
}

const COLUMNS: &str =
    "id, list_id, title, notes, priority, due_date, due_time, repeat, tags, done_at";

fn text(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::Text)
}

fn fields(data: &TaskData) -> [(&'static str, Value); 8] {
    // A repeating task needs a date to repeat from.
    let repeat = data.repeat.filter(|_| data.due_date.is_some());
    let tags = serde_json::Value::from(data.tags.clone()).to_string();
    [
        ("list_id", text(data.list_id.clone())),
        ("title", Value::Text(data.title.clone())),
        ("notes", Value::Text(data.notes.clone())),
        ("priority", Value::Integer(data.priority.number())),
        ("due_date", text(data.due_date.map(|d| d.to_string()))),
        (
            "due_time",
            text(
                data.due_time
                    .filter(|_| data.due_date.is_some())
                    .map(|t| t.to_string()),
            ),
        ),
        ("repeat", text(repeat.map(|r| r.code()))),
        ("tags", Value::Text(tags)),
    ]
}

fn read(row: &Row<'_>) -> rusqlite::Result<Task> {
    let parse = |column: usize| -> rusqlite::Result<Option<String>> { row.get(column) };
    let tags: String = row.get(8)?;
    Ok(Task {
        id: row.get(0)?,
        data: TaskData {
            list_id: row.get(1)?,
            title: row.get(2)?,
            notes: row.get(3)?,
            priority: Priority::from_number(row.get(4)?),
            due_date: parse(5)?.and_then(|d| d.parse().ok()),
            due_time: parse(6)?.and_then(|t| t.parse().ok()),
            repeat: parse(7)?.and_then(|r| Repeat::from_code(&r)),
            tags: serde_json::from_str(&tags).unwrap_or_default(),
        },
        done_at: row.get(9)?,
    })
}

impl Store {
    pub fn lists(&self) -> Result<Vec<List>> {
        let mut query = self.db.prepare(
            "SELECT id, name FROM lists WHERE deleted_at IS NULL ORDER BY name COLLATE NOCASE, id",
        )?;
        let lists = query.query_map([], |row| {
            Ok(List {
                id: row.get(0)?,
                name: row.get(1)?,
            })
        })?;
        Ok(lists.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_list(&self, name: &str) -> Result<String> {
        let id = Uuid::now_v7().to_string();
        let tx = self.transaction()?;
        let fields = [
            ("name", Value::Text(name.to_owned())),
            ("created_at", Value::Integer(now_ms())),
        ];
        write(&tx, &self.device, "lists", &id, &fields)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn rename_list(&self, id: &str, name: &str) -> Result<()> {
        if !self.lists()?.iter().any(|list| list.id == id) {
            return Ok(());
        }
        let tx = self.transaction()?;
        let fields = [("name", Value::Text(name.to_owned()))];
        write(&tx, &self.device, "lists", id, &fields)?;
        tx.commit()?;
        Ok(())
    }

    /// Removes a list. Its to-dos move to the Inbox.
    pub fn delete_list(&self, id: &str) -> Result<()> {
        if !self.lists()?.iter().any(|list| list.id == id) {
            return Ok(());
        }
        let tx = self.transaction()?;
        let tasks: Vec<String> = tx
            .prepare("SELECT id FROM tasks WHERE list_id = ?1")?
            .query_map([id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for task in tasks {
            write(
                &tx,
                &self.device,
                "tasks",
                &task,
                &[("list_id", Value::Null)],
            )?;
        }
        let fields = [("deleted_at", Value::Integer(now_ms()))];
        write(&tx, &self.device, "lists", id, &fields)?;
        tx.commit()?;
        Ok(())
    }

    pub fn task(&self, id: &str) -> Result<Option<Task>> {
        let sql = format!("SELECT {COLUMNS} FROM tasks WHERE id = ?1 AND deleted_at IS NULL");
        Ok(self.db.query_row(&sql, [id], read).optional()?)
    }

    fn select(&self, rest: &str, values: impl rusqlite::Params) -> Result<Vec<Task>> {
        let sql = format!("SELECT {COLUMNS} FROM tasks WHERE deleted_at IS NULL AND {rest}");
        let mut query = self.db.prepare(&sql)?;
        let tasks = query.query_map(values, read)?;
        Ok(tasks.collect::<rusqlite::Result<_>>()?)
    }

    /// Unticked to-dos: by date and time (none last), then priority, then age.
    pub fn open_tasks(&self) -> Result<Vec<Task>> {
        self.select(
            "done_at IS NULL ORDER BY due_date IS NULL, due_date, due_time IS NULL, due_time,
             priority = 0, priority, created_at, id",
            [],
        )
    }

    /// Ticked to-dos, the latest first.
    pub fn done_tasks(&self, limit: u32) -> Result<Vec<Task>> {
        self.select(
            "done_at IS NOT NULL ORDER BY done_at DESC, id LIMIT ?1",
            [limit],
        )
    }

    pub fn add_task(&self, data: &TaskData) -> Result<String> {
        let id = Uuid::now_v7().to_string();
        let tx = self.transaction()?;
        let mut all = fields(data).to_vec();
        all.push(("created_at", Value::Integer(now_ms())));
        write(&tx, &self.device, "tasks", &id, &all)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn update_task(&self, id: &str, data: &TaskData) -> Result<()> {
        if self.task(id)?.is_none() {
            return Ok(());
        }
        let tx = self.transaction()?;
        write(&tx, &self.device, "tasks", id, &fields(data))?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> Result<()> {
        if self.task(id)?.is_none() {
            return Ok(());
        }
        let tx = self.transaction()?;
        let fields = [("deleted_at", Value::Integer(now_ms()))];
        write(&tx, &self.device, "tasks", id, &fields)?;
        tx.commit()?;
        Ok(())
    }

    /// Ticks or unticks. Ticking a repeating task also makes the next one, and unticking takes
    /// it away again if nobody has touched it.
    pub fn set_done(&self, id: &str, done: bool, today: Date) -> Result<()> {
        let tx = self.transaction()?;
        let Some(task) = self.task(id)? else {
            return Ok(());
        };
        if task.done_at.is_some() == done {
            return Ok(());
        }
        let done_at = if done {
            Value::Integer(now_ms())
        } else {
            Value::Null
        };
        write(&tx, &self.device, "tasks", id, &[("done_at", done_at)])?;

        if !done {
            // Untouched: every change besides removing and restoring it happened at creation.
            let untouched: Vec<String> = tx
                .prepare(
                    "SELECT id FROM tasks AS t
                     WHERE spawned_from = ?1 AND deleted_at IS NULL AND done_at IS NULL
                       AND NOT EXISTS (SELECT 1 FROM changes AS c
                                       WHERE c.entity_id = t.id AND c.field <> 'deleted_at'
                                         AND c.at > (SELECT MIN(at) FROM changes WHERE entity_id = t.id))",
                )?
                .query_map([id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for next in untouched {
                let gone = [("deleted_at", Value::Integer(now_ms()))];
                write(&tx, &self.device, "tasks", &next, &gone)?;
            }
        } else if let (Some(repeat), Some(due)) = (task.data.repeat, task.data.due_date) {
            let next_due = repeat.next(due, today);
            // The same tick on two devices must give the same next task.
            let next_id = Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{id}/{next_due}").as_bytes())
                .to_string();
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM tasks WHERE id = ?1)",
                params![next_id],
                |row| row.get(0),
            )?;
            if exists {
                write(
                    &tx,
                    &self.device,
                    "tasks",
                    &next_id,
                    &[("deleted_at", Value::Null)],
                )?;
            } else {
                let data = TaskData {
                    due_date: Some(next_due),
                    ..task.data
                };
                let mut all = fields(&data).to_vec();
                all.push(("spawned_from", Value::Text(id.to_owned())));
                all.push(("created_at", Value::Integer(now_ms())));
                write(&tx, &self.device, "tasks", &next_id, &all)?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
