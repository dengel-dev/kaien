//! Single-host managed databases. Only an authenticated explicit action can
//! claim a registration. No Docker resources are created during migrations.
mod archive;
mod engine;

use anyhow::{bail, ensure, Context, Result};
use chrono::Utc;
use engine::Engine;
use kaien_state::{
    crypto, services::ServiceRuntime, AppSource, AppStatus, HealthStatus, KaienConfig, Service,
    ServiceTemplate, StateStore,
};
use serde::Deserialize;
use std::path::PathBuf;
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

// Bound the lock table, including requests with invalid IDs. App lifecycle
// operations take only the app lock, never a service lock while holding it.
static LOCKS: [Mutex<()>; 64] = [const { Mutex::const_new(()) }; 64];

pub fn validate_template(template: &ServiceTemplate) -> Result<()> {
    Engine::validate(template)
}

pub async fn lock_service(id: Uuid) -> MutexGuard<'static, ()> {
    LOCKS[id.as_bytes()[0] as usize % LOCKS.len()].lock().await
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceRequest {
    pub app_id: Option<Uuid>,
    pub backup_id: Option<Uuid>,
    pub version: Option<String>,
}

fn archive_dir(config: &KaienConfig) -> PathBuf {
    config.data_dir.join("service-backups")
}

fn credential(key: &[u8; 32]) -> Result<String> {
    let password = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    crypto::encrypt_secret(&password, key)
}

fn runtime(db: &StateStore, service: &Service, key: &[u8; 32]) -> Result<Engine> {
    let password = crypto::decrypt_secret(&db.service_credential(service.id)?, key)?;
    Engine::new(service.id, &service.template, password)
}

/// Inject service URLs only at container creation. Do not copy secrets into
/// env_vars, source manifests, deployment logs or remote agent requests.
pub(crate) async fn container_bindings(
    db: &StateStore,
    app_id: Uuid,
    config: &KaienConfig,
    env: &mut Option<Vec<String>>,
) -> Result<Vec<String>> {
    let mut networks = Vec::new();
    for (id, key) in db.bound_services(app_id)? {
        let service = db
            .get_service(id)?
            .context("missing service registration")?;
        let engine = runtime(
            db,
            &service,
            &crypto::decode_encryption_key(&config.encryption_key)?,
        )?;
        ensure!(engine.key() == key, "invalid service binding");
        engine
            .health()
            .await
            .context("bound service is unhealthy")?;
        let vars = env.get_or_insert_with(Vec::new);
        ensure!(
            !vars
                .iter()
                .any(|entry| entry.split_once('=').is_some_and(|(k, _)| k == key)),
            "service binding conflicts with an application environment key"
        );
        vars.push(format!("{key}={}", engine.url()));
        networks.push(engine.network());
    }
    Ok(networks)
}

async fn mark_health(db: &StateStore, engine: &Engine) -> Result<()> {
    match engine.health().await {
        Ok(id) => db.update_service_status(
            engine.id,
            AppStatus::Running {
                container_ids: vec![id],
                since: Utc::now(),
                health: HealthStatus::Healthy,
            },
        ),
        Err(err) => {
            db.update_service_status(
                engine.id,
                AppStatus::Failed {
                    error: "service health check failed".into(),
                    at: Utc::now(),
                },
            )?;
            Err(err)
        }
    }
}

async fn provision(db: &StateStore, engine: &Engine) -> Result<()> {
    db.update_service_status(
        engine.id,
        AppStatus::Deploying {
            started_at: Utc::now(),
        },
    )?;
    let initialized = db.service_volume_initialized(engine.id)?;
    if let Err(error) = engine.start(initialized).await {
        db.update_service_status(
            engine.id,
            AppStatus::Failed {
                error: "service provisioning failed".into(),
                at: Utc::now(),
            },
        )?;
        return Err(error);
    }
    mark_health(db, engine).await?;
    db.mark_volume_initialized(engine.id)
}

async fn backup(
    db: &StateStore,
    config: &KaienConfig,
    engine: &Engine,
    key: &[u8; 32],
) -> Result<Uuid> {
    mark_health(db, engine).await?;
    let backup = Uuid::new_v4();
    archive::write(&archive_dir(config), engine, backup, key).await?;
    // Publish only after reading all records back through the verifier.
    archive::open(&archive_dir(config), engine.id, backup, key).await?;
    db.record_service_backup(engine.id, backup)?;
    // The automatic timer uses this path too. Retention is counted per
    // service, including manually requested snapshots.
    for old in db.service_runtime(engine.id)?.backups.into_iter().skip(14) {
        db.retire_service_backup(engine.id, old)?;
        let retired = archive_dir(config).join(format!("{old}.kaien"));
        if let Err(err) = tokio::fs::remove_file(retired).await {
            tracing::warn!(%old, %err, "could not remove retired service archive");
        }
    }
    Ok(backup)
}

async fn restore(
    db: &StateStore,
    config: &KaienConfig,
    source: &Service,
    template: ServiceTemplate,
    backup: Uuid,
    key: &[u8; 32],
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let service = Service {
        id,
        name: format!("restore-{}", id.simple()),
        template,
        volume: Some(Engine::volume(id)),
        status: AppStatus::Idle,
        created_at: Utc::now(),
    };
    // Verify the entire authenticated archive before creating resources. Read
    // and authenticate each chunk again when streaming it into the new volume.
    let mut archive = archive::open(&archive_dir(config), source.id, backup, key).await?;
    db.create_service(&service)?;
    db.manage_service(id, &credential(key)?, &Engine::volume(id), true)?;
    let engine = runtime(db, &service, key)?;
    let result: Result<()> = async {
        engine.prepare(false).await?;
        if engine.postgres() {
            provision(db, &engine).await?;
        }
        archive::load(&mut archive, source.id, backup, &engine, key).await?;
        if !engine.postgres() {
            provision(db, &engine).await?;
        }
        mark_health(db, &engine).await?;
        db.finish_service_restore(id)
    }
    .await;
    if let Err(error) = result {
        let _ = engine.stop().await;
        db.update_service_status(
            id,
            AppStatus::Failed {
                at: Utc::now(),
                error: "incomplete restore, binding disabled".into(),
            },
        )?;
        return Err(error.context("restore failed, source unchanged"));
    }
    Ok(id)
}

/// Execute the same typed runtime action from HTTP or an authorized MCP tool.
/// The caller performs access checks. No shell command or image name is ever
/// supplied by a client.
pub async fn execute(
    db: &StateStore,
    config: &KaienConfig,
    id: Uuid,
    action: &str,
    request: ServiceRequest,
) -> Result<ServiceRuntime> {
    let _guard = lock_service(id).await;
    let service = db.get_service(id)?.context("service not found")?;
    let rt = db.service_runtime(id)?;
    ensure!(
        !rt.restoring,
        "incomplete restore, source remains available"
    );
    ensure!(
        matches!(action, "attach" | "detach") == request.app_id.is_some(),
        "attach and detach require only app_id"
    );
    ensure!(
        (action == "restore") == request.backup_id.is_some(),
        "restore requires only backup_id"
    );
    ensure!(
        (action == "upgrade") == request.version.is_some(),
        "upgrade requires only version"
    );
    let key = crypto::decode_encryption_key(&config.encryption_key)?;
    if !rt.managed {
        ensure!(action == "provision", "provision the registration first");
        ensure!(
            !service.name.is_empty()
                && service.name.len() <= 63
                && service
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')),
            "managed service names require 1 to 63 letters, digits, dots, hyphens or underscores"
        );
        Engine::validate(&service.template)?;
        db.manage_service(id, &credential(&key)?, &Engine::volume(id), false)?;
    }
    let engine = runtime(db, &service, &key)?;
    let mut backup_id = None;
    let mut restored_service_id = None;
    match action {
        "provision" => provision(db, &engine).await?,
        "health" => mark_health(db, &engine).await?,
        "attach" | "detach" => {
            let app_id = request.app_id.context("missing app id")?;
            let _app = crate::deploy::lock_app(app_id).await;
            let app = db.get_app(app_id)?.context("application not found")?;
            if action == "attach" {
                ensure!(
                    app.server_id.is_none() && !matches!(app.source, AppSource::Compose { .. }),
                    "requires a local Git or image app"
                );
                mark_health(db, &engine).await?;
                db.bind_service(id, app_id, engine.key())
                    .context("binding failed, check for an existing environment key or binding")?;
            } else if rt.bindings.iter().any(|b| b.app_id == app_id) {
                engine.disconnect(app_id).await?;
                db.unbind_service(id, app_id)?;
            }
        }
        "deprovision" | "rotate" => {
            ensure!(rt.bindings.is_empty(), "detach all applications first");
            engine.stop().await?;
            db.update_service_status(id, AppStatus::Stopped { at: Utc::now() })?;
            if action == "rotate" {
                db.rotate_service_credential(id, &credential(&key)?)?;
                provision(db, &runtime(db, &service, &key)?).await?;
            }
        }
        "backup" => backup_id = Some(backup(db, config, &engine, &key).await?),
        "restore" | "upgrade" => {
            let (template, selected) = if let Some(version) = request.version {
                ensure!(
                    rt.bindings.is_empty(),
                    "detach all applications before an upgrade"
                );
                let template = engine.upgrade(&service.template, version)?;
                let saved = backup(db, config, &engine, &key).await?;
                backup_id = Some(saved);
                (template, saved)
            } else {
                let saved = request.backup_id.context("missing backup id")?;
                ensure!(
                    rt.backups.contains(&saved),
                    "unknown backup for this service"
                );
                (service.template.clone(), saved)
            };
            restored_service_id =
                Some(restore(db, config, &service, template, selected, &key).await?);
        }
        _ => bail!("unsupported service action"),
    }
    let mut result = db.service_runtime(id)?;
    result.backup_id = backup_id;
    result.restored_service_id = restored_service_id;
    Ok(result)
}
