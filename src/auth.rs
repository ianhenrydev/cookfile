//! Phase 0 auth: static per-member bearer tokens (spec §9).
//!
//! * Tokens look like `ckf_<43 base64url chars>` (32 random bytes) and are shown once.
//! * Only `sha256(token)` (lowercase hex) is stored, in `member.token_hash`.
//! * A request presents a token either as `Authorization: Bearer ckf_...` or, for MCP
//!   clients that only accept a URL, in the path as `/mcp/t/{token}/...`.
//!
//! Lookup is by hash, so timing differences reveal nothing useful: an attacker who
//! could learn a prefix of a stored hash still can't produce a token with that hash.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{FromRequestParts, Request, State};
use axum::http::{HeaderValue, StatusCode, header, request::Parts};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::TryRng as _;
use sha2::{Digest, Sha256};

use crate::server::AppState;
use crate::store::Member;

/// Prefix on every Cookfile token, so leaked tokens are easy to recognize and scan for.
pub const TOKEN_PREFIX: &str = "ckf_";
const TOKEN_BYTES: usize = 32;
/// Path prefix for capability URLs. The token is the next path segment.
pub const CAPABILITY_PATH_PREFIX: &str = "/mcp/t/";

/// Generate a new random member token. Show it to the user once; store only its hash.
pub fn generate_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    rand::rngs::SysRng
        .try_fill_bytes(&mut bytes)
        .expect("operating system random number generator failed");
    format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes))
}

/// SHA-256 of the full token string, as lowercase hex.
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push(char::from(b"0123456789abcdef"[usize::from(byte >> 4)]));
        hex.push(char::from(b"0123456789abcdef"[usize::from(byte & 0x0f)]));
    }
    hex
}

/// Whether `s` has the shape of a Cookfile token. Cheap pre-check before hashing.
fn looks_like_token(s: &str) -> bool {
    s.strip_prefix(TOKEN_PREFIX).is_some_and(|rest| {
        rest.len() == 43
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

/// The token a request presents: the bearer header first, then a capability URL path.
pub fn presented_token(parts: &Parts) -> Option<&str> {
    if let Some(value) = parts.headers.get(header::AUTHORIZATION) {
        // A malformed Authorization header is not silently ignored in favor of the path.
        let value = value.to_str().ok()?;
        let (scheme, token) = value.split_once(' ')?;
        return scheme
            .eq_ignore_ascii_case("bearer")
            .then(|| token.trim())
            .filter(|t| looks_like_token(t));
    }
    let rest = parts.uri.path().strip_prefix(CAPABILITY_PATH_PREFIX)?;
    let token = rest.split('/').next()?;
    looks_like_token(token).then_some(token)
}

/// Replace the token in a capability URL path, for logging. Other paths are unchanged.
pub fn redact_path(path: &str) -> std::borrow::Cow<'_, str> {
    match path.strip_prefix(CAPABILITY_PATH_PREFIX) {
        Some(rest) => {
            let tail = rest.find('/').map_or("", |i| &rest[i..]);
            format!("{CAPABILITY_PATH_PREFIX}[redacted]{tail}").into()
        }
        None => path.into(),
    }
}

/// The member making an authenticated request.
///
/// Inserted into request extensions by [`require_member`]; extract it in handlers.
/// Extraction fails closed (401) if the middleware did not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthedMember {
    pub member_id: String,
    pub household_id: String,
    pub name: String,
}

impl From<Member> for AuthedMember {
    fn from(member: Member) -> Self {
        Self {
            member_id: member.id,
            household_id: member.household_id,
            name: member.name,
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for AuthedMember {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<AuthedMember>()
            .cloned()
            .ok_or_else(unauthorized)
    }
}

/// Middleware: authenticate the member, apply their rate limit, and record them on the span.
///
/// Apply with `axum::middleware::from_fn_with_state(state, require_member)`.
pub async fn require_member(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = request.into_parts();
    let Some(token) = presented_token(&parts) else {
        return unauthorized();
    };
    let token_hash = hash_token(token);

    let member = match state
        .store
        .find_active_member_by_token_hash(&token_hash)
        .await
    {
        Ok(Some(member)) => AuthedMember::from(member),
        Ok(None) => return unauthorized(),
        Err(error) => {
            tracing::error!(%error, "token lookup failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    if let Err(retry_after) = state.limiter.check(&member.member_id) {
        tracing::warn!(member_id = %member.member_id, "rate limited");
        return too_many_requests(retry_after);
    }

    tracing::Span::current().record("member_id", member.member_id.as_str());
    parts.extensions.insert(member);
    next.run(Request::from_parts(parts, body)).await
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"cookfile\""),
        )],
        "missing, invalid, or revoked token\n",
    )
        .into_response()
}

fn too_many_requests(retry_after: Duration) -> Response {
    let secs = retry_after.as_secs() + u64::from(retry_after.subsec_nanos() > 0);
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, HeaderValue::from(secs.max(1)))],
        "rate limit exceeded\n",
    )
        .into_response()
}

/// In-memory token-bucket rate limiter, keyed by member ID.
///
/// Each key may burst up to `per_minute` requests, refilling at `per_minute` per minute.
/// State is per process and lost on restart, which is fine for one household.
#[derive(Debug)]
pub struct RateLimiter {
    capacity: f64,
    refill_per_sec: f64,
    buckets: Mutex<HashMap<String, Bucket>>,
}

#[derive(Debug, Clone, Copy)]
struct Bucket {
    tokens: f64,
    updated: Instant,
}

impl RateLimiter {
    pub fn new(per_minute: u32) -> Self {
        let capacity = f64::from(per_minute.max(1));
        Self {
            capacity,
            refill_per_sec: capacity / 60.0,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Spend one request for `key`. On refusal, returns how long until one is available.
    pub fn check(&self, key: &str) -> Result<(), Duration> {
        self.check_at(key, Instant::now())
    }

    fn check_at(&self, key: &str, now: Instant) -> Result<(), Duration> {
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let bucket = buckets.entry(key.to_owned()).or_insert(Bucket {
            tokens: self.capacity,
            updated: now,
        });
        let elapsed = now.saturating_duration_since(bucket.updated).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        bucket.updated = now;

        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64(
                (1.0 - bucket.tokens) / self.refill_per_sec,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    fn parts(uri: &str, auth: Option<&str>) -> Parts {
        let mut builder = Request::builder().uri(uri);
        if let Some(auth) = auth {
            builder = builder.header(header::AUTHORIZATION, auth);
        }
        builder.body(()).unwrap().into_parts().0
    }

    #[test]
    fn tokens_have_prefix_and_fixed_length_and_differ() {
        let a = generate_token();
        let b = generate_token();
        assert!(looks_like_token(&a), "{a}");
        assert_eq!(a.len(), TOKEN_PREFIX.len() + 43);
        assert_ne!(a, b);
    }

    #[test]
    fn hash_is_lowercase_sha256_hex() {
        assert_eq!(
            hash_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn bearer_header_is_accepted_case_insensitively() {
        let token = generate_token();
        let p = parts("/mcp", Some(&format!("bearer {token}")));
        assert_eq!(presented_token(&p), Some(token.as_str()));
    }

    #[test]
    fn capability_path_is_accepted() {
        let token = generate_token();
        let p = parts(&format!("/mcp/t/{token}"), None);
        assert_eq!(presented_token(&p), Some(token.as_str()));
        let p = parts(&format!("/mcp/t/{token}/extra?x=1"), None);
        assert_eq!(presented_token(&p), Some(token.as_str()));
    }

    #[test]
    fn malformed_tokens_are_rejected() {
        assert_eq!(presented_token(&parts("/mcp", None)), None);
        assert_eq!(presented_token(&parts("/mcp", Some("Bearer nope"))), None);
        assert_eq!(presented_token(&parts("/mcp", Some("Basic abc"))), None);
        assert_eq!(presented_token(&parts("/mcp/t/ckf_short", None)), None);
        // A bad header is not rescued by a good path.
        let token = generate_token();
        let p = parts(&format!("/mcp/t/{token}"), Some("Bearer nope"));
        assert_eq!(presented_token(&p), None);
    }

    #[test]
    fn capability_paths_are_redacted_for_logs() {
        let token = generate_token();
        assert_eq!(redact_path(&format!("/mcp/t/{token}")), "/mcp/t/[redacted]");
        assert_eq!(
            redact_path(&format!("/mcp/t/{token}/x")),
            "/mcp/t/[redacted]/x"
        );
        assert_eq!(redact_path("/r/tacos"), "/r/tacos");
    }

    #[test]
    fn limiter_allows_burst_then_refills() {
        let limiter = RateLimiter::new(60);
        let t0 = Instant::now();
        for _ in 0..60 {
            assert!(limiter.check_at("a", t0).is_ok());
        }
        let wait = limiter.check_at("a", t0).unwrap_err();
        assert!(
            wait <= Duration::from_secs(1) && wait > Duration::ZERO,
            "{wait:?}"
        );
        // Other keys have their own bucket.
        assert!(limiter.check_at("b", t0).is_ok());
        // One second refills one request at 60/min.
        assert!(limiter.check_at("a", t0 + Duration::from_secs(1)).is_ok());
        assert!(limiter.check_at("a", t0 + Duration::from_secs(1)).is_err());
    }
}
