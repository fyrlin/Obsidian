// SPDX-License-Identifier: Apache-2.0

//! History endpoints: `/api/events`, `/api/events/histogram`, `/api/events/export`.

use axum::{
    Json,
    extract::Query,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use obsidian_core::Timestamp;
use obsidian_core::recording::Recording;
use obsidian_store::{Bucket, Cursor, EventFilter, EventKind, EventRow, Store};
use serde::{Deserialize, Serialize};

use crate::users::UserNames;
use crate::{ApiError, Session, csv};

/// Most events in one export.
const EXPORT_LIMIT: u32 = 100_000;
const MS: u64 = 1_000_000;

/// Query parameters shared by all history endpoints.
#[derive(Debug, Default, Deserialize)]
pub struct HistoryParams {
    /// Start, milliseconds since the Unix epoch.
    from: Option<u64>,
    /// End (exclusive), milliseconds since the Unix epoch.
    to: Option<u64>,
    /// Comma-separated kinds: `fork,exec,exit`.
    kind: Option<String>,
    pid: Option<u32>,
    /// A user name or numeric user ID.
    user: Option<String>,
    /// Text to look for in the name, program or arguments.
    q: Option<String>,
    /// Cursor from a previous page.
    before: Option<String>,
    limit: Option<u32>,
    buckets: Option<u32>,
    /// Export format: `json`, `csv` or `recording`.
    format: Option<String>,
}

/// One stored event, as the browser sees it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventView {
    id: i64,
    /// Milliseconds since the Unix epoch (with a fraction, for sub-millisecond order).
    time: f64,
    kind: EventKind,
    pid: u32,
    ppid: u32,
    uid: Option<u32>,
    user: Option<String>,
    name: String,
    exe: Option<String>,
    args: Option<Vec<String>>,
    args_truncated: bool,
    exit_code: Option<i32>,
    exit_signal: Option<i32>,
    started_at: Option<u64>,
    kernel_thread: bool,
}

impl EventView {
    fn new(row: EventRow, users: &UserNames) -> Self {
        Self {
            id: row.id,
            time: row.time as f64 / MS as f64,
            kind: row.kind,
            pid: row.pid,
            ppid: row.ppid,
            user: row.uid.and_then(|uid| users.get(uid)).map(str::to_owned),
            uid: row.uid,
            name: row.name,
            exe: row.exe,
            args: row.args,
            args_truncated: row.args_truncated,
            exit_code: row.exit_code,
            exit_signal: row.exit_signal,
            started_at: row.started.map(|t| t / MS),
            kernel_thread: row.kernel_thread,
        }
    }
}

#[derive(Serialize)]
struct EventsPage {
    events: Vec<EventView>,
    /// Pass as `before` to get the next (older) page.
    next: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Histogram {
    from: u64,
    to: u64,
    bucket_ms: u64,
    buckets: Vec<Bucket>,
}

fn bad_request(error: &'static str) -> Response {
    (StatusCode::BAD_REQUEST, Json(ApiError { error })).into_response()
}

fn unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(ApiError {
            error: "history is not available",
        }),
    )
        .into_response()
}

fn server_error(err: anyhow::Error) -> Response {
    tracing::warn!("history query failed: {err:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ApiError {
            error: "history query failed",
        }),
    )
        .into_response()
}

/// Turns query parameters into a store filter.
fn filter(params: &HistoryParams, users: &UserNames) -> Result<EventFilter, Box<Response>> {
    let kinds = match params.kind.as_deref().filter(|k| !k.is_empty()) {
        None => Vec::new(),
        Some(list) => list
            .split(',')
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| Box::new(bad_request("kind must be a list of fork, exec, exit")))?,
    };
    let uid = match params.user.as_deref().filter(|u| !u.is_empty()) {
        None => None,
        Some(user) => match user.parse() {
            Ok(uid) => Some(uid),
            // An unknown name matches nobody, rather than everybody.
            Err(_) => Some(users.uid_of(user).unwrap_or(u32::MAX)),
        },
    };
    let ms = |t: Option<u64>| t.map(|ms| Timestamp::from_nanos(ms.saturating_mul(MS)));
    Ok(EventFilter {
        from: ms(params.from),
        to: ms(params.to),
        kinds,
        pid: params.pid,
        uid,
        text: params.q.clone(),
    })
}

fn store(session: &Session) -> Result<&Store, Box<Response>> {
    session
        .store
        .as_ref()
        .ok_or_else(|| Box::new(unavailable()))
}

/// `GET /api/events`: one page of events, newest first.
pub async fn events(session: Session, Query(params): Query<HistoryParams>) -> Response {
    let users = session.live.users();
    let (store, filter) = match (store(&session), filter(&params, users)) {
        (Ok(store), Ok(filter)) => (store, filter),
        (Err(response), _) | (_, Err(response)) => return *response,
    };
    let before = match params
        .before
        .as_deref()
        .map(str::parse::<Cursor>)
        .transpose()
    {
        Ok(cursor) => cursor,
        Err(_) => return bad_request("invalid cursor"),
    };
    match store
        .events(&filter, before, params.limit.unwrap_or(200))
        .await
    {
        Ok(page) => Json(EventsPage {
            events: page
                .events
                .into_iter()
                .map(|row| EventView::new(row, users))
                .collect(),
            next: page.next.map(|c| c.to_string()),
        })
        .into_response(),
        Err(err) => server_error(err),
    }
}

/// `GET /api/events/histogram`: event counts over time, for the timeline.
pub async fn histogram(session: Session, Query(params): Query<HistoryParams>) -> Response {
    let (store, filter) = match (store(&session), filter(&params, session.live.users())) {
        (Ok(store), Ok(filter)) => (store, filter),
        (Err(response), _) | (_, Err(response)) => return *response,
    };
    let (Some(from), Some(to)) = (params.from, params.to) else {
        return bad_request("from and to are required");
    };
    if to <= from {
        return bad_request("to must be after from");
    }
    let buckets = params.buckets.unwrap_or(120).clamp(1, 1_000);
    match store.histogram(&filter, buckets).await {
        Ok(buckets) => {
            let bucket_ms = buckets
                .get(1)
                .map_or(to - from, |b| b.start - buckets[0].start);
            Json(Histogram {
                from,
                to,
                bucket_ms,
                buckets,
            })
            .into_response()
        }
        Err(err) => server_error(err),
    }
}

/// `GET /api/events/export`: matching events as a file to download.
pub async fn export(session: Session, Query(params): Query<HistoryParams>) -> Response {
    let users = session.live.users();
    let (store, filter) = match (store(&session), filter(&params, users)) {
        (Ok(store), Ok(filter)) => (store, filter),
        (Err(response), _) | (_, Err(response)) => return *response,
    };
    let format = params.format.as_deref().unwrap_or("json");
    if !matches!(format, "json" | "csv" | "recording") {
        return bad_request("format must be json, csv or recording");
    }
    let rows = match store.export(&filter, EXPORT_LIMIT + 1).await {
        Ok(rows) => rows,
        Err(err) => return server_error(err),
    };
    let truncated = rows.len() > EXPORT_LIMIT as usize;
    let rows = &rows[..rows.len().min(EXPORT_LIMIT as usize)];

    let stamp = filename_time(std::time::SystemTime::now());
    let (body, content_type, extension) = match format {
        "csv" => (to_csv(rows, users), "text/csv; charset=utf-8", "csv"),
        "recording" => {
            let start = filter
                .from
                .or_else(|| rows.first().map(|r| Timestamp::from_nanos(r.time)));
            let start = start.unwrap_or_else(|| Timestamp::from(std::time::SystemTime::now()));
            let snapshot = match store.running_at(start).await {
                Ok(snapshot) => snapshot,
                Err(err) => return server_error(err),
            };
            let recording = Recording {
                recorded_at: start,
                users: users.to_map(),
                snapshot,
                events: rows.iter().map(EventRow::to_raw).collect(),
            };
            let mut bytes = Vec::new();
            recording
                .write(&mut bytes)
                .expect("writing to memory can't fail");
            (bytes, "application/x-ndjson", "jsonl")
        }
        _ => {
            let views: Vec<_> = rows
                .iter()
                .cloned()
                .map(|row| EventView::new(row, users))
                .collect();
            (
                serde_json::to_vec_pretty(&views).expect("views serialize"),
                "application/json",
                "json",
            )
        }
    };

    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    let disposition = format!("attachment; filename=\"obsidian-events-{stamp}.{extension}\"");
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition).expect("ASCII"),
    );
    if truncated {
        headers.insert("x-obsidian-truncated", HeaderValue::from_static("true"));
    }
    response
}

fn to_csv(rows: &[EventRow], users: &UserNames) -> Vec<u8> {
    let mut out = csv::row([
        "time",
        "kind",
        "pid",
        "ppid",
        "uid",
        "user",
        "name",
        "program",
        "command",
        "exit_code",
        "exit_signal",
    ]);
    for r in rows {
        let opt = |v: Option<i32>| v.map(|v| v.to_string()).unwrap_or_default();
        let command = r.args.as_ref().map(|a| a.join(" ")).unwrap_or_default();
        out.push_str(&csv::row([
            iso_time(r.time).as_str(),
            r.kind.as_str(),
            &r.pid.to_string(),
            &r.ppid.to_string(),
            &r.uid.map(|u| u.to_string()).unwrap_or_default(),
            r.uid.and_then(|u| users.get(u)).unwrap_or_default(),
            &r.name,
            r.exe.as_deref().unwrap_or_default(),
            &command,
            &opt(r.exit_code),
            &opt(r.exit_signal),
        ]));
    }
    out.into_bytes()
}

/// UTC date and time parts from nanoseconds since the Unix epoch.
fn utc_parts(nanos: u64) -> (i64, u32, u32, u64, u64, u64, u64) {
    let secs = nanos / 1_000_000_000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Days to civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        month,
        day,
        rem / 3600,
        rem / 60 % 60,
        rem % 60,
        nanos / 1_000_000 % 1000,
    )
}

/// `2026-11-28T14:03:21.004Z`
fn iso_time(nanos: u64) -> String {
    let (y, mo, d, h, mi, s, ms) = utc_parts(nanos);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z")
}

/// `20261128-140321`, for file names.
fn filename_time(time: std::time::SystemTime) -> String {
    let nanos = Timestamp::from(time).as_nanos();
    let (y, mo, d, h, mi, s, _) = utc_parts(nanos);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_utc_times() {
        assert_eq!(iso_time(0), "1970-01-01T00:00:00.000Z");
        // 2025-11-28 14:03:21.004 UTC
        assert_eq!(
            iso_time(1_764_338_601_004_000_000),
            "2025-11-28T14:03:21.004Z"
        );
        // A leap day.
        assert_eq!(
            iso_time(1_709_164_800_000_000_000),
            "2024-02-29T00:00:00.000Z"
        );
    }

    #[test]
    fn parses_filters() {
        let users: UserNames = [(1000, "nyx".to_owned())].into_iter().collect();
        let params = HistoryParams {
            from: Some(5),
            kind: Some("exec,exit".into()),
            user: Some("nyx".into()),
            ..Default::default()
        };
        let f = filter(&params, &users).unwrap();
        assert_eq!(f.from, Some(Timestamp::from_nanos(5 * MS)));
        assert_eq!(f.kinds, [EventKind::Exec, EventKind::Exit]);
        assert_eq!(f.uid, Some(1000));

        let unknown = HistoryParams {
            user: Some("ghost".into()),
            ..Default::default()
        };
        assert_eq!(filter(&unknown, &users).unwrap().uid, Some(u32::MAX));
        let numeric = HistoryParams {
            user: Some("0".into()),
            ..Default::default()
        };
        assert_eq!(filter(&numeric, &users).unwrap().uid, Some(0));
        let bad = HistoryParams {
            kind: Some("exec,boom".into()),
            ..Default::default()
        };
        assert!(filter(&bad, &users).is_err());
    }
}
