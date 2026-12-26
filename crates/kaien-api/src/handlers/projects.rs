//! Operator-facing deployment of a locally prepared image. Never accept a
//! checkout path, tool invocation, host mount or builder endpoint over HTTP.
use super::apps;
use crate::AppState;
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use kaien_state::{
    crypto, fleet::is_digest, project::ProjectRevision, App, AppSource, DeployTrigger, HealthCheck,
    ServiceTemplate,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    yaml: String,
}

pub async fn preview(Json(input): Json<Preview>) -> Response {
    match kaien_config::score::preview(&input.yaml) {
        Ok(value) => Json(value).into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    /// Set only by the controller after a reviewed Compose import.
    #[serde(skip)]
    import_identity: Option<String>,
    name: String,
    domain: String,
    port: u16,
    health_path: Option<String>,
    image: String,
    source_hash: Option<String>,
    plan_hash: Option<String>,
    builder: String,
    variables: BTreeMap<String, String>,
    bindings: BTreeMap<String, Uuid>,
    expected_app: Option<Uuid>,
    previous: Option<Uuid>,
}

pub fn validate_route(name: &str, domain: &str, port: u16, health: Option<&str>) -> Result<()> {
    ensure!(
        apps::valid_app_name(name),
        "Choose a lowercase application name with letters, digits or hyphens"
    );
    ensure!(
        apps::valid_domains(domain) && domain.split('.').all(apps::valid_app_name),
        "Expected one lowercase hostname without scheme, path or port"
    );
    ensure!(port > 0, "Invalid application port");
    if let Some(path) = health {
        ensure!(
            path.starts_with('/')
                && !path.starts_with("//")
                && path.len() <= 512
                && path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_-~.".contains(&b)),
            "Invalid health path"
        );
    }
    Ok(())
}

pub mod connection;
pub mod queue;
fn lookup(state: &AppState, name: &str) -> Result<Value> {
    let Some(app) = state.db.get_app_by_name(name)? else {
        return Ok(json!({}));
    };
    ensure!(
        state.db.project_keys(app.id)?.is_some()
            && app.server_id.is_none()
            && app.volumes.is_empty(),
        "Name is already in use outside the local project workflow"
    );
    let current = state.db.get_current_deployment(app.id)?.map(|l| l.id);
    let bindings: BTreeMap<_, _> = state
        .db
        .bound_services(app.id)?
        .into_iter()
        .map(|(id, k)| (k, id))
        .collect();
    Ok(
        json!({"app_id":app.id,"domain":app.domain,"deployment_id":current,"bindings":bindings,"port":app.port}),
    )
}

pub async fn current(Path(name): Path<String>, State(state): State<AppState>) -> Response {
    let result = lookup(&state, &name);
    match result {
        Ok(v) => Json(v).into_response(),
        Err(_) => (
            StatusCode::CONFLICT,
            "Cannot adopt an existing app. Choose another project name.",
        )
            .into_response(),
    }
}

fn check_target(
    state: &AppState,
    name: &str,
    domain: &str,
    expected: Option<Uuid>,
) -> Result<Option<App>> {
    ensure!(
        !state.config.domain.eq_ignore_ascii_case(domain)
            && !state
                .config
                .admin_aliases
                .iter()
                .any(|d| d.eq_ignore_ascii_case(domain)),
        "Cannot replace an admin route"
    );
    let existing = state.db.get_app_by_name(name)?;
    ensure!(
        existing.as_ref().map(|a| a.id) == expected,
        "Project changed. Review it again"
    );
    for other in state.db.list_apps()? {
        ensure!(
            Some(other.id) == expected
                || !other.domain.split(',').any(|d| d
                    .trim()
                    .split('/')
                    .next()
                    .is_some_and(|d| d.eq_ignore_ascii_case(domain))),
            "Domain is already in use"
        );
    }
    Ok(existing)
}
fn prepare(state: &AppState, r: Launch) -> Result<(App, ProjectRevision)> {
    validate_route(&r.name, &r.domain, r.port, r.health_path.as_deref())?;
    let existing = check_target(state, &r.name, &r.domain, r.expected_app)?;
    let (source, provenance) = match r.builder.as_str() {
        "railpack" | "dockerfile" => {
            let source_hash = r.source_hash.context("Missing source hash")?;
            let plan_hash = r.plan_hash.context("Missing build plan hash")?;
            ensure!(
                is_digest(&source_hash) && is_digest(&plan_hash) && is_digest(&r.image),
                "Invalid build identity"
            );
            (
                AppSource::Image {
                    registry: None,
                    image: r.image,
                    tag: String::new(),
                },
                format!("project:{}:{source_hash}:{plan_hash}", r.builder),
            )
        }
        "image" => {
            ensure!(
                r.image != "."
                    && !r.image.starts_with("sha256:")
                    && kaien_config::score::valid_image(&r.image),
                "Expected tagged or digest-pinned image"
            );
            let (image, tag) = if r.image.contains('@') {
                (r.image.as_str(), "")
            } else {
                r.image.rsplit_once(':').context("Missing tag")?
            };
            (
                AppSource::Image {
                    registry: None,
                    image: image.into(),
                    tag: tag.into(),
                },
                "project:image".into(),
            )
        }
        _ => anyhow::bail!("Unknown builder"),
    };
    let health_check = r.health_path.map(|path| HealthCheck {
        path,
        interval_secs: 1,
        timeout_secs: 3,
        retries: 15,
    });
    let key = crypto::decode_encryption_key(&state.config.encryption_key)?;
    let mut encrypted = BTreeMap::new();
    for (name, value) in r.variables {
        ensure!(
            !name.is_empty()
                && name.len() <= 256
                && !name.as_bytes()[0].is_ascii_digit()
                && name.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
                && !value.contains('\0')
                && !r.bindings.contains_key(&name),
            "Invalid variable or duplicate service key"
        );
        encrypted.insert(name, crypto::encrypt(&value, &key)?);
    }
    for (variable, id) in &r.bindings {
        let service = state.db.get_service(*id)?.context("Service not found")?;
        ensure!(
            matches!(
                (variable.as_str(), service.template),
                ("DATABASE_URL", ServiceTemplate::Postgres { .. })
                    | ("REDIS_URL", ServiceTemplate::Valkey { .. })
            ) && state.db.service_runtime(*id)?.managed,
            "Expected a provisioned service of the declared type"
        );
    }
    let revision = ProjectRevision {
        previous: r.previous,
        provenance: r.import_identity.unwrap_or(provenance),
        commit: None,
        encrypted,
        bindings: r.bindings,
    };
    let app = if let Some(mut app) = existing {
        ensure!(
            app.domain == r.domain
                && app.server_id.is_none()
                && app.volumes.is_empty()
                && state.db.project_keys(app.id)?.is_some(),
            "Refusing to overwrite an unrelated app or change its route"
        );
        ensure!(
            state.db.get_current_deployment(app.id)?.map(|l| l.id) == revision.previous,
            "Current deployment changed, please retry"
        );
        app.source = source;
        app.port = r.port;
        app.health_check = health_check;
        app
    } else {
        apps::register_with_revision(
            state,
            apps::CreateAppRequest {
                name: r.name,
                domain: r.domain,
                port: Some(r.port),
                source,
                health_check,
                replicas: None,
                auto_deploy: None,
                server_id: None,
                build: None,
                volumes: None,
            },
            Some(&revision),
        )
        .map_err(|(_, msg)| anyhow::anyhow!(msg))?
    };
    Ok((app, revision))
}

pub async fn launch(State(state): State<AppState>, Json(input): Json<Launch>) -> Response {
    let (app, revision) = match prepare(&state, input) {
        Ok(value) => value,
        Err(error) => return (StatusCode::CONFLICT, error.to_string()).into_response(),
    };
    let app_id = app.id;
    let operation = Uuid::new_v4();
    // Client disconnection must not cancel an in-flight traffic switch.
    tokio::spawn(async move {
        let trigger = DeployTrigger::Manual {
            user: "kaien deploy".into(),
        };
        if let Err(error) = kaien_orchestrator::deploy::deploy_candidate(
            &app,
            &state.docker,
            &state.proxy,
            &state.db,
            (trigger, Some(&revision)),
            &state.config,
            operation,
        )
        .await
        {
            tracing::warn!(%operation,"Project deployment failed: {error}");
        }
    });
    (
        StatusCode::ACCEPTED,
        Json(json!({"app_id":app_id,"deployment_id":operation})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestHarness;
    use kaien_state::{DeployStatus, DeploymentLog};

    fn request() -> Launch {
        serde_json::from_value(json!({
            "name":"demo","domain":"demo.localhost","port":8080,
            "builder":"dockerfile","image":format!("sha256:{}","a".repeat(64)),
            "source_hash":format!("sha256:{}","b".repeat(64)),
            "plan_hash":format!("sha256:{}","c".repeat(64)),
            "variables":{"STAGE":"canary"},"bindings":{}
        }))
        .unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn staged_update_does_not_change_serving_settings_until_promoted() {
        let h = TestHarness::with_config(|_| {});
        let db = &h.state.db;
        let (app, _) = prepare(&h.state, request()).unwrap();
        let initial = db.list_env_vars(app.id).unwrap();
        assert_eq!(initial.len(), 1);
        assert_ne!(initial[0].value, "canary");
        assert!(prepare(&h.state, request()).is_err());
        let mut next = request();
        next.expected_app = Some(app.id);
        next.port = 9090;
        next.variables = BTreeMap::from([("NEW".into(), "value".into())]);
        let (candidate, revision) = prepare(&h.state, next).unwrap();
        assert_eq!(db.get_app(app.id).unwrap().unwrap().port, 8080);
        assert_eq!(db.list_env_vars(app.id).unwrap()[0].key, "STAGE");
        let operation = Uuid::new_v4();
        db.promote_project(&candidate, &revision, operation)
            .unwrap();
        assert_eq!(db.get_app(app.id).unwrap().unwrap().port, 9090);
        assert_eq!(db.list_env_vars(app.id).unwrap()[0].key, "NEW");
        assert_eq!(
            db.project_source(app.id, operation).unwrap(),
            Some(revision.provenance)
        );
        assert!(db.project_source(app.id, Uuid::new_v4()).unwrap().is_none());

        let mut rollback = DeploymentLog::new(
            Uuid::new_v4(),
            app.id,
            DeployTrigger::Rollback {
                from_deploy_id: operation.to_string(),
                to_deploy_id: Uuid::new_v4().to_string(),
            },
        );
        rollback.image = format!("sha256:{}", "d".repeat(64));
        rollback.finish(DeployStatus::Success);
        db.save_deployment_log(&rollback).unwrap();
        assert!(
            matches!(db.get_app(app.id).unwrap().unwrap().source,AppSource::Image{image,..} if image==rollback.image)
        );
        let mut stale = request();
        stale.expected_app = Some(app.id);
        assert!(prepare(&h.state, stale).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn invalid_requests_leave_no_registration() {
        let h = TestHarness::with_config(|c| c.admin_aliases = vec!["alias.test".into()]);
        for host in ["kaien.test", "alias.test", "x.test,y.test", "x.test/path"] {
            let mut input = request();
            input.domain = host.into();
            assert!(prepare(&h.state, input).is_err());
        }
        let mut altered = request();
        altered.plan_hash = None;
        assert!(prepare(&h.state, altered).is_err());
        let mut missing = request();
        missing
            .bindings
            .insert("DATABASE_URL".into(), Uuid::new_v4());
        assert!(prepare(&h.state, missing).is_err());
        assert!(h.state.db.list_apps().unwrap().is_empty());
    }
}
