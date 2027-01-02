//! The web UI's session cookie and its CSRF guard (SECURITY.md 2.10, SEC-S10).
//!
//! The browser holds the session token only in an HttpOnly, SameSite=Strict cookie (Secure over HTTPS), so a
//! script can not read it. A second, script-readable cookie carries the CSRF value, which is a keyed hash of
//! the token: every state-changing request that is authenticated by the cookie must repeat it in
//! `X-CSRF-Token`. Apps keep `Authorization: Bearer`; that path needs no CSRF header because a browser never
//! attaches it on its own.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use engine_api_jellyfin::extract::{SESSION_COOKIE, cookie_value, socket_ip};

use crate::V1State;

/// The script-readable cookie that holds the CSRF value (the same value the server expects in the header).
pub const CSRF_COOKIE: &str = "swiftly_csrf";
/// The request header that repeats it.
pub const CSRF_HEADER: &str = "x-csrf-token";
/// A login that sends this header (`cookie`) gets the session cookie.
pub const WEB_HEADER: &str = "x-swiftly-session";
const MAX_AGE: u64 = 30 * 24 * 3600;

/// The CSRF value of a session token: not guessable without the token, stable for the session.
pub fn csrf_for(token: &str) -> String {
    blake3::Hash::from(blake3::derive_key(
        "swiftly-engine web csrf v1",
        token.as_bytes(),
    ))
    .to_hex()
    .to_string()
}

/// Constant-time comparison through the hashes.
pub fn same(a: &str, b: &str) -> bool {
    blake3::hash(a.as_bytes()) == blake3::hash(b.as_bytes())
}

/// The two `Set-Cookie` lines of a sign-in.
pub fn set_cookies(token: &str, secure: bool) -> [String; 2] {
    let s = if secure { "; Secure" } else { "" };
    [
        format!(
            "{SESSION_COOKIE}={token}; Path=/; Max-Age={MAX_AGE}; HttpOnly; SameSite=Strict{s}"
        ),
        format!(
            "{CSRF_COOKIE}={}; Path=/; Max-Age={MAX_AGE}; SameSite=Strict{s}",
            csrf_for(token)
        ),
    ]
}

/// The two `Set-Cookie` lines of a sign-out.
pub fn clear_cookies(secure: bool) -> [String; 2] {
    let s = if secure { "; Secure" } else { "" };
    [
        format!("{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Strict{s}"),
        format!("{CSRF_COOKIE}=; Path=/; Max-Age=0; SameSite=Strict{s}"),
    ]
}

/// The session token of the cookie, if any.
pub fn session_cookie(parts: &Parts) -> Option<String> {
    cookie_value(parts, SESSION_COOKIE)
}

/// True when the request came over HTTPS as far as we can trust it: the server ended the TLS itself, the
/// published address is `https://`, the request names the address set for outside, or the socket peer is a
/// trusted proxy that says `X-Forwarded-Proto: https`.
pub struct Secure(pub bool);

impl FromRequestParts<V1State> for Secure {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &V1State,
    ) -> Result<Self, Self::Rejection> {
        let own = parts.extensions.get::<engine_auth::OverTls>().is_some();
        // Only for this name: at home people sign in over HTTP, and a browser drops a Secure cookie there.
        let named = parts
            .extensions
            .get::<crate::LiveConfig>()
            .zip(parts.headers.get("host").and_then(|v| v.to_str().ok()))
            .is_some_and(|(c, host)| c.live_origin.is_host(host));
        let published = parts
            .extensions
            .get::<crate::LiveConfig>()
            .and_then(|c| c.published_origin.as_deref())
            .is_some_and(|o| o.to_ascii_lowercase().starts_with("https://"));
        let hop = state.core.is_trusted_proxy(socket_ip(parts))
            && parts
                .headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("https"));
        Ok(Secure(own || named || published || hop))
    }
}

/// True when the client asked for the cookie (`X-Swiftly-Session: cookie`).
pub struct WantsCookie(pub bool);

impl FromRequestParts<V1State> for WantsCookie {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &V1State) -> Result<Self, Self::Rejection> {
        Ok(WantsCookie(
            parts
                .headers
                .get(WEB_HEADER)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("cookie")),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_and_value() {
        let [s, c] = set_cookies("tok", true);
        assert!(s.contains("HttpOnly") && s.contains("SameSite=Strict") && s.contains("Secure"));
        assert!(!c.contains("HttpOnly") && c.contains("SameSite=Strict"));
        assert!(!c.contains("tok;"), "the CSRF cookie never holds the token");
        let [s, _] = set_cookies("tok", false);
        assert!(!s.contains("Secure"));
        assert_ne!(csrf_for("a"), csrf_for("b"));
        assert!(same(&csrf_for("a"), &csrf_for("a")));
    }
}
