// SPDX-License-Identifier: Apache-2.0

//! HTTP layer: the REST API, the live WebSocket stream and the
//! embedded web interface.

#![forbid(unsafe_code)]

mod assets;
mod auth;
mod csv;
mod history;
mod live;
mod replay;
mod security;
mod state;
mod users;

use std::sync::{Arc, RwLock};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, State},
    http::StatusCode,
    http::request::Parts,
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use obsidian_store::{HistoryStats, Store};
use serde::Serialize;
use tokio::{net::TcpListener, sync::watch, task::JoinSet};

pub use auth::{Auth, SignIn};
pub use replay::{BoxFuture, ReplayControl, ReplayLoader, ReplayState};
pub use security::Policy;
pub use state::{
    DropCounter, Dropped, LiveState, ProbeInfo, ProcessDetail, ProcessView, Snapshot, SourceInfo,
    SourceMode, Update,
};
pub use users::UserNames;

/// One source of data the interface can show: the main one (the probes,
/// or a replay given on the command line), or a replay file opened in the
/// browser.
#[derive(Clone)]
pub struct Session {
    /// Live processes.
    pub live: Arc<LiveState>,
    /// Stored history, if available.
    pub store: Option<Store>,
    /// Why there's no history, if there isn't.
    pub history_note: Option<String>,
    /// Replay controls, when replaying a recording.
    pub replay: Option<Arc<dyn ReplayControl>>,
}

impl Session {
    /// Live data only: no history, no replay.
    pub fn live_only(live: Arc<LiveState>) -> Self {
        Self {
            live,
            store: None,
            history_note: None,
            replay: None,
        }
    }
}

/// Everything the API serves.
#[derive(Clone)]
pub struct Services {
    /// The main session.
    pub main: Session,
    /// Opens replay files uploaded from the browser, if supported.
    pub loader: Option<Arc<dyn ReplayLoader>>,
    /// Login codes and sessions.
    pub auth: Arc<Auth>,
}

impl Services {
    /// Just the main session; replay files can't be opened. Sessions are
    /// kept in the main session's database, if it has one.
    pub fn new(main: Session) -> Self {
        let auth = Arc::new(Auth::new(main.store.clone()));
        Self {
            main,
            loader: None,
            auth,
        }
    }
}

/// What every request handler can reach.
#[derive(Clone)]
pub struct AppState {
    main: Session,
    /// The replay file opened in the browser, if any.
    opened: Arc<RwLock<Option<Session>>>,
    loader: Option<Arc<dyn ReplayLoader>>,
    auth: Arc<Auth>,
    /// Fires when the server shuts down, so long-lived WebSocket
    /// connections can close instead of holding up the shutdown.
    shutdown: watch::Receiver<()>,
}

impl AppState {
    fn opened(&self) -> Option<Session> {
        self.opened
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Picks the session a request is about: the opened replay file with
/// `?source=file`, otherwise the main one.
impl FromRequestParts<AppState> for Session {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        app: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let wants_file = parts
            .uri
            .query()
            .is_some_and(|q| q.split('&').any(|pair| pair == "source=file"));
        if !wants_file {
            return Ok(app.main.clone());
        }
        app.opened().ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(ApiError {
                    error: "no replay file is open",
                }),
            )
                .into_response()
        })
    }
}

/// Builds the complete application: `/api/*` plus the frontend, behind the
/// Host/Origin checks.
pub fn router(services: Services, policy: Policy, shutdown: watch::Receiver<()>) -> Router {
    let state = AppState {
        main: services.main,
        opened: Arc::new(RwLock::new(None)),
        loader: services.loader,
        auth: services.auth,
        shutdown,
    };
    Router::new()
        .nest("/api", api_routes(state.clone()))
        .fallback(assets::serve)
        .with_state(state)
        .layer(middleware::from_fn_with_state(policy, security::guard))
}

/// Serves the application on every given listener until `shutdown` fires
/// (or its sender is dropped). In-flight requests are allowed to finish.
pub async fn serve(
    listeners: Vec<TcpListener>,
    services: Services,
    shutdown: watch::Receiver<()>,
) -> std::io::Result<()> {
    let port = listeners
        .first()
        .ok_or_else(|| std::io::Error::other("no listeners"))?
        .local_addr()?
        .port();
    let app = router(services, Policy { port }, shutdown.clone());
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

fn api_routes(state: AppState) -> Router<AppState> {
    // Everything except these needs a signed-in session.
    let public = Router::new()
        .route("/health", get(health))
        .route("/auth/login", post(auth::login))
        .route("/auth/session", get(auth::current))
        .route("/auth/logout", post(auth::logout));
    let protected = Router::new()
        .route("/auth/sessions", get(auth::list).delete(auth::revoke_all))
        .route(
            "/auth/sessions/{id}",
            axum::routing::delete(auth::revoke_one),
        )
        .route("/status", get(status))
        .route("/processes", get(processes))
        .route("/processes/{id}", get(process))
        .route("/live", get(live::upgrade))
        .route("/events", get(history::events))
        .route("/events/histogram", get(history::histogram))
        .route("/events/export", get(history::export))
        .route("/replay", get(replay::state).post(replay::command))
        .route(
            "/replay/file",
            axum::routing::post(replay::open_file)
                .delete(replay::close_file)
                .layer(DefaultBodyLimit::max(replay::MAX_FILE_BYTES)),
        )
        .route_layer(middleware::from_fn_with_state(state, auth::require_session));
    public.merge(protected).fallback(api_not_found)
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
    history: HistoryStatus,
    /// The replay file opened in the browser, if any.
    opened_file: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryStatus {
    enabled: bool,
    /// Why history is off, if it is.
    note: Option<String>,
    #[serde(flatten)]
    stats: Option<HistoryStats>,
}

async fn status(State(app): State<AppState>, session: Session) -> Json<Status> {
    let history = match &session.store {
        Some(store) => HistoryStatus {
            enabled: true,
            note: None,
            stats: store
                .stats()
                .await
                .inspect_err(|err| tracing::warn!("{err:#}"))
                .ok(),
        },
        None => HistoryStatus {
            enabled: false,
            note: session.history_note.clone(),
            stats: None,
        },
    };
    let live = &session.live;
    let source = live.source();
    Json(Status {
        version: env!("CARGO_PKG_VERSION"),
        mode: source.mode,
        detail: source.detail.clone(),
        probes: source.probes.clone(),
        events_total: live.event_count(),
        running: live.live_count(),
        dropped: source.dropped.as_ref().map(|counter| counter()),
        history,
        opened_file: app.opened().and_then(|s| s.live.source().detail.clone()),
    })
}

async fn processes(session: Session) -> Json<Snapshot> {
    Json(session.live.snapshot())
}

async fn process(session: Session, Path(id): Path<u64>) -> Response {
    match session.live.process(id) {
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
    const TOKEN: &str = "test-session-token";
    const COOKIE: &str = "obsidian_session=test-session-token";

    /// The services, with `TOKEN` as a signed-in session.
    async fn signed_in(services: Services) -> Services {
        services.auth.add_test_session(TOKEN).await;
        services
    }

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

    async fn app(live: Arc<LiveState>) -> Router {
        let (_tx, rx) = watch::channel(());
        router(
            signed_in(Services::new(Session::live_only(live))).await,
            Policy { port: PORT },
            rx,
        )
    }

    async fn request(
        live: Arc<LiveState>,
        path: &str,
        extra: &[(header::HeaderName, &str)],
    ) -> Response {
        let mut builder = Request::get(path)
            .header(header::HOST, format!("localhost:{PORT}"))
            .header(header::COOKIE, COOKIE);
        for (name, value) in extra {
            builder = builder.header(name, *value);
        }
        app(live)
            .await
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
        let response = app(live_state()).await.oneshot(rebinding).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(
            response
                .headers()
                .contains_key(header::CONTENT_SECURITY_POLICY)
        );

        rebinding = Request::get("/api/processes").body(Body::empty()).unwrap();
        let response = app(live_state()).await.oneshot(rebinding).await.unwrap();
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
        let server = tokio::spawn(serve(
            vec![listener],
            signed_in(Services::new(Session::live_only(Arc::clone(&live)))).await,
            shutdown_rx,
        ));

        let mut request = format!("ws://127.0.0.1:{port}/api/live")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, COOKIE.parse().unwrap());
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
        // Usually one batch, but a 250 ms batch boundary can fall in between.
        let mut pids = Vec::new();
        while pids.len() < 2 {
            let batch = next_json(&mut ws).await;
            assert_eq!(batch["type"], "updates");
            pids.extend(
                batch["updates"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|u| u["upsert"][0]["pid"].clone()),
            );
        }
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
        tokio::spawn(serve(
            vec![listener],
            signed_in(Services::new(Session::live_only(live_state()))).await,
            shutdown_rx,
        ));

        let mut request = format!("ws://127.0.0.1:{port}/api/live")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, COOKIE.parse().unwrap());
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
        let server = tokio::spawn(serve(
            vec![listener],
            signed_in(Services::new(Session::live_only(live_state()))).await,
            shutdown_rx,
        ));
        let mut request = format!("ws://127.0.0.1:{port}/api/live")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, COOKIE.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let _hello = ws.next().await;

        shutdown_tx.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("server stops despite the open WebSocket")
            .unwrap()
            .unwrap();
    }

    // ---- History and replay ----

    use std::sync::Mutex;
    use std::time::Duration;

    use obsidian_store::NewEvent;

    async fn history_app() -> Router {
        let store = Store::in_memory().await.unwrap();
        let exec = |secs: u64, pid: u32, uid: u32, args: &[&str]| NewEvent {
            event: RawEvent::Exec(ExecEvent {
                time: Timestamp::from_nanos(secs * 1_000_000_000),
                pid,
                ppid: 1,
                uid,
                gid: uid,
                comm: args[0].into(),
                filename: format!("/usr/bin/{}", args[0]).as_str().into(),
                args: args.iter().map(|a| (*a).into()).collect(),
                args_truncated: false,
                cgroup_id: 0,
            }),
            uid: Some(uid),
            exe: None,
        };
        store
            .insert(&[
                exec(10, 100, 1000, &["ls", "-la"]),
                exec(20, 200, 0, &["curl", "https://example.net"]),
                exec(30, 300, 1000, &["=HYPERLINK(\"x\")"]),
            ])
            .await
            .unwrap();
        let (_tx, rx) = watch::channel(());
        let services = Services::new(Session {
            store: Some(store),
            ..Session::live_only(live_state())
        });
        router(signed_in(services).await, Policy { port: PORT }, rx)
    }

    async fn call(
        app: Router,
        request: Request<Body>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let response = app.oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        (
            parts.status,
            parts.headers,
            to_bytes(body, usize::MAX).await.unwrap().to_vec(),
        )
    }

    fn get_req(path: &str) -> Request<Body> {
        Request::get(path)
            .header(header::HOST, format!("localhost:{PORT}"))
            .header(header::COOKIE, COOKIE)
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn events_are_filtered_and_paged() {
        let app = history_app().await;
        let (status, _, body) = call(app.clone(), get_req("/api/events?user=nyx&limit=1")).await;
        assert_eq!(status, StatusCode::OK);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["events"].as_array().unwrap().len(), 1);
        assert_eq!(json["events"][0]["pid"], 300);
        assert_eq!(json["events"][0]["user"], "nyx");
        assert_eq!(json["events"][0]["time"], 30_000.0);
        let next = json["next"].as_str().unwrap();

        let (_, _, body) = call(
            app.clone(),
            get_req(&format!("/api/events?user=nyx&before={next}")),
        )
        .await;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["events"][0]["pid"], 100);
        assert_eq!(json["next"], serde_json::Value::Null);

        let (_, _, body) = call(app.clone(), get_req("/api/events?q=example")).await;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["events"][0]["pid"], 200);

        let (status, _, _) = call(app, get_req("/api/events?kind=nonsense")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn histogram_needs_a_range() {
        let app = history_app().await;
        let (status, _, body) = call(
            app.clone(),
            get_req("/api/events/histogram?from=0&to=40000&buckets=4"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["bucketMs"], 10_000);
        let execs: Vec<_> = json["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["exec"].as_u64().unwrap())
            .collect();
        assert_eq!(execs, [0, 1, 1, 1]);

        let (status, _, _) = call(app, get_req("/api/events/histogram?from=0")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn exports_csv_safely_and_recordings_that_replay() {
        let app = history_app().await;
        let (status, headers, body) =
            call(app.clone(), get_req("/api/events/export?format=csv")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            headers[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .starts_with("attachment; filename=\"obsidian-events-")
        );
        let csv = String::from_utf8(body).unwrap();
        assert!(csv.starts_with("\"time\",\"kind\""));
        assert!(
            csv.contains("\"'=HYPERLINK(\"\"x\"\")\""),
            "formula neutralised: {csv}"
        );

        let (status, _, body) = call(
            app.clone(),
            get_req("/api/events/export?format=recording&from=15000"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let recording = obsidian_core::recording::Recording::read(body.as_slice()).unwrap();
        assert_eq!(recording.events.len(), 2);
        assert_eq!(
            recording.snapshot.iter().map(|p| p.pid).collect::<Vec<_>>(),
            [100]
        );

        let (status, _, _) = call(app, get_req("/api/events/export?format=xml")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn history_endpoints_say_when_history_is_off() {
        let (status, json) = get("/api/events").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(json["error"], "history is not available");
        let (_, json) = get("/api/status").await;
        assert_eq!(json["history"]["enabled"], false);
    }

    #[derive(Default)]
    struct FakeReplay(Mutex<Vec<String>>);

    impl ReplayControl for FakeReplay {
        fn state(&self) -> ReplayState {
            ReplayState {
                file: Some("demo.jsonl".into()),
                position_ms: 1_000,
                duration_ms: 60_000,
                playing: true,
                speed: Some(1.0),
                looping: false,
            }
        }
        fn play(&self) {
            self.0.lock().unwrap().push("play".into());
        }
        fn pause(&self) {
            self.0.lock().unwrap().push("pause".into());
        }
        fn set_speed(&self, speed: Option<f64>) -> bool {
            self.0.lock().unwrap().push(format!("speed {speed:?}"));
            speed.is_none_or(|s| (0.01..=1000.0).contains(&s))
        }
        fn set_looping(&self, looping: bool) {
            self.0.lock().unwrap().push(format!("loop {looping}"));
        }
        fn seek(&self, position: Duration) {
            self.0
                .lock()
                .unwrap()
                .push(format!("seek {}", position.as_millis()));
        }
        fn stop(&self) {
            self.0.lock().unwrap().push("stop".into());
        }
    }

    #[tokio::test]
    async fn replay_controls() {
        let fake = Arc::new(FakeReplay::default());
        let (_tx, rx) = watch::channel(());
        let services = Services::new(Session {
            replay: Some(fake.clone()),
            ..Session::live_only(live_state())
        });
        let app = router(signed_in(services).await, Policy { port: PORT }, rx);

        let (status, _, body) = call(app.clone(), get_req("/api/replay")).await;
        assert_eq!(status, StatusCode::OK);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["durationMs"], 60_000);

        let post = |body: &str| {
            Request::post("/api/replay")
                .header(header::HOST, format!("localhost:{PORT}"))
                .header(header::COOKIE, COOKIE)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .unwrap()
        };
        for body in [
            r#"{"action":"pause"}"#,
            r#"{"action":"speed","value":2}"#,
            r#"{"action":"speed","value":"max"}"#,
            r#"{"action":"loop","value":true}"#,
            r#"{"action":"seek","positionMs":1500}"#,
            r#"{"action":"play"}"#,
        ] {
            let (status, _, _) = call(app.clone(), post(body)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        assert_eq!(
            *fake.0.lock().unwrap(),
            [
                "pause",
                "speed Some(2.0)",
                "speed None",
                "loop true",
                "seek 1500",
                "play"
            ]
        );

        let (status, _, _) = call(app.clone(), post(r#"{"action":"speed","value":0}"#)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Without a JSON content type (what a cross-site form would send), it's refused.
        let form = Request::post("/api/replay")
            .header(header::HOST, format!("localhost:{PORT}"))
            .header(header::COOKIE, COOKIE)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("action=pause"))
            .unwrap();
        let (status, _, _) = call(app, form).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }

    #[tokio::test]
    async fn replay_endpoint_is_404_when_live() {
        let (status, json) = get("/api/replay").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(json["error"], "not replaying a recording");
    }

    /// Opens any recording as a session whose replay is a `FakeReplay`.
    struct FakeLoader(Arc<FakeReplay>);

    impl ReplayLoader for FakeLoader {
        fn open(
            &self,
            recording: obsidian_core::recording::Recording,
            name: String,
        ) -> BoxFuture<'_, anyhow::Result<Session>> {
            let replay = Arc::clone(&self.0);
            Box::pin(async move {
                let mut table = ProcessTable::default();
                table.load_snapshot(recording.snapshot);
                let info = SourceInfo {
                    mode: SourceMode::Replay,
                    detail: Some(name),
                    probes: Vec::new(),
                    dropped: None,
                };
                let live = Arc::new(LiveState::new(table, UserNames::default(), info));
                Ok(Session {
                    replay: Some(replay),
                    ..Session::live_only(live)
                })
            })
        }
    }

    #[tokio::test]
    async fn replay_files_open_next_to_the_main_session() {
        let fake = Arc::new(FakeReplay::default());
        let (_tx, rx) = watch::channel(());
        let services = Services {
            loader: Some(Arc::new(FakeLoader(Arc::clone(&fake)))),
            ..Services::new(Session::live_only(live_state()))
        };
        let app = router(signed_in(services).await, Policy { port: PORT }, rx);

        // Nothing open yet.
        let (status, _, _) = call(app.clone(), get_req("/api/processes?source=file")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let recording = obsidian_core::recording::Recording {
            recorded_at: Timestamp::from_nanos(0),
            users: Default::default(),
            snapshot: vec![SnapshotProcess {
                pid: 77,
                comm: "from-file".into(),
                ..Default::default()
            }],
            events: Vec::new(),
        };
        let mut file = Vec::new();
        recording.write(&mut file).unwrap();
        let upload = |content_type: &str, body: Vec<u8>| {
            Request::post("/api/replay/file")
                .header(header::HOST, format!("localhost:{PORT}"))
                .header(header::COOKIE, COOKIE)
                .header(header::CONTENT_TYPE, content_type)
                .header("x-file-name", "attack.jsonl")
                .body(Body::from(body))
                .unwrap()
        };

        // A cross-site form can only send form types: refused.
        let (status, _, _) = call(
            app.clone(),
            upload("multipart/form-data; boundary=x", file.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let (status, _, body) = call(
            app.clone(),
            upload("application/x-ndjson", b"nonsense".to_vec()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            String::from_utf8(body)
                .unwrap()
                .contains("not a valid replay file")
        );

        let (status, _, _) = call(app.clone(), upload("application/x-ndjson", file)).await;
        assert_eq!(status, StatusCode::OK);

        // The file's processes are under ?source=file; the main session is untouched.
        let (_, _, body) = call(app.clone(), get_req("/api/processes?source=file")).await;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["processes"][0]["name"], "from-file");
        let (_, _, body) = call(app.clone(), get_req("/api/processes")).await;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["processes"].as_array().unwrap().len(), 2);
        let (_, _, body) = call(app.clone(), get_req("/api/status")).await;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["openedFile"], "attack.jsonl");
        assert_eq!(json["mode"], "unavailable");
        let (_, _, body) = call(app.clone(), get_req("/api/status?source=file")).await;
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["mode"], "replay");

        // Closing stops the player.
        let close = Request::delete("/api/replay/file")
            .header(header::HOST, format!("localhost:{PORT}"))
            .header(header::COOKIE, COOKIE)
            .body(Body::empty())
            .unwrap();
        let (status, _, _) = call(app.clone(), close).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(fake.0.lock().unwrap().as_slice(), ["stop"]);
        let (status, _, _) = call(app, get_req("/api/processes?source=file")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // ---- Signing in ----

    fn plain(method: &str, path: &str, cookie: Option<&str>, json: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, format!("localhost:{PORT}"));
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        match json {
            Some(body) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned())),
            None => builder.body(Body::empty()),
        }
        .unwrap()
    }

    #[tokio::test]
    async fn everything_but_health_and_login_needs_a_session() {
        let (_tx, rx) = watch::channel(());
        let app = router(
            Services::new(Session::live_only(live_state())),
            Policy { port: PORT },
            rx,
        );
        for path in [
            "/api/processes",
            "/api/status",
            "/api/events",
            "/api/replay",
            "/api/live",
            "/api/auth/sessions",
        ] {
            let (status, _, _) = call(app.clone(), plain("GET", path, None, None)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        }
        let (status, _, _) = call(
            app.clone(),
            plain(
                "GET",
                "/api/processes",
                Some("obsidian_session=forged"),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = call(app.clone(), plain("GET", "/api/health", None, None)).await;
        assert_eq!(status, StatusCode::OK);
        // The frontend itself (no data in it) loads, so it can show the sign-in page.
        let (status, _, _) = call(app, plain("GET", "/", None, None)).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn login_link_gives_a_session_once() {
        let (_tx, rx) = watch::channel(());
        let services = Services::new(Session::live_only(live_state()));
        let auth = Arc::clone(&services.auth);
        let app = router(services, Policy { port: PORT }, rx);

        let link = auth.login_link(PORT);
        let code = link.split_once("#code=").unwrap().1;
        assert!(link.starts_with("http://localhost:7878/login#code="));
        let body = format!(r#"{{"code":"{code}"}}"#);

        let (status, headers, _) = call(
            app.clone(),
            plain("POST", "/api/auth/login", None, Some(&body)),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let set_cookie = headers[header::SET_COOKIE].to_str().unwrap();
        assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));
        let cookie = set_cookie.split(';').next().unwrap().to_owned();

        let (status, _, _) = call(
            app.clone(),
            plain("GET", "/api/processes", Some(&cookie), None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, body_json) = call(
            app.clone(),
            plain("GET", "/api/auth/sessions", Some(&cookie), None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let sessions: serde_json::Value = serde_json::from_slice(&body_json).unwrap();
        assert_eq!(sessions[0]["current"], true);

        // The same link doesn't work twice.
        let (status, _, _) = call(
            app.clone(),
            plain("POST", "/api/auth/login", None, Some(&body)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Signing out ends the session.
        let (status, _, _) = call(
            app.clone(),
            plain("POST", "/api/auth/logout", Some(&cookie), None),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (status, _, _) = call(app, plain("GET", "/api/processes", Some(&cookie), None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn sessions_can_be_revoked_and_sign_ins_are_announced() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (shutdown_tx, shutdown_rx) = watch::channel(());
        let services = signed_in(Services::new(Session::live_only(live_state()))).await;
        let auth = Arc::clone(&services.auth);
        let server = tokio::spawn(serve(vec![listener], services, shutdown_rx));

        // A signed-in browser is watching.
        let mut request = format!("ws://127.0.0.1:{port}/api/live")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert(header::COOKIE, COOKIE.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let _hello = ws.next().await;

        // Someone else redeems a login link: the watcher hears about it.
        let code = auth.new_login_code();
        let client = raw_post(port, "/api/auth/login", &format!(r#"{{"code":"{code}"}}"#)).await;
        assert!(client.starts_with("HTTP/1.1 204"), "{client}");
        let announced = loop {
            let tungstenite::Message::Text(text) = ws.next().await.unwrap().unwrap() else {
                continue;
            };
            let json: serde_json::Value = serde_json::from_str(&text).unwrap();
            if json["type"] == "signIn" {
                break json;
            }
        };
        assert!(announced["at"].as_u64().unwrap() > 0);

        // A WebSocket without a session is refused.
        let anonymous = format!("ws://127.0.0.1:{port}/api/live")
            .into_client_request()
            .unwrap();
        let error = tokio_tungstenite::connect_async(anonymous)
            .await
            .unwrap_err();
        let tungstenite::Error::Http(response) = error else {
            panic!("expected an HTTP error")
        };
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        drop(ws);
        shutdown_tx.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    /// A minimal HTTP POST over a raw socket; returns the response head.
    async fn raw_post(port: u16, path: &str, body: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }
}
