// SPDX-License-Identifier: Apache-2.0

//! The live process table: every running process, plus recently exited ones,
//! linked into a tree of who started whom.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::bytes::ByteString;
use crate::event::{ExecEvent, ExitEvent, ExitStatus, ForkEvent, Pid, RawEvent, Timestamp};

/// How far apart a fork event and a `/proc` start time can be and still be the
/// same process. `/proc` start times have a resolution of one clock tick
/// (usually 10 ms).
const SNAPSHOT_TOLERANCE: Duration = Duration::from_millis(100);

/// A unique ID for a process record.
///
/// Linux reuses PIDs, so a PID alone can't identify a process over time. The
/// table gives every record its own ID, which is never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProcessId(pub u64);

/// How a process exited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    /// When it exited.
    pub time: Timestamp,
    /// How it ended, or `None` if the exit itself was missed and only noticed
    /// later (for example when its PID was reused).
    pub status: Option<ExitStatus>,
}

/// One process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    /// This record's unique ID.
    pub id: ProcessId,
    /// The Linux process ID.
    pub pid: Pid,
    /// The current parent PID, as last reported by the kernel. When a parent
    /// exits, the kernel moves its children to another process, so this can
    /// differ from [`Process::parent`].
    pub ppid: Pid,
    /// The process that started this one, if it's known.
    pub parent: Option<ProcessId>,
    /// The process name.
    pub comm: ByteString,
    /// The program it runs, if known.
    pub exe: Option<ByteString>,
    /// Its arguments, `argv[0]` first.
    pub args: Vec<ByteString>,
    /// Whether the arguments were cut off at the length limit.
    pub args_truncated: bool,
    /// Real user ID, if known.
    pub uid: Option<u32>,
    /// Real group ID, if known.
    pub gid: Option<u32>,
    /// Its cgroup, if known.
    pub cgroup_id: Option<u64>,
    /// Whether it's a kernel thread.
    pub kernel_thread: bool,
    /// When it started, if known.
    pub started: Option<Timestamp>,
    /// Set once the process has exited.
    pub exit: Option<Exit>,
    /// Whether this record came from the startup scan rather than a live event.
    pub from_snapshot: bool,
    children: BTreeSet<ProcessId>,
    /// Set when the record is due to be removed but still has children.
    remove_when_childless: bool,
}

impl Process {
    /// The processes this one started.
    pub fn children(&self) -> impl Iterator<Item = ProcessId> + '_ {
        self.children.iter().copied()
    }

    /// Whether the process is still running.
    pub fn is_alive(&self) -> bool {
        self.exit.is_none()
    }

    /// How long it ran, if both its start and its exit are known.
    pub fn runtime(&self) -> Option<Duration> {
        Some(self.exit?.time.duration_since(self.started?))
    }
}

/// A process found by scanning `/proc` at startup.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapshotProcess {
    /// The process ID.
    pub pid: Pid,
    /// The parent process ID.
    pub ppid: Pid,
    /// The process name.
    pub comm: ByteString,
    /// The program it runs, if it could be read.
    pub exe: Option<ByteString>,
    /// Its arguments.
    pub args: Vec<ByteString>,
    /// Whether the arguments were cut off at the length limit.
    pub args_truncated: bool,
    /// Real user ID.
    pub uid: Option<u32>,
    /// Real group ID.
    pub gid: Option<u32>,
    /// Whether it's a kernel thread.
    pub kernel_thread: bool,
    /// When it started.
    pub started: Option<Timestamp>,
}

/// What an event changed in the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// A new process appeared.
    Started(ProcessId),
    /// A process ran a new program.
    Exec(ProcessId),
    /// A process exited.
    Exited(ProcessId),
}

impl Change {
    /// The process that changed.
    pub fn process(self) -> ProcessId {
        match self {
            Self::Started(id) | Self::Exec(id) | Self::Exited(id) => id,
        }
    }
}

/// Changes an event caused besides the one it reports: records removed to
/// make room, and processes found to have exited without an exit event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SideEffects {
    /// Records whose state changed.
    pub updated: Vec<ProcessId>,
    /// Records that were removed from the table.
    pub removed: Vec<ProcessId>,
}

/// All known processes, linked into a tree.
///
/// Exited processes stay in the table for a while, so the tree can still show
/// them and the full ancestry of a short-lived process stays available. An
/// exited process is only removed once it has no children left in the table.
#[derive(Debug)]
pub struct ProcessTable {
    records: HashMap<ProcessId, Process>,
    /// Running processes by PID.
    live: HashMap<Pid, ProcessId>,
    /// Exited processes, oldest first.
    exited: VecDeque<ProcessId>,
    max_exited: usize,
    next_id: u64,
    side_effects: SideEffects,
}

impl Default for ProcessTable {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl ProcessTable {
    /// Creates an empty table that keeps up to `max_exited` exited processes
    /// (more if they still have children in the table).
    pub fn new(max_exited: usize) -> Self {
        Self {
            records: HashMap::new(),
            live: HashMap::new(),
            exited: VecDeque::new(),
            max_exited: max_exited.max(1),
            next_id: 1,
            side_effects: SideEffects::default(),
        }
    }

    /// Number of records, running and exited.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the table is empty.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Number of running processes.
    pub fn live_count(&self) -> usize {
        self.live.len()
    }

    /// Looks up a record.
    pub fn get(&self, id: ProcessId) -> Option<&Process> {
        self.records.get(&id)
    }

    /// Looks up a running process by PID.
    pub fn get_live(&self, pid: Pid) -> Option<&Process> {
        self.live.get(&pid).and_then(|id| self.records.get(id))
    }

    /// Iterates over all records, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = &Process> {
        self.records.values()
    }

    /// Processes without a known parent, such as `init`, `kthreadd`, or
    /// processes whose parent was never seen.
    pub fn roots(&self) -> impl Iterator<Item = &Process> {
        self.records.values().filter(|p| p.parent.is_none())
    }

    /// The parent, grandparent and so on of a process, nearest first.
    pub fn ancestors(&self, id: ProcessId) -> impl Iterator<Item = &Process> {
        let mut next = self.get(id).and_then(|p| p.parent);
        std::iter::from_fn(move || {
            let process = self.get(next?)?;
            next = process.parent;
            Some(process)
        })
    }

    /// Loads the processes found at startup.
    ///
    /// Parents are linked by PID once all processes are inserted, so the
    /// order of `processes` doesn't matter.
    pub fn load_snapshot(&mut self, processes: impl IntoIterator<Item = SnapshotProcess>) {
        let mut inserted = Vec::new();
        for p in processes {
            if self.live.contains_key(&p.pid) {
                continue;
            }
            let id = self.insert(Process {
                id: ProcessId(0),
                pid: p.pid,
                ppid: p.ppid,
                parent: None,
                comm: p.comm,
                exe: p.exe,
                args: p.args,
                args_truncated: p.args_truncated,
                uid: p.uid,
                gid: p.gid,
                cgroup_id: None,
                kernel_thread: p.kernel_thread,
                started: p.started,
                exit: None,
                from_snapshot: true,
                children: BTreeSet::new(),
                remove_when_childless: false,
            });
            inserted.push(id);
        }
        for id in inserted {
            let ppid = self.records[&id].ppid;
            if let Some(&parent) = self.live.get(&ppid).filter(|&&parent| parent != id) {
                self.link(id, parent);
            }
        }
    }

    /// Takes the side effects collected since the last call. Anyone mirroring
    /// the table (like the browser) needs these to stay in sync.
    pub fn take_side_effects(&mut self) -> SideEffects {
        std::mem::take(&mut self.side_effects)
    }

    /// Applies one event and reports what changed, if anything.
    pub fn apply(&mut self, event: &RawEvent) -> Option<Change> {
        match event {
            RawEvent::Fork(e) => self.apply_fork(e),
            RawEvent::Exec(e) => Some(self.apply_exec(e)),
            RawEvent::Exit(e) => self.apply_exit(e),
        }
    }

    fn apply_fork(&mut self, e: &ForkEvent) -> Option<Change> {
        if let Some(&existing) = self.live.get(&e.pid) {
            let process = &self.records[&existing];
            // Probes are attached before /proc is scanned, so a process that
            // started in between shows up twice. Keep the snapshot record.
            let same = process.from_snapshot
                && process
                    .started
                    .is_some_and(|s| s.abs_diff(e.time) <= SNAPSHOT_TOLERANCE);
            if same {
                return None;
            }
            // Otherwise the PID was reused and the old process's exit was missed.
            self.mark_exited(
                existing,
                Exit {
                    time: e.time,
                    status: None,
                },
            );
            self.side_effects.updated.push(existing);
        }

        let parent = self.live.get(&e.ppid).copied();
        let inherited = parent.map(|id| &self.records[&id]);
        let process = Process {
            id: ProcessId(0),
            pid: e.pid,
            ppid: e.ppid,
            parent: None,
            comm: e.comm.clone(),
            // A forked child runs the same program as its parent until it execs.
            exe: inherited.and_then(|p| p.exe.clone()),
            args: inherited.map(|p| p.args.clone()).unwrap_or_default(),
            args_truncated: inherited.is_some_and(|p| p.args_truncated),
            uid: inherited.and_then(|p| p.uid),
            gid: inherited.and_then(|p| p.gid),
            cgroup_id: Some(e.cgroup_id),
            kernel_thread: e.kernel_thread,
            started: Some(e.time),
            exit: None,
            from_snapshot: false,
            children: BTreeSet::new(),
            remove_when_childless: false,
        };
        let id = self.insert(process);
        if let Some(parent) = parent {
            self.link(id, parent);
        }
        Some(Change::Started(id))
    }

    fn apply_exec(&mut self, e: &ExecEvent) -> Change {
        let id = match self.live.get(&e.pid) {
            Some(&id) => id,
            // The fork was missed (it happened before the probes were attached
            // and the process wasn't in the snapshot yet).
            None => {
                let id = self.insert(Process {
                    id: ProcessId(0),
                    pid: e.pid,
                    ppid: e.ppid,
                    parent: None,
                    comm: ByteString::default(),
                    exe: None,
                    args: Vec::new(),
                    args_truncated: false,
                    uid: None,
                    gid: None,
                    cgroup_id: None,
                    kernel_thread: false,
                    started: None,
                    exit: None,
                    from_snapshot: false,
                    children: BTreeSet::new(),
                    remove_when_childless: false,
                });
                if let Some(&parent) = self.live.get(&e.ppid).filter(|&&parent| parent != id) {
                    self.link(id, parent);
                }
                id
            }
        };

        let process = self
            .records
            .get_mut(&id)
            .expect("live process has a record");
        process.ppid = e.ppid;
        process.comm = e.comm.clone();
        process.exe = Some(e.filename.clone());
        process.args = e.args.clone();
        process.args_truncated = e.args_truncated;
        process.uid = Some(e.uid);
        process.gid = Some(e.gid);
        process.cgroup_id = Some(e.cgroup_id);
        Change::Exec(id)
    }

    fn apply_exit(&mut self, e: &ExitEvent) -> Option<Change> {
        let id = *self.live.get(&e.pid)?;
        let process = self
            .records
            .get_mut(&id)
            .expect("live process has a record");
        process.ppid = e.ppid;
        if process.started.is_none() {
            process.started = Some(e.started);
        }
        self.mark_exited(
            id,
            Exit {
                time: e.time,
                status: Some(e.status),
            },
        );
        Some(Change::Exited(id))
    }

    fn insert(&mut self, mut process: Process) -> ProcessId {
        let id = ProcessId(self.next_id);
        self.next_id += 1;
        process.id = id;
        self.live.insert(process.pid, id);
        self.records.insert(id, process);
        id
    }

    fn link(&mut self, child: ProcessId, parent: ProcessId) {
        if let Some(c) = self.records.get_mut(&child) {
            c.parent = Some(parent);
        }
        if let Some(p) = self.records.get_mut(&parent) {
            p.children.insert(child);
        }
    }

    fn mark_exited(&mut self, id: ProcessId, exit: Exit) {
        let Some(process) = self.records.get_mut(&id) else {
            return;
        };
        process.exit = Some(exit);
        if self.live.get(&process.pid) == Some(&id) {
            self.live.remove(&process.pid);
        }
        self.exited.push_back(id);
        while self.exited.len() > self.max_exited {
            let Some(oldest) = self.exited.pop_front() else {
                break;
            };
            self.evict(oldest);
        }
    }

    /// Removes an exited record now, or once its last child is gone.
    fn evict(&mut self, id: ProcessId) {
        let Some(process) = self.records.get_mut(&id) else {
            return;
        };
        if process.children.is_empty() {
            self.remove(id);
        } else {
            process.remove_when_childless = true;
        }
    }

    fn remove(&mut self, id: ProcessId) {
        let mut next = Some(id);
        while let Some(id) = next.take() {
            let Some(process) = self.records.remove(&id) else {
                return;
            };
            self.side_effects.removed.push(id);
            let Some(parent_id) = process.parent else {
                return;
            };
            let Some(parent) = self.records.get_mut(&parent_id) else {
                return;
            };
            parent.children.remove(&id);
            if parent.remove_when_childless && parent.children.is_empty() {
                next = Some(parent_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: u64) -> Timestamp {
        Timestamp::from_nanos(1_700_000_000_000_000_000 + ms * 1_000_000)
    }

    fn fork(ms: u64, pid: Pid, ppid: Pid) -> RawEvent {
        RawEvent::Fork(ForkEvent {
            time: t(ms),
            pid,
            ppid,
            comm: "bash".into(),
            kernel_thread: false,
            cgroup_id: 7,
        })
    }

    fn exec(ms: u64, pid: Pid, ppid: Pid, program: &str) -> RawEvent {
        let name = program.rsplit('/').next().unwrap();
        RawEvent::Exec(ExecEvent {
            time: t(ms),
            pid,
            ppid,
            uid: 1000,
            gid: 1000,
            comm: name.into(),
            filename: program.into(),
            args: vec![name.into(), "-la".into()],
            args_truncated: false,
            cgroup_id: 7,
        })
    }

    fn exit(ms: u64, pid: Pid, ppid: Pid, code: i32) -> RawEvent {
        RawEvent::Exit(ExitEvent {
            time: t(ms),
            pid,
            ppid,
            status: ExitStatus::Code(code),
            started: t(0),
            comm: "ls".into(),
        })
    }

    fn snapshot(pid: Pid, ppid: Pid, comm: &str, started_ms: u64) -> SnapshotProcess {
        SnapshotProcess {
            pid,
            ppid,
            comm: comm.into(),
            exe: Some(format!("/usr/bin/{comm}").as_str().into()),
            args: vec![comm.into()],
            uid: Some(1000),
            gid: Some(1000),
            started: Some(t(started_ms)),
            ..Default::default()
        }
    }

    /// init(1) → sshd(100) → bash(200)
    fn table_with_shell() -> ProcessTable {
        let mut table = ProcessTable::default();
        table.load_snapshot([
            snapshot(200, 100, "bash", 0),
            snapshot(1, 0, "systemd", 0),
            snapshot(100, 1, "sshd", 0),
        ]);
        table
    }

    fn comms<'a>(processes: impl Iterator<Item = &'a Process>) -> Vec<String> {
        processes.map(|p| p.comm.to_string()).collect()
    }

    #[test]
    fn snapshot_links_parents_regardless_of_order() {
        let table = table_with_shell();
        assert_eq!(table.live_count(), 3);
        let bash = table.get_live(200).unwrap();
        assert_eq!(comms(table.ancestors(bash.id)), ["sshd", "systemd"]);
        assert_eq!(comms(table.roots()), ["systemd"]);
    }

    #[test]
    fn fork_exec_exit_lifecycle() {
        let mut table = table_with_shell();

        let started = table.apply(&fork(1000, 300, 200)).unwrap();
        let Change::Started(id) = started else {
            panic!("expected Started, got {started:?}")
        };
        // Before exec, the child runs the parent's program.
        assert_eq!(table.get(id).unwrap().exe, Some("/usr/bin/bash".into()));

        assert_eq!(
            table.apply(&exec(1001, 300, 200, "/usr/bin/ls")),
            Some(Change::Exec(id))
        );
        let ls = table.get(id).unwrap();
        assert_eq!(ls.comm, "ls".into());
        assert_eq!(ls.exe, Some("/usr/bin/ls".into()));
        assert_eq!(ls.args, vec![ByteString::from("ls"), "-la".into()]);
        assert_eq!(comms(table.ancestors(id)), ["bash", "sshd", "systemd"]);

        assert_eq!(
            table.apply(&exit(1251, 300, 200, 0)),
            Some(Change::Exited(id))
        );
        let ls = table.get(id).unwrap();
        assert!(!ls.is_alive());
        assert_eq!(ls.exit.unwrap().status, Some(ExitStatus::Code(0)));
        assert_eq!(ls.runtime(), Some(Duration::from_millis(251)));
        assert!(table.get_live(300).is_none());
        // Still in the tree as an exited child of bash.
        let bash = table.get_live(200).unwrap();
        assert_eq!(bash.children().collect::<Vec<_>>(), [id]);
    }

    #[test]
    fn fork_duplicating_snapshot_is_ignored() {
        let mut table = ProcessTable::default();
        table.load_snapshot([
            snapshot(1, 0, "systemd", 0),
            snapshot(500, 1, "make", 5_000),
        ]);
        // The fork event for make arrives after the scan already found it.
        assert_eq!(table.apply(&fork(5_004, 500, 1)), None);
        assert_eq!(table.len(), 2);
        assert_eq!(table.get_live(500).unwrap().comm, "make".into());
    }

    #[test]
    fn pid_reuse_replaces_stale_process() {
        let mut table = table_with_shell();
        let Some(Change::Started(old)) = table.apply(&fork(1_000, 300, 200)) else {
            panic!()
        };
        // The exit of 300 was missed; much later a new process gets PID 300.
        let Some(Change::Started(new)) = table.apply(&fork(90_000, 300, 1)) else {
            panic!()
        };
        assert_ne!(old, new);
        let old = table.get(old).unwrap();
        assert_eq!(
            old.exit,
            Some(Exit {
                time: t(90_000),
                status: None
            })
        );
        assert_eq!(table.get_live(300).unwrap().id, new);
        assert_eq!(comms(table.ancestors(new)), ["systemd"]);
    }

    #[test]
    fn lineage_survives_parent_exit() {
        let mut table = table_with_shell();
        // bash runs a script, which starts a background job and exits.
        let Some(Change::Started(script)) = table.apply(&fork(10, 300, 200)) else {
            panic!()
        };
        table.apply(&exec(11, 300, 200, "/usr/bin/sh"));
        let Some(Change::Started(job)) = table.apply(&fork(12, 301, 300)) else {
            panic!()
        };
        table.apply(&exit(13, 300, 200, 0));
        // The kernel reparents the job to init, but its lineage still shows the script.
        table.apply(&exec(14, 301, 1, "/usr/bin/curl"));
        assert_eq!(table.get(job).unwrap().ppid, 1);
        let ancestors: Vec<_> = table.ancestors(job).map(|p| p.id).collect();
        assert_eq!(ancestors[0], script);
        assert_eq!(
            comms(table.ancestors(job)),
            ["sh", "bash", "sshd", "systemd"]
        );
    }

    #[test]
    fn exec_without_fork_creates_process() {
        let mut table = table_with_shell();
        let Some(Change::Exec(id)) = table.apply(&exec(5, 400, 200, "/usr/bin/vim")) else {
            panic!()
        };
        assert_eq!(table.get(id).unwrap().comm, "vim".into());
        assert_eq!(comms(table.ancestors(id)), ["bash", "sshd", "systemd"]);
    }

    #[test]
    fn exit_of_unknown_process_is_ignored() {
        let mut table = table_with_shell();
        assert_eq!(table.apply(&exit(5, 999, 1, 0)), None);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn exited_processes_are_evicted_oldest_first() {
        let mut table = ProcessTable::new(2);
        table.load_snapshot([snapshot(1, 0, "systemd", 0)]);
        for pid in 10..15 {
            table.apply(&fork(pid as u64, pid, 1));
            table.apply(&exit(pid as u64 + 100, pid, 1, 0));
        }
        let mut kept: Vec<_> = table
            .iter()
            .filter(|p| !p.is_alive())
            .map(|p| p.pid)
            .collect();
        kept.sort();
        assert_eq!(kept, [13, 14]);
        // Evicted children are unlinked from their parent.
        assert_eq!(table.get_live(1).unwrap().children().count(), 2);
    }

    #[test]
    fn side_effects_report_evictions_and_missed_exits() {
        let mut table = ProcessTable::new(1);
        table.load_snapshot([snapshot(1, 0, "systemd", 0)]);
        let Some(Change::Started(a)) = table.apply(&fork(1, 10, 1)) else {
            panic!()
        };
        table.apply(&exit(2, 10, 1, 0));
        let Some(Change::Started(b)) = table.apply(&fork(3, 11, 1)) else {
            panic!()
        };
        assert_eq!(table.take_side_effects(), SideEffects::default());
        // PID 11 reused: b's exit was missed, and that pushes a out of the window.
        table.apply(&fork(90_000, 11, 1));
        let effects = table.take_side_effects();
        assert_eq!(effects.updated, [b]);
        assert_eq!(effects.removed, [a]);
        assert_eq!(table.take_side_effects(), SideEffects::default());
    }

    #[test]
    fn exited_parent_is_kept_until_its_children_are_gone() {
        let mut table = ProcessTable::new(1);
        table.load_snapshot([snapshot(1, 0, "systemd", 0)]);
        let Some(Change::Started(parent)) = table.apply(&fork(1, 10, 1)) else {
            panic!()
        };
        table.apply(&fork(2, 11, 10));
        table.apply(&exit(3, 10, 1, 0));
        // Push the parent out of the exited window while its child still runs.
        table.apply(&fork(4, 20, 1));
        table.apply(&exit(5, 20, 1, 0));
        assert!(
            table.get(parent).is_some(),
            "parent with a live child is kept"
        );

        // Once the child has exited and been evicted, the parent goes too.
        table.apply(&exit(6, 11, 1, 0));
        table.apply(&fork(7, 21, 1));
        table.apply(&exit(8, 21, 1, 0));
        assert!(table.get(parent).is_none());
        assert_eq!(table.len(), 2); // systemd and the most recent exit
    }
}
