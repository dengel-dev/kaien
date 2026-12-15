use axum::{body::Body, http::Request};
use chrono::Utc;
use kaien_api::test_support::TestHarness;
use kaien_state::models::{App, AppSource, AppStatus, BuildConfig, VolumeMount};
use tower::ServiceExt;
use uuid::Uuid;

fn make_app(id: Uuid) -> App {
    App {
        id,
        server_id: None,
        name: "amn-dashboard".into(),
        domain: "amn.test/dashboard".into(),
        source: AppSource::Image {
            registry: Some("registry.test".into()),
            image: "amn".into(),
            tag: "candidate".into(),
        },
        build: BuildConfig::default(),
        port: 3000,
        replicas: 1,
        health_check: None,
        auto_deploy: false,
        volumes: vec![],
        memory_limit_mb: None,
        deploy_token: "preserve-me".into(),
        status: AppStatus::Idle,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        last_deployed_at: None,
    }
}

fn patch_volumes_request(id: Uuid, body: serde_json::Value) -> Request<Body> {
    let mut request = Request::builder()
        .method("PATCH")
        .uri(format!("/api/apps/{id}/volumes"))
        .header("content-type", "application/json")
        .header("X-Kaien-CLI-Token", "kaien_cli_volumes_test")
        .body(Body::from(body.to_string()))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            40000,
        ))));
    request
}

fn post_apps_request(body: serde_json::Value) -> Request<Body> {
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/apps")
        .header("content-type", "application/json")
        .header("X-Kaien-CLI-Token", "kaien_cli_volumes_test")
        .body(Body::from(body.to_string()))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            40000,
        ))));
    request
}

/// Property 2: a manifest naming volumes applies them to an existing app
/// that had none.
#[tokio::test(flavor = "multi_thread")]
async fn volumes_sync_applies_volumes_to_an_existing_app() {
    let harness = TestHarness::with_config(|config| {
        config.cli_token = "kaien_cli_volumes_test".into();
        // Default-deny: without an allowed root configured, even a
        // well-formed mount is refused. This test is about reconciliation,
        // not confinement, so opt this app's paths in explicitly.
        config.allowed_volume_roots = vec!["/srv/kaien".into()];
    });
    let id = Uuid::new_v4();
    harness
        .state
        .db
        .create_app(&make_app(id))
        .expect("create app");

    let response = harness
        .admin_router()
        .oneshot(patch_volumes_request(
            id,
            serde_json::json!({
                "volumes": [
                    {"host_path": "/srv/kaien/artifacts/current", "container_path": "/app/bin", "read_only": true},
                    {"host_path": "/srv/kaien/scratch", "container_path": "/scratch"}
                ]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);

    let updated = harness.state.db.get_app(id).unwrap().unwrap();
    assert_eq!(
        updated.volumes,
        vec![
            VolumeMount::new("/srv/kaien/artifacts/current", "/app/bin", true).unwrap(),
            VolumeMount::new("/srv/kaien/scratch", "/scratch", false).unwrap(),
        ]
    );
}

/// Property 3: an explicit empty list clears an app's existing volumes, and
/// this is reached the same way a populated list is -- by the caller
/// choosing to call this endpoint at all with that body. (Whether a
/// manifest with no `volumes` key ever reaches this endpoint is the CLI's
/// decision, exercised separately in kaien-config's manifest-parsing
/// tests; this endpoint has no way to tell "absent" from "empty" itself,
/// which is exactly why it is never called for "absent".)
#[tokio::test(flavor = "multi_thread")]
async fn volumes_sync_with_explicit_empty_list_clears_existing_volumes() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_volumes_test".into());
    let id = Uuid::new_v4();
    let mut app = make_app(id);
    app.volumes = vec![VolumeMount::new("/srv/kaien/scratch", "/scratch", false).unwrap()];
    harness.state.db.create_app(&app).expect("create app");

    let response = harness
        .admin_router()
        .oneshot(patch_volumes_request(
            id,
            serde_json::json!({ "volumes": [] }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);

    let updated = harness.state.db.get_app(id).unwrap().unwrap();
    assert!(updated.volumes.is_empty());
}

/// Property 4: a relative host path is refused before anything is written
/// -- the app's volumes (and every other field) must be exactly as they
/// were before the request.
#[tokio::test(flavor = "multi_thread")]
async fn volumes_sync_rejects_a_relative_host_path_before_writing() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_volumes_test".into());
    let id = Uuid::new_v4();
    let mut app = make_app(id);
    app.volumes = vec![VolumeMount::new("/srv/kaien/scratch", "/scratch", false).unwrap()];
    harness.state.db.create_app(&app).expect("create app");

    let response = harness
        .admin_router()
        .oneshot(patch_volumes_request(
            id,
            serde_json::json!({
                "volumes": [
                    {"host_path": "relative/path", "container_path": "/app/data"}
                ]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), 400);

    let unchanged = harness.state.db.get_app(id).unwrap().unwrap();
    assert_eq!(unchanged.volumes, app.volumes);
}

/// Syncing volumes must not touch routing, source, status or the deploy
/// token -- the same non-interference guarantee `sync_app_routing` gives
/// source/env/status, applied to the sibling endpoint.
#[tokio::test(flavor = "multi_thread")]
async fn volumes_sync_does_not_touch_unrelated_app_fields() {
    let harness = TestHarness::with_config(|config| {
        config.cli_token = "kaien_cli_volumes_test".into();
        config.allowed_volume_roots = vec!["/srv/kaien".into()];
    });
    let id = Uuid::new_v4();
    let app = make_app(id);
    harness.state.db.create_app(&app).expect("create app");

    let response = harness
        .admin_router()
        .oneshot(patch_volumes_request(
            id,
            serde_json::json!({
                "volumes": [
                    {"host_path": "/srv/kaien/scratch", "container_path": "/scratch"}
                ]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);

    let updated = harness.state.db.get_app(id).unwrap().unwrap();
    assert_eq!(updated.domain, app.domain);
    assert_eq!(updated.port, app.port);
    assert_eq!(updated.auto_deploy, app.auto_deploy);
    assert_eq!(updated.deploy_token, app.deploy_token);
    assert_eq!(updated.status, app.status);
    assert_eq!(
        serde_json::to_value(&updated.source).unwrap(),
        serde_json::to_value(&app.source).unwrap()
    );
}

/// Volumes sync against a nonexistent app must 404, not create a row or
/// silently succeed.
#[tokio::test(flavor = "multi_thread")]
async fn volumes_sync_on_missing_app_returns_not_found() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_volumes_test".into());

    let response = harness
        .admin_router()
        .oneshot(patch_volumes_request(
            Uuid::new_v4(),
            serde_json::json!({ "volumes": [] }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
}

// ── Confining mounts to operator-configured roots, at the API surface ───────

/// Property 1, exercised through the real handler rather than the unit
/// directly: a server with no `allowed_volume_roots` configured refuses a
/// perfectly well-formed absolute mount, and the app's stored volumes are
/// left exactly as they were -- default-deny has to hold at the entry point,
/// not just in the type that backs it.
#[tokio::test(flavor = "multi_thread")]
async fn volumes_sync_refuses_a_mount_when_no_roots_are_configured() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_volumes_test".into());
    let id = Uuid::new_v4();
    let app = make_app(id);
    harness.state.db.create_app(&app).expect("create app");

    let response = harness
        .admin_router()
        .oneshot(patch_volumes_request(
            id,
            serde_json::json!({
                "volumes": [
                    {"host_path": "/srv/kaien/scratch", "container_path": "/scratch"}
                ]
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), 400);

    let unchanged = harness.state.db.get_app(id).unwrap().unwrap();
    assert_eq!(unchanged.volumes, app.volumes);
}

/// Same refusal, reached through `sync-routing`'s sibling create path
/// instead: `POST /api/apps` must not bypass the allowlist just because it
/// creates the app rather than reconciling an existing one. Refused means
/// no row is written at all, not a row written with volumes stripped.
#[tokio::test(flavor = "multi_thread")]
async fn create_app_refuses_a_mount_when_no_roots_are_configured() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_volumes_test".into());

    let response = harness
        .admin_router()
        .oneshot(post_apps_request(serde_json::json!({
            "name": "amn-dashboard",
            "domain": "amn.test",
            "source": {
                "type": "Image",
                "registry": null,
                "image": "amn",
                "tag": "candidate"
            },
            "volumes": [
                {"host_path": "/srv/kaien/scratch", "container_path": "/scratch"}
            ]
        })))
        .await
        .unwrap();
    assert_eq!(response.status(), 400);

    let apps = harness.state.db.list_apps().unwrap();
    assert!(
        apps.is_empty(),
        "a refused create must not write a row, got {apps:?}"
    );
}

/// A root-scoped allowlist still catches a textual-prefix sibling
/// (`/srv/dengel-evil` vs. the allowed `/srv/dengel`) when reached through
/// `POST /api/apps`, not only in the unit test on `VolumeMount` directly.
#[tokio::test(flavor = "multi_thread")]
async fn create_app_refuses_a_sibling_sharing_a_textual_prefix_with_an_allowed_root() {
    let harness = TestHarness::with_config(|config| {
        config.cli_token = "kaien_cli_volumes_test".into();
        config.allowed_volume_roots = vec!["/srv/dengel".into()];
    });

    let response = harness
        .admin_router()
        .oneshot(post_apps_request(serde_json::json!({
            "name": "amn-dashboard",
            "domain": "amn.test",
            "source": {
                "type": "Image",
                "registry": null,
                "image": "amn",
                "tag": "candidate"
            },
            "volumes": [
                {"host_path": "/srv/dengel-evil/data", "container_path": "/data"}
            ]
        })))
        .await
        .unwrap();
    assert_eq!(response.status(), 400);

    let apps = harness.state.db.list_apps().unwrap();
    assert!(
        apps.is_empty(),
        "a refused create must not write a row, got {apps:?}"
    );
}

/// Property 6: an app that requests no volumes at all is unaffected by
/// `allowed_volume_roots`, whatever it is set to (including left
/// unconfigured/empty) -- confinement must not introduce a new failure mode
/// for every app that never asked for a mount.
#[tokio::test(flavor = "multi_thread")]
async fn create_app_with_no_volumes_succeeds_regardless_of_configured_roots() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_volumes_test".into());

    let response = harness
        .admin_router()
        .oneshot(post_apps_request(serde_json::json!({
            "name": "amn-dashboard",
            "domain": "amn.test",
            "source": {
                "type": "Image",
                "registry": null,
                "image": "amn",
                "tag": "candidate"
            }
        })))
        .await
        .unwrap();
    assert_eq!(response.status(), 201);

    let apps = harness.state.db.list_apps().unwrap();
    assert_eq!(apps.len(), 1);
    assert!(apps[0].volumes.is_empty());
}
