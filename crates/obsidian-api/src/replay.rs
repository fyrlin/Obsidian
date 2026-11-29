// SPDX-License-Identifier: Apache-2.0

//! Replay controls: `GET /api/replay` and `POST /api/replay`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use obsidian_core::recording::Recording;
use serde::{Deserialize, Serialize};

use crate::{ApiError, AppState, Session};

/// Largest replay file that can be opened from the browser.
pub const MAX_FILE_BYTES: usize = 100 * 1024 * 1024;

/// A future that can be stored as a trait object.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Starts playing a recording as a separate session, next to the main one.
/// Implemented by whatever plays recordings.
pub trait ReplayLoader: Send + Sync {
    /// Opens `recording` (named `name`) and starts playing it.
    fn open(&self, recording: Recording, name: String) -> BoxFuture<'_, anyhow::Result<Session>>;
}

/// Where a replay is.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayState {
    /// The recording's file name.
    pub file: Option<String>,
    /// How far into the recording, in milliseconds.
    pub position_ms: u64,
    /// The recording's length, in milliseconds.
    pub duration_ms: u64,
    /// Whether it's playing.
    pub playing: bool,
    /// Speed factor, or `null` for "as fast as possible".
    pub speed: Option<f64>,
    /// Whether it starts over at the end.
    pub looping: bool,
}

/// Controls a running replay. Implemented by whatever plays recordings.
pub trait ReplayControl: Send + Sync {
    /// Where playback is.
    fn state(&self) -> ReplayState;
    /// Resumes playback.
    fn play(&self);
    /// Pauses playback.
    fn pause(&self);
    /// Sets the speed factor, or `None` for as fast as possible. Returns
    /// `false` if the factor isn't allowed.
    fn set_speed(&self, speed: Option<f64>) -> bool;
    /// Turns looping on or off.
    fn set_looping(&self, looping: bool);
    /// Jumps to a position.
    fn seek(&self, position: Duration);
    /// Stops playback for good.
    fn stop(&self);
}

/// A speed: a number, or `"max"`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum SpeedValue {
    Factor(f64),
    Max(MaxSpeed),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MaxSpeed {
    Max,
}

/// One action, e.g. `{"action":"seek","positionMs":12000}`.
#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub(crate) enum ReplayCommand {
    Play,
    Pause,
    Speed {
        value: SpeedValue,
    },
    Loop {
        value: bool,
    },
    #[serde(rename_all = "camelCase")]
    Seek {
        position_ms: u64,
    },
}

fn not_replaying() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(ApiError {
            error: "not replaying a recording",
        }),
    )
        .into_response()
}

/// `GET /api/replay`
pub async fn state(session: Session) -> Response {
    match &session.replay {
        Some(replay) => Json(replay.state()).into_response(),
        None => not_replaying(),
    }
}

/// `POST /api/replay`. Requires a JSON body, which (with the Origin check)
/// means other websites can't send it.
pub async fn command(session: Session, Json(command): Json<ReplayCommand>) -> Response {
    let Some(replay) = &session.replay else {
        return not_replaying();
    };
    match command {
        ReplayCommand::Play => replay.play(),
        ReplayCommand::Pause => replay.pause(),
        ReplayCommand::Speed { value } => {
            let factor = match value {
                SpeedValue::Factor(factor) => Some(factor),
                SpeedValue::Max(MaxSpeed::Max) => None,
            };
            if !replay.set_speed(factor) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ApiError {
                        error: "speed must be between 0.01 and 1000",
                    }),
                )
                    .into_response();
            }
        }
        ReplayCommand::Loop { value } => replay.set_looping(value),
        ReplayCommand::Seek { position_ms } => replay.seek(Duration::from_millis(position_ms)),
    }
    Json(replay.state()).into_response()
}

fn error(status: StatusCode, error: &'static str) -> Response {
    (status, Json(ApiError { error })).into_response()
}

/// `POST /api/replay/file`: opens an uploaded replay file next to the main
/// session (replacing any file opened before). The body is the file itself,
/// sent as `application/x-ndjson`: a type cross-site forms can't send.
pub async fn open_file(State(app): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(loader) = &app.loader else {
        return error(
            StatusCode::NOT_FOUND,
            "opening replay files isn't supported here",
        );
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if !content_type.starts_with("application/x-ndjson") {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "send the file as application/x-ndjson",
        );
    }
    let name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(|n| {
            n.chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect::<String>()
        })
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "replay file".into());
    let recording = match Recording::read(body.as_ref()) {
        Ok(recording) => recording,
        Err(err) => {
            let message = format!("not a valid replay file: {err}");
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": message })),
            )
                .into_response();
        }
    };
    let session = match loader.open(recording, name).await {
        Ok(session) => session,
        Err(err) => {
            tracing::warn!("couldn't open a replay file: {err:#}");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "couldn't start playing the file",
            );
        }
    };
    let state = session.replay.as_ref().map(|r| r.state());
    let previous = app
        .opened
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .replace(session);
    stop(previous);
    Json(state).into_response()
}

/// `DELETE /api/replay/file`: closes the opened replay file.
pub async fn close_file(State(app): State<AppState>) -> Response {
    let previous = app.opened.write().unwrap_or_else(|e| e.into_inner()).take();
    stop(previous);
    StatusCode::NO_CONTENT.into_response()
}

fn stop(session: Option<Session>) {
    if let Some(replay) = session.and_then(|s| s.replay) {
        replay.stop();
        // The player thread may take a moment to finish; drop it off the async runtime.
        tokio::task::spawn_blocking(move || drop::<Arc<dyn ReplayControl>>(replay));
    }
}
