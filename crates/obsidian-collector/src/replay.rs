// SPDX-License-Identifier: Apache-2.0

//! Recording events to a file and playing them back.
//!
//! A recording is a text file with one JSON object per line ("JSON Lines"):
//!
//! ```text
//! {"type":"header","format":"obsidian-recording","version":1,"recorded_at":…,"users":[…]}
//! {"type":"snapshot","processes":[…]}      the processes running at the start
//! {"type":"event","event":{"kind":"fork",…}}
//! {"type":"event","event":{"kind":"exec",…}}
//! …
//! ```
//!
//! Playback shifts every timestamp so the recording appears to happen now.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, bail};
use obsidian_core::{RawEvent, SnapshotProcess, Timestamp};
use serde::{Deserialize, Serialize};

const FORMAT: &str = "obsidian-recording";
const VERSION: u32 = 1;
/// How often the recorder writes buffered events to disk.
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line {
    Header {
        format: String,
        version: u32,
        recorded_at: Timestamp,
        /// User names of the recording machine, so playback elsewhere shows
        /// the right names.
        #[serde(default)]
        users: Vec<User>,
    },
    Snapshot {
        processes: Vec<SnapshotProcess>,
    },
    Event {
        event: RawEvent,
    },
}

#[derive(Debug, Serialize, Deserialize)]
struct User {
    uid: u32,
    name: String,
}

/// Writes events to a recording file.
pub struct Recorder {
    out: BufWriter<File>,
    last_flush: Instant,
}

impl Recorder {
    /// Creates (or replaces) a recording, starting with the given snapshot
    /// and this machine's user names.
    pub fn create(
        path: &Path,
        snapshot: &[SnapshotProcess],
        users: BTreeMap<u32, String>,
    ) -> anyhow::Result<Self> {
        let file =
            File::create(path).with_context(|| format!("couldn't create {}", path.display()))?;
        let mut recorder = Self {
            out: BufWriter::new(file),
            last_flush: Instant::now(),
        };
        recorder.line(&Line::Header {
            format: FORMAT.into(),
            version: VERSION,
            recorded_at: Timestamp::from(SystemTime::now()),
            users: users
                .into_iter()
                .map(|(uid, name)| User { uid, name })
                .collect(),
        })?;
        recorder.line(&Line::Snapshot {
            processes: snapshot.to_vec(),
        })?;
        recorder.out.flush()?;
        Ok(recorder)
    }

    /// Appends one event.
    pub fn write(&mut self, event: &RawEvent) -> io::Result<()> {
        self.line(&Line::Event {
            event: event.clone(),
        })?;
        if self.last_flush.elapsed() >= FLUSH_INTERVAL {
            self.last_flush = Instant::now();
            self.out.flush()?;
        }
        Ok(())
    }

    /// Writes everything still buffered.
    pub fn finish(mut self) -> io::Result<()> {
        self.out.flush()
    }

    fn line(&mut self, line: &Line) -> io::Result<()> {
        serde_json::to_writer(&mut self.out, line)?;
        self.out.write_all(b"\n")
    }
}

/// A recording loaded into memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    /// When recording started.
    pub recorded_at: Timestamp,
    /// User names of the recording machine.
    pub users: BTreeMap<u32, String>,
    /// The processes running at the start.
    pub snapshot: Vec<SnapshotProcess>,
    /// The events, in order.
    pub events: Vec<RawEvent>,
}

impl Recording {
    /// Reads a recording file.
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        let file = File::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
        Self::read(BufReader::new(file))
            .with_context(|| format!("{} is not a valid recording", path.display()))
    }

    /// Reads a recording from any reader.
    pub fn read(reader: impl BufRead) -> anyhow::Result<Self> {
        let mut lines = reader
            .lines()
            .enumerate()
            .filter(|(_, line)| line.as_ref().map_or(true, |l| !l.trim().is_empty()));
        let mut parse = |what: &str| -> anyhow::Result<Option<Line>> {
            let Some((number, line)) = lines.next() else {
                return Ok(None);
            };
            let line = line?;
            let parsed = serde_json::from_str(&line)
                .with_context(|| format!("line {}: invalid {what}", number + 1))?;
            Ok(Some(parsed))
        };

        let Some(Line::Header {
            format,
            version,
            recorded_at,
            users,
        }) = parse("header")?
        else {
            bail!("the first line must be the header");
        };
        if format != FORMAT {
            bail!("unknown format {format:?}");
        }
        if version != VERSION {
            bail!("recording format version {version} isn't supported (expected {VERSION})");
        }
        let Some(Line::Snapshot {
            processes: snapshot,
        }) = parse("snapshot")?
        else {
            bail!("the second line must be the snapshot");
        };
        let mut events = Vec::new();
        while let Some(line) = parse("event")? {
            match line {
                Line::Event { event } => events.push(event),
                _ => bail!("only events may follow the snapshot"),
            }
        }
        Ok(Self {
            recorded_at,
            users: users.into_iter().map(|u| (u.uid, u.name)).collect(),
            snapshot,
            events,
        })
    }

    /// The recording's length, from its start to its last event.
    pub fn duration(&self) -> Duration {
        self.events.last().map_or(Duration::ZERO, |e| {
            e.time().duration_since(self.recorded_at)
        })
    }
}

/// How fast to play a recording.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Speed {
    /// This many times real time.
    Times(f64),
    /// As fast as possible.
    Max,
}

impl FromStr for Speed {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "max" {
            return Ok(Self::Max);
        }
        let factor: f64 = s
            .strip_suffix('x')
            .unwrap_or(s)
            .parse()
            .map_err(|_| format!("invalid speed {s:?}"))?;
        if factor.is_finite() && factor > 0.0 {
            Ok(Self::Times(factor))
        } else {
            Err(format!("speed must be above zero, got {s:?}"))
        }
    }
}

/// What playback produces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayItem {
    /// Replace everything with these processes (playback (re)started).
    Restart(Vec<SnapshotProcess>),
    /// The next event.
    Event(RawEvent),
}

/// A recording being played back on its own thread. Dropping it stops
/// playback.
pub struct Replay {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Replay {
    /// Starts playing `recording`. Items go to `sink`, which may block (no
    /// event is ever dropped during playback). Playback ends after one pass,
    /// or never with `looping`, or when `sink` returns `false`.
    pub fn start<F>(
        recording: Recording,
        speed: Speed,
        looping: bool,
        mut sink: F,
    ) -> anyhow::Result<Self>
    where
        F: FnMut(ReplayItem) -> bool + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new().name("replay".into()).spawn({
            let stop = Arc::clone(&stop);
            move || {
                while !stop.load(Ordering::Relaxed) {
                    if !play_once(&recording, speed, &stop, &mut sink) || !looping {
                        break;
                    }
                }
            }
        })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Stops playback.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Plays the recording once. Returns `false` if playback should end.
fn play_once<F>(recording: &Recording, speed: Speed, stop: &AtomicBool, sink: &mut F) -> bool
where
    F: FnMut(ReplayItem) -> bool,
{
    let started = Instant::now();
    let now = Timestamp::from(SystemTime::now());
    let shift = |t: Timestamp| shift_time(t, recording.recorded_at, now, speed);

    let snapshot = recording
        .snapshot
        .iter()
        .cloned()
        .map(|mut p| {
            // Running processes keep their real age: shift without scaling.
            p.started = p
                .started
                .map(|t| shift_time(t, recording.recorded_at, now, Speed::Times(1.0)));
            p
        })
        .collect();
    if !sink(ReplayItem::Restart(snapshot)) {
        return false;
    }

    for event in &recording.events {
        let offset = shift(event.time()).duration_since(now);
        if !wait_until(started + offset, stop) {
            return false;
        }
        let mut event = event.clone();
        match &mut event {
            RawEvent::Fork(e) => e.time = shift(e.time),
            RawEvent::Exec(e) => e.time = shift(e.time),
            RawEvent::Exit(e) => {
                e.time = shift(e.time);
                e.started = shift(e.started);
            }
        }
        if !sink(ReplayItem::Event(event)) {
            return false;
        }
    }
    true
}

/// Moves `t` from the recording's timeline onto one starting at `now`.
fn shift_time(t: Timestamp, recorded_at: Timestamp, now: Timestamp, speed: Speed) -> Timestamp {
    let offset = t.as_nanos() as i128 - recorded_at.as_nanos() as i128;
    let scaled = match speed {
        Speed::Times(factor) => (offset as f64 / factor) as i128,
        Speed::Max => 0,
    };
    Timestamp::from_nanos((now.as_nanos() as i128 + scaled).max(0) as u64)
}

/// Sleeps until `deadline`, waking regularly to check `stop`. Returns
/// `false` if stopped.
fn wait_until(deadline: Instant, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(100)));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use obsidian_core::{ExitEvent, ExitStatus, ForkEvent};

    use super::*;

    const T0: u64 = 1_700_000_000_000_000_000;

    fn sample() -> (Vec<SnapshotProcess>, Vec<RawEvent>) {
        let snapshot = vec![SnapshotProcess {
            pid: 1,
            comm: "systemd".into(),
            started: Some(Timestamp::from_nanos(T0 - 60_000_000_000)),
            ..Default::default()
        }];
        let events = vec![
            RawEvent::Fork(ForkEvent {
                time: Timestamp::from_nanos(T0 + 10_000_000),
                pid: 5,
                ppid: 1,
                comm: "systemd".into(),
                kernel_thread: false,
                cgroup_id: 0,
            }),
            RawEvent::Exit(ExitEvent {
                time: Timestamp::from_nanos(T0 + 30_000_000),
                pid: 5,
                ppid: 1,
                status: ExitStatus::Code(0),
                started: Timestamp::from_nanos(T0 + 10_000_000),
                comm: "true".into(),
            }),
        ];
        (snapshot, events)
    }

    fn write_sample(path: &Path) -> Recording {
        let (snapshot, events) = sample();
        let users = BTreeMap::from([(1000, "nyx".to_owned())]);
        let mut recorder = Recorder::create(path, &snapshot, users).unwrap();
        for event in &events {
            recorder.write(event).unwrap();
        }
        recorder.finish().unwrap();
        Recording::open(path).unwrap()
    }

    #[test]
    fn recording_round_trips() {
        let dir = std::env::temp_dir().join(format!("obsidian-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("round-trip.jsonl");
        let recording = write_sample(&path);
        let (snapshot, events) = sample();
        assert_eq!(recording.snapshot, snapshot);
        assert_eq!(recording.events, events);
        assert_eq!(recording.users[&1000], "nyx");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_other_files() {
        let read = |text: &str| Recording::read(text.as_bytes()).unwrap_err().to_string();
        assert!(read("").contains("header"));
        assert!(read("hello").contains("invalid header"));
        assert!(
            read(r#"{"type":"header","format":"other","version":1,"recorded_at":0}"#)
                .contains("unknown format")
        );
        assert!(
            read(r#"{"type":"header","format":"obsidian-recording","version":9,"recorded_at":0}"#)
                .contains("version 9")
        );
    }

    #[test]
    fn demo_fixture_is_a_valid_recording() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo.jsonl");
        let recording = Recording::open(&path).unwrap();
        assert!(recording.snapshot.len() > 20);
        assert!(recording.events.len() > 50);
        assert!(recording.events.is_sorted_by_key(RawEvent::time));
    }

    #[test]
    fn parses_speeds() {
        assert_eq!("1x".parse(), Ok(Speed::Times(1.0)));
        assert_eq!("10x".parse(), Ok(Speed::Times(10.0)));
        assert_eq!("0.5".parse(), Ok(Speed::Times(0.5)));
        assert_eq!("max".parse(), Ok(Speed::Max));
        assert!("0x".parse::<Speed>().is_err());
        assert!("fast".parse::<Speed>().is_err());
    }

    #[test]
    fn playback_shifts_times_to_now_and_keeps_spacing() {
        let (snapshot, events) = sample();
        let recording = Recording {
            recorded_at: Timestamp::from_nanos(T0),
            users: BTreeMap::new(),
            snapshot,
            events,
        };
        let (tx, rx) = mpsc::channel();
        let before = Timestamp::from(SystemTime::now());
        let replay = Replay::start(recording, Speed::Times(1.0), false, move |item| {
            tx.send(item).is_ok()
        })
        .unwrap();
        let items: Vec<_> = rx.iter().take(3).collect();
        replay.stop();

        let ReplayItem::Restart(snapshot) = &items[0] else {
            panic!("starts with the snapshot")
        };
        let started = snapshot[0].started.unwrap();
        // systemd had been running for a minute when recording started.
        assert!(before.duration_since(started) >= Duration::from_secs(59));
        let (ReplayItem::Event(fork), ReplayItem::Event(exit)) = (&items[1], &items[2]) else {
            panic!()
        };
        assert!(fork.time() >= before);
        assert_eq!(
            exit.time().duration_since(fork.time()),
            Duration::from_millis(20)
        );
    }

    #[test]
    fn looping_restarts_and_stop_ends_it() {
        let (snapshot, events) = sample();
        let recording = Recording {
            recorded_at: Timestamp::from_nanos(T0),
            users: BTreeMap::new(),
            snapshot,
            events,
        };
        let (tx, rx) = mpsc::channel();
        let replay = Replay::start(recording, Speed::Max, true, move |item| {
            tx.send(item).is_ok()
        })
        .unwrap();
        let restarts = rx
            .iter()
            .take(9)
            .filter(|i| matches!(i, ReplayItem::Restart(_)))
            .count();
        assert_eq!(restarts, 3);
        replay.stop();
    }
}
