// SPDX-License-Identifier: Apache-2.0

//! Reads the processes that are already running from `/proc`.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use obsidian_core::{ByteString, Pid, SnapshotProcess, bytes::split_args};

use crate::clock::BootClock;
use crate::decode::MAX_ARGS_LEN;

/// Task flag for kernel threads, from `include/linux/sched.h`.
const PF_KTHREAD: u64 = 0x0020_0000;

/// Lists all processes in `/proc`.
///
/// Processes that exit during the scan, or whose details can't be read, are
/// skipped. Details that need extra permissions (like the program path of
/// another user's process) are left empty.
pub fn scan(clock: &BootClock) -> Vec<SnapshotProcess> {
    scan_dir(Path::new("/proc"), clock)
}

fn scan_dir(proc: &Path, clock: &BootClock) -> Vec<SnapshotProcess> {
    let Ok(entries) = fs::read_dir(proc) else {
        return Vec::new();
    };
    let ticks_per_second = rustix::param::clock_ticks_per_second();
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let pid = parse_pid(&entry.file_name())?;
            read_process(&entry.path(), pid, clock, ticks_per_second)
        })
        .collect()
}

fn parse_pid(name: &OsStr) -> Option<Pid> {
    let name = name.to_str()?;
    if !name.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    name.parse().ok()
}

fn read_process(
    dir: &Path,
    pid: Pid,
    clock: &BootClock,
    ticks_per_second: u64,
) -> Option<SnapshotProcess> {
    let stat = parse_stat(&fs::read(dir.join("stat")).ok()?)?;
    let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
    let cmdline = fs::read(dir.join("cmdline")).unwrap_or_default();
    let (cmdline, args_truncated) = cap_args(&cmdline);
    let args = split_args(cmdline);
    // Reading another user's `exe` link needs CAP_SYS_PTRACE, which the
    // service doesn't have (ADR-0013). Fall back to an absolute argv[0].
    let exe = fs::read_link(dir.join("exe"))
        .ok()
        .map(|path| ByteString::new(path.as_os_str().as_bytes()))
        .or_else(|| exe_from_args(&args));
    let started_ns = stat.start_ticks.saturating_mul(1_000_000_000) / ticks_per_second.max(1);

    Some(SnapshotProcess {
        pid,
        ppid: stat.ppid,
        comm: stat.comm,
        exe,
        args,
        args_truncated,
        uid: status_id(&status, "Uid:"),
        gid: status_id(&status, "Gid:"),
        kernel_thread: stat.flags & PF_KTHREAD != 0,
        started: Some(clock.timestamp(started_ns)),
    })
}

/// `argv[0]` if it's an absolute path, like `/usr/bin/sshd`. Programs can
/// set it to anything, so this is a best guess.
fn exe_from_args(args: &[ByteString]) -> Option<ByteString> {
    let first = args.first()?.as_bytes();
    let path = first.split(|&b| b == b' ').next()?;
    (path.starts_with(b"/") && path.len() > 1).then(|| ByteString::new(path))
}

/// Caps an argument buffer at the same length the kernel probe uses.
fn cap_args(cmdline: &[u8]) -> (&[u8], bool) {
    if cmdline.len() > MAX_ARGS_LEN {
        (&cmdline[..MAX_ARGS_LEN], true)
    } else {
        (cmdline, false)
    }
}

/// The fields Obsidian needs from `/proc/<pid>/stat`.
#[derive(Debug, PartialEq, Eq)]
struct Stat {
    comm: ByteString,
    ppid: Pid,
    flags: u64,
    /// Start time in clock ticks since boot.
    start_ticks: u64,
}

/// Parses `/proc/<pid>/stat`, documented in `man 5 proc_pid_stat`.
///
/// The process name is in parentheses and may itself contain spaces and
/// parentheses, so it's taken up to the *last* closing parenthesis.
fn parse_stat(stat: &[u8]) -> Option<Stat> {
    let open = stat.iter().position(|&b| b == b'(')?;
    let close = stat.iter().rposition(|&b| b == b')')?;
    let comm = ByteString::new(stat.get(open + 1..close)?);
    let rest = std::str::from_utf8(stat.get(close + 1..)?).ok()?;
    // Fields after the name, starting at field 3 ("state").
    let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
    Some(Stat {
        comm,
        ppid: stat_field(&fields, 4)?,
        flags: stat_field(&fields, 9)?,
        start_ticks: stat_field(&fields, 22)?,
    })
}

/// Field `number` as numbered in the man page (the PID is field 1).
fn stat_field<T: std::str::FromStr>(fields_after_name: &[&str], number: usize) -> Option<T> {
    fields_after_name.get(number - 3)?.parse().ok()
}

/// Reads the real ID from a `Uid:` or `Gid:` line of `/proc/<pid>/status`.
fn status_id(status: &str, key: &str) -> Option<u32> {
    let line = status.lines().find(|line| line.starts_with(key))?;
    line[key.len()..]
        .split_ascii_whitespace()
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat() {
        let stat = b"1234 (bash) S 1000 1234 1234 34816 1234 4194304 2181 0 0 0 1 0 0 0 20 0 1 0 98765 9748480 1305 18446744073709551615";
        assert_eq!(
            parse_stat(stat),
            Some(Stat {
                comm: "bash".into(),
                ppid: 1000,
                flags: 4194304,
                start_ticks: 98765
            })
        );
    }

    #[test]
    fn parses_stat_with_tricky_name() {
        let stat = b"77 (my) (prog) S 2 0 0 0 -1 2129984 0 0 0 0 0 0 0 0 20 0 1 0 12 0 0 18446744073709551615";
        let stat = parse_stat(stat).unwrap();
        assert_eq!(stat.comm, "my) (prog".into());
        assert_eq!(stat.ppid, 2);
        assert_ne!(stat.flags & PF_KTHREAD, 0);
        assert_eq!(stat.start_ticks, 12);
    }

    #[test]
    fn rejects_truncated_stat() {
        assert_eq!(parse_stat(b"1 (init) S 0"), None);
        assert_eq!(parse_stat(b"garbage"), None);
    }

    #[test]
    fn parses_status_ids() {
        let status = "Name:\tbash\nUid:\t1000\t0\t1000\t1000\nGid:\t100\t100\t100\t100\n";
        assert_eq!(status_id(status, "Uid:"), Some(1000));
        assert_eq!(status_id(status, "Gid:"), Some(100));
        assert_eq!(status_id(status, "Foo:"), None);
    }

    #[test]
    fn caps_long_arguments() {
        let long = vec![b'a'; MAX_ARGS_LEN + 10];
        assert_eq!(cap_args(&long), (&long[..MAX_ARGS_LEN], true));
        assert_eq!(cap_args(b"ls\0"), (&b"ls\0"[..], false));
    }

    #[test]
    fn falls_back_to_absolute_argv0() {
        let args = |list: &[&str]| {
            list.iter()
                .map(|a| ByteString::from(*a))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            exe_from_args(&args(&["/usr/bin/sshd", "-D"])),
            Some("/usr/bin/sshd".into())
        );
        // Some programs rewrite argv[0] into a description.
        assert_eq!(
            exe_from_args(&args(&["/usr/sbin/nginx -g daemon off;"])),
            Some("/usr/sbin/nginx".into())
        );
        assert_eq!(exe_from_args(&args(&["sshd: nyx@pts/1"])), None);
        assert_eq!(exe_from_args(&args(&["-zsh"])), None);
        assert_eq!(exe_from_args(&[]), None);
    }

    #[test]
    fn only_numeric_entries_are_processes() {
        assert_eq!(parse_pid(OsStr::new("1234")), Some(1234));
        assert_eq!(parse_pid(OsStr::new("self")), None);
        assert_eq!(parse_pid(OsStr::new("+1")), None);
    }

    #[test]
    fn scan_finds_this_process() {
        let processes = scan(&BootClock::new());
        let me = processes
            .iter()
            .find(|p| p.pid == std::process::id())
            .expect("own process listed");
        assert_eq!(me.ppid, std::os::unix::process::parent_id());
        assert!(me.exe.is_some());
        assert!(!me.args.is_empty());
        assert!(!me.kernel_thread);
    }
}
