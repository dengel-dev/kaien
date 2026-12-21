use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{Request, StatusCode},
    routing::post,
    Json, Router,
};
use chrono::Utc;
use kaien_api::test_support::TestHarness;
use kaien_config::fleet_metrics::HostMetrics;
use kaien_state::{
    app_fence::{AppFenceRequest, AppRuntime, SignedAppFence},
    fleet::{FleetObservationRequest, Observation, SignedFleetObservation},
    models::{
        App, AppSource, AppStatus, BuildConfig, DeployStatus, DeployTrigger, DeploymentLog,
        DeploymentReceipt, HealthStatus, Server, ServerStatus,
    },
    receipts::ReceiptSigner,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc, Mutex,
};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone)]
struct FakeAgent {
    signer: Arc<ReceiptSigner>,
    app_containers: Arc<AtomicU32>,
    runtime: Arc<Mutex<Option<AppRuntime>>>,
}

async fn observation(
    State(agent): State<FakeAgent>,
    Json(request): Json<FleetObservationRequest>,
) -> Json<SignedFleetObservation> {
    Json(
        SignedFleetObservation::sign(&request, "fixture", HostMetrics::default(), &agent.signer)
            .unwrap(),
    )
}

async fn fence(
    State(agent): State<FakeAgent>,
    Json(request): Json<AppFenceRequest>,
) -> Json<SignedAppFence> {
    Json(
        SignedAppFence::sign_with_runtime(
            &request,
            agent.app_containers.load(Ordering::SeqCst),
            agent.runtime.lock().unwrap().clone(),
            &agent.signer,
        )
        .unwrap(),
    )
}

async fn enroll(
    h: &TestHarness,
    name: &str,
    agent: FakeAgent,
) -> (Uuid, u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let id = Uuid::new_v4();
    let encryption_key =
        kaien_state::crypto::decode_encryption_key(&h.state.config.encryption_key).unwrap();
    let token =
        kaien_state::crypto::encrypt_secret("synthetic-fleet-token", &encryption_key).unwrap();
    h.state
        .db
        .add_server(&Server {
            id,
            name: name.into(),
            hostname: "127.0.0.1".into(),
            agent_url: format!("http://{addr}"),
            agent_token: token,
            status: ServerStatus::Online { latency_ms: 1 },
            last_seen: Some(Utc::now()),
            created_at: Utc::now(),
        })
        .unwrap();
    h.state
        .db
        .pin_agent_key(id, Some(&agent.signer.key_id()))
        .unwrap();
    let router = Router::new()
        .route("/observe", post(observation))
        .route("/app-fence", post(fence))
        .with_state(agent);
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (id, addr.port(), task)
}

async fn request(h: &TestHarness, path: &str, body: Value, auth: bool) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("Content-Type", "application/json");
    if auth {
        builder = builder.header("X-Kaien-CLI-Token", "kaien_cli_test_token");
    }
    let response = h
        .admin_router()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes))),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_refuses_a_remaining_source_container_and_rebinds_only_after_fencing() {
    let h = TestHarness::new();
    let now = Utc::now();
    let source_agent = FakeAgent {
        signer: Arc::new(
            ReceiptSigner::load_or_create(&h.state.config.data_dir.join("source.key")).unwrap(),
        ),
        app_containers: Arc::new(AtomicU32::new(1)),
        runtime: Arc::new(Mutex::new(None)),
    };
    let destination_agent = FakeAgent {
        signer: Arc::new(
            ReceiptSigner::load_or_create(&h.state.config.data_dir.join("destination.key"))
                .unwrap(),
        ),
        app_containers: Arc::new(AtomicU32::new(0)),
        runtime: Arc::new(Mutex::new(None)),
    };
    let (source, source_port, source_task) = enroll(&h, "source", source_agent.clone()).await;
    let (destination, _, destination_task) = enroll(&h, "destination", destination_agent).await;
    let app = App {
        id: Uuid::new_v4(),
        server_id: Some(source),
        name: "recovery-demo".into(),
        domain: "recovery-demo.test".into(),
        source: AppSource::Image {
            registry: None,
            image: "demo".into(),
            tag: "latest".into(),
        },
        build: BuildConfig::default(),
        port: 8080,
        replicas: 1,
        health_check: None,
        auto_deploy: true,
        volumes: vec![],
        memory_limit_mb: None,
        deploy_token: "synthetic-token".into(),
        status: AppStatus::Running {
            container_ids: vec!["source-container".into()],
            since: now,
            health: HealthStatus::Healthy,
        },
        created_at: now,
        updated_at: now,
        last_deployed_at: Some(now),
    };
    h.state.db.create_app(&app).unwrap();
    let mut receipt = DeploymentReceipt {
        id: Uuid::new_v4(),
        app_id: app.id,
        app_name: app.name.clone(),
        domain: app.domain.clone(),
        commit: None,
        source: None,
        image_digest: Some(format!("sha256:{}", "a".repeat(64))),
        image_ref: "demo:latest".into(),
        trigger: DeployTrigger::Api,
        previous_image_digest: None,
        deployed_at: now,
        signature: None,
        signing_key_id: None,
        compose: None,
        remote: Some(Observation {
            server_id: source,
            container_id: "source-container".into(),
            host_port: source_port,
        }),
    };
    source_agent.signer.sign(&mut receipt);
    let mut log = DeploymentLog::new(receipt.id, app.id, receipt.trigger.clone());
    log.finish(DeployStatus::Success);
    h.state.db.save_deployment_log(&log).unwrap();
    h.state.db.save_receipt(&receipt).unwrap();
    let runtime = AppRuntime {
        container_id: "source-container".into(),
        image_digest: receipt.image_digest.clone().unwrap(),
        host_port: source_port,
    };
    *source_agent.runtime.lock().unwrap() = Some(runtime.clone());
    let report = kaien_orchestrator::reload_routes_with_config(
        &h.state.db,
        &h.state.docker,
        &h.state.proxy,
        &h.state.config,
    )
    .await
    .unwrap();
    assert_eq!(report.registered.len(), 1);
    let empty_proxy = kaien_proxy::ProxyHandle::new();
    *source_agent.runtime.lock().unwrap() = Some(AppRuntime {
        image_digest: format!("sha256:{}", "b".repeat(64)),
        ..runtime.clone()
    });
    let report = kaien_orchestrator::reload_routes_with_config(
        &h.state.db,
        &h.state.docker,
        &empty_proxy,
        &h.state.config,
    )
    .await
    .unwrap();
    assert_eq!(report.unresolved.len(), 1);
    assert!(!empty_proxy.routes.read().await.contains_key(&app.domain));
    *source_agent.runtime.lock().unwrap() = Some(runtime);
    h.state
        .proxy
        .add_route(app.domain.clone(), "127.0.0.1:8080".parse().unwrap())
        .await;

    let maintenance = format!("/api/servers/{source}/maintenance");
    assert_eq!(
        request(
            &h,
            &maintenance,
            json!({"enabled":true,"confirm":true}),
            false
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(
            &h,
            &maintenance,
            json!({"enabled":true,"confirm":false}),
            true
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(
            &h,
            &maintenance,
            json!({"enabled":true,"confirm":true}),
            true
        )
        .await
        .0,
        StatusCode::OK
    );
    let prepare = format!("/api/apps/{}/recovery/prepare", app.id);
    let (status, plan) = request(&h, &prepare, json!({"target_id":destination}), true).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let apply = format!(
        "/api/apps/{}/recovery/{}/apply",
        app.id,
        plan["id"].as_str().unwrap()
    );
    let confirmation = json!({"confirm":true,"fence_evidence":"operator checked old source"});
    assert_eq!(
        request(&h, &apply, confirmation.clone(), true).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        h.state.db.get_app(app.id).unwrap().unwrap().server_id,
        Some(source)
    );
    assert!(h.state.proxy.routes.read().await.contains_key(&app.domain));

    source_agent.app_containers.store(0, Ordering::SeqCst);
    *source_agent.runtime.lock().unwrap() = None;
    let (status, result) = request(&h, &apply, confirmation.clone(), true).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["source_fence_verified"], true);
    let rebound = h.state.db.get_app(app.id).unwrap().unwrap();
    assert_eq!(rebound.server_id, Some(destination));
    assert!(matches!(rebound.status, AppStatus::Stopped { .. }));
    assert!(!rebound.auto_deploy);
    assert!(!h.state.proxy.routes.read().await.contains_key(&app.domain));
    assert!(h.state.db.fleet_recovery_pending_deploy(app.id).unwrap());
    let error = kaien_orchestrator::deploy::deploy_with_id(
        &rebound,
        &h.state.docker,
        &h.state.proxy,
        &h.state.db,
        DeployTrigger::Api,
        &h.state.config,
        Uuid::new_v4(),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("recovery manually"));
    assert!(h.state.db.fleet_recovery_pending_deploy(app.id).unwrap());
    // Replayed confirmation cannot remove a new destination route.
    h.state
        .proxy
        .add_route(app.domain.clone(), "127.0.0.1:9090".parse().unwrap())
        .await;
    assert_eq!(
        request(&h, &apply, confirmation, true).await.0,
        StatusCode::OK
    );
    assert!(h.state.proxy.routes.read().await.contains_key(&app.domain));
    source_task.abort();
    destination_task.abort();
}
