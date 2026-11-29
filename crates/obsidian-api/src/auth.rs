// SPDX-License-Identifier: Apache-2.0

//! Signing in (ADR-0008): one-time login links, session cookies, and the
//! check that every API request carries a valid session.
//!
//! - A **login code** is random, valid for 5 minutes, and works once. It's
//!   handed out by `obsidian run` (printed) or `sudo obsidian login`.
//! - Redeeming it creates a **session**: a random token in an `HttpOnly`,
//!   `SameSite=Strict` cookie. Only the token's SHA-256 hash is stored.
//! - Sessions end after 30 days without use, or when revoked.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use obsidian_store::{SessionRow, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::{ApiError, AppState};

/// Name of the session cookie.
pub const COOKIE: &str = "obsidian_session";
/// How long a login code works.
const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);
/// Sessions unused for this long end.
const SESSION_IDLE: Duration = Duration::from_secs(30 * 24 * 3600);
/// Don't write "last used" to the database more often than this per session.
const TOUCH_EVERY_MS: u64 = 60_000;

/// A new sign-in, announced to everyone already signed in.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignIn {
    /// When, in milliseconds since the Unix epoch.
    pub at: u64,
    /// The new browser's description of itself.
    pub user_agent: Option<String>,
}

/// Session details as the browser sees them.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    /// Short public ID, for revoking.
    id: String,
    created: u64,
    last_used: u64,
    user_agent: Option<String>,
    /// Whether this is the session making the request.
    current: bool,
}

enum Sessions {
    Database(Store),
    Memory(Mutex<HashMap<String, SessionRow>>),
}

/// Login codes and sessions.
pub struct Auth {
    /// Hashes of unused login codes, with when they expire.
    codes: Mutex<HashMap<String, Instant>>,
    sessions: Sessions,
    sign_ins: broadcast::Sender<SignIn>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// 32 random bytes as hex.
fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())
        .expect("the kernel provides randomness");
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash(secret: &str) -> String {
    hex(&Sha256::digest(secret.as_bytes()))
}

impl Auth {
    /// Keeps sessions in `store`, or in memory without one.
    pub fn new(store: Option<Store>) -> Self {
        Self {
            codes: Mutex::new(HashMap::new()),
            sessions: match store {
                Some(store) => Sessions::Database(store),
                None => Sessions::Memory(Mutex::new(HashMap::new())),
            },
            sign_ins: broadcast::channel(16).0,
        }
    }

    /// Creates a one-time login code.
    pub fn new_login_code(&self) -> String {
        let code = random_token();
        let mut codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        codes.retain(|_, expires| *expires > now);
        codes.insert(hash(&code), now + CODE_LIFETIME);
        code
    }

    /// The link that signs a browser in.
    pub fn login_link(&self, port: u16) -> String {
        format!(
            "http://localhost:{port}/login#code={}",
            self.new_login_code()
        )
    }

    /// Announcements of new sign-ins.
    pub fn sign_ins(&self) -> broadcast::Receiver<SignIn> {
        self.sign_ins.subscribe()
    }

    /// Trades a login code for a session token. Each code works once.
    async fn redeem(
        &self,
        code: &str,
        user_agent: Option<String>,
    ) -> anyhow::Result<Option<String>> {
        let valid = {
            let mut codes = self.codes.lock().unwrap_or_else(|e| e.into_inner());
            codes
                .remove(&hash(code))
                .is_some_and(|expires| expires > Instant::now())
        };
        if !valid {
            return Ok(None);
        }
        let token = random_token();
        let now = now_ms();
        let row = SessionRow {
            token_hash: hash(&token),
            created: now,
            last_used: now,
            user_agent: user_agent.clone(),
        };
        match &self.sessions {
            Sessions::Database(store) => store.create_session(&row).await?,
            Sessions::Memory(map) => {
                map.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(row.token_hash.clone(), row);
            }
        }
        let _ = self.sign_ins.send(SignIn {
            at: now,
            user_agent,
        });
        Ok(Some(token))
    }

    /// The session for a token, if it's valid. Ends sessions idle too long.
    async fn check(&self, token: &str) -> anyhow::Result<Option<SessionRow>> {
        let token_hash = hash(token);
        let now = now_ms();
        let idle_limit = SESSION_IDLE.as_millis() as u64;
        match &self.sessions {
            Sessions::Database(store) => {
                let Some(session) = store.session(&token_hash).await? else {
                    return Ok(None);
                };
                if now.saturating_sub(session.last_used) > idle_limit {
                    store.delete_sessions(Some(&token_hash)).await?;
                    return Ok(None);
                }
                if now.saturating_sub(session.last_used) > TOUCH_EVERY_MS {
                    store.touch_session(&token_hash, now).await?;
                }
                Ok(Some(session))
            }
            Sessions::Memory(map) => {
                let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
                let Some(session) = map.get_mut(&token_hash) else {
                    return Ok(None);
                };
                if now.saturating_sub(session.last_used) > idle_limit {
                    map.remove(&token_hash);
                    return Ok(None);
                }
                session.last_used = now;
                Ok(Some(session.clone()))
            }
        }
    }

    async fn list(&self) -> anyhow::Result<Vec<SessionRow>> {
        Ok(match &self.sessions {
            Sessions::Database(store) => store.sessions().await?,
            Sessions::Memory(map) => {
                let mut list: Vec<_> = map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .cloned()
                    .collect();
                list.sort_by_key(|s| std::cmp::Reverse(s.created));
                list
            }
        })
    }

    /// Ends one session (by public ID), or all of them.
    async fn revoke(&self, public_id: Option<&str>) -> anyhow::Result<u64> {
        let hashes: Vec<String> = match public_id {
            None => self
                .list()
                .await?
                .into_iter()
                .map(|s| s.token_hash)
                .collect(),
            Some(id) => self
                .list()
                .await?
                .into_iter()
                .filter(|s| s.public_id() == id)
                .map(|s| s.token_hash)
                .collect(),
        };
        let mut removed = 0;
        for token_hash in hashes {
            removed += match &self.sessions {
                Sessions::Database(store) => store.delete_sessions(Some(&token_hash)).await?,
                Sessions::Memory(map) => u64::from(
                    map.lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&token_hash)
                        .is_some(),
                ),
            };
        }
        Ok(removed)
    }
}

/// The session token from the request's cookies.
fn token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_owned())
}

fn cookie(token: &str, max_age: Duration) -> HeaderValue {
    // No `Secure`: the app is only ever served over http://localhost.
    let value = format!(
        "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        max_age.as_secs()
    );
    HeaderValue::from_str(&value).expect("token is hex")
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(ApiError {
            error: "sign in first: run `sudo obsidian login`",
        }),
    )
        .into_response()
}

fn server_error(err: anyhow::Error) -> Response {
    tracing::warn!("session check failed: {err:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ApiError {
            error: "session check failed",
        }),
    )
        .into_response()
}

/// Middleware: the request must carry a valid session cookie.
pub async fn require_session(
    State(app): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let Some(token) = token(request.headers()) else {
        return unauthorized();
    };
    match app.auth.check(&token).await {
        Ok(Some(_)) => next.run(request).await,
        Ok(None) => unauthorized(),
        Err(err) => server_error(err),
    }
}

#[derive(Deserialize)]
pub struct LoginRequest {
    code: String,
}

/// `POST /api/auth/login`: trades a login code for a session cookie.
pub async fn login(
    State(app): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<LoginRequest>,
) -> Response {
    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(|ua| ua.chars().take(300).collect());
    match app.auth.redeem(&request.code, user_agent).await {
        Ok(Some(token)) => {
            tracing::info!("a browser signed in");
            let mut response = StatusCode::NO_CONTENT.into_response();
            response
                .headers_mut()
                .insert(header::SET_COOKIE, cookie(&token, SESSION_IDLE));
            response
        }
        Ok(None) => (
            StatusCode::UNAUTHORIZED,
            Json(ApiError {
                error: "this login link is invalid, already used or expired",
            }),
        )
            .into_response(),
        Err(err) => server_error(err),
    }
}

fn view(session: SessionRow, current: Option<&str>) -> SessionView {
    SessionView {
        id: session.public_id().to_owned(),
        current: current == Some(session.token_hash.as_str()),
        created: session.created,
        last_used: session.last_used,
        user_agent: session.user_agent,
    }
}

/// `GET /api/auth/session`: the current session (for "am I signed in?").
pub async fn current(State(app): State<AppState>, headers: HeaderMap) -> Response {
    let Some(token) = token(&headers) else {
        return unauthorized();
    };
    match app.auth.check(&token).await {
        Ok(Some(session)) => Json(view(session, Some(&hash(&token)))).into_response(),
        Ok(None) => unauthorized(),
        Err(err) => server_error(err),
    }
}

/// `POST /api/auth/logout`: ends the current session.
pub async fn logout(State(app): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = token(&headers)
        && let Ok(Some(session)) = app.auth.check(&token).await
        && let Err(err) = app.auth.revoke(Some(session.public_id())).await
    {
        return server_error(err);
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie("", Duration::ZERO));
    response
}

/// `GET /api/auth/sessions`: every signed-in browser.
pub async fn list(State(app): State<AppState>, headers: HeaderMap) -> Response {
    let current = token(&headers).map(|t| hash(&t));
    match app.auth.list().await {
        Ok(sessions) => Json(
            sessions
                .into_iter()
                .map(|s| view(s, current.as_deref()))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(err) => server_error(err),
    }
}

/// `DELETE /api/auth/sessions/{id}`: signs one browser out.
pub async fn revoke_one(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    match app.auth.revoke(Some(&id)).await {
        Ok(0) => (
            StatusCode::NOT_FOUND,
            Json(ApiError {
                error: "no such session",
            }),
        )
            .into_response(),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => server_error(err),
    }
}

/// `DELETE /api/auth/sessions`: signs every browser out, this one included.
pub async fn revoke_all(State(app): State<AppState>) -> Response {
    match app.auth.revoke(None).await {
        Ok(_) => {
            let mut response = StatusCode::NO_CONTENT.into_response();
            response
                .headers_mut()
                .insert(header::SET_COOKIE, cookie("", Duration::ZERO));
            response
        }
        Err(err) => server_error(err),
    }
}

#[cfg(test)]
impl Auth {
    /// Makes `token` a valid session, for tests.
    pub(crate) async fn add_test_session(&self, token: &str) {
        let row = SessionRow {
            token_hash: hash(token),
            created: now_ms(),
            last_used: now_ms(),
            user_agent: None,
        };
        match &self.sessions {
            Sessions::Database(store) => store.create_session(&row).await.unwrap(),
            Sessions::Memory(map) => {
                map.lock().unwrap().insert(row.token_hash.clone(), row);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_long() {
        let (a, b) = (random_token(), random_token());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn reads_the_session_cookie() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            "theme=dark; obsidian_session=abc123; x=y".parse().unwrap(),
        );
        assert_eq!(token(&headers).as_deref(), Some("abc123"));
        assert_eq!(token(&HeaderMap::new()), None);
    }

    #[test]
    fn cookie_is_http_only_and_strict() {
        let c = cookie("abc", SESSION_IDLE);
        let c = c.to_str().unwrap();
        assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict") && c.contains("Path=/"));
    }

    #[tokio::test]
    async fn codes_work_once() {
        let auth = Auth::new(None);
        let code = auth.new_login_code();
        let token = auth
            .redeem(&code, None)
            .await
            .unwrap()
            .expect("first use works");
        assert!(
            auth.redeem(&code, None).await.unwrap().is_none(),
            "second use fails"
        );
        assert!(auth.redeem("made-up", None).await.unwrap().is_none());
        assert!(auth.check(&token).await.unwrap().is_some());
        assert!(auth.check("wrong").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn expired_codes_fail() {
        let auth = Auth::new(None);
        let code = auth.new_login_code();
        for expires in auth.codes.lock().unwrap().values_mut() {
            *expires = Instant::now() - Duration::from_secs(1);
        }
        assert!(auth.redeem(&code, None).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn sessions_persist_in_the_database_and_can_be_revoked() {
        let store = Store::in_memory().await.unwrap();
        let auth = Auth::new(Some(store.clone()));
        let mut sign_ins = auth.sign_ins();
        let token = auth
            .redeem(&auth.new_login_code(), Some("Firefox".into()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            sign_ins.try_recv().unwrap().user_agent.as_deref(),
            Some("Firefox")
        );

        // A second Auth on the same database (a restarted service) still knows the session.
        let restarted = Auth::new(Some(store.clone()));
        let session = restarted
            .check(&token)
            .await
            .unwrap()
            .expect("survives a restart");
        // The database holds a hash, not the token.
        assert_ne!(session.token_hash, token);
        assert_eq!(session.token_hash, hash(&token));

        assert_eq!(
            restarted.revoke(Some(session.public_id())).await.unwrap(),
            1
        );
        assert!(restarted.check(&token).await.unwrap().is_none());
    }
}
