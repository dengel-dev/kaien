use super::{apps, compare, compare_excluding, Comparison, Request};
use crate::{handlers::projects::queue::Actor, AppState};
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use kaien_state::models::{AppSource, DeployTrigger};
use serde::Deserialize;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Error = (StatusCode, &'static str);
const RETRY: Error = (
    StatusCode::CONFLICT,
    "Fleet or review changed. Compare again before deploying.",
);
const LIFETIME: Duration = Duration::from_secs(120);

struct Saved {
    id: Uuid,
    owner: Actor,
    created: Instant,
    input: Request,
    result: Comparison,
}

impl Saved {
    fn check(&self, state: &AppState, skip: Option<Uuid>) -> Result<(), Error> {
        if self.created.elapsed() >= LIFETIME
            || compare_excluding(state, &self.input, skip).map_err(|_| RETRY)? != self.result
        {
            return Err(RETRY);
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Reviews {
    pending: Mutex<Vec<Saved>>,
    finished: dashmap::DashMap<String, chrono::DateTime<chrono::Utc>>,
    // Keep two first deployments from spending the same observed headroom.
    deploying: std::sync::Arc<tokio::sync::Mutex<()>>,
}

impl Reviews {
    // Take a fresh observation before offering the same headroom again.
    pub(super) fn waiting_for_sample(&self, host: &super::FleetHost) -> bool {
        let Some(time) = self.finished.get(&host.id) else {
            return false;
        };
        let blocked = host
            .sample
            .as_ref()
            .is_none_or(|sample| sample.observed_at <= *time);
        drop(time);
        if !blocked {
            self.finished.remove_if(&host.id, |_, last| {
                host.sample.as_ref().is_some_and(|s| s.observed_at > *last)
            });
        }
        blocked
    }

    fn replace(
        &self,
        owner: Actor,
        input: Request,
        result: Comparison,
    ) -> Result<Option<Uuid>, Error> {
        let mut pending = self.pending.lock().map_err(|_| RETRY)?;
        pending.retain(|p| p.created.elapsed() < LIFETIME && !p.owner.same(&owner));
        if result.recommended.is_none() {
            return Ok(None);
        }
        if pending.len() >= 64 {
            return Err((StatusCode::TOO_MANY_REQUESTS, "Too many open reviews"));
        }
        let id = Uuid::new_v4();
        pending.push(Saved {
            id,
            owner,
            created: Instant::now(),
            input,
            result,
        });
        Ok(Some(id))
    }

    fn take(&self, owner: &Actor, id: Uuid) -> Result<Saved, Error> {
        let mut pending = self.pending.lock().map_err(|_| RETRY)?;
        let at = pending
            .iter()
            .position(|p| p.id == id && p.owner.same(owner))
            .ok_or(RETRY)?;
        Ok(pending.swap_remove(at))
    }
}

pub async fn preview(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
    Json(input): Json<Request>,
) -> Result<Json<serde_json::Value>, Error> {
    let result = compare(&state, &input).map_err(|s| (StatusCode::BAD_REQUEST, s))?;
    let mut response = serde_json::json!(&result);
    response["currency"] = serde_json::json!(input.currency);
    response["review"] = serde_json::json!(state.placements.replace(actor, input, result)?);
    Ok(Json(response))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirmation {
    review: Uuid,
}

pub async fn deploy(
    State(state): State<AppState>,
    Extension(actor): Extension<Actor>,
    Json(confirm): Json<Confirmation>,
) -> Response {
    match apply(state, actor, confirm.review) {
        Ok(ids) => (StatusCode::ACCEPTED, Json(ids)).into_response(),
        Err(e) => e.into_response(),
    }
}

fn apply(
    state: AppState,
    actor: Actor,
    id: Uuid,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let conflict = || (RETRY.0, RETRY.1.to_string());
    let saved = state.placements.take(&actor, id).map_err(|_| conflict())?;
    let guard = state
        .placements
        .deploying
        .clone()
        .try_lock_owned()
        .map_err(|_| {
            (
                StatusCode::CONFLICT,
                "Another placement is deploying. Compare again after it completes.".into(),
            )
        })?;
    saved.check(&state, None).map_err(|_| conflict())?;
    let target = saved.result.recommended.as_deref().ok_or_else(conflict)?;
    let server_id = if target == "local" {
        None
    } else {
        Some(Uuid::parse_str(target).map_err(|_| conflict())?)
    };
    let spec = &saved.input.app;
    let app = apps::register_app(
        &state,
        apps::CreateAppRequest {
            name: spec.name.clone(),
            domain: spec.domain.clone(),
            port: Some(spec.port),
            server_id,
            source: AppSource::Image {
                registry: None,
                image: spec.image.clone(),
                tag: spec.tag.clone(),
            },
            build: None,
            replicas: Some(1),
            health_check: None,
            auto_deploy: Some(false),
            volumes: None,
        },
    )?;
    let destination = target.to_owned();
    let app_id = app.id;
    let deployment_id = Uuid::new_v4();
    tokio::spawn(async move {
        let _guard = guard;
        let check = |current: &kaien_state::models::App| {
            anyhow::ensure!(
                current.id == app.id
                    && current.domain == app.domain
                    && current.name == app.name
                    && current.port == app.port
                    && current.server_id == app.server_id
                    && current.replicas == 1
                    && current.volumes.is_empty()
                    && matches!(&current.source,AppSource::Image{registry:None,image,tag}
                    if image==&saved.input.app.image && tag==&saved.input.app.tag),
                "Reviewed app changed before deployment"
            );
            saved.check(&state, Some(app_id)).map_err(|_| {
                anyhow::anyhow!("Placement changed while queued. Review capacity before retrying.")
            })
        };
        let trigger = DeployTrigger::Manual {
            user: "admin".into(),
        };
        if let Err(error) = kaien_orchestrator::deploy::deploy_checked(
            &app,
            &state.docker,
            &state.proxy,
            &state.db,
            (trigger, None),
            &state.config,
            deployment_id,
            check,
        )
        .await
        {
            tracing::error!(%deployment_id, "Placement deployment failed: {error}");
        }
        state
            .placements
            .finished
            .insert(destination, chrono::Utc::now());
    });
    Ok(serde_json::json!({"app_id":app_id,"deployment_id":deployment_id}))
}
