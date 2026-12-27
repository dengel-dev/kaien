//! Operator-managed job permissions, schedules and persistent workers.
use super::jobs::{encryption_key, ApiResult};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use chrono::Utc;
use kaien_config::jobs::{name_valid, secret_valid};
use kaien_state::{
    job_schedules::{Schedule, ScheduleSpec},
    job_workers::{Worker, WorkerSpec},
};
use serde::Deserialize;
use uuid::Uuid;

fn invalid(message: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, message.into())
}
fn unavailable(_: anyhow::Error) -> (StatusCode, String) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        "Job management state unavailable".into(),
    )
}
fn missing() -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, "Job configuration not found".into())
}
fn worker_conflict(_: anyhow::Error) -> (StatusCode, String) {
    (
        StatusCode::CONFLICT,
        "Worker configuration changed or action is unavailable; refresh and review it".into(),
    )
}

pub async fn secrets(
    State(state): State<AppState>,
    Path(job): Path<String>,
) -> ApiResult<Json<Vec<String>>> {
    if !name_valid(&job) {
        return Err(invalid("Invalid job name"));
    }
    Ok(Json(
        state.db.list_job_secret_names(&job).map_err(unavailable)?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretValue {
    value: String,
}

pub async fn set_secret(
    State(state): State<AppState>,
    Path((job, name)): Path<(String, String)>,
    Json(body): Json<SecretValue>,
) -> ApiResult<StatusCode> {
    if !name_valid(&job)
        || !secret_valid(&name)
        || body.value.is_empty()
        || body.value.contains('\0')
        || body.value.len() > 65536
    {
        return Err(invalid("Invalid job secret identity or value"));
    }
    state
        .db
        .set_job_secret(&job, &name, &body.value, &encryption_key(&state)?)
        .map_err(unavailable)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_secret(
    State(state): State<AppState>,
    Path((job, name)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    if !name_valid(&job) || !secret_valid(&name) {
        return Err(invalid("Invalid job secret identity"));
    }
    if !state
        .db
        .delete_job_secret(&job, &name)
        .map_err(unavailable)?
    {
        return Err(missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enabled {
    pub enabled: bool,
    pub confirm: bool,
}

pub async fn schedules(State(state): State<AppState>) -> ApiResult<Json<Vec<Schedule>>> {
    Ok(Json(state.db.list_job_schedules().map_err(unavailable)?))
}
pub async fn create_schedule(
    State(state): State<AppState>,
    Json(spec): Json<ScheduleSpec>,
) -> ApiResult<(StatusCode, Json<Schedule>)> {
    spec.validate().map_err(|e| invalid(&e.to_string()))?;
    state.db.check_job_placement(&spec.job).map_err(|_| {
        (
            StatusCode::CONFLICT,
            "Verify the enrolled host ID and reviewed agent key".into(),
        )
    })?;
    Ok((
        StatusCode::CREATED,
        Json(
            state
                .db
                .create_job_schedule(&spec, Utc::now())
                .map_err(unavailable)?,
        ),
    ))
}
pub async fn schedule(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Schedule>> {
    Ok(Json(
        state
            .db
            .get_job_schedule(id)
            .map_err(unavailable)?
            .ok_or_else(missing)?,
    ))
}
pub async fn enable_schedule(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(action): Json<Enabled>,
) -> ApiResult<Json<Schedule>> {
    if action.enabled && !action.confirm {
        return Err(invalid(
            "Review and confirm the exact schedule before enabling",
        ));
    }
    Ok(Json(
        state
            .db
            .set_job_schedule_enabled(id, action.enabled, Utc::now())
            .map_err(unavailable)?
            .ok_or_else(missing)?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerEnable {
    pub enabled: bool,
    pub confirm: bool,
    pub expected_generation: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerUpdate {
    pub spec: WorkerSpec,
    pub confirm: bool,
    pub expected_generation: i64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerRollback {
    pub confirm: bool,
    pub expected_generation: i64,
}

pub async fn workers(State(state): State<AppState>) -> ApiResult<Json<Vec<Worker>>> {
    Ok(Json(state.db.list_job_workers().map_err(unavailable)?))
}
pub async fn create_worker(
    State(state): State<AppState>,
    Json(spec): Json<WorkerSpec>,
) -> ApiResult<(StatusCode, Json<Worker>)> {
    spec.validate().map_err(|e| invalid(&e.to_string()))?;
    state.db.check_job_placement(&spec.job).map_err(|_| {
        (
            StatusCode::CONFLICT,
            "Verify the enrolled host ID and reviewed agent key".into(),
        )
    })?;
    Ok((
        StatusCode::CREATED,
        Json(state.db.create_job_worker(&spec, Utc::now()).map_err(|_| {
            (
                StatusCode::CONFLICT,
                "Worker could not be created; check its unique job name".into(),
            )
        })?),
    ))
}
pub async fn worker(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Worker>> {
    Ok(Json(
        state
            .db
            .get_job_worker(id)
            .map_err(unavailable)?
            .ok_or_else(missing)?,
    ))
}
pub async fn enable_worker(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(action): Json<WorkerEnable>,
) -> ApiResult<Json<Worker>> {
    if action.enabled && !action.confirm {
        return Err(invalid(
            "Review and confirm the exact worker before enabling",
        ));
    }
    Ok(Json(
        state
            .db
            .set_job_worker_enabled(id, action.expected_generation, action.enabled, Utc::now())
            .map_err(worker_conflict)?
            .ok_or_else(missing)?,
    ))
}
pub async fn update_worker(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(action): Json<WorkerUpdate>,
) -> ApiResult<Json<Worker>> {
    if !action.confirm {
        return Err(invalid(
            "Review and confirm the replacement worker specification",
        ));
    }
    action
        .spec
        .validate()
        .map_err(|e| invalid(&e.to_string()))?;
    state
        .db
        .check_job_placement(&action.spec.job)
        .map_err(|_| {
            (
                StatusCode::CONFLICT,
                "Verify the enrolled host ID and reviewed agent key".into(),
            )
        })?;
    Ok(Json(
        state
            .db
            .update_job_worker(id, action.expected_generation, &action.spec, Utc::now())
            .map_err(worker_conflict)?
            .ok_or_else(missing)?,
    ))
}
pub async fn rollback_worker(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(action): Json<WorkerRollback>,
) -> ApiResult<Json<Worker>> {
    if !action.confirm {
        return Err(invalid(
            "Review and confirm the previous worker specification",
        ));
    }
    Ok(Json(
        state
            .db
            .rollback_job_worker(id, action.expected_generation, Utc::now())
            .map_err(worker_conflict)?
            .ok_or_else(missing)?,
    ))
}

/// Separate dispatch from run reconciliation so a slow local Docker call
/// cannot delay observation of running jobs. A small task set prevents a
/// large batch of scheduled plans from spawning unbounded requests.
pub async fn supervise(state: AppState) {
    let Ok(key) = encryption_key(&state) else {
        tracing::warn!("Agent supervisor encryption key unavailable");
        return;
    };
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut in_flight = std::collections::HashSet::new();
    let mut tasks = tokio::task::JoinSet::new();
    let mut last_dispatched = None;
    loop {
        tokio::select! {
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                match result {
                    Ok(id) => { in_flight.remove(&id); }
                    Err(error) => { tracing::warn!("Agent dispatch task ended unexpectedly: {}", error.is_panic()); in_flight.clear(); }
                }
            }
            _ = interval.tick() => {
                let worker = match state.db.tick_job_workers(Utc::now()) {
                    Ok(actions) => actions,
                    Err(_) => { tracing::warn!("Worker supervisor tick deferred"); Default::default() }
                };
                let scheduled = match state.db.tick_job_schedules(Utc::now()) {
                    Ok(ids) => ids,
                    Err(_) => { tracing::warn!("Job schedule tick deferred"); Vec::new() }
                };
                let mut starts: Vec<Uuid> = worker.start.into_iter().chain(scheduled).collect();
                starts.sort_unstable();
                if let Some(last) = last_dispatched {
                    let offset = starts.partition_point(|id| *id <= last);
                    starts.rotate_left(offset);
                }
                for (id, stop) in worker.stop.into_iter().map(|id|(id,true))
                    .chain(starts.into_iter().map(|id|(id,false))) {
                    if tasks.len() >= 4 { break; }
                    if !in_flight.insert(id) { continue; }
                    if !stop { last_dispatched = Some(id); }
                    let db = state.db.clone(); let docker = state.docker.clone();
                    tasks.spawn(async move {
                        if stop {
                            if kaien_orchestrator::jobs::request_stop(&db,id).await.is_err() { tracing::warn!(job_id=%id,"Worker stop deferred"); }
                        } else if kaien_orchestrator::jobs::start(&db,&docker,id,&key).await.is_err() {
                            let _ = db.mark_job_start_deferred(id);
                            tracing::warn!(job_id=%id,"Scheduled or worker job start deferred");
                        }
                        id
                    });
                }
            }
        }
    }
}
