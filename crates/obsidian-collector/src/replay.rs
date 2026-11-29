// SPDX-License-Identifier: Apache-2.0

//! Recording events to a file, and playing recordings back.
//!
//! The file format itself is in [`obsidian_core::recording`]. Playback
//! stamps every event with the time it's played, so a recording appears to
//! happen now, and can be paused, sped up and moved around while it runs.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context;
use obsidian_core::recording::RecordingWriter;
use obsidian_core::{RawEvent, SnapshotProcess, Timestamp};

pub use obsidian_core::recording::Recording;

/// How often the recorder writes buffered events to disk.
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);

/// Reads a recording file.
pub fn open_recording(path: &Path) -> anyhow::Result<Recording> {
    let file = File::open(path).with_context(|| format!("couldn't open {}", path.display()))?;
    Recording::read(BufReader::new(file))
        .with_context(|| format!("{} is not a valid recording", path.display()))
}

/// Writes events to a recording file as they happen.
pub struct Recorder {
    writer: RecordingWriter<BufWriter<File>>,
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
        let now = Timestamp::from(SystemTime::now());
        let mut writer = RecordingWriter::new(BufWriter::new(file), now, &users, snapshot)?;
        writer.get_mut().flush()?;
        Ok(Self {
            writer,
            last_flush: Instant::now(),
        })
    }

    /// Appends one event.
    pub fn write(&mut self, event: &RawEvent) -> io::Result<()> {
        self.writer.event(event)?;
        if self.last_flush.elapsed() >= FLUSH_INTERVAL {
            self.last_flush = Instant::now();
            self.writer.get_mut().flush()?;
        }
        Ok(())
    }

    /// Writes everything still buffered.
    pub fn finish(self) -> io::Result<()> {
        self.writer.into_inner().flush()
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
        Self::times(factor)
            .ok_or_else(|| format!("speed must be between 0.01x and 1000x, got {s:?}"))
    }
}

impl Speed {
    /// A speed factor, if it's sensible.
    pub fn times(factor: f64) -> Option<Self> {
        (factor.is_finite() && (0.01..=1000.0).contains(&factor)).then_some(Self::Times(factor))
    }
}

/// What playback produces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayItem {
    /// Replace everything with these processes (playback started or jumped).
    Restart(Vec<SnapshotProcess>),
    /// The next event.
    Event(RawEvent),
}

/// Where playback is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReplayStatus {
    /// How far into the recording.
    pub position: Duration,
    /// The recording's length.
    pub duration: Duration,
    /// Whether it's playing (false when paused or finished).
    pub playing: bool,
    /// Playback speed.
    pub speed: Speed,
    /// Whether it starts over at the end.
    pub looping: bool,
}

struct Control {
    playing: bool,
    speed: Speed,
    looping: bool,
    seek: Option<Duration>,
    stop: bool,
    /// The playback clock: at `anchor_wall`, playback was at `anchor_pos`.
    anchor_wall: Instant,
    anchor_pos: Duration,
}

impl Control {
    fn position(&self, now: Instant, duration: Duration) -> Duration {
        let position = match (self.playing, self.speed) {
            (true, Speed::Times(factor)) => {
                self.anchor_pos + (now - self.anchor_wall).mul_f64(factor)
            }
            _ => self.anchor_pos,
        };
        position.min(duration)
    }

    fn reanchor(&mut self, now: Instant, duration: Duration) {
        self.anchor_pos = self.position(now, duration);
        self.anchor_wall = now;
    }
}

struct Shared {
    control: Mutex<Control>,
    wake: Condvar,
    duration: Duration,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, f: impl FnOnce(&mut Control)) {
        f(&mut self.lock());
        self.wake.notify_all();
    }
}

/// A recording being played back on its own thread. Dropping it stops
/// playback.
pub struct Replay {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Replay {
    /// Starts playing `recording`. Items go to `sink`, which may block (no
    /// event is ever dropped during playback). Playback stops for good when
    /// `sink` returns `false`.
    pub fn start<F>(
        recording: Recording,
        speed: Speed,
        looping: bool,
        sink: F,
    ) -> anyhow::Result<Self>
    where
        F: FnMut(ReplayItem) -> bool + Send + 'static,
    {
        let shared = Arc::new(Shared {
            control: Mutex::new(Control {
                playing: true,
                speed,
                looping,
                seek: None,
                stop: false,
                anchor_wall: Instant::now(),
                anchor_pos: Duration::ZERO,
            }),
            wake: Condvar::new(),
            duration: recording.duration(),
        });
        let thread = thread::Builder::new().name("replay".into()).spawn({
            let shared = Arc::clone(&shared);
            move || play(&recording, &shared, sink)
        })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Where playback is.
    pub fn status(&self) -> ReplayStatus {
        let control = self.shared.lock();
        ReplayStatus {
            position: control.position(Instant::now(), self.shared.duration),
            duration: self.shared.duration,
            playing: control.playing,
            speed: control.speed,
            looping: control.looping,
        }
    }

    /// Resumes playback (from the start, if it had finished).
    pub fn play(&self) {
        let duration = self.shared.duration;
        self.shared.update(|c| {
            if !c.playing {
                c.playing = true;
                c.anchor_wall = Instant::now();
                if c.anchor_pos >= duration {
                    c.seek = Some(Duration::ZERO);
                }
            }
        });
    }

    /// Pauses playback.
    pub fn pause(&self) {
        let duration = self.shared.duration;
        self.shared.update(|c| {
            c.reanchor(Instant::now(), duration);
            c.playing = false;
        });
    }

    /// Changes the speed, keeping the current position.
    pub fn set_speed(&self, speed: Speed) {
        let duration = self.shared.duration;
        self.shared.update(|c| {
            c.reanchor(Instant::now(), duration);
            c.speed = speed;
        });
    }

    /// Turns looping on or off.
    pub fn set_looping(&self, looping: bool) {
        self.shared.update(|c| c.looping = looping);
    }

    /// Jumps to a point in the recording. Everything before it is replayed
    /// instantly, so the process tree is exactly as it was at that point.
    pub fn seek(&self, position: Duration) {
        let position = position.min(self.shared.duration);
        self.shared.update(|c| c.seek = Some(position));
    }

    /// Asks playback to stop, without waiting for it. Dropping the replay
    /// waits for the thread to finish.
    pub fn request_stop(&self) {
        self.shared.update(|c| c.stop = true);
    }

    /// Stops playback.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.update(|c| c.stop = true);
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

/// How far into the recording an event happened.
fn offset(recording: &Recording, event: &RawEvent) -> Duration {
    event.time().duration_since(recording.recorded_at)
}

/// Re-stamps an event to `time`, keeping an exit's run time.
fn stamped(event: &RawEvent, time: Timestamp) -> RawEvent {
    let mut event = event.clone();
    match &mut event {
        RawEvent::Fork(e) => e.time = time,
        RawEvent::Exec(e) => e.time = time,
        RawEvent::Exit(e) => {
            let ran = e.time.duration_since(e.started);
            e.time = time;
            e.started = before(time, ran);
        }
    }
    event
}

/// `t` moved back by `ago`.
fn before(t: Timestamp, ago: Duration) -> Timestamp {
    Timestamp::from_nanos(t.as_nanos().saturating_sub(ago.as_nanos() as u64))
}

/// What the playback thread should do after waiting.
enum Next {
    Continue,
    Restart(Duration),
    Stop,
}

/// The playback thread.
fn play<F>(recording: &Recording, shared: &Shared, mut sink: F)
where
    F: FnMut(ReplayItem) -> bool,
{
    let duration = shared.duration;
    let mut start = Duration::ZERO;
    'pass: loop {
        // Begin at `start`: the snapshot, then everything before `start` at once,
        // stamped as if it happened at real speed up to now.
        let now = Timestamp::from(SystemTime::now());
        let snapshot = recording
            .snapshot
            .iter()
            .cloned()
            .map(|mut p| {
                p.started = p
                    .started
                    .map(|t| before(now, start + recording.recorded_at.duration_since(t)));
                p
            })
            .collect();
        if !sink(ReplayItem::Restart(snapshot)) {
            return;
        }
        let first_due = recording
            .events
            .partition_point(|e| offset(recording, e) < start);
        for event in &recording.events[..first_due] {
            let ago = start - offset(recording, event);
            if !sink(ReplayItem::Event(stamped(event, before(now, ago)))) {
                return;
            }
        }
        shared.update(|c| {
            c.anchor_pos = start;
            c.anchor_wall = Instant::now();
        });

        for event in &recording.events[first_due..] {
            match wait_for(shared, offset(recording, event)) {
                Next::Continue => {}
                Next::Restart(position) => {
                    start = position;
                    continue 'pass;
                }
                Next::Stop => return,
            }
            if !sink(ReplayItem::Event(stamped(
                event,
                Timestamp::from(SystemTime::now()),
            ))) {
                return;
            }
            let mut control = shared.lock();
            if control.speed == Speed::Max {
                control.anchor_pos = offset(recording, event);
                control.anchor_wall = Instant::now();
            }
        }

        // The end: loop, or wait for the user to play again or jump somewhere.
        let mut control = shared.lock();
        control.anchor_pos = duration;
        control.anchor_wall = Instant::now();
        if control.looping {
            start = Duration::ZERO;
            continue;
        }
        control.playing = false;
        loop {
            if control.stop {
                return;
            }
            if let Some(position) = control.seek.take() {
                start = position;
                continue 'pass;
            }
            control = shared.wake.wait(control).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Waits until the event at `offset` is due, following pause, speed and seek
/// changes along the way.
fn wait_for(shared: &Shared, offset: Duration) -> Next {
    let mut control = shared.lock();
    loop {
        if control.stop {
            return Next::Stop;
        }
        if let Some(position) = control.seek.take() {
            return Next::Restart(position);
        }
        if !control.playing {
            control = shared.wake.wait(control).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        let due = match control.speed {
            Speed::Max => return Next::Continue,
            Speed::Times(factor) => {
                control.anchor_wall + offset.saturating_sub(control.anchor_pos).div_f64(factor)
            }
        };
        let now = Instant::now();
        if now >= due {
            return Next::Continue;
        }
        control = shared
            .wake
            .wait_timeout(control, due - now)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use obsidian_core::{ExitEvent, ExitStatus, ForkEvent};

    use super::*;

    const T0: u64 = 1_700_000_000_000_000_000;
    const MS: u64 = 1_000_000;

    fn fork(ms: u64, pid: u32) -> RawEvent {
        RawEvent::Fork(ForkEvent {
            time: Timestamp::from_nanos(T0 + ms * MS),
            pid,
            ppid: 1,
            comm: "sh".into(),
            kernel_thread: false,
            cgroup_id: 0,
        })
    }

    fn sample() -> Recording {
        Recording {
            recorded_at: Timestamp::from_nanos(T0),
            users: BTreeMap::new(),
            snapshot: vec![SnapshotProcess {
                pid: 1,
                comm: "systemd".into(),
                started: Some(Timestamp::from_nanos(T0 - 60_000 * MS)),
                ..Default::default()
            }],
            events: vec![
                fork(10, 5),
                RawEvent::Exit(ExitEvent {
                    time: Timestamp::from_nanos(T0 + 30 * MS),
                    pid: 5,
                    ppid: 1,
                    status: ExitStatus::Code(0),
                    started: Timestamp::from_nanos(T0 + 10 * MS),
                    comm: "true".into(),
                }),
            ],
        }
    }

    fn pids(items: &[ReplayItem]) -> Vec<Option<u32>> {
        items
            .iter()
            .map(|i| match i {
                ReplayItem::Restart(_) => None,
                ReplayItem::Event(e) => Some(e.pid()),
            })
            .collect()
    }

    #[test]
    fn demo_fixture_is_a_valid_recording() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo.jsonl");
        let recording = open_recording(&path).unwrap();
        assert!(recording.snapshot.len() > 20);
        assert!(recording.events.len() > 50);
        assert!(recording.events.is_sorted_by_key(RawEvent::time));
    }

    #[test]
    fn recorder_writes_a_readable_file() {
        let dir = std::env::temp_dir().join(format!("obsidian-recorder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("r.jsonl");
        let mut recorder = Recorder::create(
            &path,
            &sample().snapshot,
            BTreeMap::from([(0, "root".into())]),
        )
        .unwrap();
        for event in &sample().events {
            recorder.write(event).unwrap();
        }
        recorder.finish().unwrap();
        let read = open_recording(&path).unwrap();
        assert_eq!(read.events, sample().events);
        assert_eq!(read.users[&0], "root");
        std::fs::remove_dir_all(dir).unwrap();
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
    fn plays_in_real_time_stamped_with_now() {
        let (tx, rx) = mpsc::channel();
        let before_start = Timestamp::from(SystemTime::now());
        let replay = Replay::start(sample(), Speed::Times(1.0), false, move |item| {
            tx.send(item).is_ok()
        })
        .unwrap();
        let items: Vec<_> = rx.iter().take(3).collect();
        replay.stop();

        let ReplayItem::Restart(snapshot) = &items[0] else {
            panic!("starts with the snapshot")
        };
        // systemd had been running for a minute when recording started.
        assert!(
            before_start.duration_since(snapshot[0].started.unwrap()) >= Duration::from_secs(59)
        );
        let (ReplayItem::Event(fork), ReplayItem::Event(exit)) = (&items[1], &items[2]) else {
            panic!()
        };
        assert!(fork.time() >= before_start);
        let gap = exit.time().duration_since(fork.time());
        assert!(
            gap >= Duration::from_millis(15) && gap < Duration::from_millis(100),
            "{gap:?}"
        );
        let RawEvent::Exit(exit) = exit else { panic!() };
        assert_eq!(
            exit.time.duration_since(exit.started),
            Duration::from_millis(20),
            "run time is kept"
        );
    }

    #[test]
    fn looping_restarts() {
        let (tx, rx) = mpsc::channel();
        let replay = Replay::start(sample(), Speed::Max, true, move |item| {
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

    #[test]
    fn pause_seek_and_finish() {
        let (tx, rx) = mpsc::channel();
        let mut slow = sample();
        // Make the second event far away, so playback is waiting for it.
        if let RawEvent::Exit(e) = &mut slow.events[1] {
            e.time = Timestamp::from_nanos(T0 + 60_000 * MS);
        }
        let replay = Replay::start(slow, Speed::Times(1.0), false, move |item| {
            tx.send(item).is_ok()
        })
        .unwrap();
        let first: Vec<_> = rx.iter().take(2).collect();
        assert_eq!(pids(&first), [None, Some(5)]);

        replay.pause();
        let paused = replay.status();
        assert!(!paused.playing);
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            replay.status().position,
            paused.position,
            "the clock stops while paused"
        );

        // Jump past the exit: the tree is rebuilt up to that point at once.
        replay.seek(Duration::from_secs(60));
        replay.set_speed(Speed::Max);
        replay.play();
        let jumped: Vec<_> = rx.iter().take(3).collect();
        assert_eq!(pids(&jumped), [None, Some(5), Some(5)]);

        // At the end it stops and reports the full length.
        thread::sleep(Duration::from_millis(50));
        let done = replay.status();
        assert!(!done.playing);
        assert_eq!(done.position, done.duration);
        replay.stop();
    }
}
