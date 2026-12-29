use axum::{
    middleware,
    routing::{delete, get, patch, post},
    Router,
};

use crate::{
    auth::auth_middleware,
    handlers::{
        apps, architecture, cloudflare_preview, job_management, jobs, maintenance, previews,
        projects, servers, services, system,
    },
    state::AppState,
    webhooks,
};

pub fn admin_router(state: AppState) -> Router {
    Router::new()
        // ── Auth ───────────────────────────────────────────────────────────
        .route("/api/auth/login", post(webhooks::login))
        // ── Apps ───────────────────────────────────────────────────────────
        .route("/api/score/preview",post(projects::preview))
        .route("/api/previews",get(previews::list).post(previews::post))
        .route("/api/previews/live/:source",get(previews::live))
        .route("/api/previews/:id/events",get(previews::events))
        .route("/api/previews/:id/browse",post(previews::web::launch))
        .route("/api/previews/:id/open",get(previews::open))
        .route("/api/cloudflare-preview", get(cloudflare_preview::status).post(cloudflare_preview::deploy))
        .route("/api/cloudflare-preview/remove", post(cloudflare_preview::remove))
        .route("/api/jobs",get(jobs::list).post(jobs::plan))
        .route("/api/jobs/:id",get(jobs::status))
        .route("/api/jobs/:id/start",post(jobs::start))
        .route("/api/jobs/:id/stop",post(jobs::stop))
        .route("/api/job-secrets/:job",get(job_management::secrets))
        .route("/api/job-secrets/:job/:name",post(job_management::set_secret).delete(job_management::delete_secret))
        .route("/api/job-schedules",get(job_management::schedules).post(job_management::create_schedule))
        .route("/api/job-schedules/:id",get(job_management::schedule))
        .route("/api/job-schedules/:id/enable",post(job_management::enable_schedule))
        .route("/api/job-workers",get(job_management::workers).post(job_management::create_worker))
        .route("/api/job-workers/:id",get(job_management::worker))
        .route("/api/job-workers/:id/enable",post(job_management::enable_worker))
        .route("/api/job-workers/:id/update",post(job_management::update_worker))
        .route("/api/job-workers/:id/rollback",post(job_management::rollback_worker))
        .route("/api/projects/connection",get(projects::connection::show))
        .route("/api/projects/publication/:name",get(projects::queue::publication::show).post(projects::queue::publication::update))
        .route("/api/projects/sources",get(projects::queue::list))
        .route("/api/projects/plan",post(projects::queue::review))
        .route("/api/projects/apply",post(projects::queue::submit))
        .route("/api/projects/jobs/:id",get(projects::queue::poll))
        .route("/api/projects/current/:name",get(projects::current))
        .route("/api/projects/:name",get(projects::current))
        .route("/api/projects",post(projects::launch))
        .route("/api/placement/preview", post(crate::handlers::placement::preview))
        .route("/api/placement/deploy", post(crate::handlers::placement::deploy))
        .route("/api/apps", get(apps::list_apps).post(apps::create_app))
        .route("/api/apps/:id", get(apps::get_app).delete(apps::delete_app))
        .route(
            "/api/apps/:id/routing",
            patch(apps::sync_app_routing),
        )
        .route(
            "/api/apps/:id/volumes",
            patch(apps::sync_app_volumes),
        )
        .route("/api/apps/:id/deploy-token", get(apps::get_deploy_token))
        .route("/api/apps/:id/config", get(apps::get_app_config))
        .route("/api/drift", get(crate::handlers::drift::list))
        .route("/api/apps/:id/drift", get(crate::handlers::drift::get))
        .route("/api/apps/:id/deploy", post(apps::trigger_deploy))
        .route("/api/apps/:id/recovery/prepare", post(maintenance::prepare_recovery))
        .route("/api/apps/:id/recovery/:plan_id/apply", post(maintenance::apply_recovery))
        .route("/api/apps/:id/stop", post(apps::stop_app))
        .route("/api/apps/:id/restart", post(apps::restart_app))
        .route("/api/apps/:id/logs", get(apps::stream_logs))
        .route("/api/apps/:id/deployments", get(apps::list_deployments))
        .route("/api/apps/:id/deployments/:deploy_id", get(apps::get_deployment))
        .route("/api/apps/:id/receipts", get(apps::list_receipts))
        .route("/api/apps/:id/receipts/:receipt_id/verify", get(apps::verify_receipt))
        .route("/api/apps/:id/rollback", post(apps::rollback_app))
        .route("/api/apps/:id/env", get(apps::list_env).post(apps::set_env))
        .route("/api/apps/:id/env/:key", delete(apps::delete_env))
        // ── Services ───────────────────────────────────────────────────────
        .route(
            "/api/services",
            get(services::list_services).post(services::create_service),
        )
        .route(
            "/api/services/:id",
            get(services::get_service).delete(services::delete_service),
        )
        .route("/api/services/:id/runtime", get(services::runtime))
        .route("/api/services/:id/:action", post(services::action))
        // ── System ─────────────────────────────────────────────────────────
        .route("/api/system/stats", get(system::system_stats))
        .route("/api/system/health", get(system::health))
        .route("/api/system/config", get(system::config))
        .route("/api/system/routes", get(system::routes))
        .route("/api/system/routes/reload", post(system::reload_routes))
        // ── Architecture ───────────────────────────────────────────────────
        .route("/api/architecture", get(architecture::get_architecture))
        .route("/api/architecture/stream", get(architecture::stream_metrics))
        // ── Servers ────────────────────────────────────────────────────────
        .route(
            "/api/servers",
            get(servers::list_servers).post(servers::create_server),
        )
        .route(
            "/api/servers/:id",
            get(servers::get_server).delete(servers::delete_server),
        )
        .route("/api/fleet", get(crate::handlers::fleet_overview::get_fleet))
        .route("/api/servers/:id/ping", post(servers::ping_server))
        .route("/api/servers/:id/maintenance", post(maintenance::set_maintenance))
        .route("/api/servers/:id/metrics/history", get(servers::get_server_metrics))
        // ── Webhooks ───────────────────────────────────────────────────────
        .route("/webhooks/projects/:name",post(projects::queue::push::receive))
        .route("/webhooks/previews/github/:name", post(previews::github_event))
        .route("/webhooks/github", post(webhooks::github_webhook))
        .route("/webhooks/gitea", post(webhooks::gitea_webhook))
        .route("/webhooks/gitlab", post(webhooks::gitlab_webhook))
        .route("/.well-known/acme-challenge/:token", get(webhooks::acme_challenge))
        // ── Embedded SvelteKit UI ──────────────────────────────────────────
        .route("/", get(kaien_ui::serve_ui))
        .route("/favicon.svg", get(kaien_ui::serve_static))
        .route("/dengel-logo.png", get(kaien_ui::serve_static))
        .route("/_app/*path", get(kaien_ui::serve_static))
        .route("/assets/*path", get(kaien_ui::serve_static))
        .fallback(kaien_ui::serve_ui)
        // ── Security Headers ───────────────────────────────────────────────
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::X_FRAME_OPTIONS,
            axum::http::HeaderValue::from_static("DENY"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::X_CONTENT_TYPE_OPTIONS,
            axum::http::HeaderValue::from_static("nosniff"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::CONTENT_SECURITY_POLICY,
            axum::http::HeaderValue::from_static("default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws: wss:; object-src 'none'; base-uri 'self'; frame-ancestors 'none'; form-action 'self';"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::STRICT_TRANSPORT_SECURITY,
            axum::http::HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        ))
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            axum::http::header::REFERRER_POLICY,
            axum::http::HeaderValue::from_static("strict-origin-when-cross-origin"),
        ))
        .layer(middleware::from_fn(no_store_api_responses))
        // ── Auth middleware ────────────────────────────────────────────────
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .with_state(state.clone())
        // Routes below bypass auth middleware — they carry their own token auth
        .route("/webhooks/deploy/:id", post(webhooks::deploy_webhook))
        .with_state(state)
}

/// Prevent credentials and decrypted configuration returned by authenticated
/// endpoints from being retained in browser or intermediary caches. Static UI
/// assets remain cacheable.
async fn no_store_api_responses(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let sensitive =
        request.uri().path().starts_with("/api/") || request.uri().path().starts_with("/webhooks/");
    let mut response = next.run(request).await;
    if sensitive {
        response.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        response.headers_mut().insert(
            axum::http::header::PRAGMA,
            axum::http::HeaderValue::from_static("no-cache"),
        );
    }
    response
}

/// Public HTTP router — only ACME challenges + HTTP→HTTPS redirect.
/// Binds to port 80. Let's Encrypt hits this for HTTP-01 challenges.
pub fn public_http_router(trusted_proxies: Vec<std::net::IpAddr>) -> axum::Router {
    axum::Router::new()
        .route(
            "/.well-known/acme-challenge/:token",
            axum::routing::get(webhooks::acme_challenge),
        )
        .fallback(redirect_to_https)
        .with_state(trusted_proxies)
}

async fn redirect_to_https(
    axum::extract::State(trusted): axum::extract::State<Vec<std::net::IpAddr>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    req: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    let host = req
        .headers()
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost");

    // Only a configured TLS terminator can signal a redirect loop. This
    // listener serves challenges and redirects, never the application itself.
    if trusted.contains(&peer.ip())
        && req
            .headers()
            .get("x-forwarded-proto")
            .is_some_and(|v| v == "https")
    {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            "Received HTTPS forwarding on the HTTP redirect listener. Check proxy configuration.",
        )
            .into_response();
    }

    let path = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or("/");
    let redirect = format!("https://{}{}", host, path);
    axum::response::Redirect::permanent(&redirect).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::{ConnectInfo, Request, State},
        http::{header::LOCATION, StatusCode},
    };

    #[tokio::test]
    async fn only_a_trusted_peer_can_signal_a_tls_redirect_loop() {
        let proxy = "192.0.2.1:8080".parse::<std::net::SocketAddr>().unwrap();
        let other = "192.0.2.2:8080".parse().unwrap();
        for (peer, proto, expected) in [
            (proxy, "https", StatusCode::BAD_REQUEST),
            (proxy, "http", StatusCode::PERMANENT_REDIRECT),
            (other, "https", StatusCode::PERMANENT_REDIRECT),
        ] {
            let req = Request::builder()
                .uri("/check?q=1")
                .header("host", "app.test")
                .header("x-forwarded-proto", proto)
                .header("x-forwarded-for", proxy.ip().to_string())
                .body(axum::body::Body::empty())
                .unwrap();
            let response = redirect_to_https(State(vec![proxy.ip()]), ConnectInfo(peer), req).await;
            assert_eq!(response.status(), expected);
            if expected.is_redirection() {
                assert_eq!(response.headers()[LOCATION], "https://app.test/check?q=1");
            } else {
                assert!(!response.headers().contains_key(LOCATION));
            }
        }
    }
}
