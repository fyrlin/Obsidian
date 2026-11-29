// SPDX-License-Identifier: Apache-2.0

//! Connects the web API's replay controls to the replay player, and opens
//! replay files uploaded from the browser.

use std::sync::Arc;
use std::time::Duration;

use obsidian_api::{
    BoxFuture, LiveState, ReplayControl, ReplayLoader, ReplayState, Session, SourceInfo,
    SourceMode, UserNames,
};
use obsidian_collector::replay::{Recording, Replay, ReplayItem, Speed};
use obsidian_core::ProcessTable;
use obsidian_store::{Store, WriterStats, spawn_writer};
use tokio::sync::mpsc;

use crate::pipeline::{self, Input};

/// A replay the browser can control.
pub struct ReplayControls {
    pub replay: Replay,
    pub file: Option<String>,
}

impl ReplayControl for ReplayControls {
    fn state(&self) -> ReplayState {
        let status = self.replay.status();
        ReplayState {
            file: self.file.clone(),
            position_ms: status.position.as_millis() as u64,
            duration_ms: status.duration.as_millis() as u64,
            playing: status.playing,
            speed: match status.speed {
                Speed::Times(factor) => Some(factor),
                Speed::Max => None,
            },
            looping: status.looping,
        }
    }

    fn play(&self) {
        self.replay.play();
    }

    fn pause(&self) {
        self.replay.pause();
    }

    fn set_speed(&self, speed: Option<f64>) -> bool {
        let speed = match speed {
            None => Speed::Max,
            Some(factor) => match Speed::times(factor) {
                Some(speed) => speed,
                None => return false,
            },
        };
        self.replay.set_speed(speed);
        true
    }

    fn set_looping(&self, looping: bool) {
        self.replay.set_looping(looping);
    }

    fn seek(&self, position: Duration) {
        self.replay.seek(position);
    }

    fn stop(&self) {
        self.replay.request_stop();
    }
}

/// Starts playing a recording: the player thread feeds a pipeline into the
/// given live state (and writer), exactly like a replay from the command line.
pub fn play(
    recording: Recording,
    speed: Speed,
    looping: bool,
    file: Option<String>,
    inputs: mpsc::Sender<Input>,
) -> anyhow::Result<Arc<ReplayControls>> {
    let replay = Replay::start(recording, speed, looping, move |item| {
        let input = match item {
            ReplayItem::Restart(snapshot) => Input::Reset(snapshot),
            ReplayItem::Event(event) => Input::Event(event),
        };
        // Waits if the pipeline is busy: a recording has no reason to drop events.
        inputs.blocking_send(input).is_ok()
    })?;
    Ok(Arc::new(ReplayControls { replay, file }))
}

/// Opens replay files uploaded from the browser as their own session, with
/// their own in-memory history. The main session keeps running.
pub struct FileLoader {
    /// User names to fall back on when a file has none.
    pub users: UserNames,
}

impl ReplayLoader for FileLoader {
    fn open(&self, recording: Recording, name: String) -> BoxFuture<'_, anyhow::Result<Session>> {
        Box::pin(async move {
            let users = if recording.users.is_empty() {
                self.users.clone()
            } else {
                recording.users.clone().into_iter().collect()
            };
            tracing::info!(
                "opened replay file {name} ({} events)",
                recording.events.len()
            );

            let store = Store::in_memory().await?;
            let (writer_tx, writer_rx) = mpsc::channel(pipeline::STORE_CHANNEL_CAPACITY);
            spawn_writer(store.clone(), writer_rx, Arc::new(WriterStats::default()));

            let info = SourceInfo {
                mode: SourceMode::Replay,
                detail: Some(name.clone()),
                probes: Vec::new(),
                dropped: None,
            };
            let live = Arc::new(LiveState::new(ProcessTable::default(), users, info));
            let (inputs_tx, inputs_rx) = mpsc::channel(pipeline::EVENT_CHANNEL_CAPACITY);
            // Everything ends by itself once the player stops: the input channel
            // closes, the pipeline finishes, and the writer after it.
            tokio::spawn(pipeline::run(
                Arc::clone(&live),
                inputs_rx,
                pipeline::Options {
                    store: Some(writer_tx),
                    ..Default::default()
                },
            ));
            let controls = play(recording, Speed::Times(1.0), false, Some(name), inputs_tx)?;
            Ok(Session {
                live,
                store: Some(store),
                history_note: None,
                replay: Some(controls),
            })
        })
    }
}
