use axum::{
    body::{to_bytes, Body},
    http::Method,
    response::Response,
};
use kaien_api::test_support::{admin_get, TestHarness};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

async fn call(h: &TestHarness, path: &str, method: Method, body: Value) -> Response {
    let mut req = admin_get(
        path,
        &[
            ("X-Kaien-CLI-Token", &h.state.config.cli_token),
            ("Content-Type", "application/json"),
        ],
    );
    *req.method_mut() = method;
    *req.body_mut() = Body::from(body.to_string());
    h.admin_router().oneshot(req).await.unwrap()
}

async fn value(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn registration_requires_explicit_supported_provisioning() {
    let h = TestHarness::new();
    for (name, template) in [
        ("legacy", json!({"type":"Redis","version":"7.2"})),
        ("invalid", json!({"type":"Postgres","version":"latest"})),
        (
            "custom",
            json!({"type":"Custom","image":"arbitrary","tag":"latest"}),
        ),
    ] {
        let registration = call(
            &h,
            "/api/services",
            Method::POST,
            json!({"name":name,"template":template}),
        )
        .await;
        assert_eq!(registration.status(), 201);
        let id = value(registration).await["id"].as_str().unwrap().to_owned();
        let base = format!("/api/services/{id}");
        let runtime = format!("{base}/runtime");
        assert_eq!(
            h.admin_router()
                .oneshot(admin_get(&runtime, &[]))
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(call(&h, &base, Method::GET, json!({})).await.status(), 200);
        assert_eq!(
            call(&h, &format!("{base}/provision"), Method::POST, json!({}))
                .await
                .status(),
            409
        );
        assert_eq!(
            value(call(&h, &runtime, Method::GET, json!({})).await).await["managed"],
            false
        );
        assert_eq!(
            call(&h, &base, Method::DELETE, json!({})).await.status(),
            204
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn operations_without_valid_arguments_never_touch_docker() {
    let h = TestHarness::new();
    let registration = call(
        &h,
        "/api/services",
        Method::POST,
        json!({"name":"cache","template":{"type":"Valkey","version":"8.0.2"}}),
    )
    .await;
    assert_eq!(registration.status(), 201);
    let id: Uuid = serde_json::from_value(value(registration).await["id"].clone()).unwrap();
    let base = format!("/api/services/{id}");
    let mut req = admin_get(
        &format!("{base}/provision"),
        &[("Content-Type", "application/json")],
    );
    *req.method_mut() = Method::POST;
    *req.body_mut() = Body::from("{}");
    assert_eq!(h.admin_router().oneshot(req).await.unwrap().status(), 401);
    for action in [
        "attach",
        "detach",
        "restore",
        "upgrade",
        "rotate",
        "health",
        "backup",
        "deprovision",
        "unrecognized",
    ] {
        assert_eq!(
            call(&h, &format!("{base}/{action}"), Method::POST, json!({}))
                .await
                .status(),
            409
        );
    }
    assert_eq!(
        call(
            &h,
            &format!("{base}/provision"),
            Method::POST,
            json!({"image":"not-allowed"})
        )
        .await
        .status(),
        422
    );
    assert!(!h.state.db.service_runtime(id).unwrap().managed);
    let ciphertext = kaien_state::crypto::encrypt_secret(&"a".repeat(64), &[9; 32]).unwrap();
    h.state
        .db
        .manage_service(id, &ciphertext, "test", false)
        .unwrap();
    assert_eq!(
        call(&h, &base, Method::DELETE, json!({})).await.status(),
        409
    );
    let data = value(call(&h, &format!("{base}/runtime"), Method::GET, json!({})).await).await;
    assert_eq!(data["managed"], true);
    assert!(!data.to_string().contains(&ciphertext));
}
