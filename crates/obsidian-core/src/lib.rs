// SPDX-License-Identifier: Apache-2.0

//! Domain types and logic: events, the process tree, enrichment and the rule
//! engine.
//!
//! This crate is pure Rust with no I/O and no Linux-specific code, so all of
//! it can be unit-tested anywhere.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod bytes;
pub mod event;
pub mod process;
pub mod recording;
pub mod redact;

pub use bytes::ByteString;
pub use event::{ExecEvent, ExitEvent, ExitStatus, ForkEvent, Pid, RawEvent, Timestamp};
pub use process::{Change, Exit, Process, ProcessId, ProcessTable, SideEffects, SnapshotProcess};
