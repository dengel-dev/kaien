use axum::{body::Body, http::Request};
use chrono::Utc;
use kaien_api::test_support::TestHarness;
use kaien_state::models::{App, AppSource, AppStatus, BuildConfig, VolumeMount};
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
async fn routing_sync_updates_only_repository_owned_routing_metadata() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_routing_test".into());
    let id = Uuid::new_v4();
    let app = App {
        id,
        server_id: None,
        name: "amn-dashboard".into(),
        domain: "amn.test/dashboard,amn.test/api".into(),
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
    };
    harness.state.db.create_app(&app).expect("create app");

    let mut request = Request::builder()
        .method("PATCH")
        .uri(format!("/api/apps/{id}/routing"))
        .header("content-type", "application/json")
        .header("X-Kaien-CLI-Token", "kaien_cli_routing_test")
        .body(Body::from(
            serde_json::json!({
                "domain": "amn.test/dashboard,amn.test/api,amn.test/intake",
                "port": 3000,
                "health_check_path": "/api/ready",
                "auto_deploy": true
            })
            .to_string(),
        ))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            40000,
        ))));

    let response = harness.admin_router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);

    let updated = harness.state.db.get_app(id).unwrap().unwrap();
    assert_eq!(
        updated.domain,
        "amn.test/dashboard,amn.test/api,amn.test/intake"
    );
    assert_eq!(updated.health_check.unwrap().path, "/api/ready");
    assert!(updated.auto_deploy);
    assert_eq!(updated.deploy_token, "preserve-me");
    assert_eq!(
        serde_json::to_value(updated.source).unwrap(),
        serde_json::to_value(app.source).unwrap()
    );
    assert_eq!(updated.status, AppStatus::Idle);
}

#[tokio::test(flavor = "multi_thread")]
async fn routing_sync_rejects_a_route_owned_by_another_app() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_routing_test".into());
    let make_app = |name: &str, domain: &str| App {
        id: Uuid::new_v4(),
        server_id: None,
        name: name.into(),
        domain: domain.into(),
        source: AppSource::Image {
            registry: None,
            image: name.into(),
            tag: "latest".into(),
        },
        build: BuildConfig::default(),
        port: 3000,
        replicas: 1,
        health_check: None,
        auto_deploy: false,
        volumes: vec![],
        memory_limit_mb: None,
        deploy_token: format!("{name}-token"),
        status: AppStatus::Idle,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        last_deployed_at: None,
    };
    let amn = make_app("amn", "amn.test/dashboard");
    let other = make_app("other", "amn.test/intake");
    harness.state.db.create_app(&amn).unwrap();
    harness.state.db.create_app(&other).unwrap();

    let mut request = Request::builder()
        .method("PATCH")
        .uri(format!("/api/apps/{}/routing", amn.id))
        .header("content-type", "application/json")
        .header("X-Kaien-CLI-Token", "kaien_cli_routing_test")
        .body(Body::from(
            serde_json::json!({
                "domain": "amn.test/dashboard,amn.test/intake",
                "port": 3000,
                "health_check_path": "/api/ready",
                "auto_deploy": true
            })
            .to_string(),
        ))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            40000,
        ))));

    let response = harness.admin_router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 409);
    assert_eq!(
        harness.state.db.get_app(amn.id).unwrap().unwrap().domain,
        "amn.test/dashboard"
    );
}

/// Property 5 / non-regression: routing sync must keep working exactly as
/// before now that a sibling `/volumes` endpoint exists, and in particular
/// must never touch an app's volumes -- volumes are reconciled through
/// their own endpoint, never as a side effect of a routing sync.
#[tokio::test(flavor = "multi_thread")]
async fn routing_sync_does_not_touch_an_apps_volumes() {
    let harness =
        TestHarness::with_config(|config| config.cli_token = "kaien_cli_routing_test".into());
    let id = Uuid::new_v4();
    let mut app = App {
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
    };
    app.volumes = vec![VolumeMount::new("/srv/kaien/scratch", "/scratch", false).unwrap()];
    harness.state.db.create_app(&app).expect("create app");

    let mut request = Request::builder()
        .method("PATCH")
        .uri(format!("/api/apps/{id}/routing"))
        .header("content-type", "application/json")
        .header("X-Kaien-CLI-Token", "kaien_cli_routing_test")
        .body(Body::from(
            serde_json::json!({
                "domain": "amn.test/dashboard,amn.test/intake",
                "port": 3000,
                "health_check_path": "/api/ready",
                "auto_deploy": true
            })
            .to_string(),
        ))
        .unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            40000,
        ))));

    let response = harness.admin_router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);

    let updated = harness.state.db.get_app(id).unwrap().unwrap();
    assert_eq!(updated.volumes, app.volumes);
    assert_eq!(updated.domain, "amn.test/dashboard,amn.test/intake");
}
