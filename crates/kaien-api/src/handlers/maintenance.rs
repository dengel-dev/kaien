//! Operator-reviewed fleet maintenance and re-registration of an immutable app
//! after the operator has fenced its former host or all of its containers.
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use kaien_agent_client::{AgentClient, AppFenceProbe};
use kaien_state::{
    app_fence::AppFenceRequest, fleet::FleetObservationRequest, maintenance::FleetRecoveryPlan,
};
use serde::Deserialize;
use uuid::Uuid;

type Error = (StatusCode, String);

fn conflict(error: anyhow::Error) -> Error {
    (StatusCode::CONFLICT, error.to_string())
}

#[derive(Deserialize)]
pub struct MaintenanceRequest {
    enabled: bool,
    confirm: bool,
}

pub async fn set_maintenance(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(request): Json<MaintenanceRequest>,
) -> Result<Json<serde_json::Value>, Error> {
    if !request.confirm {
        return Err((
            StatusCode::BAD_REQUEST,
            "Confirm the maintenance change".into(),
        ));
    }
    state
        .db
        .set_server_maintenance(id, request.enabled)
        .map_err(conflict)?;
    Ok(Json(serde_json::json!({"maintenance": request.enabled})))
}

#[derive(Deserialize)]
pub struct RecoveryRequest {
    target_id: Uuid,
}

pub async fn prepare_recovery(
    State(state): State<AppState>,
    Path(app_id): Path<Uuid>,
    Json(request): Json<RecoveryRequest>,
) -> Result<Json<FleetRecoveryPlan>, Error> {
    let _guard = kaien_orchestrator::deploy::lock_app(app_id).await;
    state
        .db
        .prepare_fleet_recovery(app_id, request.target_id)
        .map(Json)
        .map_err(conflict)
}

#[derive(Deserialize)]
pub struct ApplyRecoveryRequest {
    confirm: bool,
    fence_evidence: String,
}

async fn verify_destination(state: &AppState, plan: &FleetRecoveryPlan) -> anyhow::Result<()> {
    let target = state
        .db
        .get_server(plan.target_id)?
        .ok_or_else(|| anyhow::anyhow!("Destination server no longer exists"))?;
    anyhow::ensure!(
        !state.db.server_in_maintenance(plan.target_id)?,
        "Destination is in maintenance"
    );
    anyhow::ensure!(
        state.db.agent_key(plan.target_id)?.as_deref() == Some(&plan.target_key),
        "Destination key changed. Review recovery again"
    );
    let key = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)?;
    let token = kaien_state::crypto::decrypt_secret(&target.agent_token, &key)?;
    let client = AgentClient::new(target.agent_url, token)?;
    let request = FleetObservationRequest {
        server_id: plan.target_id,
        nonce: Uuid::new_v4(),
    };
    let observation = client
        .observe(&request)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Destination must support signed observations"))?;
    observation.verify(&request, &plan.target_key)
}

async fn verify_source_fence(state: &AppState, plan: &FleetRecoveryPlan) -> Result<bool, Error> {
    let source = state
        .db
        .get_server(plan.source_id)
        .map_err(conflict)?
        .ok_or((
            StatusCode::CONFLICT,
            "Source server no longer exists".into(),
        ))?;
    if !state
        .db
        .server_in_maintenance(plan.source_id)
        .map_err(conflict)?
        || state
            .db
            .agent_key(plan.source_id)
            .map_err(conflict)?
            .as_deref()
            != Some(&plan.source_key)
    {
        return Err((
            StatusCode::CONFLICT,
            "Source maintenance or pinned identity changed".into(),
        ));
    }
    let client = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)
        .and_then(|key| kaien_state::crypto::decrypt_secret(&source.agent_token, &key))
        .and_then(|token| AgentClient::new(source.agent_url, token))
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "Invalid source agent configuration".into(),
            )
        })?;
    let request = AppFenceRequest {
        server_id: plan.source_id,
        app_id: plan.app_id,
        nonce: Uuid::new_v4(),
    };
    match client.check_app_fence(&request).await {
        Ok(AppFenceProbe::Unreachable) => Ok(false),
        Ok(AppFenceProbe::Observed(proof)) => {
            proof.verify(&request, &plan.source_key).map_err(|_| (StatusCode::CONFLICT, "Source fence identity or signature mismatch".into()))?;
            if proof.observation.container_count != 0 {
                return Err((StatusCode::CONFLICT, format!("Source still has {} app container(s). Stop and remove all of them before applying recovery", proof.observation.container_count)));
            }
            Ok(true)
        }
        Err(_) => Err((StatusCode::BAD_GATEWAY, "Source agent did not provide valid fence evidence. Upgrade or reconcile the source before recovery".into())),
    }
}

pub async fn apply_recovery(
    State(state): State<AppState>,
    Path((app_id, plan_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<ApplyRecoveryRequest>,
) -> Result<Json<FleetRecoveryPlan>, Error> {
    let evidence = request.fence_evidence.trim();
    if !request.confirm || evidence.is_empty() || evidence.len() > 2048 {
        return Err((
            StatusCode::BAD_REQUEST,
            "Confirm the reviewed plan and record source fencing evidence (1–2048 bytes)".into(),
        ));
    }
    let _guard = kaien_orchestrator::deploy::lock_app(app_id).await;
    let plan = state
        .db
        .get_fleet_recovery(plan_id)
        .map_err(conflict)?
        .filter(|plan| plan.app_id == app_id)
        .ok_or((
            StatusCode::NOT_FOUND,
            "Recovery plan not found for this app".into(),
        ))?;
    if plan.applied_at.is_some() {
        // A lost response must not remove the destination's route if the app
        // has already been deployed since the first successful apply.
        return state
            .db
            .apply_fleet_recovery(
                plan_id,
                evidence,
                plan.source_fence_verified.unwrap_or(false),
            )
            .map(Json)
            .map_err(conflict);
    }
    verify_destination(&state, &plan).await.map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Could not verify the exact destination agent".into(),
        )
    })?;
    let source_verified = verify_source_fence(&state, &plan).await?;
    let applied = state
        .db
        .apply_fleet_recovery(plan_id, evidence, source_verified)
        .map_err(conflict)?;
    // The operator has explicitly fenced the source. The atomic state update
    // leaves a stopped app on the reviewed destination. No deploy is queued.
    state.proxy.remove_upstream(&applied.domain).await;
    Ok(Json(applied))
}
