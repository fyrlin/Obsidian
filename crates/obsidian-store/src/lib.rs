// SPDX-License-Identifier: Apache-2.0

//! Persistent storage: SQLite schema and migrations, the batched event writer,
//! retention and history queries.

#![forbid(unsafe_code)]

mod query;
mod sessions;
mod writer;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use obsidian_core::{RawEvent, Timestamp};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{QueryBuilder, Sqlite, SqlitePool};

pub use query::{Bucket, Cursor, EventFilter, EventKind, EventRow, Page};
pub use sessions::SessionRow;
pub use writer::{WriterInput, WriterStats, spawn_writer};

/// The database file inside the data directory.
pub const DATABASE_FILE: &str = "obsidian.db";

/// How long to keep events, and how large the database may grow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention {
    /// Events older than this are deleted.
    pub max_age: Duration,
    /// Above this size, the oldest events are deleted.
    pub max_bytes: u64,
}

impl Default for Retention {
    /// 30 days, 1 GB (ADR-0012).
    fn default() -> Self {
        Self {
            max_age: Duration::from_secs(30 * 24 * 3600),
            max_bytes: 1_000_000_000,
        }
    }
}

/// An event to store, with details from the process table that the event
/// itself doesn't carry (a fork doesn't say which user it runs as).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEvent {
    /// The event.
    pub event: RawEvent,
    /// The process's user ID, if known.
    pub uid: Option<u32>,
    /// The program the process runs, if known.
    pub exe: Option<String>,
}

/// Size and range of the stored history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryStats {
    /// Number of stored events.
    pub events: u64,
    /// Time of the oldest event, in milliseconds since the Unix epoch.
    pub oldest: Option<u64>,
    /// Time of the newest event, in milliseconds since the Unix epoch.
    pub newest: Option<u64>,
    /// Space used by the data, in bytes.
    pub size_bytes: u64,
}

/// The event database.
#[derive(Clone, Debug)]
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    /// Opens (or creates) the database in `dir`, creating the directory
    /// readable only by its owner.
    pub async fn open(dir: &Path) -> anyhow::Result<Self> {
        create_private_dir(dir)?;
        let options = SqliteConnectOptions::new()
            .filename(dir.join(DATABASE_FILE))
            .create_if_missing(true)
            // WAL: readers don't block the writer, and a crash can't corrupt the database.
            .journal_mode(SqliteJournalMode::Wal)
            // In WAL mode, NORMAL is still crash-safe; a power cut can only lose the last batch.
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .with_context(|| format!("couldn't open the database in {}", dir.display()))?;
        Self::migrate(pool).await
    }

    /// A temporary database that lives only in memory (used for replays).
    pub async fn in_memory() -> anyhow::Result<Self> {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")?;
        // Each connection to ":memory:" is its own database, so keep exactly one, forever.
        let pool = SqlitePoolOptions::new()
            .min_connections(1)
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(options)
            .await?;
        Self::migrate(pool).await
    }

    async fn migrate(pool: SqlitePool) -> anyhow::Result<Self> {
        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .context("couldn't update the database schema")?;
        Ok(Self { pool })
    }

    /// Stores events in one transaction.
    pub async fn insert(&self, events: &[NewEvent]) -> anyhow::Result<()> {
        // SQLite limits the number of bound values per statement.
        const ROWS_PER_STATEMENT: usize = 500;
        let mut tx = self.pool.begin().await?;
        for chunk in events.chunks(ROWS_PER_STATEMENT) {
            let mut insert: QueryBuilder<Sqlite> = QueryBuilder::new(
                "INSERT INTO events (time, kind, pid, ppid, uid, gid, name, exe, args, args_truncated, \
                 exit_code, exit_signal, started, kernel_thread, cgroup_id) ",
            );
            insert.push_values(chunk, |mut row, new| {
                let r = EventRow::from_new(new);
                row.push_bind(r.time as i64)
                    .push_bind(r.kind.as_str())
                    .push_bind(r.pid)
                    .push_bind(r.ppid)
                    .push_bind(r.uid)
                    .push_bind(r.gid)
                    .push_bind(r.name)
                    .push_bind(r.exe)
                    .push_bind(
                        r.args
                            .map(|args| serde_json::to_string(&args).expect("strings serialize")),
                    )
                    .push_bind(r.args_truncated)
                    .push_bind(r.exit_code)
                    .push_bind(r.exit_signal)
                    .push_bind(r.started.map(|t| t as i64))
                    .push_bind(r.kernel_thread)
                    .push_bind(r.cgroup_id.map(|c| c as i64));
            });
            insert.build().execute(&mut *tx).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes everything (a replay started over).
    pub async fn clear(&self) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM events")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// How much is stored.
    pub async fn stats(&self) -> anyhow::Result<HistoryStats> {
        let (events, oldest, newest): (i64, Option<i64>, Option<i64>) =
            sqlx::query_as("SELECT COUNT(*), MIN(time), MAX(time) FROM events")
                .fetch_one(&self.pool)
                .await?;
        Ok(HistoryStats {
            events: events as u64,
            oldest: oldest.map(|t| t as u64 / 1_000_000),
            newest: newest.map(|t| t as u64 / 1_000_000),
            size_bytes: self.used_bytes().await?,
        })
    }

    /// Bytes of the database file that hold data (free pages don't count:
    /// SQLite reuses them before growing the file).
    async fn used_bytes(&self) -> anyhow::Result<u64> {
        let (pages,): (i64,) = sqlx::query_as("PRAGMA page_count")
            .fetch_one(&self.pool)
            .await?;
        let (free,): (i64,) = sqlx::query_as("PRAGMA freelist_count")
            .fetch_one(&self.pool)
            .await?;
        let (size,): (i64,) = sqlx::query_as("PRAGMA page_size")
            .fetch_one(&self.pool)
            .await?;
        Ok(((pages - free).max(0) * size) as u64)
    }

    /// Deletes events beyond the retention limits, oldest first, in small
    /// batches so the database is never locked for long. Returns how many
    /// were deleted.
    pub async fn apply_retention(
        &self,
        retention: Retention,
        now: Timestamp,
    ) -> anyhow::Result<u64> {
        const BATCH: i64 = 5_000;
        let cutoff = now
            .as_nanos()
            .saturating_sub(retention.max_age.as_nanos() as u64) as i64;
        let mut deleted = 0;
        loop {
            let result = sqlx::query(
                "DELETE FROM events WHERE id IN (SELECT id FROM events WHERE time < ? ORDER BY time LIMIT ?)",
            )
            .bind(cutoff)
            .bind(BATCH)
            .execute(&self.pool)
            .await?;
            deleted += result.rows_affected();
            if result.rows_affected() < BATCH as u64 {
                break;
            }
            tokio::task::yield_now().await;
        }
        while self.used_bytes().await? > retention.max_bytes {
            let result = sqlx::query(
                "DELETE FROM events WHERE id IN (SELECT id FROM events ORDER BY time LIMIT ?)",
            )
            .bind(BATCH)
            .execute(&self.pool)
            .await?;
            if result.rows_affected() == 0 {
                break;
            }
            deleted += result.rows_affected();
            tokio::task::yield_now().await;
        }
        Ok(deleted)
    }

    /// Runs [`Store::apply_retention`] every `interval`, until the store is dropped.
    pub fn spawn_retention(
        &self,
        retention: Retention,
        interval: Duration,
    ) -> tokio::task::JoinHandle<()> {
        let store = self.clone();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(interval);
            loop {
                ticks.tick().await;
                match store
                    .apply_retention(retention, Timestamp::from(std::time::SystemTime::now()))
                    .await
                {
                    Ok(0) => {}
                    Ok(n) => tracing::info!("deleted {n} events older than the retention limits"),
                    Err(err) => tracing::warn!("retention failed: {err:#}"),
                }
            }
        })
    }

    pub(crate) fn pool(&self) -> &SqlitePool {
        &self.pool
    }
}

/// Creates `dir` (and its parents) with permissions 0700 if it doesn't exist.
fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("couldn't create {}", dir.display()))
}
