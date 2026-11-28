// SPDX-License-Identifier: Apache-2.0

//! HTTP layer: the REST API, the live WebSocket stream and the
//! embedded web interface.

#![forbid(unsafe_code)]

mod assets;
mod live;
mod security;
mod state;
mod users;

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    middleware,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Serialize;
use tokio::{net::TcpListener, sync::watch, task::JoinSet};

pub use security::Policy;
pub use state::{
    DropCounter, Dropped, LiveState, ProbeInfo, ProcessDetail, ProcessView, Snapshot, SourceInfo,
    SourceMode, Update,
};
pub use users::UserNames;

/// What every request handler can reach.
#[derive(Clone)]
pub struct AppState {
    live: Arc<LiveState>,
    /// Fires when the server shuts down, so long-lived WebSocket
    /// connections can close instead of holding up the shutdown.
    shutdown: watch::Receiver<()>,
}

/// Builds the complete application: `/api/*` plus the frontend, behind the
/// Host/Origin checks.
pub fn router(live: Arc<LiveState>, policy: Policy, shutdown: watch::Receiver<()>) -> Router {
    Router::new()
        .nest("/api", api_routes())
        .fallback(assets::serve)
        .with_state(AppState { live, shutdown })
        .layer(middleware::from_fn_with_state(policy, security::guard))
}

/// Serves the application on every given listener until `shutdown` fires
/// (or its sender is dropped). In-flight requests are allowed to finish.
pub async fn serve(
    listeners: Vec<TcpListener>,
    live: Arc<LiveState>,
    shutdown: watch::Receiver<()>,
) -> std::io::Result<()> {
    let port = listeners
        .first()
        .ok_or_else(|| std::io::Error::other("no listeners"))?
        .local_addr()?
        .port();
    let app = router(live, Policy { port }, shutdown.clone());
    let mut servers = JoinSet::new();
    for listener in listeners {
        let app = app.clone();
        let mut shutdown = shutdown.clone();
        servers.spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    // Resolves on a shutdown message or when the sender is dropped.
                    let _ = shutdown.changed().await;
                })
                .await
        });
    }
    while let Some(result) = servers.join_next().await {
        result.map_err(std::io::Error::other)??;
    }
    Ok(())
}

fn api_routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/status", get(status))
        .route("/processes", get(processes))
        .route("/processes/{id}", get(process))
        .route("/live", get(live::upgrade))
        .fallback(api_not_found)
}

#[derive(Debug, Serialize)]
struct Health {
    status: &'static str,
    version: &'static str,
}

async fn health() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    version: &'static str,
    mode: SourceMode,
    detail: Option<String>,
    probes: Vec<ProbeInfo>,
    events_total: u64,
    running: usize,
    dropped: Option<Dropped>,
}

async fn status(State(app): State<AppState>) -> Json<Status> {
    let live = &app.live;
    let source = live.source();
    Json(Status {
        version: env!("CARGO_PKG_VERSION"),
        mode: source.mode,
        detail: source.detail.clone(),
        probes: source.probes.clone(),
        events_total: live.event_count(),
        running: live.live_count(),
        dropped: source.dropped.as_ref().map(|counter| counter()),
    })
}

async fn processes(State(app): State<AppState>) -> Json<Snapshot> {
    Json(app.live.snapshot())
}

async fn process(State(app): State<AppState>, Path(id): Path<u64>) -> Response {
    match app.live.process(id) {
        Some(detail) => Json(detail).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(ApiError {
                error: "no such process",
            }),
        )
            .into_response(),
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct ApiError {
    pub(crate) error: &'static str,
}

/// Unknown API paths get a JSON 404 instead of falling through to the
/// frontend, so API clients never receive HTML by mistake.
async fn api_not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, Json(ApiError { error: "not found" }))
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, header},
    };
    use futures_util::StreamExt;
    use obsidian_core::{
        ExecEvent, ExitEvent, ExitStatus, ForkEvent, ProcessTable, RawEvent, SnapshotProcess,
        Timestamp,
    };
    use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};
    use tower::ServiceExt;

    use super::*;

    const PORT: u16 = 7878;

    /// systemd (1) → bash (100, user nyx)
    fn live_state() -> Arc<LiveState> {
        let mut table = ProcessTable::default();
        table.load_snapshot([
            SnapshotProcess {
                pid: 1,
                comm: "systemd".into(),
                uid: Some(0),
                ..Default::default()
            },
            SnapshotProcess {
                pid: 100,
                ppid: 1,
                comm: "bash".into(),
                exe: Some("/usr/bin/bash".into()),
                args: vec!["-bash".into()],
                uid: Some(1000),
                started: Some(Timestamp::from_nanos(1_000_000_000)),
                ..Default::default()
            },
        ]);
        let users = [(0, "root".to_owned()), (1000, "nyx".to_owned())]
            .into_iter()
            .collect();
        Arc::new(LiveState::new(
            table,
            users,
            SourceInfo::unavailable("test"),
        ))
    }

    fn app(live: Arc<LiveState>) -> Router {
        let (_tx, rx) = watch::channel(());
        router(live, Policy { port: PORT }, rx)
    }

    async fn request(
        live: Arc<LiveState>,
        path: &str,
        extra: &[(header::HeaderName, &str)],
    ) -> Response {
        let mut builder = Request::get(path).header(header::HOST, format!("localhost:{PORT}"));
        for (name, value) in extra {
            builder = builder.header(name, *value);
        }
        app(live)
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn get(path: &str) -> (StatusCode, serde_json::Value) {
        get_from(live_state(), path).await
    }

    async fn get_from(live: Arc<LiveState>, path: &str) -> (StatusCode, serde_json::Value) {
        let response = request(live, path, &[]).await;
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (
            status,
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
        )
    }

    fn fork(pid: u32, ppid: u32) -> RawEvent {
        RawEvent::Fork(ForkEvent {
            time: Timestamp::from_nanos(2_000_000_000),
            pid,
            ppid,
            comm: "bash".into(),
            kernel_thread: false,
            cgroup_id: 0,
        })
    }

    #[tokio::test]
    async fn health_reports_ok_and_version() {
        let (status, json) = get("/api/health").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["status"], "ok");
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn unknown_api_path_is_json_404() {
        let (status, json) = get("/api/does-not-exist").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["error"], "not found");
    }

    #[tokio::test]
    async fn missing_asset_is_404_not_index() {
        let response = request(live_state(), "/assets/does-not-exist.js", &[]).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn app_routes_fall_back_to_frontend() {
        // 200 when the frontend is built, 503 with instructions when it isn't.
        // Either way a client-side route must not be a 404.
        let status = request(live_state(), "/processes/1234", &[]).await.status();
        assert!(
            status == StatusCode::OK || status == StatusCode::SERVICE_UNAVAILABLE,
            "unexpected status {status}"
        );
    }

    #[tokio::test]
    async fn every_response_has_security_headers() {
        for path in ["/api/health", "/api/nope", "/"] {
            let response = request(live_state(), path, &[]).await;
            let headers = response.headers();
            let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
            assert!(csp.contains("frame-ancestors 'none'"), "{path}");
            assert!(csp.contains("script-src 'self'"), "{path}");
            assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
            assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        }
    }

    #[tokio::test]
    async fn foreign_host_and_origin_are_rejected() {
        let mut rebinding = Request::get("/api/processes")
            .header(header::HOST, "evil.example:7878")
            .body(Body::empty())
            .unwrap();
        let response = app(live_state()).oneshot(rebinding).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            response
                .headers()
                .contains_key(header::CONTENT_SECURITY_POLICY)
        );

        rebinding = Request::get("/api/processes").body(Body::empty()).unwrap();
        let response = app(live_state()).oneshot(rebinding).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "no Host at all");

        let response = request(
            live_state(),
            "/api/processes",
            &[(header::ORIGIN, "https://evil.example")],
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn lists_processes_with_user_names() {
        let (status, json) = get("/api/processes").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["seq"], 0);
        let processes = json["processes"].as_array().unwrap();
        assert_eq!(processes.len(), 2);
        let bash = processes.iter().find(|p| p["pid"] == 100).unwrap();
        assert_eq!(bash["name"], "bash");
        assert_eq!(bash["user"], "nyx");
        assert_eq!(bash["exe"], "/usr/bin/bash");
        assert_eq!(bash["startedAt"], 1000);
        assert_eq!(
            bash["parentId"],
            processes.iter().find(|p| p["pid"] == 1).unwrap()["id"]
        );
        assert_eq!(bash["exit"], serde_json::Value::Null);
    }

    #[tokio::test]
    async fn process_detail_has_ancestors_and_children() {
        let live = live_state();
        live.apply(&fork(200, 100));
        let id = live.with_table(|t| t.get_live(100).unwrap().id.0);
        let (status, json) = get_from(live, &format!("/api/processes/{id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["process"]["pid"], 100);
        assert_eq!(json["ancestors"][0]["name"], "systemd");
        assert_eq!(json["children"][0]["pid"], 200);

        let (status, json) = get("/api/processes/999999").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["error"], "no such process");
    }

    #[tokio::test]
    async fn updates_are_numbered_and_report_exits() {
        let live = live_state();
        let mut updates = live.subscribe();
        live.apply(&fork(200, 100));
        live.apply(&RawEvent::Exec(ExecEvent {
            time: Timestamp::from_nanos(2_100_000_000),
            pid: 200,
            ppid: 100,
            uid: 1000,
            gid: 1000,
            comm: "ls".into(),
            filename: "/usr/bin/ls".into(),
            args: vec!["ls".into()],
            args_truncated: false,
            cgroup_id: 0,
        }));
        live.apply(&RawEvent::Exit(ExitEvent {
            time: Timestamp::from_nanos(2_200_000_000),
            pid: 200,
            ppid: 100,
            status: ExitStatus::Signal(9),
            started: Timestamp::from_nanos(2_000_000_000),
            comm: "ls".into(),
        }));
        let seqs: Vec<u64> = (0..3).map(|_| updates.try_recv().unwrap().seq).collect();
        assert_eq!(seqs, [1, 2, 3]);
        assert_eq!(live.seq(), 3);
        let ls = live
            .snapshot()
            .processes
            .into_iter()
            .find(|p| p.pid == 200)
            .unwrap();
        assert_eq!(ls.name, "ls");
        assert_eq!(
            ls.exit,
            Some(ExitView {
                at: 2200,
                code: None,
                signal: Some(9)
            })
        );
    }

    use crate::state::ExitView;

    #[tokio::test]
    async fn websocket_streams_hello_then_batched_updates() {
        let live = live_state();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (shutdown_tx, shutdown_rx) = watch::channel(());
        let server = tokio::spawn(serve(vec![listener], Arc::clone(&live), shutdown_rx));

        let mut request = format!("ws://127.0.0.1:{port}/api/live")
            .into_client_request()
            .unwrap();
        let origin = format!("http://127.0.0.1:{port}");
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();

        let next_json = async |ws: &mut tokio_tungstenite::WebSocketStream<_>| loop {
            match ws.next().await.unwrap().unwrap() {
                tungstenite::Message::Text(text) => {
                    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if json["type"] != "stats" {
                        return json;
                    }
                }
                _ => continue,
            }
        };

        let hello = next_json(&mut ws).await;
        assert_eq!(hello, serde_json::json!({"type": "hello", "seq": 0}));

        live.apply(&fork(300, 100));
        live.apply(&fork(301, 100));
        let batch = next_json(&mut ws).await;
        assert_eq!(batch["type"], "updates");
        let pids: Vec<_> = batch["updates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["upsert"][0]["pid"].clone())
            .collect();
        assert_eq!(pids, [300, 301]);

        ws.close(None).await.unwrap();
        shutdown_tx.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn websocket_from_another_origin_is_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (_shutdown_tx, shutdown_rx) = watch::channel(());
        tokio::spawn(serve(vec![listener], live_state(), shutdown_rx));

        let mut request = format!("ws://127.0.0.1:{port}/api/live")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::ORIGIN, "https://evil.example".parse().unwrap());
        let error = tokio_tungstenite::connect_async(request).await.unwrap_err();
        let tungstenite::Error::Http(response) = error else {
            panic!("expected an HTTP error, got {error}")
        };
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn shutdown_closes_open_websockets() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (shutdown_tx, shutdown_rx) = watch::channel(());
        let server = tokio::spawn(serve(vec![listener], live_state(), shutdown_rx));
        let (mut ws, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/api/live"))
                .await
                .unwrap();
        let _hello = ws.next().await;

        shutdown_tx.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("server stops despite the open WebSocket")
            .unwrap()
            .unwrap();
    }
}
