use axum::{
    body::{to_bytes, Body},
    http::{Method, StatusCode},
};
use kaien_api::test_support::{admin_get, TestHarness};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn post(harness: &TestHarness, path: &str, body: Value, expected: StatusCode) -> String {
    let mut req = admin_get(
        path,
        &[
            ("X-Kaien-CLI-Token", "kaien_cli_test_token"),
            ("content-type", "application/json"),
        ],
    );
    *req.method_mut() = Method::POST;
    *req.body_mut() = Body::from(body.to_string());
    let response = harness.admin_router().oneshot(req).await.unwrap();
    let status = response.status();
    let body = String::from_utf8(
        to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, expected, "{body}");
    body
}

fn image() -> Value {
    json!({"name":"placement-demo","domain":"DEMO.test, demo-alt.test","port":80,
        "source":{"type":"Image","image":"nginx","tag":"alpine","registry":null}})
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_registration_preserves_both_domains_and_manual_recovery() {
    let harness = TestHarness::new();
    post(&harness, "/api/apps", image(), StatusCode::CREATED).await;
    let apps = harness.state.db.list_apps().unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0].domain, "demo.test,demo-alt.test");
    assert_eq!(apps[0].server_id, None);
    // No earlier image exists. This must reach the local rollback check.
    post(
        &harness,
        &format!("/api/apps/{}/rollback", apps[0].id),
        json!({}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(harness.state.db.list_apps().unwrap().len(), 1);
}

fn placement_request() -> Value {
    json!({
        "app":{"name":"demo","domain":"one.test,two.test","image":"nginx","tag":"alpine","port":80},
        "currency":"EUR",
        "demand":{"cpu_percent":10,"memory_mb":512,"disk_gb":4,"region":"de","architecture":"amd64"},
        "offers":[{"id":"local","region":"DE","base":690,"extra":0,"traffic":0}]
    })
}

fn observed() -> kaien_state::fleet::FleetStatus {
    use chrono::Utc;
    use kaien_config::fleet_metrics::HostMetrics;
    use kaien_state::fleet::{FleetIdentity, FleetSample, FleetStatus};

    let now = Utc::now();
    FleetStatus {
        server_id: "local".into(),
        last_attempt_at: now,
        last_contact_at: Some(now),
        version: None,
        identity: FleetIdentity::Local,
        key_id: None,
        sample: Some(FleetSample {
            observed_at: now,
            key_id: None,
            metrics: HostMetrics {
                architecture: Some("amd64".into()),
                cpu_percent: Some(12.0),
                disk_used_gb: Some(11.0),
                disk_total_gb: Some(50.0),
                memory_used_mb: Some(1024),
                memory_total_mb: Some(2048),
                container_count: Some(0),
            },
        }),
    }
}

async fn placement_response(
    harness: &TestHarness,
    path: &str,
    body: Value,
    headers: &[(&str, &str)],
) -> (StatusCode, String) {
    let mut req = admin_get(path, headers);
    *req.method_mut() = Method::POST;
    req.headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    *req.body_mut() = Body::from(body.to_string());
    let response = harness.admin_router().oneshot(req).await.unwrap();
    let status = response.status();
    let body = String::from_utf8(
        to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, body)
}

async fn preview_token(harness: &TestHarness, headers: &[(&str, &str)]) -> String {
    let (status, body) = placement_response(
        harness,
        "/api/placement/preview",
        placement_request(),
        headers,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(result["recommended"], "local");
    result["review"].as_str().expect("review token").to_owned()
}

const CLI: &[(&str, &str)] = &[("X-Kaien-CLI-Token", "kaien_cli_test_token")];

#[tokio::test(flavor = "multi_thread")]
async fn placement_endpoints_require_admin_authentication() {
    let harness = TestHarness::new();
    for path in ["/api/placement/preview", "/api/placement/deploy"] {
        let (status, _) = placement_response(&harness, path, json!({}), &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_fit_preview_does_not_register_an_app() {
    let harness = TestHarness::new();
    harness.state.db.save_fleet_status(&observed()).unwrap();
    let mut request = placement_request();
    request["demand"]["memory_mb"] = json!(9999);
    let (status, body) = placement_response(&harness, "/api/placement/preview", request, CLI).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    assert!(result["recommended"].is_null());
    assert!(result["review"].is_null());
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_observation_and_replayed_review_cannot_register() {
    let harness = TestHarness::new();
    let mut status = observed();
    harness.state.db.save_fleet_status(&status).unwrap();
    let token = preview_token(&harness, CLI).await;
    status.last_attempt_at += chrono::Duration::milliseconds(1);
    status.last_contact_at = None;
    harness.state.db.save_fleet_status(&status).unwrap();

    let (code, body) = placement_response(
        &harness,
        "/api/placement/deploy",
        json!({"review":token}),
        CLI,
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(harness.state.db.list_apps().unwrap().is_empty());

    status.last_attempt_at += chrono::Duration::milliseconds(1);
    status.last_contact_at = Some(status.last_attempt_at);
    status.sample.as_mut().unwrap().observed_at = status.last_attempt_at;
    harness.state.db.save_fleet_status(&status).unwrap();
    let (code, body) = placement_response(
        &harness,
        "/api/placement/deploy",
        json!({"review":token}),
        CLI,
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn tampered_approval_fields_are_rejected_before_registration() {
    let harness = TestHarness::new();
    harness.state.db.save_fleet_status(&observed()).unwrap();
    let token = preview_token(&harness, CLI).await;
    let (code, body) = placement_response(
        &harness,
        "/api/placement/deploy",
        json!({"review":token,"host_id":"local"}),
        CLI,
    )
    .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn review_cannot_be_used_by_another_session() {
    let harness = TestHarness::new();
    harness.state.db.save_fleet_status(&observed()).unwrap();
    let first = kaien_api::auth::create_internal_session();
    let second = kaien_api::auth::create_internal_session();
    let first_header = format!("Bearer {first}");
    let second_header = format!("Bearer {second}");
    let token = preview_token(&harness, &[("Authorization", &first_header)]).await;
    let (code, body) = placement_response(
        &harness,
        "/api/placement/deploy",
        json!({"review":token}),
        &[("Authorization", &second_header)],
    )
    .await;
    assert!(
        matches!(code, StatusCode::CONFLICT | StatusCode::FORBIDDEN),
        "{code}: {body}"
    );
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn outdated_sample_cannot_authorize_deployment() {
    let harness = TestHarness::new();
    let mut status = observed();
    harness.state.db.save_fleet_status(&status).unwrap();
    let token = preview_token(&harness, CLI).await;

    status.last_attempt_at += chrono::Duration::milliseconds(1);
    status.last_contact_at = Some(status.last_attempt_at);
    status.sample.as_mut().unwrap().observed_at -= chrono::Duration::minutes(10);
    harness.state.db.save_fleet_status(&status).unwrap();

    let (code, body) = placement_response(
        &harness,
        "/api/placement/deploy",
        json!({"review": token}),
        CLI,
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{body}");
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_no_fit_review_withdraws_prior_approval() {
    let harness = TestHarness::new();
    harness.state.db.save_fleet_status(&observed()).unwrap();
    let old = preview_token(&harness, CLI).await;
    let mut request = placement_request();
    request["demand"]["architecture"] = json!("arm64");
    let (status, body) = placement_response(&harness, "/api/placement/preview", request, CLI).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(serde_json::from_str::<Value>(&body).unwrap()["review"].is_null());
    let (status, _) = placement_response(
        &harness,
        "/api/placement/deploy",
        json!({"review":old}),
        CLI,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_port_is_distinct_from_the_reviewed_tag() {
    let harness = TestHarness::new();
    harness.state.db.save_fleet_status(&observed()).unwrap();
    let mut request = placement_request();
    request["app"]["image"] = json!("registry.test:5443/team/demo:other");
    let (status, _) =
        placement_response(&harness, "/api/placement/preview", request.clone(), CLI).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    request["app"]["image"] = json!("registry.test:5443/team/demo");
    let (status, body) = placement_response(&harness, "/api/placement/preview", request, CLI).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(result["hosts"][0]["added"], 0);
    assert_eq!(result["hosts"][0]["total"], 690);
    assert!(result["hosts"][0].get("pin").is_none());
    assert!(result["hosts"][0].get("endpoint").is_none());
    assert!(harness.state.db.list_apps().unwrap().is_empty());
}
