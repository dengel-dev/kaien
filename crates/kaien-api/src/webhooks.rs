use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use hmac::{Hmac, Mac};
use kaien_state::models::DeployTrigger;
use serde::Deserialize;
use sha2::Sha256;

use crate::state::AppState;

type HmacSha256 = Hmac<Sha256>;

// ── Gitea / Forgejo ───────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct GiteaWebhook {
    pub r#ref: String,
    pub after: String,
    pub pusher: GiteaPusher,
    pub repository: GiteaRepo,
}

#[derive(Deserialize)]
pub struct GiteaPusher {
    pub login: String,
}

#[derive(Deserialize)]
pub struct GiteaRepo {
    pub clone_url: String,
}

pub async fn gitea_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let signature = headers
        .get("X-Gitea-Signature")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let payload: GiteaWebhook = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };

    let branch = payload
        .r#ref
        .strip_prefix("refs/heads/")
        .unwrap_or("")
        .to_string();
    let repo_url = payload.repository.clone_url.clone();

    let apps = match state.db.find_apps_by_git_source(&repo_url, &branch) {
        Ok(a) => a,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    for app in apps {
        let mut mac = match HmacSha256::new_from_slice(app.deploy_token.as_bytes()) {
            Ok(m) => m,
            Err(_) => continue,
        };
        mac.update(&body);
        let expected_signature = hex::encode(mac.finalize().into_bytes());

        if !constant_time_eq(signature, &expected_signature) {
            continue;
        }

        if app.auto_deploy {
            let config = (*state.config).clone();
            let docker = state.docker.clone();
            let proxy = state.proxy.clone();
            let db = state.db.clone();
            let commit = payload.after.clone();
            let author = payload.pusher.login.clone();

            tokio::spawn(async move {
                if let Err(e) = kaien_orchestrator::deploy(
                    &app,
                    &docker,
                    &proxy,
                    &db,
                    DeployTrigger::Webhook {
                        provider: kaien_state::models::WebhookProvider::Gitea,
                        commit,
                        author,
                    },
                    &config,
                )
                .await
                {
                    tracing::error!("Webhook auto-deploy failed for {}: {}", app.name, e);
                }
            });
        }
    }

    StatusCode::OK.into_response()
}

// ── GitHub ────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct GitHubWebhook {
    pub r#ref: String,
    pub after: String,
    pub sender: GitHubSender,
    pub repository: GitHubRepo,
}

#[derive(Deserialize)]
pub struct GitHubSender {
    pub login: String,
}

#[derive(Deserialize)]
pub struct GitHubRepo {
    pub clone_url: String,
}

pub async fn github_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let signature = headers
        .get("X-Hub-Signature-256")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("sha256="))
        .unwrap_or("");

    let payload: GitHubWebhook = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };

    let branch = payload
        .r#ref
        .strip_prefix("refs/heads/")
        .unwrap_or("")
        .to_string();
    let apps = match state
        .db
        .find_apps_by_git_source(&payload.repository.clone_url, &branch)
    {
        Ok(a) => a,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    for app in apps {
        let mut mac = match HmacSha256::new_from_slice(app.deploy_token.as_bytes()) {
            Ok(m) => m,
            Err(_) => continue,
        };
        mac.update(&body);
        let expected_signature = hex::encode(mac.finalize().into_bytes());

        if !constant_time_eq(signature, &expected_signature) {
            continue;
        }

        if app.auto_deploy {
            let config = (*state.config).clone();
            let docker = state.docker.clone();
            let proxy = state.proxy.clone();
            let db = state.db.clone();
            let commit = payload.after.clone();
            let author = payload.sender.login.clone();

            tokio::spawn(async move {
                let _ = kaien_orchestrator::deploy(
                    &app,
                    &docker,
                    &proxy,
                    &db,
                    DeployTrigger::Webhook {
                        provider: kaien_state::models::WebhookProvider::GitHub,
                        commit,
                        author,
                    },
                    &config,
                )
                .await;
            });
        }
    }

    StatusCode::OK.into_response()
}

// ── Direct deploy webhook (for GitHub Actions / CI) ──────────────────────────

/// `POST /webhooks/deploy/:id`
///
/// Authenticate with `Authorization: Bearer <deploy_token>`.
/// The deploy token is shown in the Kaien UI under each app's settings.
///
/// Example GitHub Actions step:
/// ```yaml
/// - name: Deploy via Kaien
///   run: |
///     curl -sf -X POST https://your-server/webhooks/deploy/${{ secrets.KAIEN_APP_ID }} \
///       -H "Authorization: Bearer ${{ secrets.KAIEN_DEPLOY_TOKEN }}"
/// ```
pub async fn deploy_webhook(
    Path(id): Path<uuid::Uuid>,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    // Extract Bearer token
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");

    if provided.is_empty() {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    // Look up the app
    let app = match state.db.get_app(id) {
        Ok(Some(a)) => a,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    // Constant-time comparison to avoid timing attacks
    if !constant_time_eq(provided, &app.deploy_token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    // Fire the deploy in the background
    let config = (*state.config).clone();
    let docker = state.docker.clone();
    let proxy = state.proxy.clone();
    let db = state.db.clone();

    tokio::spawn(async move {
        if let Err(e) =
            kaien_orchestrator::deploy(&app, &docker, &proxy, &db, DeployTrigger::Api, &config)
                .await
        {
            tracing::error!("CI deploy failed for app {}: {}", id, e);
        }
    });

    (StatusCode::ACCEPTED, "deploying").into_response()
}

/// Constant-time string comparison to prevent timing attacks on token comparison.
fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

// ── GitLab ────────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct GitLabWebhook {
    pub r#ref: String,
    pub after: String,
    pub user_username: String,
    pub project: GitLabProject,
}

#[derive(Deserialize)]
pub struct GitLabProject {
    pub git_http_url: String,
}

pub async fn gitlab_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let token = headers
        .get("X-Gitlab-Token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let payload: GitLabWebhook = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };

    let branch = payload
        .r#ref
        .strip_prefix("refs/heads/")
        .unwrap_or("")
        .to_string();

    let apps = match state
        .db
        .find_apps_by_git_source(&payload.project.git_http_url, &branch)
    {
        Ok(a) => a,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    for app in apps {
        if !constant_time_eq(token, &app.deploy_token) {
            continue;
        }

        if app.auto_deploy {
            let config = (*state.config).clone();
            let docker = state.docker.clone();
            let proxy = state.proxy.clone();
            let db = state.db.clone();
            let commit = payload.after.clone();
            let author = payload.user_username.clone();

            tokio::spawn(async move {
                let _ = kaien_orchestrator::deploy(
                    &app,
                    &docker,
                    &proxy,
                    &db,
                    DeployTrigger::Webhook {
                        provider: kaien_state::models::WebhookProvider::GitLab,
                        commit,
                        author,
                    },
                    &config,
                )
                .await;
            });
        }
    }

    StatusCode::OK.into_response()
}

// ── ACME HTTP-01 challenge ────────────────────────────────────────────────────

pub async fn acme_challenge(Path(token): Path<String>) -> impl IntoResponse {
    use kaien_tls::CHALLENGE_STORE;
    match CHALLENGE_STORE.get(&token) {
        Some(key_auth) => (StatusCode::OK, key_auth.clone()).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

// ── Auth ──────────────────────────────────────────────────────────────────────

// The local proxy replaces X-Forwarded-For with exactly one peer address.
// Direct clients and malformed forwarding data must not choose a login bucket.
fn login_address(peer: std::net::IpAddr, headers: &axum::http::HeaderMap) -> std::net::IpAddr {
    let peer = peer.to_canonical();
    if !peer.is_loopback() {
        return peer;
    }
    let mut supplied = headers.get_all("x-forwarded-for").iter();
    let address = supplied
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<std::net::IpAddr>().ok());
    match (address, supplied.next()) {
        (Some(ip), None) => ip.to_canonical(),
        _ => peer,
    }
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub password: String,
}

pub async fn login(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(addr): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
    Json(req): Json<LoginRequest>,
) -> impl IntoResponse {
    let ip = login_address(addr.ip(), &headers).to_string();

    match crate::auth::login(&req.password, &state.config.admin_password_hash, &ip).await {
        Some(token) => {
            let cookie = format!(
                "kaien_session={}; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age=86400",
                token
            );
            let mut response =
                (StatusCode::OK, Json(serde_json::json!({ "status": "ok" }))).into_response();
            response.headers_mut().insert(
                axum::http::header::SET_COOKIE,
                axum::http::HeaderValue::from_str(&cookie).unwrap(),
            );
            response
        }
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

#[cfg(test)]
mod login_tests {
    use super::login_address;
    use axum::http::HeaderMap;
    use std::net::IpAddr;

    #[test]
    fn only_a_single_address_from_the_local_proxy_can_select_a_login_bucket() {
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let other: IpAddr = "192.0.2.10".parse().unwrap();
        let actual: IpAddr = "192.0.2.11".parse().unwrap();
        let mut headers = HeaderMap::new();
        assert_eq!(login_address(local, &headers), local);
        for value in ["192.0.2.11", "::ffff:192.0.2.11"] {
            headers.insert("x-forwarded-for", value.parse().unwrap());
            assert_eq!(login_address(local, &headers), actual);
            assert_eq!(login_address(other, &headers), other);
        }
        headers.append("x-forwarded-for", "192.0.2.13".parse().unwrap());
        assert_eq!(login_address(local, &headers), local);
        for invalid in ["", "not-an-address", "192.0.2.11, 192.0.2.12"] {
            headers.insert("x-forwarded-for", invalid.parse().unwrap());
            assert_eq!(login_address(local, &headers), local);
        }
    }
}
