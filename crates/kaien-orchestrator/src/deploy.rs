use anyhow::{ensure, Result};
use bollard::Docker;
use chrono::Utc;
use dashmap::DashMap;
use kaien_agent_client::AgentClient;
use kaien_build::{build_image, clone_or_fetch, pull_image};
use kaien_config::types::DeployJob;
use kaien_proxy::ProxyHandle;
use kaien_state::project::ProjectRevision;
use kaien_state::{
    fleet::{is_digest, AgentJob},
    models::{
        App, AppSource, AppStatus, DeployStatus, DeployTrigger, DeploymentLog, DeploymentReceipt,
        HealthStatus,
    },
    receipts::ReceiptSigner,
    StateStore,
};
use once_cell::sync::Lazy;
use std::sync::Arc;
use std::{collections::HashMap, path::Path, time::Duration};
use tracing::info;
use uuid::Uuid;

use crate::containers::{
    resolve_container_addr, start_with_services, stop_containers, wait_for_healthy,
    wait_for_healthy_at, wait_for_listener_at, LISTENER_WAIT,
};

// ─────────────────────────────────────────────────────────────────────────────
// Helper functions for environment variable decryption
// ─────────────────────────────────────────────────────────────────────────────

fn get_decrypted_env(
    app_id: Uuid,
    state: &StateStore,
    config: &kaien_state::models::KaienConfig,
) -> Result<Option<Vec<String>>> {
    let key = kaien_state::crypto::decode_encryption_key(&config.encryption_key)?;
    let env_vars = state.list_env_vars(app_id)?;
    let result: Vec<String> = env_vars
        .into_iter()
        .map(|e| {
            let decrypted = kaien_state::crypto::decrypt(&e.value, &key)?;
            Ok(format!("{}={}", e.key, decrypted))
        })
        .collect::<Result<Vec<_>>>()?;
    if result.is_empty() {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

fn get_decrypted_env_map(
    app_id: Uuid,
    state: &StateStore,
    config: &kaien_state::models::KaienConfig,
) -> Result<HashMap<String, String>> {
    let key = kaien_state::crypto::decode_encryption_key(&config.encryption_key)?;
    state
        .list_env_vars(app_id)?
        .into_iter()
        .map(|e| {
            let decrypted = kaien_state::crypto::decrypt(&e.value, &key)?;
            Ok((e.key, decrypted))
        })
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// Refactored deploy functions
// ─────────────────────────────────────────────────────────────────────────────

fn restart_policy(serving: bool) -> bollard::models::ContainerUpdateBody {
    use bollard::models::{ContainerUpdateBody, RestartPolicy, RestartPolicyNameEnum};
    ContainerUpdateBody {
        restart_policy: Some(RestartPolicy {
            name: Some(if serving {
                RestartPolicyNameEnum::UNLESS_STOPPED
            } else {
                RestartPolicyNameEnum::NO
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Serialises deploys per app.
///
/// Nothing previously prevented two deploys of the same app running at once, so
/// a doubled click or a retried webhook could run concurrent git operations on
/// one checkout, build twice, start two containers, and race on the app's
/// status — with the loser's container left running and unreferenced.
static DEPLOY_LOCKS: Lazy<DashMap<Uuid, Arc<tokio::sync::Mutex<()>>>> = Lazy::new(DashMap::new);

/// Snapshot for publication recovery. The caller must fence other writers.
pub fn app_busy(app_id: Uuid) -> bool {
    DEPLOY_LOCKS
        .get(&app_id)
        .is_some_and(|lock| lock.try_lock().is_err())
}

/// Serialize lifecycle operations that replace or remove the app's runtime.
pub async fn lock_app(app_id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
    let lock = DEPLOY_LOCKS
        .entry(app_id)
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone();
    lock.lock_owned().await
}

// A long response or upgraded socket can outlive the deployment. Recheck
// ownership under the same lifecycle lock as deploy/stop before retiring
// exact container IDs. Never retain a credential for a different agent.
fn retire_when_idle(
    drain: kaien_proxy::handle::Drain,
    state: &StateStore,
    app_id: Uuid,
    ids: Vec<String>,
    target: Retirement,
) {
    let state = state.clone();
    tokio::spawn(async move {
        if !drain.wait(Duration::from_secs(3600)).await {
            tracing::warn!(%app_id, "Route still active after one hour. Retaining previous containers for inspection");
            return;
        }
        let _guard = lock_app(app_id).await;
        let result = async {
            let app = state
                .get_app(app_id)?
                .ok_or_else(|| anyhow::anyhow!("app removed"))?;
            let AppStatus::Running { container_ids, .. } = app.status else {
                anyhow::bail!("app no longer running")
            };
            ensure!(
                !container_ids.is_empty() && ids.iter().all(|id| !container_ids.contains(id)),
                "runtime ownership changed"
            );
            match target {
                Retirement::Local(docker) => {
                    ensure!(app.server_id.is_none(), "server changed");
                    stop_containers(&ids, &docker).await?;
                }
                Retirement::Remote {
                    server,
                    pin,
                    client,
                } => {
                    ensure!(
                        app.server_id == Some(server.id)
                            && state.agent_key(server.id)?.as_ref() == Some(&pin)
                            && state
                                .get_server(server.id)?
                                .is_some_and(|s| s.agent_url == server.agent_url
                                    && s.agent_token == server.agent_token),
                        "remote identity changed"
                    );
                    for id in ids {
                        client.stop_container(&id).await?;
                        client.remove_container(&id).await?;
                    }
                }
            }
            Ok::<(), anyhow::Error>(())
        }
        .await;
        match result {
            Ok(()) => info!(%app_id,"Deferred container cleanup completed"),
            Err(error) => {
                tracing::warn!(%app_id,%error,"Deferred container cleanup needs inspection")
            }
        }
    });
}

enum Retirement {
    Local(Docker),
    Remote {
        server: Box<kaien_state::models::Server>,
        pin: String,
        client: AgentClient,
    },
}

/// Bounds how many deploys build at once across all apps.
///
/// Builds are CPU, memory and disk heavy; unbounded parallelism exhausts a small
/// node. Half the available cores, at least one.
static BUILD_SLOTS: Lazy<tokio::sync::Semaphore> = Lazy::new(|| {
    let parallelism = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    tokio::sync::Semaphore::new((parallelism / 2).max(1))
});

/// Full 6-step zero-downtime blue-green deploy.
///
/// Deploys of the same app queue rather than run concurrently, and the number
/// building at once is capped globally.
pub async fn deploy(
    app: &App,
    docker: &Docker,
    proxy: &ProxyHandle,
    state: &StateStore,
    trigger: DeployTrigger,
    config: &kaien_state::models::KaienConfig,
) -> Result<DeploymentLog> {
    deploy_with_id(app, docker, proxy, state, trigger, config, Uuid::new_v4()).await
}

/// Select the rollback target before accepting a request. The selection is
/// checked again under the deployment lock before any container is changed.
pub fn rollback_trigger(state: &StateStore, app_id: Uuid) -> Result<DeployTrigger> {
    let current = state.get_current_deployment(app_id)?;
    let previous = state
        .get_rollback_deployment(app_id)?
        .ok_or_else(|| anyhow::anyhow!("No previous successful deployment to roll back to"))?;
    anyhow::ensure!(
        !previous.image.is_empty() && previous.image != "compose",
        "Previous deployment has no reusable image reference"
    );
    Ok(DeployTrigger::Rollback {
        from_deploy_id: current.map(|log| log.id.to_string()).unwrap_or_default(),
        to_deploy_id: previous.id.to_string(),
    })
}

pub async fn deploy_with_id(
    app: &App,
    docker: &Docker,
    proxy: &ProxyHandle,
    state: &StateStore,
    trigger: DeployTrigger,
    config: &kaien_state::models::KaienConfig,
    log_id: Uuid,
) -> Result<DeploymentLog> {
    deploy_candidate(app, docker, proxy, state, (trigger, None), config, log_id).await
}

/// A candidate carries settings for this deployment only. Persist them only
/// if the new container passed health and image identity checks.
pub async fn deploy_candidate(
    app: &App,
    docker: &Docker,
    proxy: &ProxyHandle,
    state: &StateStore,
    request: (DeployTrigger, Option<&ProjectRevision>),
    config: &kaien_state::models::KaienConfig,
    log_id: Uuid,
) -> Result<DeploymentLog> {
    deploy_checked(app, docker, proxy, state, request, config, log_id, |_| {
        Ok(())
    })
    .await
}

/// Placement must still be admissible after waiting for the app's lifecycle
/// lock. Run the final check before starting Docker or contacting an agent.
#[allow(clippy::too_many_arguments)]
pub async fn deploy_checked(
    app: &App,
    docker: &Docker,
    proxy: &ProxyHandle,
    state: &StateStore,
    request: (DeployTrigger, Option<&ProjectRevision>),
    config: &kaien_state::models::KaienConfig,
    log_id: Uuid,
    preflight: impl FnOnce(&App) -> Result<()> + Send,
) -> Result<DeploymentLog> {
    let (trigger, project) = request;
    let gated = proxy
        .routes
        .sleepers
        .get()
        .is_some_and(|g| g.contains_key(&app.domain));
    if gated && matches!(trigger, DeployTrigger::Dengel { .. }) {
        ensure!(!app_busy(app.id), "Application is busy");
        if let Some(record) = state.get_deployment(log_id)? {
            ensure!(
                record.app_id == app.id && record.trigger == trigger,
                "Deployment operation ID is already bound to another command"
            );
            return Ok(record);
        }
    }
    let active = async {
        if gated {
            ensure!(
                deployment_app(state, app.id, &trigger)?.domain == app.domain,
                "Application routes changed. Retry deployment"
            );
        }
        crate::sleep::hold_for_deploy(proxy, &app.domain).await
    }
    .await;
    // Held for the whole deploy. Taken before the build slot so that queued
    // deploys of one app do not occupy build capacity while waiting.
    let _app_guard = if matches!(trigger, DeployTrigger::Dengel { .. }) {
        // Signed commands have a short acceptance window. Never queue one
        // behind a local deploy where it could become stale or be revoked.
        DEPLOY_LOCKS
            .entry(app.id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
            .try_lock_owned()
            .map_err(|_| anyhow::anyhow!("Application is busy"))?
    } else {
        lock_app(app.id).await
    };
    // A re-polled command must never re-run, including after a lost response
    // or a controller restart. Check under the same lock as the actual deploy.
    if matches!(trigger, DeployTrigger::Dengel { .. }) {
        if let Some(record) = state.get_deployment(log_id)? {
            anyhow::ensure!(
                record.app_id == app.id && record.trigger == trigger,
                "Deployment operation ID is already bound to another command"
            );
            return Ok(record);
        }
    }

    // The caller may have fetched the app before waiting on this lock. Refresh
    // now so a queued deploy replaces the containers started by the deploy
    // immediately before it, rather than stale IDs from before it queued.
    let mut log = DeploymentLog::new(log_id, app.id, trigger);
    let serving = !gated || proxy.routes.read().await.contains_key(&app.domain);
    let operation = deployment_app(state, app.id, &log.trigger).and_then(|mut current| {
        ensure!(
            current.server_id == app.server_id,
            "Application target changed while deployment was queued. Review and retry"
        );
        preflight(&current)?;
        if let Some(server_id) = current.server_id {
            ensure!(
                !state.server_in_maintenance(server_id)?,
                "Target server is in maintenance"
            );
            if let Some(recovery) = state.pending_fleet_recovery(current.id)? {
                ensure!(
                    matches!(log.trigger, DeployTrigger::Manual { .. }),
                    "Deploy the reviewed recovery manually before enabling automation"
                );
                ensure!(
                    server_id == recovery.target_id
                        && matches!(&current.source,
                    AppSource::Image { registry: None, image, tag }
                        if image == &recovery.image_digest && tag.is_empty()),
                    "Deployment no longer matches the reviewed recovery target and immutable image"
                );
            }
        }
        if let Err(error) = &active {
            anyhow::bail!("{error:#}");
        }
        if proxy.routes.sleepers.get().is_some() {
            ensure!(
                current.domain == app.domain,
                "Application routes changed. Retry deployment"
            );
            ensure!(
                serving || !matches!(current.status, AppStatus::Running { .. }),
                "Missing serving route after wake"
            );
        }
        if let Some(revision) = project {
            ensure!(
                state.project_keys(current.id)?.is_some()
                    && current.server_id.is_none()
                    && current.domain == app.domain
                    && current.volumes.is_empty(),
                "Expected an unchanged local project without host volumes"
            );
            ensure!(
                state.get_current_deployment(current.id)?.map(|l| l.id) == revision.previous,
                "Project changed. Review the current release and retry"
            );
            ensure!(
                state
                    .bound_services(current.id)?
                    .into_iter()
                    .map(|(id, k)| (k, id))
                    .collect::<std::collections::BTreeMap<_, _>>()
                    == revision.bindings,
                "Service bindings changed. Review the project's attached services"
            );
            current.source = app.source.clone();
            current.port = app.port;
            current.health_check = app.health_check.clone();
        }
        Ok(current)
    });
    let app = match operation {
        Ok(app) => app,
        Err(error) => {
            log.append(&error.to_string());
            log.finish(DeployStatus::Failed);
            state.save_deployment_log(&log)?;
            return Err(error);
        }
    };
    if let DeployTrigger::Dengel { commit, .. } = &log.trigger {
        log.commit = Some(commit.clone());
    }
    if let Some(revision) = project {
        log.commit = revision.commit.clone();
    }
    let requested_commit = match &log.trigger {
        DeployTrigger::Webhook { commit, .. } if !commit.is_empty() => Some(commit.clone()),
        _ => None,
    };
    state.save_deployment_log(&log)?;

    state.update_app_status(
        app.id,
        AppStatus::Deploying {
            started_at: Utc::now(),
        },
    )?;

    let mut switched = false;
    let result = if let Some(server_id) = app.server_id {
        run_remote_deploy(
            &app,
            server_id,
            proxy,
            state,
            &mut log,
            config,
            &mut switched,
        )
        .await
    } else {
        run_deploy(
            &app,
            &mut log,
            log_id,
            LocalDeployContext {
                docker,
                proxy,
                state,
                config,
                project,
                requested_commit: requested_commit.as_deref(),
                switched: &mut switched,
            },
        )
        .await
    };

    match &result {
        Ok(_) => {
            log.finish(DeployStatus::Success);
        }
        Err(e) => {
            log.append(&format!("Deploy failed: {}", e));
            log.finish(DeployStatus::Failed);
            let status = match &app.status {
                // Traffic still points to the preceding healthy deployment
                // when a replacement fails before the switch.
                AppStatus::Running { .. } if !switched => app.status.clone(),
                _ => AppStatus::Failed {
                    error: e.to_string(),
                    at: Utc::now(),
                },
            };
            let _ = state.update_app_status(app.id, status);
            kaien_state::notify::Notifier::new(config.alert_webhook_url.clone()).fire(
                kaien_state::notify::Alert::DeployFailed {
                    app: app.name.clone(),
                    domain: app.domain.clone(),
                    error: e.to_string(),
                },
            );
        }
    }

    state.save_deployment_log(&log)?;
    result.map(|_| log)
}

pub(crate) async fn restore_after_failed_promotion(
    proxy: &ProxyHandle,
    domain: &str,
    previous: Option<std::net::SocketAddr>,
    switched: &mut bool,
) {
    if let Some(addr) = previous {
        proxy.swap_upstream(domain, addr).await;
        *switched = false;
    } else {
        proxy.remove_upstream(domain).await;
    }
}

fn deployment_app(state: &StateStore, app_id: Uuid, trigger: &DeployTrigger) -> Result<App> {
    let mut app = state
        .get_app(app_id)?
        .ok_or_else(|| anyhow::anyhow!("app was deleted while deployment was queued"))?;
    if let DeployTrigger::Dengel {
        image,
        commit,
        rollback,
        ..
    } = trigger
    {
        anyhow::ensure!(
            app.server_id.is_none() && matches!(app.source, AppSource::Image { .. }),
            "Connected deployments require a local image application"
        );
        anyhow::ensure!(
            image.split_once('@').is_some_and(|(_, d)| is_digest(d)),
            "Connected deployments require an immutable image"
        );
        if *rollback {
            let previous = state
                .get_rollback_deployment(app.id)?
                .ok_or_else(|| anyhow::anyhow!("No previous deployment to roll back to"))?;
            let receipt = state
                .get_receipt(app.id, previous.id)?
                .ok_or_else(|| anyhow::anyhow!("Missing rollback receipt"))?;
            anyhow::ensure!(
                receipt.image_ref == *image && receipt.commit.as_ref() == Some(commit),
                "Connected rollback must match the preceding release"
            );
        }
        app.source = AppSource::Image {
            registry: None,
            image: image.clone(),
            tag: String::new(),
        };
    }
    if let DeployTrigger::Rollback { to_deploy_id, .. } = trigger {
        anyhow::ensure!(
            rollback_trigger(state, app.id)? == *trigger,
            "Rollback target changed while the deployment was queued"
        );
        let previous = state
            .get_deployment(Uuid::parse_str(to_deploy_id)?)?
            .ok_or_else(|| anyhow::anyhow!("Rollback deployment is missing"))?;
        let receipt = state.get_receipt(app.id, previous.id)?;
        if let Some(server_id) = app.server_id {
            let pin = state
                .agent_key(server_id)?
                .ok_or_else(|| anyhow::anyhow!("No pinned agent signing key"))?;
            anyhow::ensure!(
                receipt.as_ref().is_some_and(|r| r
                    .remote
                    .as_ref()
                    .is_some_and(|remote| remote.server_id == server_id)
                    && r.image_digest.as_deref().is_some_and(is_digest)
                    && kaien_state::receipts::verify(r, &pin)),
                "Remote rollback requires a verified receipt for this server"
            );
        }
        let (image, tag) = if let Some(digest) = receipt.and_then(|r| r.image_digest) {
            (digest, String::new())
        } else {
            split_image_reference(&previous.image)
        };
        app.source = AppSource::Image {
            registry: None,
            image,
            tag,
        };
    }
    Ok(app)
}

struct LocalDeployContext<'a> {
    docker: &'a Docker,
    proxy: &'a ProxyHandle,
    state: &'a StateStore,
    config: &'a kaien_state::models::KaienConfig,
    project: Option<&'a ProjectRevision>,
    requested_commit: Option<&'a str>,
    switched: &'a mut bool,
}

async fn run_deploy(
    app: &App,
    log: &mut DeploymentLog,
    log_id: Uuid,
    context: LocalDeployContext<'_>,
) -> Result<()> {
    let LocalDeployContext {
        docker,
        proxy,
        state,
        config,
        project,
        requested_commit,
        switched,
    } = context;
    // A restart or rollback of an import must reconstruct the whole signed
    // release, even if the public image and port happen to be identical.
    let mut candidate = app.clone();
    let mut restored = None;
    let mut identity = project
        .map(|r| crate::imported::group(&r.provenance))
        .transpose()?
        .flatten();
    let pinned = project.is_none();
    if project.is_none() && state.project_keys(app.id)?.is_some() {
        let current = state.get_current_deployment(app.id)?.map(|l| l.id);
        if current.is_none() {
            ensure!(
                state
                    .pending_project_source(app.id)?
                    .as_deref()
                    .map(crate::imported::group)
                    .transpose()?
                    .flatten()
                    .is_none(),
                "Review the Compose file again before the first successful deployment"
            );
        }
        let target = match &log.trigger {
            DeployTrigger::Rollback { to_deploy_id, .. } => Some(Uuid::parse_str(to_deploy_id)?),
            _ => current,
        };
        let current_source = current
            .map(|id| state.project_source(app.id, id))
            .transpose()?
            .flatten();
        let was_group = current_source
            .as_deref()
            .map(crate::imported::group)
            .transpose()?
            .flatten()
            .is_some();
        let snapshot = target
            .map(|id| state.project_snapshot(app.id, id))
            .transpose()?
            .flatten();
        if let Some(snapshot) = &snapshot {
            identity = crate::imported::group(&snapshot.provenance)?;
        }
        if was_group || identity.is_some() {
            ensure!(
                matches!(
                    log.trigger,
                    DeployTrigger::Manual { .. }
                        | DeployTrigger::Api
                        | DeployTrigger::Rollback { .. }
                ),
                "Use a reviewed deployment for Compose groups"
            );
            let id = target.ok_or_else(|| anyhow::anyhow!("No deployment to restore"))?;
            let saved =
                snapshot.ok_or_else(|| anyhow::anyhow!("Missing retained deployment settings"))?;
            let receipt = state
                .get_receipt(app.id, id)?
                .ok_or_else(|| anyhow::anyhow!("Missing signed deployment"))?;
            let signer = ReceiptSigner::load(&config.data_dir.join("receipt.key"))?;
            ensure!(
                receipt.id == id
                    && receipt.app_id == app.id
                    && receipt.domain == app.domain
                    && kaien_state::receipts::verify(&receipt, &signer.key_id())
                    && receipt.source.as_ref() == Some(&saved.provenance)
                    && receipt.image_digest.as_deref().is_some_and(is_digest),
                "Cannot verify the retained deployment"
            );
            candidate.port = saved.port;
            candidate.health_check = saved.health_check;
            candidate.source = AppSource::Image {
                registry: None,
                image: receipt.image_digest.unwrap(),
                tag: String::new(),
            };
            restored = Some(ProjectRevision {
                previous: current,
                provenance: saved.provenance,
                commit: receipt.commit,
                encrypted: saved.encrypted,
                bindings: Default::default(),
            });
        }
    }
    let project = restored.as_ref().or(project);
    let app = &candidate;
    if identity.is_some() {
        ensure!(
            state.bound_services(app.id)?.is_empty() && app.volumes.is_empty(),
            "Compose imports require a dedicated stateless app"
        );
        ReceiptSigner::load_or_create(&config.data_dir.join("receipt.key"))?;
    }
    // Only local build/pull/compose work consumes the global build budget.
    // Remote deploys should not occupy a slot while waiting on another host's
    // network and health checks.
    let _build_slot = BUILD_SLOTS
        .acquire()
        .await
        .expect("build semaphore is never closed");

    // ── Step 0: Record the containers this deploy replaces ───────────────────
    //
    // Without this, `log.old_containers` stayed empty for the whole deploy, the
    // drain-and-remove step below was skipped every time, and each deploy left
    // its predecessor running forever. Aside from the resource leak, that also
    // meant every leaked container kept the app's network alias, so the alias
    // round-robined across stale containers instead of naming the live one.
    log.old_containers = match &app.status {
        AppStatus::Running { container_ids, .. } => container_ids.clone(),
        _ => Vec::new(),
    };
    if !log.old_containers.is_empty() {
        log.append(&format!(
            "Replacing {} running container(s)",
            log.old_containers.len()
        ));
    }

    // ── Step 1: Build or pull image ──────────────────────────────────────────
    let (image, new_containers) = match &app.source {
        AppSource::Git {
            url,
            branch,
            commit,
        } => {
            log.append(&format!("Cloning {} @ {}", url, branch));
            let desired = commit.as_deref().or(requested_commit);
            let (repo_path, resolved_commit) =
                clone_or_fetch(url, branch, desired, app.id, &config.data_dir).await?;
            log.commit = Some(resolved_commit);

            log.append("Building Docker image...");
            let image = build_image(
                &repo_path,
                &app.build,
                app.id,
                log_id,
                docker,
                &mut |line| log.append(line),
            )
            .await?;

            let mut decrypted_env = get_decrypted_env(app.id, state, config)?;
            let networks =
                crate::services::container_bindings(state, app.id, config, &mut decrypted_env)
                    .await?;
            log.append("Starting new containers...");
            let new_containers =
                start_with_services(&image, app, log_id, docker, decrypted_env, config, networks)
                    .await?;

            (image, new_containers)
        }
        AppSource::Image {
            registry,
            image,
            tag,
        } => {
            log.append(&format!("Pulling {}:{}...", image, tag));
            let image = if is_digest(image) && tag.is_empty() {
                let inspection = docker.inspect_image(image).await?;
                anyhow::ensure!(
                    inspection.id.as_deref() == Some(image),
                    "The retained image does not match the recorded digest"
                );
                image.clone()
            } else {
                let auth = if matches!(log.trigger, DeployTrigger::Dengel { .. }) {
                    image
                        .split_once('@')
                        .and_then(|(repository, _)| config.registry_auth.get(repository))
                } else {
                    None
                };
                pull_image(auth, registry.as_deref(), image, tag, docker, &mut |line| {
                    if auth.is_none() {
                        log.append(line);
                    }
                })
                .await?
            };

            // Freeze the public image before pulling any private images.
            let image = if identity.is_some() {
                docker
                    .inspect_image(&image)
                    .await?
                    .id
                    .filter(|s| is_digest(s))
                    .ok_or_else(|| anyhow::anyhow!("Cannot resolve the public Compose image"))?
            } else {
                image
            };
            let mut decrypted_env = if let Some(revision) = project {
                let old = state
                    .project_keys(app.id)?
                    .ok_or_else(|| anyhow::anyhow!("Unknown project"))?;
                let key = kaien_state::crypto::decode_encryption_key(&config.encryption_key)?;
                let mut values = revision.encrypted.clone();
                for var in state.list_env_vars(app.id)? {
                    if !old.contains(&var.key) {
                        ensure!(
                            !values.contains_key(&var.key),
                            "A declared variable conflicts with operator-managed environment"
                        );
                        values.insert(var.key, var.value);
                    }
                }
                Some(
                    values
                        .into_iter()
                        .map(|(k, v)| {
                            Ok(format!("{}={}", k, kaien_state::crypto::decrypt(&v, &key)?))
                        })
                        .collect::<Result<Vec<_>>>()?,
                )
            } else {
                get_decrypted_env(app.id, state, config)?
            };
            let new_containers = if let Some(spec) = identity.as_mut() {
                log.append("Starting reviewed services on a new private network...");
                let group = crate::imported::Group {
                    app,
                    docker,
                    config,
                    operation: log_id,
                    variables: decrypted_env.unwrap_or_default(),
                };
                group.start(spec, &image, pinned).await?
            } else {
                let networks =
                    crate::services::container_bindings(state, app.id, config, &mut decrypted_env)
                        .await?;
                log.append("Starting new containers...");
                start_with_services(&image, app, log_id, docker, decrypted_env, config, networks)
                    .await?
            };

            (image, new_containers)
        }
        AppSource::Compose {
            git_url,
            branch,
            compose_file,
            service_name,
        } => {
            log.append(&format!("Cloning {} @ {}", git_url, branch));
            let (repo_path, commit) =
                clone_or_fetch(git_url, branch, requested_commit, app.id, &config.data_dir).await?;
            log.commit = Some(commit);

            log.append(&format!(
                "Deploying via Docker Compose (file: {})",
                compose_file
            ));

            // Pass secrets in the child process environment. Writing a .env
            // file left plaintext credentials in the persistent checkout and,
            // under the default umask, made that file world-readable.
            let env_vars = get_decrypted_env(app.id, state, config)?.unwrap_or_default();

            // Older Kaien releases wrote these exact values into the managed
            // checkout. Remove only a byte-for-byte match, so a repository's
            // own `.env` is never guessed at or destroyed.
            let legacy_env_path = repo_path.join(".env");
            if let Ok(contents) = tokio::fs::read_to_string(&legacy_env_path).await {
                let legacy_contents = env_vars.join("\n") + "\n";
                if contents == legacy_contents {
                    tokio::fs::remove_file(&legacy_env_path).await?;
                    log.append("Removed legacy plaintext Compose environment file");
                }
            }

            let project_name = format!("kaien-{}", app.id);

            // Run docker compose up
            let mut command = tokio::process::Command::new("docker");
            command
                .arg("compose")
                // Do not let an unrelated or stale checkout `.env` inject
                // interpolation values. App secrets arrive in the child env.
                .arg("--env-file")
                .arg("/dev/null")
                .arg("-p")
                .arg(&project_name)
                .arg("-f")
                .arg(compose_file)
                .arg("up")
                .arg("-d")
                .arg("--remove-orphans")
                .current_dir(&repo_path);
            for entry in env_vars {
                if let Some((key, value)) = entry.split_once('=') {
                    command.env(key, value);
                }
            }
            let output = command.output().await?;

            if !output.status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                anyhow::bail!("Docker Compose failed: {}", err);
            }

            log.append("Docker Compose up successful");

            // Find container IDs for the project
            let containers = bollard::query_parameters::ListContainersOptionsBuilder::default()
                .all(true)
                .filters(&std::collections::HashMap::from([(
                    "label".to_string(),
                    vec![format!("com.docker.compose.project={}", project_name)],
                )]))
                .build();
            let list = docker.list_containers(Some(containers)).await?;
            let ids: Vec<String> = list
                .into_iter()
                .filter(|c| !c.labels.as_ref().is_some_and(crate::compose::one_off))
                .filter(|c| {
                    if let Some(target) = service_name {
                        c.labels
                            .as_ref()
                            .and_then(|l| l.get("com.docker.compose.service"))
                            .map(|s| s == target)
                            .unwrap_or(false)
                    } else {
                        true
                    }
                })
                .filter_map(|c| c.id)
                .collect();

            if ids.is_empty() {
                anyhow::bail!("No containers found for project {}", project_name);
            }

            ("compose".to_string(), ids)
        }
    };

    // Limit concurrent build/pull/start work, not health polling or the
    // deliberate drain delay after traffic has already moved.
    drop(_build_slot);

    log.image = image.clone();
    log.new_containers = new_containers.clone();
    let _ = state.save_deployment_log(log);

    // ── Step 2: Health check ──────────────────────────────────────────────────
    log.append("Containers are running.");

    let public = if identity.is_some() {
        &new_containers[..1]
    } else {
        &new_containers[..]
    };
    let connected = matches!(log.trigger, DeployTrigger::Dengel { .. });
    let ready: Result<_> = async {
        if let Some(spec) = &identity {
            log.append("Checking TCP readiness of private services...");
            crate::imported::ready(spec, &new_containers, docker, LISTENER_WAIT).await?;
        }
        if let Some(hc) = &app.health_check {
            log.append("Waiting for health check...");
            if let Err(e) = wait_for_healthy(public, hc, app.port, docker).await {
                log.append(&format!("Health check failed: {}", e));
                anyhow::bail!("Health check failed: {}", e);
            }
        } else {
            // No health check declared: still refuse to route to a container
            // that is not listening. See `wait_for_listener_at`.
            log.append(
                "No health check configured; waiting for the app port to accept connections...",
            );
            let addr = resolve_container_addr(&new_containers, app.port, docker).await?;
            if let Err(e) = wait_for_listener_at(addr, LISTENER_WAIT).await {
                log.append(&format!("Listener check failed: {}", e));
                anyhow::bail!("Listener check failed: {}", e);
            }
        }

        let new_addr = resolve_container_addr(&new_containers, app.port, docker).await?;
        if connected || project.is_some() {
            let proof = inspect_runtime(docker, &image, public)
                .await
                .and_then(|observed| {
                    if let DeployTrigger::Dengel {
                        expected_image_digest,
                        artifact_digest,
                        ..
                    } = &log.trigger
                    {
                        ensure!(
                            expected_image_digest.as_ref() == Some(&observed)
                                && artifact_digest.as_deref().is_some_and(is_digest),
                            "Image does not match verified build evidence"
                        );
                    }
                    Ok(())
                });
            proof?;
        }
        if let Some(spec) = &identity {
            crate::imported::ready(spec, &new_containers, docker, Duration::from_secs(2)).await?;
            log.append("All private services ready and image IDs verified.");
        }
        Ok(new_addr)
    }
    .await;
    let new_addr = match ready {
        Ok(addr) => addr,
        Err(error) => {
            stop_containers(&new_containers, docker).await?;
            return Err(error);
        }
    };
    log.append("Switching traffic to new containers...");
    let drain = proxy.swap_and_drain(&app.domain, new_addr).await;
    let old_addr = drain.previous();
    *switched = true;
    let promote = async {
        if connected {
            // An unproven candidate must never restart on a subsequent boot.
            watch_release(app, new_addr, docker, &image, &new_containers).await?;
        }
        // Compose owns its own restart policies. The local Docker path has
        // exactly one replica and leaves candidates at Docker's default "no"
        // until all health checks, including the observation window, pass.
        if !matches!(app.source, AppSource::Compose { .. }) {
            for id in &new_containers {
                docker.update_container(id, restart_policy(true)).await?;
            }
            // Prevent the previous revision from coming back during drain,
            // even if the host reboots before Docker removes it.
            for id in &log.old_containers {
                match docker.update_container(id, restart_policy(false)).await {
                    Ok(())
                    | Err(bollard::errors::Error::DockerResponseServerError {
                        status_code: 404,
                        ..
                    }) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        if let Some(revision) = project {
            if let Some(spec) = &identity {
                let recorded = ProjectRevision {
                    previous: revision.previous,
                    commit: revision.commit.clone(),
                    provenance: format!("{}{spec}", crate::imported::PREFIX),
                    encrypted: revision.encrypted.clone(),
                    bindings: revision.bindings.clone(),
                };
                state.promote_project(app, &recorded, log.id)?;
            } else {
                state.promote_project(app, revision, log.id)?;
            }
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if let Err(error) = promote {
        if project.is_some() {
            for id in &log.old_containers {
                let _ = docker.update_container(id, restart_policy(true)).await;
            }
        }
        restore_after_failed_promotion(proxy, &app.domain, old_addr, switched).await;
        if old_addr.is_some() {
            log.append("Promotion failed after cutover, restored the previous upstream");
        }
        stop_containers(&new_containers, docker).await?;
        return Err(error);
    }

    // ── Step 5: Drain and remove old containers ───────────────────────────────
    let old_containers: Vec<String> = log.old_containers.clone();
    if !old_containers.is_empty() && drain.wait(Duration::from_secs(5)).await {
        log.append("Previous route drained.");
        let old_containers: Vec<_> = old_containers
            .into_iter()
            .filter(|id| !new_containers.contains(id))
            .collect();
        // Traffic already points at the new container, so a cleanup failure must
        // not fail the deploy — that would report a live, healthy release as
        // failed. Surface it and carry on.
        if let Err(e) = stop_containers(&old_containers, docker).await {
            log.append(&format!(
                "Warning: could not remove {} old container(s): {}",
                old_containers.len(),
                e
            ));
        }
    } else if !old_containers.is_empty() {
        log.append("Previous route still active. Cleanup deferred until requests finish.");
        retire_when_idle(
            drain,
            state,
            app.id,
            old_containers,
            Retirement::Local(docker.clone()),
        );
    }

    // ── Step 6: Persist state ─────────────────────────────────────────────────
    let status = AppStatus::Running {
        container_ids: new_containers,
        since: Utc::now(),
        health: HealthStatus::Healthy,
    };
    state.update_app_status(app.id, status)?;
    state.update_app_last_deployed(app.id)?;

    // ── Step 7: Issue a signed receipt ────────────────────────────────────────
    //
    // After the swap, so a receipt only exists for a deployment that actually
    // took traffic. Failures here are logged and swallowed: the release is live
    // and healthy, and refusing to record it would not make it less live.
    if let Err(e) = issue_receipt(app, &image, log, state, docker, &config.data_dir).await {
        log.append(&format!(
            "Warning: could not issue a deployment receipt: {e}"
        ));
    }

    info!("Deploy complete for {} → {}", app.domain, new_addr);
    Ok(())
}

/// Check actual container image IDs against the immutable reference.
pub async fn inspect_runtime(
    docker: &Docker,
    image: &str,
    containers: &[String],
) -> Result<String> {
    let digest = docker
        .inspect_image(image)
        .await?
        .id
        .filter(|id| is_digest(id))
        .ok_or_else(|| anyhow::anyhow!("Unresolved image ID"))?;
    anyhow::ensure!(!containers.is_empty(), "No running containers");
    for id in containers {
        let observed = docker
            .inspect_container(
                id,
                None::<bollard::query_parameters::InspectContainerOptions>,
            )
            .await?;
        anyhow::ensure!(
            observed.image.as_ref() == Some(&digest)
                && observed.state.and_then(|s| s.running) == Some(true),
            "Running container does not match the deployment image"
        );
    }
    Ok(digest)
}

pub async fn probe_release(app: &App, addr: std::net::SocketAddr) -> Result<()> {
    if let Some(hc) = &app.health_check {
        anyhow::ensure!(hc.path.starts_with('/'), "Invalid health check path");
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(u64::from(hc.timeout_secs.clamp(1, 10))))
            .build()?
            .get(format!("http://{addr}{}", hc.path))
            .send()
            .await?;
        anyhow::ensure!(
            response.status().is_success(),
            "Unhealthy response after cutover"
        );
    } else {
        wait_for_listener_at(addr, Duration::from_secs(2)).await?;
    }
    Ok(())
}

async fn watch_release(
    app: &App,
    addr: std::net::SocketAddr,
    docker: &Docker,
    image: &str,
    containers: &[String],
) -> Result<()> {
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_secs(2)).await;
        probe_release(app, addr).await?;
        inspect_runtime(docker, image, containers).await?;
    }
    Ok(())
}

/// Refuse a remote deploy of an app that declares volumes, rather than
/// letting it report success and run without them.
///
/// `DeployJob` carries no volumes and the agent builds a `HostConfig` with
/// networking and port bindings only, so the mounts would simply not happen -
/// and nothing downstream would say so. For dengel that is the worst possible
/// shape of failure, because the alias decides what runs *by* what is
/// mounted: the container comes up, health checks pass, and it is serving the
/// wrong binary.
///
/// Propagating mounts to agents is a separate change rather than a larger
/// version of this one. `allowed_volume_roots` describes the filesystem of
/// the box it is configured on, so the orchestrator's roots say nothing about
/// what is safe to mount on an agent's host; the agent needs its own roots
/// and its own validation. An older agent silently ignoring a new job field
/// would also put the silent success straight back, so the propagation needs
/// the agent to report what it actually applied.
fn ensure_remote_deploy_can_honour_volumes(app: &App) -> Result<()> {
    if !app.volumes.is_empty() {
        anyhow::bail!(
            "app '{}' declares {} volume mount(s), which remote deployment cannot \
             apply; deploy it on the orchestrator's own host, or remove the mounts",
            app.name,
            app.volumes.len()
        );
    }
    Ok(())
}

async fn run_remote_deploy(
    app: &App,
    server_id: Uuid,
    proxy: &ProxyHandle,
    state: &StateStore,
    log: &mut DeploymentLog,
    config: &kaien_state::models::KaienConfig,
    switched: &mut bool,
) -> Result<()> {
    ensure_remote_deploy_can_honour_volumes(app)?;

    log.append("Initializing remote deployment...");
    let server = state
        .get_server(server_id)?
        .ok_or_else(|| anyhow::anyhow!("Server not found"))?;
    let key = kaien_state::crypto::decode_encryption_key(&config.encryption_key)?;
    let token = kaien_state::crypto::decrypt_secret(&server.agent_token, &key)?;
    let client = AgentClient::new(server.agent_url.clone(), token)?;
    let pin = state.agent_key(server_id)?.ok_or_else(|| {
        anyhow::anyhow!("Pin this agent's signing key with kaien server trust before deploying")
    })?;

    // Captured before the deploy overwrites app.status, exactly as the local
    // path does — this is what makes draining the old container possible at
    // all after the swap.
    let old_container_ids: Vec<String> = match &app.status {
        AppStatus::Running { container_ids, .. } => container_ids.clone(),
        _ => Vec::new(),
    };

    let image = match &app.source {
        AppSource::Image {
            registry,
            image,
            tag,
        } => {
            let image = registry
                .as_ref()
                .map(|registry| format!("{registry}/{image}"))
                .unwrap_or_else(|| image.clone());
            if tag.is_empty() {
                image
            } else {
                format!("{image}:{tag}")
            }
        }
        _ => anyhow::bail!("Only Image source is currently supported for remote deployments"),
    };

    log.image = image.clone();
    let _ = state.save_deployment_log(log);

    log.append(&format!("Sending deploy job to agent {}...", server.name));

    let env = get_decrypted_env_map(app.id, state, config)?;

    let job = DeployJob {
        job_id: log.id,
        app_id: app.id,
        app_name: app.name.clone(),
        image: image.clone(),
        port: app.port,
        domain: app.domain.clone(),
        aliases: vec![],
        env,
        health_check_path: app.health_check.as_ref().map(|hc| hc.path.clone()),
        // Bridge, publishing to a Docker-assigned port — never "host". Host
        // networking means every container shares the same port, so a
        // redeploy could only ever start after the old container gave that
        // port up: a guaranteed downtime window, and in practice a start
        // failure (port already in use) for any app already running. Bridge
        // mode lets the new container get its own port and come up — and be
        // health-checked — while the old one is still bound to its own port
        // and still serving traffic.
        network: "bridge".to_string(),
    };

    let request = AgentJob {
        job,
        server_id,
        trigger: log.trigger.clone(),
        previous_image_digest: state.latest_receipt_digest(app.id)?,
    };
    let result = client.deploy(&request).await?;
    if !result.response.success {
        anyhow::bail!("Agent deployment failed: {}", result.response.message);
    }
    // Never use an unverifiable container ID for cleanup. It might name the
    // currently serving container or a different app on the host.
    request.verify_start(&result, &pin)?;
    let response = result.response;
    let host_port = response.host_port.expect("verified published port");
    let receipt = result.receipt.expect("verified remote receipt");
    log.old_containers = old_container_ids.clone();
    log.new_containers = response.container_id.iter().cloned().collect();

    let new_addr = tokio::net::lookup_host((server.hostname.as_str(), host_port))
        .await?
        .next()
        .ok_or_else(|| anyhow::anyhow!("could not resolve agent hostname {}", server.hostname))?;

    // The agent reports "container started," not "container ready" — those are
    // not the same claim. Without gating here, traffic would move onto a
    // container that has never answered a request, the exact bug this closes.
    if let Some(hc) = &app.health_check {
        log.append("Waiting for remote health check...");
        if let Err(e) = wait_for_healthy_at(new_addr, hc).await {
            log.append(&format!("Remote health check failed: {e}"));
            if let Some(container_id) = &response.container_id {
                if let Err(cleanup_err) = client.remove_container(container_id).await {
                    log.append(&format!(
                        "Warning: could not remove unhealthy remote container {container_id}: {cleanup_err}"
                    ));
                }
            }
            return Err(e.context("remote deploy did not become healthy"));
        }
    } else {
        log.append(
            "No health check configured; waiting for the remote app port to accept connections...",
        );
        if let Err(e) = wait_for_listener_at(new_addr, LISTENER_WAIT).await {
            log.append(&format!("Remote listener check failed: {e}"));
            if let Some(container_id) = &response.container_id {
                if let Err(cleanup_err) = client.remove_container(container_id).await {
                    log.append(&format!(
                        "Warning: could not remove unlistening remote container {container_id}: {cleanup_err}"
                    ));
                }
            }
            return Err(e.context("remote deploy never accepted connections"));
        }
    }

    if state.agent_key(server_id)?.as_deref() != Some(&pin) {
        if let Some(id) = &response.container_id {
            let _ = client.remove_container(id).await;
        }
        anyhow::bail!("Agent signing key was revoked during deployment");
    }
    log.append("Switching traffic to remote server...");
    let drain = proxy.swap_and_drain(&app.domain, new_addr).await;
    *switched = true;

    // Only after traffic has moved: drain and remove the previous
    // container(s) after the last upstream lease expires. Non-fatal — the new
    // release is already live and healthy, and a cleanup failure here must
    // not report a working deploy as failed.
    if !old_container_ids.is_empty() && drain.wait(Duration::from_secs(5)).await {
        log.append("Previous remote route drained.");
        for old_id in &old_container_ids {
            if response.container_id.as_ref() == Some(old_id) {
                continue;
            }
            if let Err(e) = client.stop_container(old_id).await {
                log.append(&format!(
                    "Warning: could not stop old remote container {old_id}: {e}"
                ));
                continue;
            }
            if let Err(e) = client.remove_container(old_id).await {
                log.append(&format!(
                    "Warning: could not remove old remote container {old_id}: {e}"
                ));
            }
        }
    } else if !old_container_ids.is_empty() {
        log.append("Previous remote route still active. Cleanup deferred until requests finish.");
        retire_when_idle(
            drain,
            state,
            app.id,
            old_container_ids,
            Retirement::Remote {
                server: Box::new(server),
                pin,
                client,
            },
        );
    }

    let status = AppStatus::Running {
        container_ids: response.container_id.into_iter().collect(),
        since: Utc::now(),
        health: HealthStatus::Healthy,
    };
    state.update_app_status(app.id, status)?;
    state.update_app_last_deployed(app.id)?;

    if let Err(error) = state.save_receipt(&receipt) {
        log.append(&format!(
            "Warning: could not persist agent receipt: {error}"
        ));
    }

    info!("Remote deploy complete for {} → {}", app.domain, new_addr);
    Ok(())
}

pub(super) fn split_image_reference(reference: &str) -> (String, String) {
    if reference.contains('@') {
        return (reference.to_string(), String::new());
    }
    let slash = reference.rfind('/');
    match reference
        .rfind(':')
        .filter(|colon| slash.is_none_or(|slash| *colon > slash))
    {
        Some(colon) => (
            reference[..colon].to_string(),
            reference[colon + 1..].to_string(),
        ),
        None => (reference.to_string(), "latest".to_string()),
    }
}

// A rollback reuses an image. Carry the original Git identity forward only
// when both the signed target and the running containers identify that image.
// Service changes and push approvals belong to the old review, not this one.
fn restored_git(
    target: &DeploymentReceipt,
    app: &App,
    digest: &str,
    signer: &ReceiptSigner,
) -> Option<(String, String)> {
    if target.app_id != app.id
        || target.app_name != app.name
        || target.domain != app.domain
        || target.remote.is_some()
        || !is_digest(digest)
        || target.image_digest.as_deref() != Some(digest)
        || !kaien_state::receipts::verify(target, &signer.key_id())
    {
        return None;
    }
    let raw = target.source.as_deref()?.strip_prefix("project:git:")?;
    let prior: serde_json::Value = serde_json::from_str(raw).ok()?;
    let mut git = prior["git"].clone();
    let commit = target.commit.as_ref()?;
    if git["commit"].as_str()? != commit {
        return None;
    }
    git["auto_deploy"] = serde_json::json!(false);
    let restored =
        serde_json::json!({"source":prior["source"],"git":git,"restored_from":target.id});
    Some((commit.clone(), format!("project:git:{restored}")))
}

/// Record what was deployed, signed, so it can be checked later.
///
/// The digest rather than the tag is the claim: `kaien-app:build-7` can be
/// repointed at any time, where `sha256:…` names the bytes that ran.
async fn issue_receipt(
    app: &App,
    image_ref: &str,
    log: &mut DeploymentLog,
    state: &StateStore,
    docker: &Docker,
    data_dir: &Path,
) -> Result<()> {
    let signer = ReceiptSigner::load_or_create(&data_dir.join("receipt.key"))?;

    let source = match &app.source {
        AppSource::Git { url, .. } => Some(url.clone()),
        AppSource::Compose { git_url, .. } => Some(git_url.clone()),
        AppSource::Image { .. } => match &log.trigger {
            DeployTrigger::Dengel {
                artifact_digest: Some(hash),
                ..
            } => Some(format!("dengel:{hash}")),
            _ => state.project_source(app.id, log.id)?,
        },
    };
    let identified = source.as_deref().is_some_and(|s| s.starts_with("project:"));
    let compose = if matches!(app.source, AppSource::Compose { .. }) {
        Some(crate::compose::baseline(docker, app, &log.new_containers).await?)
    } else {
        None
    };

    let mut receipt = DeploymentReceipt {
        id: log.id,
        app_id: app.id,
        app_name: app.name.clone(),
        domain: app.domain.clone(),
        commit: log.commit.clone(),
        source: source.clone(),
        image_digest: if compose.is_some() {
            None
        } else if identified || matches!(log.trigger, DeployTrigger::Dengel { .. }) {
            let ids = if source
                .as_deref()
                .is_some_and(|s| s.starts_with(crate::imported::PREFIX))
            {
                &log.new_containers[..1]
            } else {
                &log.new_containers[..]
            };
            Some(inspect_runtime(docker, image_ref, ids).await?)
        } else {
            kaien_build::image_digest(image_ref, docker).await
        },
        image_ref: image_ref.to_string(),
        trigger: log.trigger.clone(),
        previous_image_digest: state.latest_receipt_digest(app.id).unwrap_or(None),
        deployed_at: Utc::now(),
        signature: None,
        signing_key_id: None,
        compose,
        remote: None,
    };
    if let DeployTrigger::Rollback { to_deploy_id, .. } = &log.trigger {
        let id = Uuid::parse_str(to_deploy_id)?;
        if let Some(target) = state.get_receipt(app.id, id)?.filter(|r| {
            r.id == id
                && r.source
                    .as_deref()
                    .is_some_and(|s| s.starts_with("project:git:"))
        }) {
            let digest = inspect_runtime(docker, image_ref, &log.new_containers).await?;
            receipt.image_digest = Some(digest.clone());
            if let Some((commit, source)) = restored_git(&target, app, &digest, &signer) {
                log.commit = Some(commit.clone());
                receipt.commit = Some(commit);
                receipt.source = Some(source);
            }
        }
    }
    signer.sign(&mut receipt);

    state.save_receipt(&receipt)?;
    info!(
        "Receipt {} issued for {} (commit {}, digest {})",
        receipt.id,
        app.domain,
        receipt.commit.as_deref().unwrap_or("none"),
        receipt.image_digest.as_deref().unwrap_or("unknown"),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::ensure_remote_deploy_can_honour_volumes;
    use kaien_state::models::{App, AppSource, AppStatus, BuildConfig, VolumeMount};
    use uuid::Uuid;

    #[tokio::test(flavor = "multi_thread")]
    async fn deferred_remote_cleanup_obeys_leases_and_rechecks_ownership() {
        use super::{retire_when_idle, AgentClient, HealthStatus, ReceiptSigner, Retirement};
        use kaien_state::models::{Server, ServerStatus};
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::time::timeout;

        let dir = tempfile::tempdir().unwrap();
        let db = kaien_state::StateStore::open(dir.path().join("kaien.db")).unwrap();
        let pin = ReceiptSigner::load_or_create(&dir.path().join("key"))
            .unwrap()
            .key_id();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut app = app_with(vec![]);
        let server = Server {
            id: app.server_id.unwrap(),
            name: "test".into(),
            hostname: "localhost".into(),
            agent_url: format!("http://{}", listener.local_addr().unwrap()),
            agent_token: "fixture".into(),
            status: ServerStatus::Unknown,
            last_seen: None,
            created_at: chrono::Utc::now(),
        };
        db.add_server(&server).unwrap();
        db.pin_agent_key(server.id, Some(&pin)).unwrap();
        app.status = AppStatus::Running {
            container_ids: vec!["live".into()],
            since: chrono::Utc::now(),
            health: HealthStatus::Healthy,
        };
        db.create_app(&app).unwrap();
        let proxy = kaien_proxy::handle::ProxyHandle::new();
        let a = "127.0.0.1:8081".parse().unwrap();
        let b = "127.0.0.1:8082".parse().unwrap();
        let schedule = |drain, id: &str| {
            let client = AgentClient::new(server.agent_url.clone(), "fixture".into()).unwrap();
            retire_when_idle(
                drain,
                &db,
                app.id,
                vec![id.to_string()],
                Retirement::Remote {
                    server: Box::new(server.clone()),
                    pin: pin.clone(),
                    client,
                },
            );
        };
        let quiet = async || {
            assert!(timeout(Duration::from_millis(150), listener.accept())
                .await
                .is_err());
        };
        proxy.add_route("app.test,alias.test".into(), a).await;
        schedule(proxy.swap_and_drain("app.test", b).await, "retired");
        quiet().await;
        proxy.remove_upstream("alias.test").await;
        timeout(Duration::from_secs(5), async {
            for (method, body) in [
                ("POST /stop ", r#"{"container_id":"retired"}"#),
                ("DELETE /container/retired ", ""),
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    assert!(bytes.len() < 8192);
                    bytes.push(stream.read_u8().await.unwrap());
                }
                assert!(bytes.starts_with(method.as_bytes()));
                let mut data = vec![0; body.len()];
                stream.read_exact(&mut data).await.unwrap();
                assert_eq!(data, body.as_bytes());
                stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
            }
        })
        .await
        .unwrap();
        schedule(proxy.swap_and_drain("app.test", a).await, "live");
        quiet().await;
        proxy.add_route("alias.test".into(), a).await;
        schedule(proxy.swap_and_drain("app.test", b).await, "retired");
        db.pin_agent_key(server.id, None).unwrap();
        proxy.remove_upstream("alias.test").await;
        quiet().await;
    }

    #[test]
    fn rollback_restores_verified_git_identity_without_approvals() {
        use super::{restored_git, DeployTrigger, DeploymentReceipt, ReceiptSigner};
        let dir = tempfile::tempdir().unwrap();
        let signer = ReceiptSigner::load_or_create(&dir.path().join("key")).unwrap();
        let mut app = app_with(vec![]);
        app.server_id = None;
        let digest = format!("sha256:{}", "1".repeat(64));
        let commit = "b".repeat(40);
        let mut target = DeploymentReceipt {
            id: Uuid::new_v4(),
            app_id: app.id,
            app_name: app.name.clone(),
            domain: app.domain.clone(),
            commit: Some(commit.clone()),
            source: None,
            image_digest: Some(digest.clone()),
            image_ref: "build".into(),
            trigger: DeployTrigger::Api,
            previous_image_digest: None,
            deployed_at: chrono::Utc::now(),
            signature: None,
            signing_key_id: None,
            compose: None,
            remote: None,
        };
        for host in ["git.dengel.dev", "github.com"] {
            let url = format!("https://{host}/demo/app.git");
            let data = serde_json::json!({"git":{"repository":url,"commit":commit,"auto_deploy":true},"source":"demo","approvals":{"db":"16.7"}});
            target.source = Some(format!("project:git:{data}"));
            signer.sign(&mut target);
            let (revision, source) = restored_git(&target, &app, &digest, &signer).unwrap();
            let origin: serde_json::Value =
                serde_json::from_str(source.strip_prefix("project:git:").unwrap()).unwrap();
            assert_eq!(revision, commit);
            assert_eq!(origin["git"]["repository"], url);
            assert_eq!(origin["git"]["auto_deploy"], false);
            assert!(origin.get("approvals").is_none());
            assert!(restored_git(
                &target,
                &app,
                &format!("sha256:{}", "2".repeat(64)),
                &signer
            )
            .is_none());
            assert!(restored_git(&target, &app_with(vec![]), &digest, &signer).is_none());
            target.source = Some(format!(
                "project:git:{}",
                serde_json::json!({"git":{"repository":"other","commit":commit}})
            ));
            assert!(restored_git(&target, &app, &digest, &signer).is_none());
        }
    }

    #[test]
    fn only_serving_revisions_restart_and_other_limits_stay_unchanged() {
        for (serving, expected) in [(true, "unless-stopped"), (false, "no")] {
            assert_eq!(
                serde_json::to_value(super::restart_policy(serving)).unwrap(),
                serde_json::json!({"RestartPolicy": {"Name": expected}})
            );
        }
    }

    fn app_with(volumes: Vec<VolumeMount>) -> App {
        App {
            id: Uuid::new_v4(),
            server_id: Some(Uuid::new_v4()),
            name: "test-app".into(),
            domain: "test-app.example.test".into(),
            source: AppSource::Image {
                registry: None,
                image: "nginx".into(),
                tag: "latest".into(),
            },
            build: BuildConfig::default(),
            port: 3000,
            replicas: 1,
            health_check: None,
            auto_deploy: false,
            volumes,
            memory_limit_mb: None,
            deploy_token: "tok".into(),
            status: AppStatus::Idle,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            last_deployed_at: None,
        }
    }

    fn running_local_app() -> App {
        let mut app = app_with(vec![]);
        app.server_id = None;
        app.status = AppStatus::Running {
            container_ids: vec!["synthetic".into()],
            since: chrono::Utc::now(),
            health: kaien_state::models::HealthStatus::Healthy,
        };
        app
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn reload_never_republishes_a_busy_or_sleeping_route() {
        use super::{Docker, ProxyHandle, StateStore};
        use crate::reload::reload_routes;
        let directory = tempfile::tempdir().unwrap();
        let db = StateStore::open(directory.path().join("kaien.db")).unwrap();
        let app = running_local_app();
        db.create_app(&app).unwrap();
        let docker =
            Docker::connect_with_http("http://127.0.0.1:1", 1, bollard::API_DEFAULT_VERSION)
                .unwrap();
        let proxy = ProxyHandle::new();
        let lock = crate::deploy::lock_app(app.id).await;
        let report = reload_routes(&db, &docker, &proxy).await.unwrap();
        assert_eq!(report.unresolved[0].1, "Application is busy");
        drop(lock);
        let (gate, _) = kaien_proxy::idle::Gate::new(true);
        assert!(proxy
            .routes
            .sleepers
            .set(std::collections::HashMap::from([(
                app.domain.clone(),
                gate
            )]))
            .is_ok());
        let report = reload_routes(&db, &docker, &proxy).await.unwrap();
        assert!(report.unresolved[0].1.starts_with("Wake the application"));
        // Startup can miss a route while Docker is unavailable. An awake
        // gate must allow a retry, just like an app without sleep enabled.
        let plain = reload_routes(&db, &docker, &ProxyHandle::new())
            .await
            .unwrap();
        let awake = ProxyHandle::new();
        let (ready, _) = kaien_proxy::idle::Gate::new(false);
        assert!(awake
            .routes
            .sleepers
            .set(std::collections::HashMap::from([(
                app.domain.clone(),
                ready
            )]))
            .is_ok());
        let retried = reload_routes(&db, &docker, &awake).await.unwrap();
        assert_eq!(retried.unresolved, plain.unresolved);
        assert!(!retried.unresolved.is_empty());
        assert!(proxy.routes.read().await.is_empty());
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn failed_wake_records_the_issued_id_and_does_not_replace_the_app() {
        let directory = tempfile::tempdir().unwrap();
        let db = kaien_state::StateStore::open(directory.path().join("kaien.db")).unwrap();
        let app = running_local_app();
        db.create_app(&app).unwrap();
        let proxy = kaien_proxy::ProxyHandle::new();
        let (gate, mut rx) = kaien_proxy::idle::Gate::new(true);
        assert!(proxy
            .routes
            .sleepers
            .set(std::collections::HashMap::from([(
                app.domain.clone(),
                gate
            )]))
            .is_ok());
        let docker = bollard::Docker::connect_with_http(
            "http://127.0.0.1:1",
            1,
            bollard::API_DEFAULT_VERSION,
        )
        .unwrap();
        let config = kaien_state::KaienConfig::default();
        let id = Uuid::new_v4();
        let mut pending = Box::pin(super::deploy_candidate(
            &app,
            &docker,
            &proxy,
            &db,
            (super::DeployTrigger::Api, None),
            &config,
            id,
        ));
        assert!(futures_util::poll!(&mut pending).is_pending());
        assert!(!super::app_busy(app.id));
        rx.recv().await.unwrap().complete(false);
        assert!(pending.await.is_err());
        let record = db.get_deployment(id).unwrap().unwrap();
        assert!(matches!(record.status, super::DeployStatus::Failed));
        assert!(record.log.contains("Unable to wake"));
        assert!(matches!(
            db.get_app(app.id).unwrap().unwrap().status,
            AppStatus::Running { .. }
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rollback_uses_previous_image_and_refuses_a_stale_request() {
        use kaien_state::models::{DeployStatus, DeployTrigger, DeploymentLog};
        let directory = tempfile::tempdir().unwrap();
        let db = kaien_state::StateStore::open(directory.path().join("kaien.db")).unwrap();
        let mut app = app_with(vec![]);
        app.server_id = None;
        db.create_app(&app).unwrap();

        let record = |image: &str| {
            let mut deployment = DeploymentLog::new(Uuid::new_v4(), app.id, DeployTrigger::Api);
            db.save_deployment_log(&deployment).unwrap();
            deployment.image = image.into();
            deployment.finish(DeployStatus::Success);
            db.save_deployment_log(&deployment).unwrap();
            deployment.id
        };
        let previous = record("registry.example:5000/app:previous");
        let current = record("registry.example:5000/app:current");
        let trigger = super::rollback_trigger(&db, app.id).unwrap();
        assert_eq!(
            trigger,
            DeployTrigger::Rollback {
                from_deploy_id: current.to_string(),
                to_deploy_id: previous.to_string(),
            }
        );

        let rollback = super::deployment_app(&db, app.id, &trigger).unwrap();
        assert!(matches!(rollback.source,
            AppSource::Image { image, tag, .. }
                if image == "registry.example:5000/app" && tag == "previous"));
        let registered = db.get_app(app.id).unwrap().unwrap();
        assert!(matches!(registered.source, AppSource::Image { image, .. } if image == "nginx"));

        record("registry.example:5000/app:concurrent");
        assert!(super::deployment_app(&db, app.id, &trigger).is_err());
    }

    /// The silent-failure case: a remote deploy has no way to apply mounts,
    /// so an app that declares them must be refused rather than started
    /// without them and reported as a success.
    #[test]
    fn a_remote_deploy_of_an_app_with_volumes_is_refused() {
        let app = app_with(vec![VolumeMount::new(
            "/srv/kaien/artifacts/current",
            "/app/bin",
            true,
        )
        .unwrap()]);

        let result = ensure_remote_deploy_can_honour_volumes(&app);
        assert!(
            result.is_err(),
            "a remote deploy that cannot apply mounts must refuse, got {result:?}"
        );
        let message = result.unwrap_err().to_string();
        assert!(
            message.contains("volume mount"),
            "the error must say why it refused, got '{message}'"
        );
    }

    /// The far commoner case must be untouched: remote deploys of apps
    /// without volumes are exactly as they were.
    #[test]
    fn a_remote_deploy_of_an_app_without_volumes_is_allowed() {
        ensure_remote_deploy_can_honour_volumes(&app_with(vec![]))
            .expect("an app with no volumes must deploy remotely as before");
    }
}
