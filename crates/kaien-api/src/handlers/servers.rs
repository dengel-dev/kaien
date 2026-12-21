use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use kaien_state::models::{Server, ServerStatus};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Deserialize)]
pub struct CreateServerRequest {
    pub name: String,
    #[serde(default)]
    pub hostname: Option<String>,
    pub agent_url: String,
    pub agent_token: String,
}

/// Public server representation. The bearer token is never serialized back to
/// browsers or MCP clients after creation.
#[derive(Serialize)]
pub struct ServerResponse {
    pub id: Uuid,
    pub name: String,
    pub hostname: String,
    pub agent_url: String,
    pub status: ServerStatus,
    pub last_seen: Option<chrono::DateTime<Utc>>,
    pub created_at: chrono::DateTime<Utc>,
}

impl From<Server> for ServerResponse {
    fn from(server: Server) -> Self {
        Self {
            id: server.id,
            name: server.name,
            hostname: server.hostname,
            agent_url: server.agent_url,
            status: server.status,
            last_seen: server.last_seen,
            created_at: server.created_at,
        }
    }
}

pub async fn list_servers(State(state): State<AppState>) -> impl IntoResponse {
    match state.db.list_servers() {
        Ok(servers) => Json(
            servers
                .into_iter()
                .map(ServerResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn create_server(
    State(state): State<AppState>,
    Json(req): Json<CreateServerRequest>,
) -> impl IntoResponse {
    let url = match reqwest::Url::parse(&req.agent_url) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                "Agent URL must be an absolute HTTP(S) URL",
            )
                .into_response()
        }
    };
    let url_host = match url.host_str() {
        Some(host) => host.to_string(),
        None => {
            return (StatusCode::BAD_REQUEST, "Agent URL must contain a hostname").into_response()
        }
    };
    if url.username() != ""
        || url.password().is_some()
        || !matches!(url.path(), "" | "/")
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return (
            StatusCode::BAD_REQUEST,
            "Agent URL must be an origin without credentials, path, query, or fragment",
        )
            .into_response();
    }
    let is_loopback = url_host == "localhost"
        || url_host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if url.scheme() != "https" && !is_loopback {
        return (
            StatusCode::BAD_REQUEST,
            "Remote agents must use HTTPS; plaintext HTTP is allowed only on loopback",
        )
            .into_response();
    }
    if req.agent_token.len() < 32 {
        return (
            StatusCode::BAD_REQUEST,
            "Agent token must be at least 32 characters",
        )
            .into_response();
    }

    let encryption_key =
        match kaien_state::crypto::decode_encryption_key(&state.config.encryption_key) {
            Ok(key) => key,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Invalid instance encryption key",
                )
                    .into_response()
            }
        };
    let encrypted_token =
        match kaien_state::crypto::encrypt_secret(&req.agent_token, &encryption_key) {
            Ok(token) => token,
            Err(_) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to protect agent token",
                )
                    .into_response()
            }
        };

    let server = Server {
        id: Uuid::new_v4(),
        name: req.name,
        hostname: req
            .hostname
            .filter(|h| !h.trim().is_empty())
            .unwrap_or(url_host),
        agent_url: url.to_string().trim_end_matches('/').to_string(),
        agent_token: encrypted_token,
        status: ServerStatus::Unknown,
        last_seen: None,
        created_at: Utc::now(),
    };

    match state.db.add_server(&server) {
        Ok(_) => Json(ServerResponse::from(server)).into_response(),
        Err(e) => {
            let msg = e.to_string();
            if msg.contains("duplicate agent URL") {
                (StatusCode::CONFLICT, "Agent URL is already registered").into_response()
            } else if msg.contains("UNIQUE constraint failed") {
                (StatusCode::CONFLICT, "Server name must be unique").into_response()
            } else {
                (StatusCode::INTERNAL_SERVER_ERROR, "Failed to create server").into_response()
            }
        }
    }
}

pub async fn get_server(State(state): State<AppState>, Path(id): Path<Uuid>) -> impl IntoResponse {
    match state.db.get_server(id) {
        Ok(Some(server)) => Json(ServerResponse::from(server)).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn delete_server(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    match state.db.delete_server(id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => match state.db.get_server(id) {
            Ok(None) => StatusCode::NO_CONTENT.into_response(),
            Ok(Some(_)) => {
                (StatusCode::CONFLICT, "Server still has registered apps").into_response()
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn get_server_metrics(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    match state.db.get_metrics_history(&id) {
        Ok(metrics) => Json(metrics).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Probe the registered agent without changing the health monitor's alert state.
pub async fn ping_server(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, &'static str)> {
    let server = state
        .db
        .get_server(id)
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Server lookup failed"))?
        .ok_or((StatusCode::NOT_FOUND, "Unknown server"))?;
    let client = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)
        .and_then(|key| kaien_state::crypto::decrypt_secret(&server.agent_token, &key))
        .and_then(|token| kaien_agent_client::AgentClient::new(server.agent_url, token))
        .map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Invalid agent configuration",
            )
        })?;
    let start = std::time::Instant::now();
    let pin = state.db.agent_key(id).map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Server trust lookup failed",
        )
    })?;
    let request = kaien_state::fleet::FleetObservationRequest {
        server_id: id,
        nonce: Uuid::new_v4(),
    };
    let identity = match client.observe(&request).await {
        Ok(Some(signed)) => {
            signed
                .verify(&request, pin.as_deref().unwrap_or(&signed.key_id))
                .map_err(|_| {
                    (
                        StatusCode::CONFLICT,
                        "Agent signing identity does not match",
                    )
                })?;
            if pin.is_some() {
                "verified"
            } else {
                "unpinned"
            }
        }
        Ok(None) => match client.check_health().await {
            Ok(health) if health.ok => "legacy",
            _ => return Err((StatusCode::BAD_GATEWAY, "Agent health check failed")),
        },
        Err(_) => return Err((StatusCode::BAD_GATEWAY, "Agent observation failed")),
    };
    Ok(Json(
        serde_json::json!({"ok": true, "latency_ms": start.elapsed().as_millis(), "identity": identity}),
    ))
}
