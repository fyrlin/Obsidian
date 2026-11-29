// SPDX-License-Identifier: Apache-2.0

//! Browser sessions (the store only ever sees hashes of session tokens).

use serde::Serialize;
use sqlx::Row;

use crate::Store;

/// One signed-in browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRow {
    /// SHA-256 of the session token, hex. Never shown to anyone.
    #[serde(skip)]
    pub token_hash: String,
    /// When it signed in, milliseconds since the Unix epoch.
    pub created: u64,
    /// When it was last used.
    pub last_used: u64,
    /// The browser's description of itself.
    pub user_agent: Option<String>,
}

impl SessionRow {
    /// A short ID that identifies the session in lists, without revealing
    /// its hash.
    pub fn public_id(&self) -> &str {
        &self.token_hash[..16.min(self.token_hash.len())]
    }
}

impl Store {
    /// Saves a new session.
    pub async fn create_session(&self, session: &SessionRow) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO sessions (token_hash, created, last_used, user_agent) VALUES (?, ?, ?, ?)",
        )
        .bind(&session.token_hash)
        .bind(session.created as i64)
        .bind(session.last_used as i64)
        .bind(&session.user_agent)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Looks up a session by token hash.
    pub async fn session(&self, token_hash: &str) -> anyhow::Result<Option<SessionRow>> {
        let row = sqlx::query("SELECT * FROM sessions WHERE token_hash = ?")
            .bind(token_hash)
            .fetch_optional(self.pool())
            .await?;
        row.map(|row| from_row(&row)).transpose()
    }

    /// Records that a session was used.
    pub async fn touch_session(&self, token_hash: &str, now: u64) -> anyhow::Result<()> {
        sqlx::query("UPDATE sessions SET last_used = ? WHERE token_hash = ?")
            .bind(now as i64)
            .bind(token_hash)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// All sessions, newest first.
    pub async fn sessions(&self) -> anyhow::Result<Vec<SessionRow>> {
        let rows = sqlx::query("SELECT * FROM sessions ORDER BY created DESC")
            .fetch_all(self.pool())
            .await?;
        rows.iter().map(from_row).collect()
    }

    /// Deletes sessions: one by hash, or all with `None`.
    pub async fn delete_sessions(&self, token_hash: Option<&str>) -> anyhow::Result<u64> {
        let result = match token_hash {
            Some(hash) => {
                sqlx::query("DELETE FROM sessions WHERE token_hash = ?")
                    .bind(hash)
                    .execute(self.pool())
                    .await?
            }
            None => {
                sqlx::query("DELETE FROM sessions")
                    .execute(self.pool())
                    .await?
            }
        };
        Ok(result.rows_affected())
    }

    /// Deletes sessions not used since `cutoff` (milliseconds since the epoch).
    pub async fn delete_idle_sessions(&self, cutoff: u64) -> anyhow::Result<u64> {
        let result = sqlx::query("DELETE FROM sessions WHERE last_used < ?")
            .bind(cutoff as i64)
            .execute(self.pool())
            .await?;
        Ok(result.rows_affected())
    }
}

fn from_row(row: &sqlx::sqlite::SqliteRow) -> anyhow::Result<SessionRow> {
    Ok(SessionRow {
        token_hash: row.try_get("token_hash")?,
        created: row.try_get::<i64, _>("created")? as u64,
        last_used: row.try_get::<i64, _>("last_used")? as u64,
        user_agent: row.try_get("user_agent")?,
    })
}
