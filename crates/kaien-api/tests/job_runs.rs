use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use kaien_api::test_support::TestHarness;
use kaien_state::jobs::{JobRun, JobStatus};
use serde_json::{json, Value};
use tower::ServiceExt;

fn spec() -> Value {
    json!({
        "name": "fixture-agent",
        "image": format!("registry.example/agent@sha256:{}", "a".repeat(64)),
        "command": ["/bin/agent", "fixture"],
        "limits": {"memory_mb": 128, "cpu_millis": 250, "pids": 32},
        "timeout_secs": 30
    })
}

async fn request(
    harness: &TestHarness,
    method: &str,
    path: &str,
    body: Value,
    auth: bool,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Content-Type", "application/json");
    if auth {
        builder = builder.header("X-Kaien-CLI-Token", "kaien_cli_test_token");
    }
    let response = harness
        .admin_router()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, bytes.to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn job_planning_requires_auth_and_never_touches_docker() {
    let h = TestHarness::new();
    let (status, _) = request(&h, "POST", "/api/jobs", spec(), false).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mut mutable = spec();
    mutable["image"] = "registry.example/agent:latest".into();
    let (status, _) = request(&h, "POST", "/api/jobs", mutable, true).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = request(&h, "POST", "/api/jobs", spec(), true).await;
    assert_eq!(status, StatusCode::CREATED);
    let plan: JobRun = serde_json::from_slice(&body).unwrap();
    assert_eq!(plan.status, JobStatus::Planned);
    assert!(plan.container_id.is_none());
    let path = format!("/api/jobs/{}", plan.id);
    let (status, _) = request(
        &h,
        "POST",
        &format!("{path}/start"),
        json!({"confirm": false}),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = request(&h, "POST", &format!("{path}/stop"), json!({}), true).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, body) = request(&h, "GET", &path, json!({}), true).await;
    assert_eq!(status, StatusCode::OK);
    let stored: JobRun = serde_json::from_slice(&body).unwrap();
    assert_eq!(stored.spec, plan.spec);
    assert_eq!(stored.status, JobStatus::Planned);
    let (status, body) = request(&h, "GET", "/api/jobs", json!({}), true).await;
    assert_eq!(status, StatusCode::OK);
    let runs: Vec<JobRun> = serde_json::from_slice(&body).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, plan.id);
}

#[tokio::test(flavor = "multi_thread")]
async fn unsupported_permissions_are_never_silently_granted() {
    let h = TestHarness::new();
    for (field, value) in [
        ("secrets", json!(["MODEL_API_KEY"])),
        ("volumes", json!([{"name":"work","mount_path":"/work"}])),
    ] {
        let mut job = spec();
        job[field] = value;
        let (status, body) = request(&h, "POST", "/api/jobs", job, true).await;
        assert_eq!(status, StatusCode::CREATED);
        let plan: JobRun = serde_json::from_slice(&body).unwrap();
        let path = format!("/api/jobs/{}", plan.id);
        let (status, _) = request(
            &h,
            "POST",
            &format!("{path}/start"),
            json!({"confirm": true}),
            true,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (_, body) = request(&h, "GET", &path, json!({}), true).await;
        let stored: JobRun = serde_json::from_slice(&body).unwrap();
        assert_eq!(stored.status, JobStatus::Planned);
        assert_eq!(stored.spec, plan.spec);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unavailable_docker_cannot_be_reported_as_a_successful_job() {
    let h = TestHarness::new();
    let (_, body) = request(&h, "POST", "/api/jobs", spec(), true).await;
    let plan: JobRun = serde_json::from_slice(&body).unwrap();
    let path = format!("/api/jobs/{}", plan.id);
    let (status, body) = request(
        &h,
        "POST",
        &format!("{path}/start"),
        json!({"confirm": true}),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let result: JobRun = serde_json::from_slice(&body).unwrap();
    assert_eq!(result.status, JobStatus::Failed);
    assert!(result.exit_code.is_none());
    assert!(result.container_id.is_none());
    let (status, _) = request(
        &h,
        "POST",
        &format!("{path}/start"),
        json!({"confirm": true}),
        true,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}
