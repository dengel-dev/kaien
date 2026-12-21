use crate::state::AppState;
use axum::{extract::State, http::StatusCode, response::IntoResponse, Json};
use serde_json::json;

pub async fn health() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") })),
    )
}

pub async fn system_stats(State(state): State<AppState>) -> impl IntoResponse {
    // Collect basic system stats via bollard
    let info = state.docker.info().await.unwrap_or_default();

    (
        StatusCode::OK,
        Json(json!({
            "docker": {
                "containers_running": info.containers_running.unwrap_or(0),
                "containers_total": info.containers.unwrap_or(0),
                "images": info.images.unwrap_or(0),
            },
            "version": env!("CARGO_PKG_VERSION"),
        })),
    )
}

pub async fn config(State(state): State<AppState>) -> impl IntoResponse {
    let mcp_port = 7800; // Hardcoded in main.rs
    let domain = state.config.domain.clone();
    let mcp_url = format!("https://{}:{}/mcp/sse", domain, mcp_port);

    (
        StatusCode::OK,
        Json(json!({
            "mcp_enabled": true,
            "mcp_port": mcp_port,
            "mcp_url": mcp_url,
            "mcp_agent_count": state.config.agents.len(),
            "kaien_version": env!("CARGO_PKG_VERSION"),
            "domain": domain,
        })),
    )
}

/// The live routing table. `ProxyHandle` keys are exactly what the proxy
/// matches on, so a domain or `host/prefix` that is missing here is not
/// routed, whatever `kaien.db` says.
pub async fn routes(State(state): State<AppState>) -> impl IntoResponse {
    let routes = state.proxy.routes.read().await;
    let table: serde_json::Map<String, serde_json::Value> = routes
        .iter()
        .map(|(domain, addr)| (domain.clone(), json!(addr.to_string())))
        .collect();
    (
        StatusCode::OK,
        Json(json!({ "routes": table, "proxy": state.proxy.proxy_metrics() })),
    )
}

/// Re-register every `Running` app's routes from the state store, without a
/// restart. See `kaien_orchestrator::reload_routes` for what it does and,
/// just as importantly, what it refuses to do (remove anything).
pub async fn reload_routes(State(state): State<AppState>) -> impl IntoResponse {
    match kaien_orchestrator::reload_routes_with_config(
        &state.db,
        &state.docker,
        &state.proxy,
        &state.config,
    )
    .await
    {
        Ok(report) => (StatusCode::OK, Json(report.to_json())),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": format!("{e:#}") })),
        ),
    }
}

#[cfg(test)]
#[tokio::test]
async fn proxy_counters_require_admin_auth_and_have_no_route_labels() {
    use crate::test_support::{admin_get, status_of, TestHarness};
    use tower::ServiceExt;
    let harness = TestHarness::new();
    let path = "/api/system/routes";
    harness
        .state
        .proxy
        .add_route("example.test".into(), "127.0.0.1:8081".parse().unwrap())
        .await;
    assert_eq!(
        status_of(harness.admin_router(), admin_get(path, &[])).await,
        401
    );
    let response = harness
        .admin_router()
        .oneshot(admin_get(
            path,
            &[("X-Kaien-CLI-Token", &harness.state.config.cli_token)],
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    let report: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(report["routes"]["example.test"], "127.0.0.1:8081");
    assert_eq!(report["proxy"], harness.state.proxy.proxy_metrics());
    assert_eq!(report["proxy"]["available"], false);
    assert_eq!(
        report["proxy"]["mean_upstream_header_ms"],
        serde_json::Value::Null
    );
    assert!(!report["proxy"].to_string().contains("example.test"));
}
