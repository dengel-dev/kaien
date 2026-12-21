//! Adversarial tests for the admin API's authentication middleware.
//!
//! These assert that attacks *fail*, not merely that the happy path works. Each
//! corresponds to a defect the audit found or a guarantee the fix depends on;
//! several would have caught the original bug had they existed.

use kaien_api::test_support::{admin_get, response_of, status_of, TestHarness};
use kaien_state::crypto::hash_password;

const UNAUTHORIZED: u16 = 401;

/// The stored Argon2 hash was accepted as a bearer credential via
/// `X-Kaien-Admin-Hash`, so anyone who could read kaien.toml was an
/// administrator without ever cracking it.
#[tokio::test]
async fn the_stored_password_hash_is_not_a_credential() {
    let hash = hash_password("a-real-admin-password").expect("hash");
    let harness = TestHarness::with_config(|c| c.admin_password_hash = hash.clone());

    let status = status_of(
        harness.admin_router(),
        admin_get("/api/apps", &[("X-Kaien-Admin-Hash", hash.as_str())]),
    )
    .await;

    assert_eq!(
        status, UNAUTHORIZED,
        "replaying the stored hash must not authenticate"
    );
}

#[tokio::test]
async fn an_unauthenticated_request_is_rejected() {
    let harness = TestHarness::new();
    let status = status_of(harness.admin_router(), admin_get("/api/apps", &[])).await;
    assert_eq!(status, UNAUTHORIZED);
}

#[tokio::test]
async fn a_wrong_or_malformed_cli_token_is_rejected() {
    let harness = TestHarness::with_config(|c| c.cli_token = "kaien_cli_correct_value".into());

    for header in [
        "kaien_cli_wrong_value",
        "kaien_cli_correct",             // a prefix of the real token
        "kaien_cli_correct_value_extra", // the real token plus a suffix
        "",
    ] {
        let status = status_of(
            harness.admin_router(),
            admin_get("/api/apps", &[("X-Kaien-CLI-Token", header)]),
        )
        .await;
        assert_eq!(status, UNAUTHORIZED, "token {header:?} must be rejected");
    }
}

/// A config with no CLI token must not accept an empty header as a match — the
/// failure mode of comparing two empty strings and calling it authentication.
#[tokio::test]
async fn an_unset_cli_token_authenticates_nobody() {
    let harness = TestHarness::with_config(|c| c.cli_token = String::new());

    for header in ["", " "] {
        let status = status_of(
            harness.admin_router(),
            admin_get("/api/apps", &[("X-Kaien-CLI-Token", header)]),
        )
        .await;
        assert_eq!(status, UNAUTHORIZED, "empty token must not authenticate");
    }
}

// block_in_place in the state store requires the multi-threaded runtime; the
// tests that authenticate successfully reach a handler that queries it.
#[tokio::test(flavor = "multi_thread")]
async fn the_correct_cli_token_is_accepted() {
    let harness = TestHarness::with_config(|c| c.cli_token = "kaien_cli_correct_value".into());

    let status = status_of(
        harness.admin_router(),
        admin_get(
            "/api/apps",
            &[("X-Kaien-CLI-Token", "kaien_cli_correct_value")],
        ),
    )
    .await;

    assert_ne!(
        status, UNAUTHORIZED,
        "the configured CLI token must still work, or every deploy breaks"
    );
}

#[tokio::test]
async fn an_invalid_session_token_is_rejected() {
    let harness = TestHarness::new();

    for header in [
        ("Authorization", "Bearer not-a-real-session"),
        ("Cookie", "kaien_session=not-a-real-session"),
        ("Authorization", "Bearer "),
        ("Cookie", "kaien_session="),
    ] {
        let status = status_of(harness.admin_router(), admin_get("/api/apps", &[header])).await;
        assert_eq!(status, UNAUTHORIZED, "{header:?} must be rejected");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_valid_session_is_accepted_and_stops_working_after_logout() {
    let harness = TestHarness::new();
    let token = kaien_api::auth::create_internal_session();

    let status = status_of(
        harness.admin_router(),
        admin_get(
            "/api/apps",
            &[("Authorization", &format!("Bearer {token}"))],
        ),
    )
    .await;
    assert_ne!(status, UNAUTHORIZED, "a valid session must be accepted");

    kaien_api::auth::logout(&token);

    let status = status_of(
        harness.admin_router(),
        admin_get(
            "/api/apps",
            &[("Authorization", &format!("Bearer {token}"))],
        ),
    )
    .await;
    assert_eq!(
        status, UNAUTHORIZED,
        "a logged-out session must be rejected"
    );
}

/// The exemptions exist so login and health checks work before authentication.
/// If one of them ever widened to cover an API path, the middleware would be
/// bypassable — so pin both what is exempt and what is not.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_intended_paths_are_exempt() {
    let harness = TestHarness::new();

    for path in ["/api/system/health", "/api/auth/login"] {
        let status = status_of(harness.admin_router(), admin_get(path, &[])).await;
        assert_ne!(status, UNAUTHORIZED, "{path} must not require auth");
    }

    for path in [
        "/api/apps",
        "/api/services",
        "/api/servers",
        "/api/fleet",
        "/api/system/config",
    ] {
        let status = status_of(harness.admin_router(), admin_get(path, &[])).await;
        assert_eq!(status, UNAUTHORIZED, "{path} must require auth");
    }
}

/// Path traversal must not walk out of an exempt prefix into a protected route.
///
/// The admin router serves the SPA from its fallback, so an unmatched path
/// legitimately returns the UI shell with 200. What must never happen is a
/// traversal returning the *API's* JSON — that would mean the middleware
/// exempted the request by prefix and a protected handler then ran.
#[tokio::test(flavor = "multi_thread")]
async fn an_exempt_prefix_cannot_be_walked_into_a_protected_path() {
    let harness = TestHarness::new();

    for path in [
        "/api/system/health/../apps",
        "/api/auth/login/../../apps",
        "/.well-known/acme-challenge/../../api/apps",
        "/assets/../api/apps",
    ] {
        let (status, content_type) =
            response_of(harness.admin_router(), admin_get(path, &[])).await;

        let served_api_json = status == 200 && content_type.contains("application/json");
        assert!(
            !served_api_json,
            "{path} returned API JSON — the middleware was bypassed by prefix"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn authenticated_api_responses_are_never_cacheable() {
    use tower::ServiceExt;

    let harness = TestHarness::new();
    let token = kaien_api::auth::create_internal_session();
    let response = harness
        .admin_router()
        .oneshot(admin_get(
            "/api/apps",
            &[("Authorization", &format!("Bearer {token}"))],
        ))
        .await
        .expect("router response");

    assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(response.headers().get("pragma").unwrap(), "no-cache");
    kaien_api::auth::logout(&token);
}
