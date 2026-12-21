use axum::body::to_bytes;
use chrono::Utc;
use kaien_api::test_support::{admin_get, TestHarness};
use kaien_state::models::{DeployTrigger, DeploymentReceipt};
use kaien_state::receipts::ReceiptSigner;
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test(flavor = "multi_thread")]
async fn receipts_are_listed_and_verified_only_for_the_requested_app() {
    let harness = TestHarness::new();
    let signer =
        ReceiptSigner::load_or_create(&harness.state.config.data_dir.join("receipt.key")).unwrap();
    let app_id = Uuid::new_v4();
    let app = serde_json::from_value(serde_json::json!({
        "id": app_id, "name": "test", "domain": "test.example",
        "source": { "type": "Image", "image": "test", "tag": "release" },
        "build": { "build_args": [] }, "port": 3000, "replicas": 1, "auto_deploy": false,
        "deploy_token": "fixture", "status": { "state": "Idle" },
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .unwrap();
    harness.state.db.create_app(&app).unwrap();
    let mut receipt = DeploymentReceipt {
        id: Uuid::new_v4(),
        app_id,
        app_name: "test".into(),
        domain: "test.example".into(),
        commit: None,
        source: None,
        image_digest: None,
        image_ref: "test:release".into(),
        trigger: DeployTrigger::Api,
        previous_image_digest: None,
        deployed_at: Utc::now(),
        signature: None,
        signing_key_id: None,
        compose: None,
        remote: None,
    };
    signer.sign(&mut receipt);
    harness.state.db.save_receipt(&receipt).unwrap();

    let path = format!("/api/apps/{}/receipts", receipt.app_id);
    let verify_path = format!("{path}/{}/verify", receipt.id);
    let token = [("X-Kaien-CLI-Token", harness.state.config.cli_token.as_str())];
    let request = |path, headers| harness.admin_router().oneshot(admin_get(path, headers));

    assert_eq!(request(&verify_path, &[]).await.unwrap().status(), 401);
    let listed = request(&path, &token).await.unwrap();
    assert_eq!(listed.status(), 200);
    let body = to_bytes(listed.into_body(), 65_536).await.unwrap();
    let listed: Vec<DeploymentReceipt> = serde_json::from_slice(&body).unwrap();
    assert_eq!(listed, vec![receipt.clone()]);

    let verified = request(&verify_path, &token).await.unwrap();
    assert_eq!(verified.status(), 200);
    let body = to_bytes(verified.into_body(), 65_536).await.unwrap();
    let verified: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(verified["verified"], true);

    let wrong_app = format!(
        "/api/apps/{}/receipts/{}/verify",
        Uuid::new_v4(),
        receipt.id
    );
    assert_eq!(request(&wrong_app, &token).await.unwrap().status(), 404);
}

/// Replace Docker with a loopback agent, keeping the controller deploy, probe,
/// route swap, receipt store and authenticated verification API real.
#[tokio::test(flavor = "multi_thread")]
async fn remote_deploy_requires_a_pinned_agent_and_revocation_invalidates_verification() {
    use axum::{routing::post, Json, Router};
    use kaien_api::handlers::apps::verify_app_receipt;
    use kaien_config::types::DeployResponse;
    use kaien_orchestrator::deploy::deploy_with_id;
    use kaien_state::{
        fleet::{AgentJob, AgentResult},
        Server, ServerStatus,
    };
    use std::sync::Arc;
    let harness = TestHarness::new();
    let state = &harness.state;
    let db = &state.db;
    let signer =
        Arc::new(ReceiptSigner::load_or_create(&state.config.data_dir.join("agent.key")).unwrap());
    let pin = signer.key_id();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let api = Router::new().route(
        "/deploy",
        post(move |Json(request): Json<AgentJob>| {
            let signer = signer.clone();
            async move {
                let id = Uuid::new_v4().simple().to_string();
                let receipt = request
                    .sign_start(
                        &signer,
                        id.clone(),
                        addr.port(),
                        format!("sha256:{}", "d".repeat(64)),
                    )
                    .unwrap();
                Json(AgentResult {
                    receipt: Some(receipt),
                    response: DeployResponse {
                        success: true,
                        message: String::new(),
                        container_id: Some(id),
                        host_port: Some(addr.port()),
                    },
                })
            }
        }),
    );
    let server = Server {
        id: Uuid::new_v4(),
        name: "fixture".into(),
        hostname: "127.0.0.1".into(),
        agent_url: format!("http://{addr}"),
        agent_token: "fixture".into(),
        status: ServerStatus::Unknown,
        last_seen: None,
        created_at: Utc::now(),
    };
    db.add_server(&server).unwrap();
    let app: kaien_state::App = serde_json::from_value(serde_json::json!({
        "id": Uuid::new_v4(), "name": "remote", "domain": "remote.example",
        "server_id":server.id,
        "source": { "type": "Image", "image": "test", "tag": "release" },
        "build": { "build_args": [] }, "port": 3000, "replicas": 1, "auto_deploy": false,
        "deploy_token": "fixture", "status": { "state": "Idle" },
        "created_at": Utc::now(), "updated_at": Utc::now(),
    }))
    .unwrap();
    db.create_app(&app).unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let deploy = |id| {
        deploy_with_id(
            &app,
            &state.docker,
            &state.proxy,
            db,
            DeployTrigger::Api,
            &state.config,
            id,
        )
    };
    let rejected = Uuid::new_v4();
    assert!(deploy(rejected).await.is_err());
    assert!(db.get_receipt(app.id, rejected).unwrap().is_none());
    assert!(state.proxy.routes.read().await.is_empty());
    let id = Uuid::new_v4();
    db.pin_agent_key(server.id, Some(&pin)).unwrap();
    deploy(id).await.unwrap();
    assert_eq!(
        state.proxy.routes.read().await.get(&app.domain),
        Some(&addr)
    );
    let receipt = db.get_receipt(app.id, id).unwrap().unwrap();
    assert_eq!(receipt.remote.unwrap().server_id, server.id);
    assert_eq!(
        receipt.image_digest.unwrap(),
        format!("sha256:{}", "d".repeat(64))
    );
    let verify = || {
        verify_app_receipt(state, app.id, id).unwrap().unwrap()["verified"]
            .as_bool()
            .unwrap()
    };
    assert!(verify());
    db.pin_agent_key(server.id, None).unwrap();
    assert!(!verify());
    task.abort();
}
