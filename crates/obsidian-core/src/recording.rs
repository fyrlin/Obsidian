// SPDX-License-Identifier: Apache-2.0

//! The recording format: activity saved to a file for playing back later.
//!
//! A recording is text with one JSON object per line ("JSON Lines"):
//!
//! ```text
//! {"type":"header","format":"obsidian-recording","version":1,"recorded_at":…,"users":[…]}
//! {"type":"snapshot","processes":[…]}      the processes running at the start
//! {"type":"event","event":{"kind":"fork",…}}
//! {"type":"event","event":{"kind":"exec",…}}
//! …
//! ```
//!
//! This module only reads and writes the format; opening files and playing
//! recordings back happens elsewhere.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead, Write};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::event::{RawEvent, Timestamp};
use crate::process::SnapshotProcess;

const FORMAT: &str = "obsidian-recording";
const VERSION: u32 = 1;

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

/// A recording that couldn't be read.
#[derive(Debug)]
pub struct RecordingError(String);

impl fmt::Display for RecordingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RecordingError {}

impl From<io::Error> for RecordingError {
    fn from(err: io::Error) -> Self {
        Self(err.to_string())
    }
}

/// A whole recording.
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
    /// Reads a recording.
    pub fn read(reader: impl BufRead) -> Result<Self, RecordingError> {
        let mut lines = reader
            .lines()
            .enumerate()
            .filter(|(_, line)| line.as_ref().map_or(true, |l| !l.trim().is_empty()));
        let mut parse = |what: &str| -> Result<Option<Line>, RecordingError> {
            let Some((number, line)) = lines.next() else {
                return Ok(None);
            };
            let parsed = serde_json::from_str(&line?).map_err(|err| {
                RecordingError(format!("line {}: invalid {what}: {err}", number + 1))
            })?;
            Ok(Some(parsed))
        };
        let fail = |message: &str| Err(RecordingError(message.into()));

        let Some(Line::Header {
            format,
            version,
            recorded_at,
            users,
        }) = parse("header")?
        else {
            return fail("the first line must be the header");
        };
        if format != FORMAT {
            return fail(&format!("unknown format {format:?}"));
        }
        if version != VERSION {
            return fail(&format!(
                "recording format version {version} isn't supported (expected {VERSION})"
            ));
        }
        let Some(Line::Snapshot {
            processes: snapshot,
        }) = parse("snapshot")?
        else {
            return fail("the second line must be the snapshot");
        };
        let mut events = Vec::new();
        while let Some(line) = parse("event")? {
            match line {
                Line::Event { event } => events.push(event),
                _ => return fail("only events may follow the snapshot"),
            }
        }
        Ok(Self {
            recorded_at,
            users: users.into_iter().map(|u| (u.uid, u.name)).collect(),
            snapshot,
            events,
        })
    }

    /// Writes the whole recording.
    pub fn write(&self, out: impl Write) -> io::Result<()> {
        let mut writer = RecordingWriter::new(out, self.recorded_at, &self.users, &self.snapshot)?;
        for event in &self.events {
            writer.event(event)?;
        }
        writer.into_inner().flush()
    }

    /// The recording's length, from its start to its last event.
    pub fn duration(&self) -> Duration {
        self.events.last().map_or(Duration::ZERO, |e| {
            e.time().duration_since(self.recorded_at)
        })
    }
}

/// Writes a recording one event at a time.
pub struct RecordingWriter<W: Write> {
    out: W,
}

impl<W: Write> RecordingWriter<W> {
    /// Starts a recording: writes the header and the snapshot.
    pub fn new(
        out: W,
        recorded_at: Timestamp,
        users: &BTreeMap<u32, String>,
        snapshot: &[SnapshotProcess],
    ) -> io::Result<Self> {
        let mut writer = Self { out };
        writer.line(&Line::Header {
            format: FORMAT.into(),
            version: VERSION,
            recorded_at,
            users: users
                .iter()
                .map(|(&uid, name)| User {
                    uid,
                    name: name.clone(),
                })
                .collect(),
        })?;
        writer.line(&Line::Snapshot {
            processes: snapshot.to_vec(),
        })?;
        Ok(writer)
    }

    /// Appends one event.
    pub fn event(&mut self, event: &RawEvent) -> io::Result<()> {
        self.line(&Line::Event {
            event: event.clone(),
        })
    }

    /// The underlying writer, e.g. to flush it.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.out
    }

    /// Gives back the underlying writer.
    pub fn into_inner(self) -> W {
        self.out
    }

    fn line(&mut self, line: &Line) -> io::Result<()> {
        serde_json::to_writer(&mut self.out, line)?;
        self.out.write_all(b"\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::ForkEvent;

    fn sample() -> Recording {
        Recording {
            recorded_at: Timestamp::from_nanos(1_000),
            users: BTreeMap::from([(1000, "nyx".to_owned())]),
            snapshot: vec![SnapshotProcess {
                pid: 1,
                comm: "init".into(),
                ..Default::default()
            }],
            events: vec![RawEvent::Fork(ForkEvent {
                time: Timestamp::from_nanos(3_000),
                pid: 2,
                ppid: 1,
                comm: "init".into(),
                kernel_thread: false,
                cgroup_id: 0,
            })],
        }
    }

    #[test]
    fn round_trips() {
        let mut bytes = Vec::new();
        sample().write(&mut bytes).unwrap();
        assert_eq!(Recording::read(bytes.as_slice()).unwrap(), sample());
        assert_eq!(sample().duration(), Duration::from_nanos(2_000));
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
        let no_snapshot = "{\"type\":\"header\",\"format\":\"obsidian-recording\",\"version\":1,\"recorded_at\":0}\n";
        assert!(read(no_snapshot).contains("snapshot"));
    }
}
