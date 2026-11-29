// SPDX-License-Identifier: Apache-2.0

//! The core pipeline stage: applies events to the live state, and
//! optionally records and prints them.

use std::sync::Arc;
use std::time::Duration;

use obsidian_api::LiveState;
use obsidian_collector::replay::Recorder;
use obsidian_collector::{CollectorStats, StatsSnapshot};
use obsidian_core::redact::{redact_event, redact_snapshot};
use obsidian_core::{Change, Process, ProcessTable, RawEvent, SnapshotProcess, Timestamp};
use obsidian_store::{NewEvent, WriterInput};
use tokio::sync::mpsc;

/// What an event source sends to the pipeline.
#[derive(Debug)]
pub enum Input {
    /// One event.
    Event(RawEvent),
    /// Start over with these processes (a replay restarted).
    Reset(Vec<SnapshotProcess>),
}

/// Options for [`run`].
#[derive(Default)]
pub struct Options {
    /// Print every change to the terminal.
    pub print_events: bool,
    /// Write every event to a recording.
    pub recorder: Option<Recorder>,
    /// The collector's counters, for drop warnings.
    pub stats: Option<Arc<CollectorStats>>,
    /// Where to send events for the history.
    pub store: Option<mpsc::Sender<WriterInput>>,
    /// Events not saved because the writer was behind.
    pub store_dropped: u64,
}

/// Capacity of the channel from the collector to the pipeline. When it's
/// full, new events are dropped and counted rather than slowing the
/// collector down.
pub const EVENT_CHANNEL_CAPACITY: usize = 8192;

/// Capacity of the channel from the pipeline to the store writer. When the
/// disk falls behind, events are dropped from history (and counted) rather
/// than slowing down the live view.
pub const STORE_CHANNEL_CAPACITY: usize = 16_384;

/// How often to check whether events were dropped.
const DROP_REPORT_INTERVAL: Duration = Duration::from_secs(10);

/// How many ancestors to show for a new program.
const ANCESTORS_SHOWN: usize = 4;

/// Longest command line printed, in characters.
const MAX_COMMAND_CHARS: usize = 160;

/// Runs until the input channel closes.
pub async fn run(state: Arc<LiveState>, mut inputs: mpsc::Receiver<Input>, mut options: Options) {
    let mut report = tokio::time::interval(DROP_REPORT_INTERVAL);
    let mut reported = StatsSnapshot::default();
    loop {
        tokio::select! {
            input = inputs.recv() => match input {
                Some(Input::Event(mut event)) => {
                    redact_event(&mut event);
                    handle(&state, &event, &mut options);
                }
                Some(Input::Reset(mut snapshot)) => {
                    snapshot.iter_mut().for_each(redact_snapshot);
                    state.reset(snapshot);
                    // A replay started over: its history starts over too.
                    if let Some(store) = &options.store {
                        let _ = store.send(WriterInput::Clear).await;
                    }
                }
                None => break,
            },
            _ = report.tick() => {
                if let Some(stats) = &options.stats {
                    reported = report_drops(stats.snapshot(), reported);
                }
                if options.store_dropped > 0 {
                    tracing::warn!(
                        "{} events weren't saved to history because the disk fell behind",
                        options.store_dropped,
                    );
                    options.store_dropped = 0;
                }
            }
        }
    }
    if let Some(recorder) = options.recorder.take()
        && let Err(err) = recorder.finish()
    {
        tracing::error!("couldn't finish the recording: {err}");
    }
}

fn handle(state: &LiveState, event: &RawEvent, options: &mut Options) {
    if let Some(recorder) = &mut options.recorder
        && let Err(err) = recorder.write(event)
    {
        tracing::error!("couldn't write to the recording, stopping it: {err}");
        options.recorder = None;
    }
    let change = state.apply(event);
    if let Some(change) = change
        && options.print_events
    {
        println!(
            "{}",
            state.with_table(|table| describe(table, change, event.time()))
        );
    }
    if let Some(store) = &options.store {
        // The event itself doesn't always say who runs the process or what
        // program it is (a fork doesn't); the process table knows.
        let (uid, exe) = change
            .and_then(|change| {
                state.with_table(|table| {
                    table
                        .get(change.process())
                        .map(|p| (p.uid, p.exe.as_ref().map(ToString::to_string)))
                })
            })
            .unwrap_or_default();
        let new = NewEvent {
            event: event.clone(),
            uid,
            exe,
        };
        if store.try_send(WriterInput::Event(new)).is_err() {
            options.store_dropped += 1;
        }
    }
}

/// Logs a warning if more events were dropped since the last report.
fn report_drops(now: StatsSnapshot, last: StatsSnapshot) -> StatsSnapshot {
    let kernel = now.kernel_dropped - last.kernel_dropped;
    let channel = now.channel_dropped - last.channel_dropped;
    if kernel + channel > 0 {
        tracing::warn!(
            "{} events were dropped in the last {}s ({kernel} because the kernel buffer was full, \
             {channel} because processing fell behind)",
            kernel + channel,
            DROP_REPORT_INTERVAL.as_secs(),
        );
    }
    now
}

/// One line describing a change, for the terminal.
pub fn describe(table: &ProcessTable, change: Change, time: Timestamp) -> String {
    let Some(process) = table.get(change.process()) else {
        return String::new();
    };
    let details = match change {
        Change::Started(_) => {
            let parent = table.ancestors(process.id).next();
            let parent = parent.map_or_else(
                || process.ppid.to_string(),
                |p| format!("{} {}", p.pid, p.comm),
            );
            let kind = if process.kernel_thread {
                "kthread"
            } else {
                "fork"
            };
            format!(
                "{kind:<5}  {:>7}  {}  ← {parent}",
                process.pid, process.comm
            )
        }
        Change::Exec(_) => {
            let uid = process.uid.map_or_else(|| "?".into(), |u| u.to_string());
            format!(
                "exec   {:>7}  {}  (uid {uid})  ← {}",
                process.pid,
                command(process),
                lineage(table, process),
            )
        }
        Change::Exited(_) => {
            let status = match process.exit.and_then(|exit| exit.status) {
                Some(status) => status.to_string(),
                None => "exit missed".into(),
            };
            let runtime = process
                .runtime()
                .map(|r| format!(", ran {}", human_duration(r)));
            format!(
                "exit   {:>7}  {}  {status}{}",
                process.pid,
                process.comm,
                runtime.unwrap_or_default()
            )
        }
    };
    format!("{}  {details}", clock_time(time))
}

/// The program and its arguments, shortened to fit one line.
fn command(process: &Process) -> String {
    let mut command = match &process.exe {
        Some(exe) => exe.to_string(),
        None => process.comm.to_string(),
    };
    for arg in process.args.iter().skip(1) {
        command.push(' ');
        command.push_str(&arg.to_string());
    }
    if command.chars().count() > MAX_COMMAND_CHARS {
        command = command.chars().take(MAX_COMMAND_CHARS).collect();
        command.push('…');
    } else if process.args_truncated {
        command.push_str(" …");
    }
    command
}

/// The nearest ancestors' names, oldest first: `systemd › sshd › bash`.
fn lineage(table: &ProcessTable, process: &Process) -> String {
    let mut names: Vec<String> = table
        .ancestors(process.id)
        .map(|p| p.comm.to_string())
        .collect();
    let more = names.len() > ANCESTORS_SHOWN;
    names.truncate(ANCESTORS_SHOWN);
    if more {
        names.push("…".into());
    }
    if names.is_empty() {
        return "?".into();
    }
    names.reverse();
    names.join(" › ")
}

/// Time of day in UTC, `HH:MM:SS.mmm`.
fn clock_time(time: Timestamp) -> String {
    let millis = time.as_nanos() / 1_000_000;
    let secs = millis / 1000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60,
        millis % 1000
    )
}

fn human_duration(d: Duration) -> String {
    let secs = d.as_secs();
    match secs {
        0 => format!("{}ms", d.as_millis()),
        1..60 => format!("{:.1}s", d.as_secs_f64()),
        60..3600 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {}m", secs / 3600, secs / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use obsidian_core::{ExecEvent, ExitEvent, ExitStatus, ForkEvent, SnapshotProcess};

    use super::*;

    const T0: u64 = 1_764_331_200_000_000_000; // 2025-11-28 12:00:00 UTC

    fn at(ms: u64) -> Timestamp {
        Timestamp::from_nanos(T0 + ms * 1_000_000)
    }

    fn snapshot(pid: u32, ppid: u32, comm: &str) -> SnapshotProcess {
        SnapshotProcess {
            pid,
            ppid,
            comm: comm.into(),
            started: Some(at(0)),
            ..Default::default()
        }
    }

    fn shell_table() -> ProcessTable {
        let mut table = ProcessTable::default();
        table.load_snapshot([
            snapshot(1, 0, "systemd"),
            snapshot(10, 1, "sshd"),
            snapshot(20, 10, "bash"),
        ]);
        table
    }

    fn events() -> [RawEvent; 3] {
        [
            RawEvent::Fork(ForkEvent {
                time: at(1_000),
                pid: 30,
                ppid: 20,
                comm: "bash".into(),
                kernel_thread: false,
                cgroup_id: 0,
            }),
            RawEvent::Exec(ExecEvent {
                time: at(1_001),
                pid: 30,
                ppid: 20,
                uid: 1000,
                gid: 1000,
                comm: "ls".into(),
                filename: "/usr/bin/ls".into(),
                args: vec!["ls".into(), "-la".into()],
                args_truncated: false,
                cgroup_id: 0,
            }),
            RawEvent::Exit(ExitEvent {
                time: at(1_043),
                pid: 30,
                ppid: 20,
                status: ExitStatus::Code(0),
                started: at(1_000),
                comm: "ls".into(),
            }),
        ]
    }

    #[test]
    fn describes_a_command_from_start_to_exit() {
        let mut table = shell_table();
        let lines: Vec<String> = events()
            .iter()
            .map(|event| {
                let change = table.apply(event).unwrap();
                describe(&table, change, event.time())
            })
            .collect();
        assert_eq!(
            lines,
            [
                "12:00:01.000  fork        30  bash  ← 20 bash",
                "12:00:01.001  exec        30  /usr/bin/ls -la  (uid 1000)  ← systemd › sshd › bash",
                "12:00:01.043  exit        30  ls  code 0, ran 43ms",
            ]
        );
    }

    fn live_state() -> Arc<LiveState> {
        Arc::new(LiveState::new(
            shell_table(),
            obsidian_api::UserNames::default(),
            obsidian_api::SourceInfo::unavailable("test"),
        ))
    }

    #[tokio::test]
    async fn pipeline_applies_events_until_the_channel_closes() {
        let state = live_state();
        let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        for event in events() {
            tx.send(Input::Event(event)).await.unwrap();
        }
        drop(tx);
        run(Arc::clone(&state), rx, Options::default()).await;
        state.with_table(|table| {
            let ls = table.iter().find(|p| p.pid == 30).unwrap();
            assert_eq!(ls.comm, "ls".into());
            assert!(!ls.is_alive());
        });
    }

    #[tokio::test]
    async fn reset_replaces_all_processes() {
        let state = live_state();
        let (tx, rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        tx.send(Input::Reset(vec![snapshot(1, 0, "init")]))
            .await
            .unwrap();
        drop(tx);
        run(Arc::clone(&state), rx, Options::default()).await;
        assert_eq!(state.live_count(), 1);
        assert_eq!(
            state.with_table(|t| t.get_live(1).unwrap().comm.clone()),
            "init".into()
        );
    }

    #[test]
    fn long_commands_are_shortened() {
        let mut table = shell_table();
        table.apply(&RawEvent::Exec(ExecEvent {
            time: at(0),
            pid: 20,
            ppid: 10,
            uid: 0,
            gid: 0,
            comm: "cc".into(),
            filename: "/usr/bin/cc".into(),
            args: std::iter::repeat_n("-Wall".into(), 100).collect(),
            args_truncated: true,
            cgroup_id: 0,
        }));
        let line = command(table.get_live(20).unwrap());
        assert_eq!(line.chars().count(), MAX_COMMAND_CHARS + 1);
        assert!(line.ends_with('…'));
    }

    #[test]
    fn formats_durations() {
        assert_eq!(human_duration(Duration::from_millis(43)), "43ms");
        assert_eq!(human_duration(Duration::from_millis(2_500)), "2.5s");
        assert_eq!(human_duration(Duration::from_secs(125)), "2m 5s");
        assert_eq!(human_duration(Duration::from_secs(7_380)), "2h 3m");
    }
}
