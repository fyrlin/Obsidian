// SPDX-License-Identifier: Apache-2.0

//! Request checks and security headers that apply to every response.

use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::ApiError;

/// Host names the server answers to. Requests are only ever local.
const LOCAL_HOSTS: &[&str] = &["localhost", "127.0.0.1", "[::1]"];

/// Scripts, styles, fonts and connections only from the app itself; nothing
/// may embed it, and no plugins, base tags or external forms.
const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
     img-src 'self' data:; font-src 'self'; connect-src 'self'; manifest-src 'self'; \
     base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

const HEADERS: &[(&str, &str)] = &[
    ("content-security-policy", CONTENT_SECURITY_POLICY),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-resource-policy", "same-origin"),
];

/// Which port the server listens on; the `Host` and `Origin` checks need it.
#[derive(Clone, Copy, Debug)]
pub struct Policy {
    /// The listening port.
    pub port: u16,
}

impl Policy {
    /// Whether `host` (a `Host` header value) names this server.
    ///
    /// Checking it defeats DNS rebinding: a malicious site can make its own
    /// domain resolve to 127.0.0.1, but the browser still sends that domain
    /// as the `Host`.
    fn allows_host(&self, host: &str) -> bool {
        let Some((name, port)) = host.rsplit_once(':') else {
            return false;
        };
        LOCAL_HOSTS.contains(&name) && port.parse() == Ok(self.port)
    }

    /// Whether `origin` (an `Origin` header value) is this app.
    ///
    /// Browsers send `Origin` on cross-site requests and WebSocket upgrades,
    /// so rejecting foreign origins blocks other websites from talking to
    /// the API (CSRF and cross-site WebSocket hijacking).
    fn allows_origin(&self, origin: &str) -> bool {
        origin
            .strip_prefix("http://")
            .is_some_and(|host| self.allows_host(host))
    }

    fn check(&self, headers: &HeaderMap) -> Result<(), &'static str> {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        if !host.is_some_and(|h| self.allows_host(h)) {
            return Err("unexpected Host header");
        }
        if let Some(origin) = headers.get(header::ORIGIN) {
            let allowed = origin.to_str().is_ok_and(|o| self.allows_origin(o));
            if !allowed {
                return Err("cross-origin requests are not allowed");
            }
        }
        Ok(())
    }
}

/// Middleware: rejects requests with a foreign `Host` or `Origin`, and adds
/// the security headers to every response.
pub async fn guard(State(policy): State<Policy>, request: Request, next: Next) -> Response {
    let mut response = match policy.check(request.headers()) {
        Ok(()) => next.run(request).await,
        Err(error) => (StatusCode::FORBIDDEN, Json(ApiError { error })).into_response(),
    };
    let headers = response.headers_mut();
    for (name, value) in HEADERS {
        headers.insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: Policy = Policy { port: 7878 };

    fn headers(pairs: &[(HeaderName, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.clone(), HeaderValue::from_str(value).unwrap()))
            .collect()
    }

    #[test]
    fn accepts_local_hosts_on_our_port() {
        for host in ["localhost:7878", "127.0.0.1:7878", "[::1]:7878"] {
            assert!(POLICY.allows_host(host), "{host}");
        }
    }

    #[test]
    fn rejects_rebinding_and_wrong_ports() {
        for host in [
            "evil.example:7878",
            "localhost:8080",
            "localhost",
            "localhost.evil.example:7878",
            "[::1]",
        ] {
            assert!(!POLICY.allows_host(host), "{host}");
        }
    }

    #[test]
    fn checks_origin_when_present() {
        let same = headers(&[
            (header::HOST, "localhost:7878"),
            (header::ORIGIN, "http://localhost:7878"),
        ]);
        assert_eq!(POLICY.check(&same), Ok(()));
        let none = headers(&[(header::HOST, "localhost:7878")]);
        assert_eq!(POLICY.check(&none), Ok(()));
        for origin in [
            "http://evil.example",
            "https://localhost:7878",
            "null",
            "http://localhost:5173",
        ] {
            let foreign = headers(&[(header::HOST, "localhost:7878"), (header::ORIGIN, origin)]);
            assert!(POLICY.check(&foreign).is_err(), "{origin}");
        }
    }

    #[test]
    fn missing_host_is_rejected() {
        assert!(POLICY.check(&HeaderMap::new()).is_err());
    }
}
