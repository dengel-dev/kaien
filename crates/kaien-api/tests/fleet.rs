use axum::body::to_bytes;
use chrono::Utc;
use kaien_api::test_support::{admin_get, TestHarness};
use kaien_config::fleet_metrics::HostMetrics;
use kaien_state::{
    fleet::{FleetIdentity, FleetSample, FleetStatus},
    models::{Server, ServerStatus},
    receipts::ReceiptSigner,
};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

async fn fleet(harness: &TestHarness) -> Value {
    let response = harness
        .admin_router()
        .oneshot(admin_get(
            "/api/fleet",
            &[("X-Kaien-CLI-Token", "kaien_cli_test_token")],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("synthetic-agent-secret"));
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn inventory_marks_remote_samples_stale_after_revocation() {
    let harness = TestHarness::new();
    let now = Utc::now();
    let id = Uuid::new_v4();
    harness
        .state
        .db
        .add_server(&Server {
            id,
            name: "node-one".into(),
            hostname: "node-one".into(),
            agent_url: "https://node-one.test:7700".into(),
            agent_token: "synthetic-agent-secret".into(),
            status: ServerStatus::Online { latency_ms: 10 },
            last_seen: Some(now),
            created_at: now,
        })
        .unwrap();
    let signer =
        ReceiptSigner::load_or_create(&harness.state.config.data_dir.join("agent-test.key"))
            .unwrap();
    let key = signer.key_id();
    harness.state.db.pin_agent_key(id, Some(&key)).unwrap();
    harness
        .state
        .db
        .save_fleet_status(&FleetStatus {
            server_id: id.to_string(),
            last_attempt_at: now,
            last_contact_at: Some(now),
            version: Some("fixture-version".into()),
            identity: FleetIdentity::Verified,
            key_id: Some(key.clone()),
            sample: Some(FleetSample {
                observed_at: now,
                key_id: Some(key),
                metrics: HostMetrics {
                    cpu_percent: Some(0.0),
                    ..Default::default()
                },
            }),
        })
        .unwrap();
    let inventory = fleet(&harness).await;
    let hosts = inventory["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[0]["id"], "local");
    assert!(hosts[0]["job_counts"].is_object());
    assert_eq!(hosts[1]["id"], id.to_string());
    assert_eq!(hosts[1]["identity"], "verified");
    assert_eq!(hosts[1]["sample_stale"], false);
    assert_eq!(hosts[1]["sample"]["metrics"]["cpu_percent"], 0.0);
    assert!(hosts[1]["sample"]["metrics"]["memory_used_mb"].is_null());
    assert!(hosts[1]["job_counts"].is_null());

    harness.state.db.pin_agent_key(id, None).unwrap();
    let inventory = fleet(&harness).await;
    assert_eq!(inventory["hosts"][1]["identity"], "unpinned");
    assert_eq!(inventory["hosts"][1]["sample_stale"], true);
    assert_eq!(
        inventory["hosts"][1]["sample"]["metrics"]["cpu_percent"],
        0.0
    );
}
