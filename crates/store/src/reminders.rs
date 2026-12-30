//! Which reminders were given. Local to this computer.

use std::collections::HashSet;

use rusqlite::params;

use crate::{Result, Store};

/// A key older than this can give nothing any more.
const KEPT_MS: i64 = 90 * 24 * 60 * 60 * 1000;

impl Store {
    pub fn reminder_keys(&self) -> Result<HashSet<String>> {
        let mut query = self.db.prepare("SELECT key FROM reminders")?;
        let keys = query.query_map([], |row| row.get(0))?;
        Ok(keys.collect::<rusqlite::Result<_>>()?)
    }

    pub fn mark_reminded(&self, keys: &[String], at: i64) -> Result<()> {
        let tx = self.transaction()?;
        for key in keys {
            tx.execute(
                "INSERT OR IGNORE INTO reminders (key, at) VALUES (?1, ?2)",
                params![key, at],
            )?;
        }
        tx.execute(
            "DELETE FROM reminders WHERE at < ?1",
            [at.saturating_sub(KEPT_MS)],
        )?;
        tx.commit()?;
        Ok(())
    }
}
