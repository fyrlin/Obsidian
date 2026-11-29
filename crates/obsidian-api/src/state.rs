// SPDX-License-Identifier: Apache-2.0

//! The live state the API serves: the process table, plus a stream of
//! numbered updates so browsers can mirror it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use obsidian_core::{
    Change, Process, ProcessId, ProcessTable, RawEvent, SnapshotProcess, Timestamp,
};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::users::UserNames;

/// How many updates a slow WebSocket client may fall behind before it's
/// told to resync.
const UPDATE_BUFFER: usize = 1024;

/// Where events come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceMode {
    /// The kernel probes.
    Live,
    /// A recording being played back.
    Replay,
    /// Nothing: the probes couldn't be loaded.
    Unavailable,
}

/// Whether one probe is attached.
#[derive(Clone, Debug, Serialize)]
pub struct ProbeInfo {
    /// Probe name, e.g. `sched_process_exec`.
    pub name: String,
    /// Why it failed, if it did.
    pub error: Option<String>,
}

/// Events lost on the way, by cause.
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dropped {
    /// Lost in the kernel because the ring buffer was full.
    pub kernel: u64,
    /// Lost because the pipeline fell behind.
    pub pipeline: u64,
}

/// Reads the current drop counters.
pub type DropCounter = Arc<dyn Fn() -> Dropped + Send + Sync>;

/// A description of the event source, shown in the UI.
#[derive(Clone)]
pub struct SourceInfo {
    /// Where events come from.
    pub mode: SourceMode,
    /// A short explanation, like the replay file name or why probes failed.
    pub detail: Option<String>,
    /// The probes and whether they're attached.
    pub probes: Vec<ProbeInfo>,
    /// Drop counters, if the source has any.
    pub dropped: Option<DropCounter>,
}

impl SourceInfo {
    /// A source with no events at all.
    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self {
            mode: SourceMode::Unavailable,
            detail: Some(detail.into()),
            probes: Vec::new(),
            dropped: None,
        }
    }
}

/// One process as the browser sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessView {
    /// Unique record ID (PIDs get reused, these don't).
    pub id: u64,
    /// Linux process ID.
    pub pid: u32,
    /// Current parent PID.
    pub ppid: u32,
    /// The record of the process that started this one.
    pub parent_id: Option<u64>,
    /// Process name.
    pub name: String,
    /// Program path.
    pub exe: Option<String>,
    /// Arguments, `argv[0]` first.
    pub args: Vec<String>,
    /// Whether the arguments were cut off.
    pub args_truncated: bool,
    /// User ID.
    pub uid: Option<u32>,
    /// User name, if known.
    pub user: Option<String>,
    /// Group ID.
    pub gid: Option<u32>,
    /// Whether it's a kernel thread.
    pub kernel_thread: bool,
    /// Start time, milliseconds since the Unix epoch.
    pub started_at: Option<u64>,
    /// Set once it exited.
    pub exit: Option<ExitView>,
}

/// How a process exited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ExitView {
    /// When, in milliseconds since the Unix epoch.
    pub at: u64,
    /// Exit code, if it exited normally.
    pub code: Option<i32>,
    /// Signal number, if it was killed.
    pub signal: Option<i32>,
}

/// Everything at one sequence number.
#[derive(Debug, Serialize)]
pub struct Snapshot {
    /// The sequence number of the last update included.
    pub seq: u64,
    /// All processes.
    pub processes: Vec<ProcessView>,
}

/// One process with its family.
#[derive(Debug, Serialize)]
pub struct ProcessDetail {
    /// The process itself.
    pub process: ProcessView,
    /// Its ancestors, oldest first.
    pub ancestors: Vec<ProcessView>,
    /// The processes it started.
    pub children: Vec<ProcessView>,
}

/// What one event changed, numbered so clients can line it up with a
/// [`Snapshot`].
#[derive(Clone, Debug, Default, Serialize)]
pub struct Update {
    /// Increases by one with every update.
    pub seq: u64,
    /// If set, everything was replaced (a replay started over): reload.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
    /// Processes that are new or changed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub upsert: Vec<ProcessView>,
    /// IDs of processes that were removed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<u64>,
}

struct Inner {
    table: ProcessTable,
    seq: u64,
}

/// The shared state behind the API.
pub struct LiveState {
    inner: RwLock<Inner>,
    updates: broadcast::Sender<Arc<Update>>,
    users: UserNames,
    source: SourceInfo,
    events: AtomicU64,
}

impl LiveState {
    /// Wraps a process table.
    pub fn new(table: ProcessTable, users: UserNames, source: SourceInfo) -> Self {
        let (updates, _) = broadcast::channel(UPDATE_BUFFER);
        Self {
            inner: RwLock::new(Inner { table, seq: 0 }),
            updates,
            users,
            source,
            events: AtomicU64::new(0),
        }
    }

    /// Applies an event and tells subscribers what changed.
    pub fn apply(&self, event: &RawEvent) -> Option<Change> {
        self.events.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.write();
        let change = inner.table.apply(event);
        let effects = inner.table.take_side_effects();
        let changed = change
            .map(Change::process)
            .into_iter()
            .chain(effects.updated);
        let upsert: Vec<_> = changed
            .filter_map(|id| inner.table.get(id))
            .map(|p| self.view(p))
            .collect();
        let remove: Vec<_> = effects.removed.iter().map(|id| id.0).collect();
        if !upsert.is_empty() || !remove.is_empty() {
            self.publish(
                &mut inner,
                Update {
                    upsert,
                    remove,
                    ..Default::default()
                },
            );
        }
        change
    }

    /// Replaces the whole table, e.g. when a replay starts over.
    pub fn reset(&self, snapshot: Vec<SnapshotProcess>) {
        let mut inner = self.write();
        inner.table = ProcessTable::default();
        inner.table.load_snapshot(snapshot);
        self.publish(
            &mut inner,
            Update {
                reset: true,
                ..Default::default()
            },
        );
    }

    fn publish(&self, inner: &mut Inner, mut update: Update) {
        inner.seq += 1;
        update.seq = inner.seq;
        // Sent while holding the lock, so updates go out in sequence order.
        // An error only means nobody is listening.
        let _ = self.updates.send(Arc::new(update));
    }

    /// Subscribes to updates. Call this *before* taking a snapshot, so no
    /// update falls in between.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Update>> {
        self.updates.subscribe()
    }

    /// The current sequence number.
    pub fn seq(&self) -> u64 {
        self.read().seq
    }

    /// All processes.
    pub fn snapshot(&self) -> Snapshot {
        let inner = self.read();
        let mut processes: Vec<_> = inner.table.iter().map(|p| self.view(p)).collect();
        processes.sort_by_key(|p| p.id);
        Snapshot {
            seq: inner.seq,
            processes,
        }
    }

    /// One process and its family.
    pub fn process(&self, id: u64) -> Option<ProcessDetail> {
        let inner = self.read();
        let table = &inner.table;
        let process = table.get(ProcessId(id))?;
        let mut ancestors: Vec<_> = table.ancestors(process.id).map(|p| self.view(p)).collect();
        ancestors.reverse();
        let children = process
            .children()
            .filter_map(|child| table.get(child))
            .map(|p| self.view(p))
            .collect();
        Some(ProcessDetail {
            process: self.view(process),
            ancestors,
            children,
        })
    }

    /// Runs `f` with read access to the table.
    pub fn with_table<R>(&self, f: impl FnOnce(&ProcessTable) -> R) -> R {
        f(&self.read().table)
    }

    /// Number of running processes.
    pub fn live_count(&self) -> usize {
        self.read().table.live_count()
    }

    /// Total events applied since startup.
    pub fn event_count(&self) -> u64 {
        self.events.load(Ordering::Relaxed)
    }

    /// User names.
    pub fn users(&self) -> &UserNames {
        &self.users
    }

    /// The event source.
    pub fn source(&self) -> &SourceInfo {
        &self.source
    }

    fn view(&self, p: &Process) -> ProcessView {
        ProcessView {
            id: p.id.0,
            pid: p.pid,
            ppid: p.ppid,
            parent_id: p.parent.map(|id| id.0),
            name: p.comm.to_string(),
            exe: p.exe.as_ref().map(ToString::to_string),
            args: p.args.iter().map(ToString::to_string).collect(),
            args_truncated: p.args_truncated,
            uid: p.uid,
            user: p.uid.and_then(|uid| self.users.get(uid)).map(str::to_owned),
            gid: p.gid,
            kernel_thread: p.kernel_thread,
            started_at: p.started.map(millis),
            exit: p.exit.map(|exit| ExitView {
                at: millis(exit.time),
                code: match exit.status {
                    Some(obsidian_core::ExitStatus::Code(code)) => Some(code),
                    _ => None,
                },
                signal: match exit.status {
                    Some(obsidian_core::ExitStatus::Signal(signal)) => Some(signal),
                    _ => None,
                },
            }),
        }
    }

    // A panic while holding the lock can't leave the table half-updated in a
    // way that matters more than stopping, so a poisoned lock is just used.
    fn read(&self) -> RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }
}

fn millis(t: Timestamp) -> u64 {
    t.as_nanos() / 1_000_000
}
