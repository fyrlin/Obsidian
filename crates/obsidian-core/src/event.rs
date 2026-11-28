// SPDX-License-Identifier: Apache-2.0

//! Events as they arrive from an event source, before any enrichment.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::bytes::ByteString;

/// A Linux process ID.
pub type Pid = u32;

/// A point in time, in nanoseconds since the Unix epoch.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Timestamp(pub u64);

impl Timestamp {
    /// Builds a timestamp from nanoseconds since the Unix epoch.
    pub const fn from_nanos(nanos: u64) -> Self {
        Self(nanos)
    }

    /// Nanoseconds since the Unix epoch.
    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    /// The time elapsed from `earlier` to `self`, or zero if `earlier` is later.
    pub fn duration_since(self, earlier: Timestamp) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }

    /// Absolute distance between two timestamps.
    pub fn abs_diff(self, other: Timestamp) -> Duration {
        Duration::from_nanos(self.0.abs_diff(other.0))
    }
}

impl From<SystemTime> for Timestamp {
    fn from(time: SystemTime) -> Self {
        let nanos = time
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self(u64::try_from(nanos).unwrap_or(u64::MAX))
    }
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExitStatus {
    /// It exited normally with this exit code.
    Code(i32),
    /// It was killed by this signal.
    Signal(i32),
}

impl ExitStatus {
    /// Decodes a raw wait status, as the kernel stores it in `task->exit_code`.
    pub fn from_wait_status(status: i32) -> Self {
        let signal = status & 0x7f;
        if signal == 0 {
            Self::Code((status >> 8) & 0xff)
        } else {
            Self::Signal(signal)
        }
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(code) => write!(f, "code {code}"),
            Self::Signal(signal) => write!(f, "signal {signal}"),
        }
    }
}

/// A new process was created (fork/clone). Threads are not reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkEvent {
    /// When it happened.
    pub time: Timestamp,
    /// The new process.
    pub pid: Pid,
    /// Its parent.
    pub ppid: Pid,
    /// The name it inherited from the parent.
    pub comm: ByteString,
    /// Whether it's a kernel thread.
    pub kernel_thread: bool,
    /// Its cgroup.
    pub cgroup_id: u64,
}

/// A process started running a new program (execve).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecEvent {
    /// When it happened.
    pub time: Timestamp,
    /// The process.
    pub pid: Pid,
    /// Its parent.
    pub ppid: Pid,
    /// Real user ID.
    pub uid: u32,
    /// Real group ID.
    pub gid: u32,
    /// The new process name (the first 15 bytes of the program's file name).
    pub comm: ByteString,
    /// The path of the program.
    pub filename: ByteString,
    /// The arguments, `argv[0]` first.
    pub args: Vec<ByteString>,
    /// Whether the arguments were cut off at the length limit.
    pub args_truncated: bool,
    /// Its cgroup.
    pub cgroup_id: u64,
}

/// A process exited.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitEvent {
    /// When it happened.
    pub time: Timestamp,
    /// The process.
    pub pid: Pid,
    /// Its parent at the time of exit.
    pub ppid: Pid,
    /// How it ended.
    pub status: ExitStatus,
    /// When the process started, as recorded by the kernel.
    pub started: Timestamp,
    /// The process name.
    pub comm: ByteString,
}

/// An event from an event source (the kernel probes or a recording).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RawEvent {
    /// A new process was created.
    Fork(ForkEvent),
    /// A process ran a new program.
    Exec(ExecEvent),
    /// A process exited.
    Exit(ExitEvent),
}

impl RawEvent {
    /// When the event happened.
    pub fn time(&self) -> Timestamp {
        match self {
            Self::Fork(e) => e.time,
            Self::Exec(e) => e.time,
            Self::Exit(e) => e.time,
        }
    }

    /// The process the event is about.
    pub fn pid(&self) -> Pid {
        match self {
            Self::Fork(e) => e.pid,
            Self::Exec(e) => e.pid,
            Self::Exit(e) => e.pid,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_wait_status() {
        assert_eq!(ExitStatus::from_wait_status(0), ExitStatus::Code(0));
        assert_eq!(ExitStatus::from_wait_status(1 << 8), ExitStatus::Code(1));
        assert_eq!(
            ExitStatus::from_wait_status(255 << 8),
            ExitStatus::Code(255)
        );
        assert_eq!(ExitStatus::from_wait_status(9), ExitStatus::Signal(9));
        // Killed by SIGSEGV with a core dump (bit 7 set).
        assert_eq!(
            ExitStatus::from_wait_status(0x80 | 11),
            ExitStatus::Signal(11)
        );
    }

    #[test]
    fn duration_since_saturates() {
        let a = Timestamp::from_nanos(5_000);
        let b = Timestamp::from_nanos(2_000);
        assert_eq!(a.duration_since(b), Duration::from_nanos(3_000));
        assert_eq!(b.duration_since(a), Duration::ZERO);
    }
}
