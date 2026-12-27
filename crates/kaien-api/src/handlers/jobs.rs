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

pub(super) fn encryption_key(state: &AppState) -> ApiResult<[u8; 32]> {
    kaien_state::crypto::decode_encryption_key(&state.config.encryption_key).map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Job encryption key unavailable".into(),
        )
    })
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
    let now = chrono::Utc::now();
    for run in &mut runs {
        run.flag_stale_observation(now);
        run.logs.clear();
        run.last_observation = None;
    }
    Ok(Json(runs))
}

pub async fn plan(
    State(state): State<AppState>,
    Json(spec): Json<JobSpec>,
) -> ApiResult<(StatusCode, Json<JobRun>)> {
    spec.validate()
        .map_err(|error| (StatusCode::BAD_REQUEST, error.to_string()))?;
    state.db.check_job_placement(&spec).map_err(|_| {
        (
            StatusCode::CONFLICT,
            "Remote placement requires an enrolled host and its pinned agent key".into(),
        )
    })?;
    let run = state.db.create_job_plan(&spec).map_err(internal)?;
    Ok((StatusCode::CREATED, Json(run)))
}

pub async fn status(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<JobRun>> {
    let mut run = get(&state, id)?;
    if run.spec.placement.is_none()
        && matches!(run.status, JobStatus::Running | JobStatus::Stopping)
    {
        if let Ok(key) = encryption_key(&state) {
            match kaien_orchestrator::jobs::active_logs(&state.db, &state.docker, &run, &key).await
            {
                Ok(output) => run.logs = output,
                Err(_) => run = get(&state, id)?,
            }
        }
    }
    run.flag_stale_observation(chrono::Utc::now());
    Ok(Json(run))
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
    match kaien_orchestrator::jobs::start(&state.db, &state.docker, id, &encryption_key(&state)?)
        .await
    {
        Ok(result) => Ok(Json(result)),
        Err(_) => {
            // Errors from Docker can contain caller-supplied command arguments.
            // Expose only the recorded, bounded job state, never raw Docker errors.
            let current = get(&state, id)?;
            if current.status != JobStatus::Planned {
                Ok(Json(current))
            } else {
                let message = if current.spec.placement.is_some() {
                    "Remote start blocked. Check host enrollment, maintenance, job opt-in and the pinned image on the reviewed agent."
                } else {
                    "Job could not start. Ensure the reviewed image and declared named secrets are available locally; inspect the plan before retrying."
                };
                Err((StatusCode::CONFLICT, message.into()))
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
            "Stop requires a running job or a pending remote execution".into(),
        ));
    }
    Ok(Json(get(&state, id)?))
}

/// The controller owns exactly one reconciliation loop for these durable runs.
pub async fn watch(state: AppState) {
    let Ok(key) = encryption_key(&state) else {
        tracing::warn!("Agent jobs encryption key unavailable");
        return;
    };
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks_since_cleanup = 0;
    let mut remote = tokio::task::JoinSet::new();
    loop {
        interval.tick().await;
        ticks_since_cleanup += 1;
        while remote.try_join_next().is_some() {}
        if remote.is_empty() {
            let db = state.db.clone();
            remote.spawn(async move {
                if kaien_orchestrator::remote_jobs::reconcile(&db, &key)
                    .await
                    .is_err()
                {
                    tracing::warn!("Remote job observation deferred");
                }
            });
        }
        if kaien_orchestrator::jobs::reconcile(&state.db, &state.docker, false, &key)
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
