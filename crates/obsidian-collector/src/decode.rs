// SPDX-License-Identifier: Apache-2.0

//! Turns raw ring buffer records into [`RawEvent`]s.

use std::fmt;

use obsidian_core::{
    ByteString, ExecEvent, ExitEvent, ExitStatus, ForkEvent, RawEvent, bytes::split_args,
};

use crate::bpf::types::{event_header, event_kind, exec_event, exit_event, fork_event};
use crate::clock::BootClock;

/// Maximum bytes of arguments recorded per process, as in `events.h`.
pub const MAX_ARGS_LEN: usize = 1024;

/// Why a record couldn't be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// The record is shorter than its event type.
    TooShort {
        /// The event type.
        kind: u32,
        /// The record's length.
        len: usize,
    },
    /// The event type isn't known.
    UnknownKind(u32),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort { kind, len } => {
                write!(f, "event of kind {kind} is too short ({len} bytes)")
            }
            Self::UnknownKind(kind) => write!(f, "unknown event kind {kind}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Decodes one ring buffer record.
pub fn decode(data: &[u8], clock: &BootClock) -> Result<RawEvent, DecodeError> {
    let header: event_header = read(data, 0)?;
    let kind = event_kind(header.kind);
    let time = clock.timestamp(header.time_ns);
    let event = match kind {
        event_kind::EVENT_EXEC => {
            let e: exec_event = read(data, header.kind)?;
            let args_len = (e.args_len as usize).min(e.args.len());
            RawEvent::Exec(ExecEvent {
                time,
                pid: header.pid,
                ppid: e.ppid,
                uid: e.uid,
                gid: e.gid,
                comm: c_string(&e.comm),
                filename: c_string(&e.filename),
                args: split_args(&bytes(&e.args[..args_len])),
                args_truncated: e.args_truncated != 0,
                cgroup_id: header.cgroup_id,
            })
        }
        event_kind::EVENT_EXIT => {
            let e: exit_event = read(data, header.kind)?;
            RawEvent::Exit(ExitEvent {
                time,
                pid: header.pid,
                ppid: e.ppid,
                status: ExitStatus::from_wait_status(e.exit_code),
                started: clock.timestamp(e.start_time_ns),
                comm: c_string(&e.comm),
            })
        }
        event_kind::EVENT_FORK => {
            let e: fork_event = read(data, header.kind)?;
            RawEvent::Fork(ForkEvent {
                time,
                pid: header.pid,
                ppid: e.ppid,
                comm: c_string(&e.comm),
                kernel_thread: e.kernel_thread != 0,
                cgroup_id: header.cgroup_id,
            })
        }
        _ => return Err(DecodeError::UnknownKind(header.kind)),
    };
    Ok(event)
}

/// Copies a struct out of the record. Copying avoids any alignment
/// requirements on the input bytes.
fn read<T: plain::Plain + Default>(data: &[u8], kind: u32) -> Result<T, DecodeError> {
    let mut value = T::default();
    plain::copy_from_bytes(&mut value, data).map_err(|_| DecodeError::TooShort {
        kind,
        len: data.len(),
    })?;
    Ok(value)
}

/// C `char` arrays come through as `i8`.
fn bytes(chars: &[i8]) -> Vec<u8> {
    chars.iter().map(|&c| c as u8).collect()
}

fn c_string(chars: &[i8]) -> ByteString {
    ByteString::from_c_buf(&bytes(chars))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Views a generated struct as the bytes the kernel would send.
    fn as_bytes<T: plain::Plain>(value: &T) -> Vec<u8> {
        // SAFETY: `Plain` types are plain old data, so reading them as bytes is fine.
        #[allow(unsafe_code)]
        unsafe { plain::as_bytes(value) }.to_vec()
    }

    fn chars<const N: usize>(s: &[u8]) -> [i8; N] {
        let mut out = [0i8; N];
        for (dst, &src) in out.iter_mut().zip(s) {
            *dst = src as i8;
        }
        out
    }

    fn header(kind: event_kind, pid: u32) -> event_header {
        event_header {
            kind: kind.0,
            pid,
            time_ns: 5_000_000_000,
            cgroup_id: 42,
        }
    }

    #[test]
    fn args_limit_matches_events_h() {
        assert_eq!(exec_event::default().args.len(), MAX_ARGS_LEN);
    }

    #[test]
    fn decodes_exec() {
        let clock = BootClock::new();
        let args = b"ls\0-la\0/tmp\0";
        let event = exec_event {
            header: header(event_kind::EVENT_EXEC, 300),
            ppid: 200,
            uid: 1000,
            gid: 1001,
            args_len: args.len() as u32,
            args_truncated: 0,
            comm: chars(b"ls"),
            filename: chars(b"/usr/bin/ls"),
            args: chars(args),
            ..Default::default()
        };
        let RawEvent::Exec(e) = decode(&as_bytes(&event), &clock).unwrap() else {
            panic!()
        };
        assert_eq!(e.pid, 300);
        assert_eq!(e.ppid, 200);
        assert_eq!((e.uid, e.gid), (1000, 1001));
        assert_eq!(e.comm, "ls".into());
        assert_eq!(e.filename, "/usr/bin/ls".into());
        assert_eq!(
            e.args,
            vec![ByteString::from("ls"), "-la".into(), "/tmp".into()]
        );
        assert!(!e.args_truncated);
        assert_eq!(e.cgroup_id, 42);
        assert_eq!(e.time, clock.timestamp(5_000_000_000));
    }

    #[test]
    fn ignores_bad_args_len() {
        let event = exec_event {
            header: header(event_kind::EVENT_EXEC, 1),
            args_len: u32::MAX,
            args: chars(b"a\0b\0"),
            ..Default::default()
        };
        let RawEvent::Exec(e) = decode(&as_bytes(&event), &BootClock::new()).unwrap() else {
            panic!()
        };
        // Read no further than the buffer itself.
        assert_eq!(e.args[..2], [ByteString::from("a"), "b".into()]);
    }

    #[test]
    fn decodes_exit() {
        let event = exit_event {
            header: header(event_kind::EVENT_EXIT, 300),
            ppid: 1,
            exit_code: 2 << 8,
            start_time_ns: 4_000_000_000,
            comm: chars(b"make"),
        };
        let RawEvent::Exit(e) = decode(&as_bytes(&event), &BootClock::new()).unwrap() else {
            panic!()
        };
        assert_eq!(e.status, ExitStatus::Code(2));
        assert_eq!(e.time.duration_since(e.started).as_secs(), 1);
        assert_eq!(e.comm, "make".into());
    }

    #[test]
    fn decodes_fork() {
        let event = fork_event {
            header: header(event_kind::EVENT_FORK, 301),
            ppid: 300,
            kernel_thread: 1,
            comm: chars(b"kworker/0:1"),
            ..Default::default()
        };
        let RawEvent::Fork(e) = decode(&as_bytes(&event), &BootClock::new()).unwrap() else {
            panic!()
        };
        assert_eq!((e.pid, e.ppid), (301, 300));
        assert!(e.kernel_thread);
        assert_eq!(e.comm, "kworker/0:1".into());
    }

    #[test]
    fn rejects_short_and_unknown_records() {
        let clock = BootClock::new();
        assert!(matches!(
            decode(&[1, 0], &clock),
            Err(DecodeError::TooShort { .. })
        ));
        let header = as_bytes(&header(event_kind::EVENT_EXEC, 1));
        assert!(matches!(
            decode(&header, &clock),
            Err(DecodeError::TooShort { kind: 1, .. })
        ));
        let unknown = as_bytes(&event_header {
            kind: 99,
            ..Default::default()
        });
        assert_eq!(decode(&unknown, &clock), Err(DecodeError::UnknownKind(99)));
    }
}
