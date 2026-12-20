//! Operator-reviewed one-shot agent jobs. These routes never create HTTP apps.
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use kaien_config::jobs::JobSpec;
use kaien_state::jobs::{JobRun, JobStatus};
use serde::Deserialize;
use uuid::Uuid;

pub type ApiResult<T> = Result<T, (StatusCode, String)>;

fn internal(_: anyhow::Error) -> (StatusCode, String) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Job state unavailable".into(),
    )
}

fn get(state: &AppState, id: Uuid) -> ApiResult<JobRun> {
    state
        .db
        .get_job_run(id)
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, "Job run not found".into()))
}

pub async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<JobRun>>> {
    let mut runs = state.db.list_job_runs().map_err(internal)?;
    // Keep the summary response bounded independently of retained output.
    for run in &mut runs {
        run.logs.clear();
    }
    Ok(Json(runs))
}

pub async fn plan(
    State(state): State<AppState>,
    Json(spec): Json<JobSpec>,
) -> ApiResult<(StatusCode, Json<JobRun>)> {
    spec.validate()
        .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
    let run = state.db.create_job_plan(&spec).map_err(internal)?;
    Ok((StatusCode::CREATED, Json(run)))
}

pub async fn status(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<JobRun>> {
    Ok(Json(get(&state, id)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    confirm: bool,
}

pub async fn start(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(approval): Json<Approval>,
) -> ApiResult<Json<JobRun>> {
    if !approval.confirm {
        return Err((
            StatusCode::BAD_REQUEST,
            "Review the exact plan before confirming".into(),
        ));
    }
    let run = get(&state, id)?;
    if run.status != JobStatus::Planned {
        return Err((
            StatusCode::CONFLICT,
            "Job plan has already been used".into(),
        ));
    }
    if !run.spec.secrets.is_empty() || !run.spec.volumes.is_empty() {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "This job runner does not yet support secrets or named volumes".into(),
        ));
    }
    match kaien_orchestrator::jobs::start(&state.db, &state.docker, id).await {
        Ok(result) => Ok(Json(result)),
        Err(_) => {
            // Errors from Docker can contain caller-supplied command arguments.
            // Expose only the recorded, bounded job state, never raw Docker errors.
            let current = get(&state, id)?;
            if current.status != JobStatus::Planned {
                Ok(Json(current))
            } else {
                Err((StatusCode::CONFLICT, "Job could not start. Ensure the reviewed image is available locally and inspect the plan before retrying.".into()))
            }
        }
    }
}

pub async fn stop(State(state): State<AppState>, Path(id): Path<Uuid>) -> ApiResult<Json<JobRun>> {
    let run = get(&state, id)?;
    if run.status == JobStatus::Stopping {
        return Ok(Json(run));
    }
    if !kaien_orchestrator::jobs::request_stop(&state.db, id)
        .await
        .map_err(internal)?
    {
        return Err((
            StatusCode::CONFLICT,
            "Only a running job can be stopped".into(),
        ));
    }
    Ok(Json(get(&state, id)?))
}

/// The controller owns exactly one reconciliation loop for these durable runs.
pub async fn watch(state: AppState) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks_since_cleanup = 0;
    loop {
        interval.tick().await;
        ticks_since_cleanup += 1;
        if kaien_orchestrator::jobs::reconcile(&state.db, &state.docker, false)
            .await
            .is_err()
        {
            tracing::warn!("Agent job reconciliation failed; will retry");
        }
        if ticks_since_cleanup >= 15 {
            ticks_since_cleanup = 0;
            if kaien_orchestrator::jobs::cleanup_late_containers(&state.db, &state.docker)
                .await
                .is_err()
            {
                tracing::warn!("Agent job cleanup deferred; will retry");
            }
        }
    }
}
