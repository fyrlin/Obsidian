// SPDX-License-Identifier: Apache-2.0

//! Loads the real probes into the kernel and checks the events they produce.
//!
//! These need root, so they're skipped by default. Run them with:
//!
//! ```sh
//! CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="sudo -E" \
//!     cargo test -p obsidian-collector --test probes -- --ignored
//! ```

use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use obsidian_collector::Collector;
use obsidian_core::{ByteString, ExitStatus, RawEvent};

#[test]
#[ignore = "needs root to load eBPF programs"]
fn reports_fork_exec_and_exit_of_a_child() {
    let (tx, rx) = mpsc::channel();
    let collector = Collector::start(move |event| tx.send(event).is_ok()).expect("probes load");
    for probe in collector.probes() {
        assert!(
            probe.error.is_none(),
            "{} failed to attach: {:?}",
            probe.name,
            probe.error
        );
    }

    let status = Command::new("/bin/sh")
        .args(["-c", "exit 3", "obsidian-probe-test"])
        .status()
        .expect("spawn child");
    assert_eq!(status.code(), Some(3));

    let (mut fork, mut exec, mut exit) = (None, None, None);
    let deadline = Instant::now() + Duration::from_secs(5);
    while exit.is_none() && Instant::now() < deadline {
        let Ok(event) = rx.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        match event {
            RawEvent::Exec(e) if e.args.contains(&ByteString::from("obsidian-probe-test")) => {
                exec = Some(e)
            }
            RawEvent::Fork(e) if e.ppid == std::process::id() => fork = Some(e),
            RawEvent::Exit(e) if exec.as_ref().is_some_and(|x| x.pid == e.pid) => exit = Some(e),
            _ => {}
        }
    }

    let fork = fork.expect("fork event");
    let exec = exec.expect("exec event");
    let exit = exit.expect("exit event");
    assert_eq!(fork.pid, exec.pid);
    assert_eq!(exec.ppid, std::process::id());
    assert_eq!(exec.filename, "/bin/sh".into());
    assert_eq!(exec.args[..2], [ByteString::from("/bin/sh"), "-c".into()]);
    assert_eq!(exit.status, ExitStatus::Code(3));
    assert!(exit.time >= exec.time && exec.time >= fork.time);

    let stats = collector.stats().snapshot();
    assert!(stats.received >= 3);
    assert_eq!(stats.decode_errors, 0);
    collector.stop();
}
