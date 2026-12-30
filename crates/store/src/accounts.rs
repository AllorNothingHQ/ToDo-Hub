//! The account, its sessions and the PCs that may sync. Local to this server, never synced.

use rusqlite::{OptionalExtension, Row, params};
use uuid::Uuid;

use crate::{Result, Store, now_ms};

#[derive(Debug, Clone)]
pub struct User {
    pub id: String,
    pub username: String,
    /// Empty until the account is claimed.
    pub password_hash: String,
}

/// A PC that was connected for sync.
#[derive(Debug, Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

fn read(row: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        username: row.get(1)?,
        password_hash: row.get(2)?,
    })
}

const ACTIVE: &str = "SELECT id, username, password_hash FROM users WHERE active = 1";

impl Store {
    /// Creates the first account when there is none.
    pub fn ensure_first_user(&self, username: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO users (id, username, created_at)
             SELECT ?1, ?2, ?3 WHERE NOT EXISTS (SELECT 1 FROM users)",
            params![Uuid::now_v7().to_string(), username, now_ms()],
        )?;
        Ok(())
    }

    /// The account first login sets: the one named `preferred`, or else the oldest admin.
    fn first_user(&self, preferred: &str) -> Result<Option<User>> {
        let sql =
            format!("{ACTIVE} AND role = 'admin' ORDER BY username <> ?1, created_at, id LIMIT 1");
        Ok(self.db.query_row(&sql, [preferred], read).optional()?)
    }

    /// The first account, claimed or not.
    pub fn first_account(&self, preferred: &str) -> Result<Option<User>> {
        self.first_user(preferred)
    }

    /// The first account, while it has no password.
    pub fn unclaimed_user(&self, preferred: &str) -> Result<Option<User>> {
        Ok(self
            .first_user(preferred)?
            .filter(|user| user.password_hash.is_empty()))
    }

    pub fn user_by_name(&self, username: &str) -> Result<Option<User>> {
        let sql = format!("{ACTIVE} AND username = ?1");
        Ok(self.db.query_row(&sql, [username], read).optional()?)
    }

    /// Sets the first password. `false`: the account already has one.
    pub fn claim(&self, id: &str, password_hash: &str) -> Result<bool> {
        let changed = self.db.execute(
            "UPDATE users SET password_hash = ?2 WHERE id = ?1 AND password_hash = ''",
            [id, password_hash],
        )?;
        if changed == 1 {
            // Nothing from before the claim stays signed in.
            self.db
                .execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
        }
        Ok(changed == 1)
    }

    pub fn set_password(&self, id: &str, password_hash: &str) -> Result<()> {
        self.db.execute(
            "UPDATE users SET password_hash = ?2 WHERE id = ?1",
            [id, password_hash],
        )?;
        Ok(())
    }

    /// Clears the first account's password, ends its sessions and removes every connected PC.
    pub fn unclaim(&self, preferred: &str) -> Result<Option<String>> {
        let Some(user) = self.first_user(preferred)? else {
            return Ok(None);
        };
        let tx = self.transaction()?;
        tx.execute(
            "UPDATE users SET password_hash = '' WHERE id = ?1",
            [&user.id],
        )?;
        tx.execute("DELETE FROM sessions WHERE user_id = ?1", [&user.id])?;
        tx.execute("DELETE FROM devices", [])?;
        tx.commit()?;
        Ok(Some(user.username))
    }

    /// Saves a new password unless it changed since `old` was read.
    pub fn replace_password(&self, id: &str, old: &str, new: &str) -> Result<bool> {
        let changed = self.db.execute(
            "UPDATE users SET password_hash = ?3 WHERE id = ?1 AND password_hash = ?2",
            [id, old, new],
        )?;
        Ok(changed == 1)
    }

    /// `false`: the password is no longer the one that was checked, so there is no session.
    pub fn add_session(
        &self,
        token_hash: &str,
        user_id: &str,
        password_hash: &str,
        expires_at: i64,
    ) -> Result<bool> {
        self.db
            .execute("DELETE FROM sessions WHERE expires_at <= ?1", [now_ms()])?;
        let added = self.db.execute(
            "INSERT INTO sessions (token_hash, user_id, expires_at)
             SELECT ?1, id, ?4 FROM users WHERE id = ?2 AND password_hash = ?3",
            params![token_hash, user_id, password_hash, expires_at],
        )?;
        Ok(added == 1)
    }

    /// The account signed in with this session, if it still runs.
    pub fn session_user(&self, token_hash: &str) -> Result<Option<User>> {
        let sql = format!(
            "{ACTIVE} AND password_hash <> '' AND id =
             (SELECT user_id FROM sessions WHERE token_hash = ?1 AND expires_at > ?2)"
        );
        Ok(self
            .db
            .query_row(&sql, params![token_hash, now_ms()], read)
            .optional()?)
    }

    pub fn end_session(&self, token_hash: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash])?;
        Ok(())
    }

    pub fn end_other_sessions(&self, user_id: &str, keep_hash: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM sessions WHERE user_id = ?1 AND token_hash <> ?2",
            [user_id, keep_hash],
        )?;
        Ok(())
    }

    pub fn add_device(&self, name: &str, token_hash: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO devices (id, name, token_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![Uuid::now_v7().to_string(), name, token_hash, now_ms()],
        )?;
        Ok(())
    }

    /// `true`: a connected PC has this token. Notes that it was just seen.
    pub fn use_device(&self, token_hash: &str) -> Result<bool> {
        let changed = self.db.execute(
            "UPDATE devices SET last_used_at = ?2 WHERE token_hash = ?1",
            params![token_hash, now_ms()],
        )?;
        Ok(changed == 1)
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        let mut query = self.db.prepare(
            "SELECT id, name, created_at, last_used_at FROM devices ORDER BY created_at, id",
        )?;
        let devices = query.query_map([], |row| {
            Ok(Device {
                id: row.get(0)?,
                name: row.get(1)?,
                created_at: row.get(2)?,
                last_used_at: row.get(3)?,
            })
        })?;
        Ok(devices.collect::<rusqlite::Result<_>>()?)
    }

    pub fn remove_device(&self, id: &str) -> Result<()> {
        self.db.execute("DELETE FROM devices WHERE id = ?1", [id])?;
        Ok(())
    }
}
