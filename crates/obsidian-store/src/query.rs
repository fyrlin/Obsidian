// SPDX-License-Identifier: Apache-2.0

//! Reading history back: filtering, paging, the timeline histogram, exports.

use std::fmt;
use std::str::FromStr;

use obsidian_core::{ByteString, ExitStatus, RawEvent, SnapshotProcess, Timestamp};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite};

use crate::{NewEvent, Store};

/// Most events returned by one page.
pub const MAX_PAGE: u32 = 500;

/// The kinds of stored events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    /// A process was created.
    Fork,
    /// A process ran a new program.
    Exec,
    /// A process exited.
    Exit,
}

impl EventKind {
    /// All kinds.
    pub const ALL: [EventKind; 3] = [Self::Fork, Self::Exec, Self::Exit];

    /// The name used in the database and the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fork => "fork",
            Self::Exec => "exec",
            Self::Exit => "exit",
        }
    }
}

impl FromStr for EventKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| format!("unknown event kind {s:?}"))
    }
}

/// One stored event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRow {
    /// Row ID (0 before it's stored).
    pub id: i64,
    /// Nanoseconds since the Unix epoch.
    pub time: u64,
    /// What happened.
    pub kind: EventKind,
    /// Process ID.
    pub pid: u32,
    /// Parent process ID.
    pub ppid: u32,
    /// User ID, if known.
    pub uid: Option<u32>,
    /// Group ID (exec events).
    pub gid: Option<u32>,
    /// Process name.
    pub name: String,
    /// Program path, if known.
    pub exe: Option<String>,
    /// Arguments (exec events only).
    pub args: Option<Vec<String>>,
    /// Whether the arguments were cut off.
    pub args_truncated: bool,
    /// Exit code (exit events that exited normally).
    pub exit_code: Option<i32>,
    /// Signal (exit events that were killed).
    pub exit_signal: Option<i32>,
    /// When the process started (exit events), nanoseconds since the Unix epoch.
    pub started: Option<u64>,
    /// Whether it's a kernel thread (fork events).
    pub kernel_thread: bool,
    /// The cgroup.
    pub cgroup_id: Option<u64>,
}

fn text(b: &ByteString) -> String {
    String::from_utf8_lossy(b.as_bytes()).into_owned()
}

impl EventRow {
    pub(crate) fn from_new(new: &NewEvent) -> Self {
        let base = |kind, time: Timestamp, pid, ppid, name: &ByteString| EventRow {
            id: 0,
            time: time.as_nanos(),
            kind,
            pid,
            ppid,
            uid: new.uid,
            gid: None,
            name: text(name),
            exe: new.exe.clone(),
            args: None,
            args_truncated: false,
            exit_code: None,
            exit_signal: None,
            started: None,
            kernel_thread: false,
            cgroup_id: None,
        };
        match &new.event {
            RawEvent::Fork(e) => EventRow {
                kernel_thread: e.kernel_thread,
                cgroup_id: Some(e.cgroup_id),
                ..base(EventKind::Fork, e.time, e.pid, e.ppid, &e.comm)
            },
            RawEvent::Exec(e) => EventRow {
                uid: Some(e.uid),
                gid: Some(e.gid),
                exe: Some(text(&e.filename)),
                args: Some(e.args.iter().map(text).collect()),
                args_truncated: e.args_truncated,
                cgroup_id: Some(e.cgroup_id),
                ..base(EventKind::Exec, e.time, e.pid, e.ppid, &e.comm)
            },
            RawEvent::Exit(e) => EventRow {
                exit_code: match e.status {
                    ExitStatus::Code(code) => Some(code),
                    ExitStatus::Signal(_) => None,
                },
                exit_signal: match e.status {
                    ExitStatus::Signal(signal) => Some(signal),
                    ExitStatus::Code(_) => None,
                },
                started: Some(e.started.as_nanos()),
                ..base(EventKind::Exit, e.time, e.pid, e.ppid, &e.comm)
            },
        }
    }

    /// Turns the row back into an event (for exporting a recording).
    pub fn to_raw(&self) -> RawEvent {
        let time = Timestamp::from_nanos(self.time);
        let comm = ByteString::from(self.name.as_str());
        match self.kind {
            EventKind::Fork => RawEvent::Fork(obsidian_core::ForkEvent {
                time,
                pid: self.pid,
                ppid: self.ppid,
                comm,
                kernel_thread: self.kernel_thread,
                cgroup_id: self.cgroup_id.unwrap_or(0),
            }),
            EventKind::Exec => RawEvent::Exec(obsidian_core::ExecEvent {
                time,
                pid: self.pid,
                ppid: self.ppid,
                uid: self.uid.unwrap_or(0),
                gid: self.gid.unwrap_or(0),
                comm,
                filename: ByteString::from(self.exe.as_deref().unwrap_or_default()),
                args: self
                    .args
                    .iter()
                    .flatten()
                    .map(|a| ByteString::from(a.as_str()))
                    .collect(),
                args_truncated: self.args_truncated,
                cgroup_id: self.cgroup_id.unwrap_or(0),
            }),
            EventKind::Exit => RawEvent::Exit(obsidian_core::ExitEvent {
                time,
                pid: self.pid,
                ppid: self.ppid,
                status: match (self.exit_code, self.exit_signal) {
                    (_, Some(signal)) => ExitStatus::Signal(signal),
                    (code, None) => ExitStatus::Code(code.unwrap_or(0)),
                },
                started: Timestamp::from_nanos(self.started.unwrap_or(self.time)),
                comm,
            }),
        }
    }

    fn from_row(row: &SqliteRow) -> sqlx::Result<Self> {
        let kind: String = row.try_get("kind")?;
        let args: Option<String> = row.try_get("args")?;
        Ok(EventRow {
            id: row.try_get("id")?,
            time: row.try_get::<i64, _>("time")? as u64,
            kind: kind
                .parse()
                .map_err(|e: String| sqlx::Error::Decode(e.into()))?,
            pid: row.try_get("pid")?,
            ppid: row.try_get("ppid")?,
            uid: row.try_get("uid")?,
            gid: row.try_get("gid")?,
            name: row.try_get("name")?,
            exe: row.try_get("exe")?,
            args: args
                .map(|a| serde_json::from_str(&a))
                .transpose()
                .map_err(|e| sqlx::Error::Decode(e.into()))?,
            args_truncated: row.try_get("args_truncated")?,
            exit_code: row.try_get("exit_code")?,
            exit_signal: row.try_get("exit_signal")?,
            started: row.try_get::<Option<i64>, _>("started")?.map(|t| t as u64),
            kernel_thread: row.try_get("kernel_thread")?,
            cgroup_id: row
                .try_get::<Option<i64>, _>("cgroup_id")?
                .map(|c| c as u64),
        })
    }
}

/// Which events to return. Every field narrows the result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventFilter {
    /// From this time (inclusive).
    pub from: Option<Timestamp>,
    /// Until this time (exclusive).
    pub to: Option<Timestamp>,
    /// Only these kinds (empty: all).
    pub kinds: Vec<EventKind>,
    /// Only this process ID.
    pub pid: Option<u32>,
    /// Only this user ID.
    pub uid: Option<u32>,
    /// Text that must appear in the name, program or arguments (case-insensitive).
    pub text: Option<String>,
}

impl EventFilter {
    fn push_where(&self, sql: &mut QueryBuilder<Sqlite>) {
        sql.push(" WHERE 1=1");
        if let Some(from) = self.from {
            sql.push(" AND time >= ").push_bind(from.as_nanos() as i64);
        }
        if let Some(to) = self.to {
            sql.push(" AND time < ").push_bind(to.as_nanos() as i64);
        }
        if !self.kinds.is_empty() {
            sql.push(" AND kind IN (");
            let mut kinds = sql.separated(", ");
            for kind in &self.kinds {
                kinds.push_bind(kind.as_str());
            }
            sql.push(")");
        }
        if let Some(pid) = self.pid {
            sql.push(" AND pid = ").push_bind(pid);
        }
        if let Some(uid) = self.uid {
            sql.push(" AND uid = ").push_bind(uid);
        }
        if let Some(text) = self
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            // Match literally: escape LIKE's wildcards.
            let pattern = format!(
                "%{}%",
                text.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            );
            sql.push(" AND (name LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR exe LIKE ")
                .push_bind(pattern.clone())
                .push(" ESCAPE '\\' OR args LIKE ")
                .push_bind(pattern)
                .push(" ESCAPE '\\')");
        }
    }
}

/// Where a page ends; pass it back to get the next (older) page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    time: u64,
    id: i64,
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.time, self.id)
    }
}

impl FromStr for Cursor {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (time, id) = s.split_once('.').ok_or("invalid cursor")?;
        Ok(Self {
            time: time.parse().map_err(|_| "invalid cursor")?,
            id: id.parse().map_err(|_| "invalid cursor")?,
        })
    }
}

/// One page of events, newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    /// The events.
    pub events: Vec<EventRow>,
    /// Where to continue, if there are more.
    pub next: Option<Cursor>,
}

/// Event counts in one slice of time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Bucket {
    /// Start of the slice, in milliseconds since the Unix epoch.
    pub start: u64,
    /// Fork events.
    pub fork: u64,
    /// Exec events.
    pub exec: u64,
    /// Exit events.
    pub exit: u64,
}

impl Store {
    /// Events matching `filter`, newest first, after `before` (from a
    /// previous page), at most `limit` of them.
    pub async fn events(
        &self,
        filter: &EventFilter,
        before: Option<Cursor>,
        limit: u32,
    ) -> anyhow::Result<Page> {
        let limit = limit.clamp(1, MAX_PAGE);
        let mut sql = QueryBuilder::new("SELECT * FROM events");
        filter.push_where(&mut sql);
        if let Some(cursor) = before {
            sql.push(" AND (time < ")
                .push_bind(cursor.time as i64)
                .push(" OR (time = ")
                .push_bind(cursor.time as i64)
                .push(" AND id < ")
                .push_bind(cursor.id)
                .push("))");
        }
        // One extra row tells whether there's another page.
        sql.push(" ORDER BY time DESC, id DESC LIMIT ")
            .push_bind(i64::from(limit) + 1);
        let rows = sql.build().fetch_all(self.pool()).await?;
        let mut events = rows
            .iter()
            .map(EventRow::from_row)
            .collect::<sqlx::Result<Vec<_>>>()?;
        let next = if events.len() > limit as usize {
            events.truncate(limit as usize);
            events.last().map(|e| Cursor {
                time: e.time,
                id: e.id,
            })
        } else {
            None
        };
        Ok(Page { events, next })
    }

    /// Up to `limit` events matching `filter`, oldest first (for exports).
    pub async fn export(&self, filter: &EventFilter, limit: u32) -> anyhow::Result<Vec<EventRow>> {
        let mut sql = QueryBuilder::new("SELECT * FROM events");
        filter.push_where(&mut sql);
        sql.push(" ORDER BY time, id LIMIT ")
            .push_bind(i64::from(limit));
        let rows = sql.build().fetch_all(self.pool()).await?;
        Ok(rows
            .iter()
            .map(EventRow::from_row)
            .collect::<sqlx::Result<_>>()?)
    }

    /// Counts per event kind in `buckets` equal slices of `filter.from..filter.to`.
    pub async fn histogram(
        &self,
        filter: &EventFilter,
        buckets: u32,
    ) -> anyhow::Result<Vec<Bucket>> {
        let (Some(from), Some(to)) = (filter.from, filter.to) else {
            anyhow::bail!("a histogram needs a time range");
        };
        let buckets = buckets.clamp(1, 1_000);
        let span = to.as_nanos().saturating_sub(from.as_nanos()).max(1);
        let width = span.div_ceil(u64::from(buckets)).max(1);

        let mut sql = QueryBuilder::new("SELECT (time - ");
        sql.push_bind(from.as_nanos() as i64)
            .push(") / ")
            .push_bind(width as i64)
            .push(" AS bucket, kind, COUNT(*) AS count FROM events");
        filter.push_where(&mut sql);
        sql.push(" GROUP BY bucket, kind");
        let rows = sql.build().fetch_all(self.pool()).await?;

        let mut result: Vec<Bucket> = (0..u64::from(buckets))
            .map(|i| Bucket {
                start: (from.as_nanos() + i * width) / 1_000_000,
                ..Default::default()
            })
            .collect();
        for row in rows {
            let index: i64 = row.try_get("bucket")?;
            let kind: String = row.try_get("kind")?;
            let count: i64 = row.try_get("count")?;
            let Some(bucket) = usize::try_from(index).ok().and_then(|i| result.get_mut(i)) else {
                continue;
            };
            match kind.parse::<EventKind>() {
                Ok(EventKind::Fork) => bucket.fork += count as u64,
                Ok(EventKind::Exec) => bucket.exec += count as u64,
                Ok(EventKind::Exit) => bucket.exit += count as u64,
                Err(_) => {}
            }
        }
        Ok(result)
    }

    /// The processes that were running at `time`, as far as the stored
    /// history knows: each PID's latest event before `time`, unless it was
    /// an exit. Used as the starting point of an exported recording.
    pub async fn running_at(&self, time: Timestamp) -> anyhow::Result<Vec<SnapshotProcess>> {
        let rows = sqlx::query(
            "SELECT e.* FROM events e \
             JOIN (SELECT MAX(id) AS id FROM events WHERE time < ? GROUP BY pid) latest ON e.id = latest.id \
             WHERE e.kind != 'exit' ORDER BY e.pid",
        )
        .bind(time.as_nanos() as i64)
        .fetch_all(self.pool())
        .await?;
        rows.iter()
            .map(|row| {
                let e = EventRow::from_row(row)?;
                Ok(SnapshotProcess {
                    pid: e.pid,
                    ppid: e.ppid,
                    comm: e.name.as_str().into(),
                    exe: e.exe.as_deref().map(ByteString::from),
                    args: e
                        .args
                        .unwrap_or_default()
                        .iter()
                        .map(|a| ByteString::from(a.as_str()))
                        .collect(),
                    args_truncated: e.args_truncated,
                    uid: e.uid,
                    gid: e.gid,
                    kernel_thread: e.kernel_thread,
                    started: None,
                })
            })
            .collect::<sqlx::Result<_>>()
            .map_err(Into::into)
    }
}
