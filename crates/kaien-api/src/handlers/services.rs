use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use kaien_state::models::{AppStatus, Service, ServiceTemplate};
use serde::Deserialize;
use uuid::Uuid;

use crate::state::AppState;

pub async fn list_services(State(state): State<AppState>) -> impl IntoResponse {
    match state.db.list_services() {
        Ok(services) => (StatusCode::OK, Json(serde_json::json!(services))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
pub struct CreateServiceRequest {
    pub name: String,
    pub template: ServiceTemplate,
}

pub async fn create_service(
    State(state): State<AppState>,
    Json(req): Json<CreateServiceRequest>,
) -> impl IntoResponse {
    match register(&state, req) {
        Ok(service) => (StatusCode::CREATED, Json(service)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

pub fn register(state: &AppState, req: CreateServiceRequest) -> anyhow::Result<Service> {
    anyhow::ensure!(
        (1..=63).contains(&req.name.len())
            && req
                .name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)),
        "invalid service name"
    );
    let service = Service {
        id: Uuid::new_v4(),
        name: req.name.clone(),
        template: req.template,
        volume: Some(format!("kaien-vol-{}", req.name)),
        status: AppStatus::Idle,
        created_at: Utc::now(),
    };

    state.db.create_service(&service)?;
    Ok(service)
}

pub async fn get_service(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    match state.db.get_service(id) {
        Ok(Some(s)) => (StatusCode::OK, Json(serde_json::json!(s))).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn delete_service(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let _guard = kaien_orchestrator::services::lock_service(id).await;
    match state.db.service_runtime(id) {
        Ok(runtime) if runtime.managed => {
            return (
                StatusCode::CONFLICT,
                "managed data retained, detach applications and deprovision instead",
            )
                .into_response()
        }
        Ok(_) => {}
        Err(_) => return StatusCode::NOT_FOUND.into_response(),
    }
    match state.db.delete_service(id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn runtime(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    match state.db.service_runtime(id) {
        Ok(runtime) => Json(runtime).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn action(
    Path((id, action)): Path<(Uuid, String)>,
    State(state): State<AppState>,
    Json(req): Json<kaien_orchestrator::services::ServiceRequest>,
) -> impl IntoResponse {
    match state.db.get_service(id) {
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        Ok(Some(_)) => {}
    }
    // Complete once accepted, even when the HTTP client disconnects during
    // a slow pull or restore. The operation retains the per-service lock.
    let task = tokio::spawn(async move {
        kaien_orchestrator::services::execute(&state.db, &state.config, id, &action, req).await
    });
    match task.await {
        Ok(Ok(runtime)) => Json(runtime).into_response(),
        Ok(Err(err)) => (StatusCode::CONFLICT, err.to_string()).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
