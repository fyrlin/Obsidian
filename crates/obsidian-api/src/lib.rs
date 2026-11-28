// SPDX-License-Identifier: Apache-2.0

//! HTTP layer: the REST API, the live WebSocket stream and the
//! embedded web interface.

#![forbid(unsafe_code)]

mod assets;

use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};
use serde::Serialize;
use tokio::{net::TcpListener, sync::watch, task::JoinSet};

/// Builds the complete application router: `/api/*` plus the frontend.
pub fn router() -> Router {
    Router::new()
        .nest("/api", api_routes())
        .fallback(assets::serve)
}

/// Serves the application on every given listener until `shutdown` fires
/// (or its sender is dropped). In-flight requests are allowed to finish.
pub async fn serve(
    listeners: Vec<TcpListener>,
    shutdown: watch::Receiver<()>,
) -> std::io::Result<()> {
    let app = router();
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

fn api_routes() -> Router {
    Router::new()
        .route("/health", get(health))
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

#[derive(Debug, Serialize)]
struct ApiError {
    error: &'static str,
}

/// Unknown API paths get a JSON 404 instead of falling through to the
/// frontend, so API clients never receive HTML by mistake.
async fn api_not_found() -> impl IntoResponse {
    (StatusCode::NOT_FOUND, Json(ApiError { error: "not found" }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    async fn get(path: &str) -> (StatusCode, Vec<u8>) {
        let response = router()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, body.to_vec())
    }

    #[tokio::test]
    async fn health_reports_ok_and_version() {
        let (status, body) = get("/api/health").await;
        assert_eq!(status, StatusCode::OK);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["status"], "ok");
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn unknown_api_path_is_json_404() {
        let (status, body) = get("/api/does-not-exist").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["error"], "not found");
    }

    #[tokio::test]
    async fn missing_asset_is_404_not_index() {
        let (status, _) = get("/assets/does-not-exist.js").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn app_routes_fall_back_to_frontend() {
        // 200 when the frontend is built, 503 with instructions when it isn't.
        // Either way a client-side route must not be a 404.
        let (status, _) = get("/processes/1234").await;
        assert!(
            status == StatusCode::OK || status == StatusCode::SERVICE_UNAVAILABLE,
            "unexpected status {status}"
        );
    }
}
