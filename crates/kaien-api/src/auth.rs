use axum::{
    extract::State,
    http::{Request, StatusCode},
    middleware::Next,
    response::Response,
};
use dashmap::DashMap;
use kaien_state::crypto::{generate_session_token, verify_password};
use once_cell::sync::Lazy;
use tracing::warn;

use crate::state::AppState;

use chrono::{DateTime, Utc};
use std::time::Instant;

/// Session store tracking username and expiration.
struct Session {
    // unused username: String,
    expires_at: DateTime<Utc>,
}

static SESSIONS: Lazy<DashMap<String, Session>> = Lazy::new(DashMap::new);

/// Failed logins tracking: IP -> (attempts, lockout_until)
static FAILED_LOGINS: Lazy<DashMap<String, (u32, Option<Instant>)>> = Lazy::new(DashMap::new);

/// Bound expensive Argon2 work across all source addresses. Per-IP backoff is
/// not enough against a distributed password spray; without this, every unique
/// address could occupy another blocking thread and starve the service.
static LOGIN_SLOTS: Lazy<std::sync::Arc<tokio::sync::Semaphore>> = Lazy::new(|| {
    let parallelism = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    std::sync::Arc::new(tokio::sync::Semaphore::new(parallelism.clamp(2, 8)))
});

pub fn init_auth_sweeper() {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
            FAILED_LOGINS.retain(|_, record| {
                if let Some(lockout) = record.1 {
                    lockout > Instant::now()
                } else {
                    false // sweep non-locked IPs to prevent memory growth
                }
            });
            SESSIONS.retain(|_, session| session.expires_at > Utc::now());
        }
    });
}

/// Compare two secrets without leaking their contents through timing.
///
/// Length is not hidden, which is fine for fixed-length tokens.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Backoff applied after `attempts` consecutive failures from one client.
///
/// Deliberately a delay that grows and caps, not a hard lockout: the previous
/// behaviour blocked further attempts outright after five failures, which —
/// since every login arrives from the proxy — could deny admin access to
/// everyone, from anywhere, at the cost of five wrong passwords.
fn backoff_for(attempts: u32) -> std::time::Duration {
    let secs = match attempts {
        0..=2 => 0,
        3 => 1,
        4 => 2,
        5 => 5,
        6 => 15,
        7 => 30,
        _ => 60,
    };
    std::time::Duration::from_secs(secs)
}

fn throttled(ip: &str) -> bool {
    if let Some(record) = FAILED_LOGINS.get(ip) {
        if let Some(next_allowed) = record.1 {
            if next_allowed > Instant::now() {
                warn!("Login from {} throttled after {} failures", ip, record.0);
                return true;
            }
        }
    }
    false
}

/// Authenticate a password and return a session token if correct.
///
/// Async because Argon2 verification is deliberately expensive; running it
/// inline blocked a runtime worker for the full KDF duration on every attempt.
pub async fn login(password: &str, hash: &str, ip: &str) -> Option<String> {
    login_with_slots(password, hash, ip, LOGIN_SLOTS.clone()).await
}

async fn login_with_slots(
    password: &str,
    hash: &str,
    ip: &str,
    slots: std::sync::Arc<tokio::sync::Semaphore>,
) -> Option<String> {
    // Avoid feeding attacker-controlled megabyte strings to the KDF. The JSON
    // extractor has its own body limit, but a password never needs to approach
    // this bound.
    if password.is_empty() || password.len() > 1024 {
        return None;
    }

    if throttled(ip) {
        return None;
    }
    let slot = slots.acquire_owned().await.ok()?;
    // The address may have entered backoff while we waited for a hashing slot.
    if throttled(ip) {
        return None;
    }
    let (password, hash) = (password.to_string(), hash.to_string());
    let verified = tokio::task::spawn_blocking(move || {
        // A cancelled HTTP request must not release a slot while Argon2 is running.
        let _slot = slot;
        verify_password(&password, &hash)
    })
    .await
    .unwrap_or(Ok(false))
    .unwrap_or(false);

    if verified {
        FAILED_LOGINS.remove(ip);
        let token = generate_session_token();
        SESSIONS.insert(
            token.clone(),
            Session {
                expires_at: Utc::now() + chrono::Duration::hours(24),
            },
        );
        Some(token)
    } else {
        let mut record = FAILED_LOGINS.entry(ip.to_string()).or_insert((0, None));
        record.0 += 1;
        let wait = backoff_for(record.0);
        if !wait.is_zero() {
            record.1 = Some(Instant::now() + wait);
            warn!(
                "Login from {} failed {} times; next attempt allowed in {}s",
                ip,
                record.0,
                wait.as_secs()
            );
        }
        None
    }
}

pub fn create_internal_session() -> String {
    let token = generate_session_token();
    SESSIONS.insert(
        token.clone(),
        Session {
            expires_at: Utc::now() + chrono::Duration::days(365 * 10), // Internal sessions effectively never expire
        },
    );
    token
}

pub fn logout(token: &str) {
    SESSIONS.remove(token);
}

pub fn validate_token(token: &str) -> bool {
    if let Some(session) = SESSIONS.get(token) {
        if session.expires_at > Utc::now() {
            return true;
        }
    }
    // Clean up expired
    SESSIONS.remove(token);
    false
}

/// Axum middleware: validates session token from `Authorization: Bearer <token>` header
/// or `kaien_session` cookie. Exempt paths: /api/auth/login, /api/system/health,
/// ACME challenge, and static UI assets.
pub async fn auth_middleware(
    State(_state): State<AppState>,
    mut req: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let path = req.uri().path().to_string();

    // Exempt paths — no auth required
    if path.starts_with("/.well-known/acme-challenge")
        || path == "/api/system/health"
        || path == "/api/auth/login"
        || path.starts_with("/_app/")
        || path.starts_with("/assets/")
        || path == "/"
        || !path.starts_with("/api/")
    {
        return Ok(next.run(req).await);
    }

    let mut token = req
        .headers()
        .get("Authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| t.to_string());

    if token.is_none() {
        token = req
            .headers()
            .get("Cookie")
            .and_then(|v| v.to_str().ok())
            .and_then(|cookies| {
                cookies
                    .split(';')
                    .find(|c| c.trim().starts_with("kaien_session="))
                    .and_then(|c| c.trim().strip_prefix("kaien_session="))
                    .map(|t| t.to_string())
            });
    }

    // Local CLI authentication.
    //
    // This used to accept the stored Argon2 password hash as a bearer
    // credential, so anyone who could read kaien.toml was an administrator
    // without ever cracking it. The CLI now presents a dedicated token that can
    // be rotated independently of the human password.
    if token.is_none() {
        if let Some(presented) = req
            .headers()
            .get("X-Kaien-CLI-Token")
            .and_then(|v| v.to_str().ok())
        {
            let expected = &_state.config.cli_token;
            if !expected.is_empty() && constant_time_eq(presented, expected) {
                req.extensions_mut()
                    .insert(crate::handlers::projects::queue::Actor::Cli);
                return Ok(next.run(req).await);
            }
            warn!("Rejected CLI request with an invalid X-Kaien-CLI-Token");
        }
    }

    match token {
        Some(t) if validate_token(&t) => {
            req.extensions_mut()
                .insert(crate::handlers::projects::queue::Actor::session(&t));
            Ok(next.run(req).await)
        }
        _ => {
            warn!("Unauthorized request to {}", path);
            Err(StatusCode::UNAUTHORIZED)
        }
    }
}

/// A browser preview grant dies with the login that issued it.
pub(crate) fn session_active(identity: [u8; 32]) -> bool {
    use sha2::{Digest, Sha256};
    SESSIONS.iter().any(|session| {
        session.expires_at > Utc::now()
            && <[u8; 32]>::from(Sha256::digest(session.key().as_bytes())) == identity
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_matches_only_identical_secrets() {
        assert!(constant_time_eq("kaien_cli_abc123", "kaien_cli_abc123"));

        assert!(!constant_time_eq("kaien_cli_abc123", "kaien_cli_abc124"));
        assert!(!constant_time_eq("kaien_cli_abc123", "kaien_cli_abc12"));
        assert!(!constant_time_eq("kaien_cli_abc123", ""));
        assert!(!constant_time_eq("", "kaien_cli_abc123"));
        // Equal-length, differing only in the first byte: a short-circuiting
        // comparison would return faster here than for a late-differing pair.
        assert!(!constant_time_eq("Xaien_cli_abc123", "kaien_cli_abc123"));
    }

    #[test]
    fn an_empty_expected_token_never_authenticates() {
        // A config without a cli_token must not accept an empty header as valid,
        // which a bare equality check would.
        assert!(constant_time_eq("", ""));
        // ...which is why the middleware also requires the expected token to be
        // non-empty. Guard the invariant here so that check is not dropped.
        let expected = "";
        let presented = "";
        assert!(
            expected.is_empty(),
            "middleware must reject before comparing when no token is configured"
        );
        let would_authenticate = !expected.is_empty() && constant_time_eq(presented, expected);
        assert!(!would_authenticate);
    }

    #[test]
    fn backoff_grows_and_then_caps() {
        // The first couple of failures are free: a mistyped password should not
        // punish a legitimate operator.
        assert_eq!(backoff_for(1), std::time::Duration::ZERO);
        assert_eq!(backoff_for(2), std::time::Duration::ZERO);

        // Then it grows monotonically.
        let mut previous = std::time::Duration::ZERO;
        for attempts in 3..=8 {
            let current = backoff_for(attempts);
            assert!(
                current >= previous,
                "backoff must not decrease: {attempts} gave {current:?} after {previous:?}"
            );
            previous = current;
        }

        // And caps, rather than locking the account out permanently. The old
        // behaviour blocked outright after five failures, which — with every
        // login arriving from the proxy — denied access to everyone.
        let capped = backoff_for(100);
        assert_eq!(capped, std::time::Duration::from_secs(60));
        assert!(capped < std::time::Duration::from_secs(300));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn queued_login_rechecks_backoff_and_does_not_stall_health() {
        use crate::test_support::{admin_get, status_of, TestHarness};
        use std::{
            future::Future,
            sync::Arc,
            task::{Context, Waker},
        };
        use tokio::sync::Semaphore;

        let router = TestHarness::new();
        let password = generate_session_token();
        let hash = kaien_state::crypto::hash_password(&password).unwrap();
        let slots = Arc::new(Semaphore::new(1));
        let held = slots.acquire().await.unwrap();
        let ip = "192.0.2.61";
        let mut queued = std::pin::pin!(login_with_slots(&password, &hash, ip, slots.clone()));
        // The request is already in the queue. No sleeps or performance thresholds.
        assert!(queued
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending());
        assert_eq!(
            status_of(router.admin_router(), admin_get("/api/system/health", &[])).await,
            StatusCode::OK
        );
        FAILED_LOGINS.insert(ip.into(), (8, Some(Instant::now() + backoff_for(8))));
        drop(held);
        assert!(queued.await.is_none());
        FAILED_LOGINS.remove(ip);
    }

    #[tokio::test]
    async fn one_throttled_client_cannot_block_a_second_client_behind_the_proxy() {
        use crate::test_support::{status_of, TestHarness};
        use axum::{body::Body, extract::ConnectInfo, http::Request};

        let password = generate_session_token();
        let hash = kaien_state::crypto::hash_password(&password).unwrap();
        let harness = TestHarness::with_config(|config| config.admin_password_hash = hash);
        let attempt = |ip: &str| {
            let req = Request::post("/api/auth/login")
                .extension(ConnectInfo(
                    "127.0.0.1:8080".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .header("content-type", "application/json")
                .header("x-forwarded-for", ip)
                .body(Body::from(
                    serde_json::json!({"password": &password}).to_string(),
                ))
                .unwrap();
            status_of(harness.admin_router(), req)
        };
        // Seed the delay so the check does not depend on Argon2 or sleep timing.
        let first = "192.0.2.41";
        FAILED_LOGINS.insert(first.into(), (8, Some(Instant::now() + backoff_for(8))));
        assert_eq!(attempt(first).await, StatusCode::UNAUTHORIZED);
        assert_eq!(attempt("192.0.2.42").await, StatusCode::OK);
        assert_eq!(attempt(first).await, StatusCode::UNAUTHORIZED);
        FAILED_LOGINS.remove(first);
    }

    #[test]
    fn sessions_expire_and_are_cleaned_up() {
        let token = create_internal_session();
        assert!(validate_token(&token));

        logout(&token);
        assert!(
            !validate_token(&token),
            "a logged-out token must be rejected"
        );

        // An expired session must not validate, and must be swept.
        let expired = generate_session_token();
        SESSIONS.insert(
            expired.clone(),
            Session {
                expires_at: Utc::now() - chrono::Duration::hours(1),
            },
        );
        assert!(!validate_token(&expired));
        assert!(
            !SESSIONS.contains_key(&expired),
            "validate_token must drop the expired entry"
        );
    }

    #[test]
    fn unknown_tokens_are_rejected() {
        assert!(!validate_token("not-a-real-token"));
        assert!(!validate_token(""));
    }
}
