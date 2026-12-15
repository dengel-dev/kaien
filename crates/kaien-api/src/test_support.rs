//! Test harness for driving the real router in-process.
//!
//! The admin API's security lives in middleware, which unit tests on helper
//! functions cannot reach — the interesting question is not "does this
//! comparison work" but "does a request carrying X get through". This builds a
//! genuine `AppState` over a temporary database so the actual router can be
//! exercised with `tower::ServiceExt::oneshot`, no listener and no network.
//!
//! The `Docker` client is pointed at an address nothing listens on: these tests
//! never reach Docker, and constructing an HTTP client performs no I/O, so they
//! stay hermetic and run anywhere.

use crate::state::AppState;
use kaien_proxy::ProxyHandle;
use kaien_state::{models::KaienConfig, StateStore};
use kaien_tls::AcmeManager;

pub struct TestHarness {
    pub state: AppState,
    /// Held so the temporary directory outlives the database inside it.
    _dir: tempfile::TempDir,
}

impl TestHarness {
    /// Build a harness whose config can be adjusted before the state is made.
    pub fn with_config(mutate: impl FnOnce(&mut KaienConfig)) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let db = StateStore::open(dir.path().join("test.db")).expect("open state store");

        let mut config = KaienConfig {
            domain: "kaien.test".into(),
            admin_password_hash: String::new(),
            encryption_key: kaien_state::crypto::generate_encryption_key(),
            cli_token: "kaien_cli_test_token".into(),
            data_dir: dir.path().to_path_buf(),
            ..Default::default()
        };
        mutate(&mut config);

        // Not connect_with_socket_defaults: that verifies the socket file exists
        // and errors when it does not, so it fails anywhere without a Docker
        // daemon — including CI and a build container. These tests exercise the
        // auth middleware and never reach Docker, so an HTTP client pointed at
        // an address nothing listens on serves fine and keeps them hermetic.
        let docker = bollard::Docker::connect_with_http(
            "http://127.0.0.1:1",
            5,
            bollard::API_DEFAULT_VERSION,
        )
        .expect("constructing an HTTP docker client performs no I/O");
        let acme = AcmeManager::new(
            "test@kaien.test".into(),
            true,
            dir.path().join("certs"),
            None,
            kaien_state::notify::Notifier::disabled(),
        );

        let state = AppState::new(db, docker, ProxyHandle::new(), acme, config);
        Self { state, _dir: dir }
    }

    pub fn new() -> Self {
        Self::with_config(|_| {})
    }

    pub fn admin_router(&self) -> axum::Router {
        crate::routes::admin_router(self.state.clone())
    }
}

impl Default for TestHarness {
    fn default() -> Self {
        Self::new()
    }
}

/// Send a request through the real router and return the status.
pub async fn status_of(
    router: axum::Router,
    request: axum::http::Request<axum::body::Body>,
) -> u16 {
    response_of(router, request).await.0
}

/// Status plus content type.
///
/// The admin router serves the single-page app from its fallback, so an
/// unmatched path returns the UI shell with 200. Distinguishing that from a
/// protected handler's JSON needs the content type, not just the status.
pub async fn response_of(
    router: axum::Router,
    request: axum::http::Request<axum::body::Body>,
) -> (u16, String) {
    use tower::ServiceExt;

    let response = router.oneshot(request).await.expect("router response");
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    (status, content_type)
}

/// A GET request to an admin API path, with optional headers.
///
/// Carries a loopback `ConnectInfo`, which is what the admin listener sees for
/// every request: it sits on 127.0.0.1 behind the proxy. Handlers extracting it
/// would otherwise fail before the middleware under test ever ran.
pub fn admin_get(path: &str, headers: &[(&str, &str)]) -> axum::http::Request<axum::body::Body> {
    let mut builder = axum::http::Request::builder().uri(path).method("GET");
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let mut request = builder.body(axum::body::Body::empty()).expect("request");
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            40000,
        ))));
    request
}
