//! Compare a fresh runtime observation with the currently serving signed receipt.
//! No image pulls, repair, wakeups or changes to the deployment state.
use crate::AppState;
use anyhow::{Context, Result};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use futures_util::{stream, StreamExt};
use kaien_agent_client::{AgentClient, AppFenceProbe};
use kaien_proxy::idle::IdleObservation;
use kaien_state::{
    app_fence::AppFenceRequest, App, AppSource, AppStatus, ComposeContainer, ComposeObservation,
    DeployStatus, DeploymentReceipt,
};
use serde::Serialize;
use std::{net::SocketAddr, time::Duration};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    InSync,
    Drift,
    Unavailable,
    Transitioning,
    Inactive,
    Sleeping,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    app_id: Uuid,
    app_name: String,
    checked_at: chrono::DateTime<Utc>,
    status: Verdict,
    receipt_id: Option<Uuid>,
    expected_commit: Option<String>,
    expected_image: Option<String>,
    observed_images: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_compose: Option<ComposeObservation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed_compose: Option<Vec<ComposeContainer>>,
    findings: Vec<String>,
}

impl Report {
    fn new(app: &App) -> Self {
        Self {
            app_id: app.id,
            app_name: app.name.clone(),
            checked_at: Utc::now(),
            status: Verdict::Unavailable,
            receipt_id: None,
            expected_commit: None,
            expected_image: None,
            observed_images: vec![],
            expected_compose: None,
            observed_compose: None,
            findings: vec![],
        }
    }

    fn finish(mut self, status: Verdict, reason: &str) -> Self {
        self.status = status;
        self.findings.push(reason.into());
        self
    }

    fn mismatch(&mut self, reason: &str) {
        self.findings.push(reason.into());
        self.status = Verdict::Drift;
    }
}

fn idle(state: &AppState, app: &App) -> Option<IdleObservation> {
    state
        .proxy
        .routes
        .sleepers
        .get()?
        .get(&app.domain)
        .map(|gate| gate.observation())
}

async fn routes(state: &AppState, app: &App, expected: &[SocketAddr], report: &mut Report) {
    for key in app
        .domain
        .split(',')
        .map(str::trim)
        .filter(|key| !key.is_empty())
    {
        if !state
            .proxy
            .resolve(key)
            .await
            .is_some_and(|target| expected.contains(&target))
        {
            report.mismatch("Proxy route does not point to the observed runtime");
        }
    }
}

async fn local(
    state: &AppState,
    app: &App,
    ids: &[String],
    image: &str,
    report: &mut Report,
) -> Result<()> {
    for id in ids {
        let observed = match state
            .docker
            .inspect_container(
                id,
                None::<bollard::query_parameters::InspectContainerOptions>,
            )
            .await
        {
            Ok(value) => value,
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => {
                report.mismatch("Recorded container is missing");
                continue;
            }
            Err(_) => anyhow::bail!("Docker runtime observation unavailable"),
        };
        if let Some(actual) = observed.image {
            if actual != image {
                report.mismatch("Container image differs from signed receipt");
            }
            report.observed_images.push(actual);
        } else {
            anyhow::bail!("Docker did not report the runtime image");
        }
        if observed.state.and_then(|s| s.running) != Some(true) {
            report.mismatch("Recorded container is not running");
        }
        let owned = observed
            .config
            .and_then(|c| c.labels)
            .is_some_and(|labels| {
                labels.get("kaien.managed").is_some_and(|v| v == "true")
                    && labels
                        .get("kaien.app")
                        .is_some_and(|v| v == &app.id.to_string())
            });
        if !owned {
            report.mismatch("Container ownership differs from the application");
        }
    }
    if report.findings.is_empty() {
        let addr =
            kaien_orchestrator::containers::resolve_container_addr(ids, app.port, &state.docker)
                .await
                .context("Container address unavailable")?;
        routes(state, app, &[addr], report).await;
    }
    Ok(())
}

async fn remote(
    state: &AppState,
    app: &App,
    receipt: &DeploymentReceipt,
    image: &str,
    report: &mut Report,
) -> Result<()> {
    let expected = receipt
        .remote
        .as_ref()
        .context("No signed remote runtime")?;
    let server = state
        .db
        .get_server(expected.server_id)?
        .context("Remote server missing")?;
    let pin = state
        .db
        .agent_key(server.id)?
        .context("Remote agent has no pinned key")?;
    let key = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)?;
    let token = kaien_state::crypto::decrypt_secret(&server.agent_token, &key)?;
    let client = AgentClient::new(server.agent_url.clone(), token)?;
    let request = AppFenceRequest {
        server_id: server.id,
        app_id: app.id,
        nonce: Uuid::new_v4(),
    };
    let AppFenceProbe::Observed(proof) = client.check_app_fence(&request).await? else {
        anyhow::bail!("Remote agent is unreachable");
    };
    proof.verify(&request, &pin)?;
    if state.db.agent_key(server.id)?.as_deref() != Some(&pin) {
        anyhow::bail!("Remote agent identity changed during observation");
    }
    let observation = proof.observation;
    if observation.container_count == 0 {
        report.mismatch("Remote app has no container");
        return Ok(());
    }
    let runtime = observation
        .runtime
        .context("Agent could not establish a unique running runtime")?;
    if runtime.container_id != expected.container_id {
        report.mismatch("Remote container identity changed");
    }
    if runtime.image_digest != image {
        report.mismatch("Remote image differs from signed receipt");
    }
    if runtime.host_port != expected.host_port {
        report.mismatch("Remote published port changed");
    }
    report.observed_images.push(runtime.image_digest);
    if report.findings.is_empty() {
        let addresses: Vec<_> = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::lookup_host((server.hostname.as_str(), runtime.host_port)),
        )
        .await??
        .collect();
        anyhow::ensure!(!addresses.is_empty(), "Remote hostname has no address");
        routes(state, app, &addresses, report).await;
    }
    Ok(())
}

async fn compose(
    state: &AppState,
    app: &App,
    expected: &ComposeObservation,
    receipt: &DeploymentReceipt,
    ids: &[String],
    report: &mut Report,
) -> Result<()> {
    let AppSource::Compose {
        git_url,
        branch,
        compose_file,
        service_name,
    } = &app.source
    else {
        report.mismatch("Application source differs from the signed Compose release");
        return Ok(());
    };
    if receipt.source.as_ref() != Some(git_url)
        || &expected.branch != branch
        || &expected.compose_file != compose_file
        || &expected.service_name != service_name
        || expected.port != app.port
    {
        report.mismatch("Compose source or routing configuration changed");
    }
    if ids.first() != Some(&expected.route_container_id) {
        report.mismatch("Selected route container differs from signed Compose release");
    }
    let observed = kaien_orchestrator::compose::observe(&state.docker, app.id).await?;
    let current: std::collections::BTreeMap<_, _> = observed
        .iter()
        .map(|container| (container.container_id.as_str(), container))
        .collect();
    let signed: std::collections::BTreeMap<_, _> = expected
        .containers
        .iter()
        .map(|container| (container.container_id.as_str(), container))
        .collect();
    for (id, prior) in &signed {
        match current.get(id) {
            None => report.mismatch(&format!(
                "Compose service {}: recorded container is missing",
                prior.service
            )),
            Some(actual) => {
                if prior.service != actual.service || prior.config_hash != actual.config_hash {
                    report.mismatch(&format!(
                        "Compose service {}: service identity or configuration changed",
                        prior.service
                    ));
                }
                if prior.image_digest != actual.image_digest {
                    report.mismatch(&format!(
                        "Compose service {}: runtime image changed",
                        prior.service
                    ));
                }
                if prior.state != actual.state || prior.exit_code != actual.exit_code {
                    report.mismatch(&format!(
                        "Compose service {}: lifecycle state changed",
                        prior.service
                    ));
                }
            }
        }
    }
    for (id, actual) in &current {
        if !signed.contains_key(id) {
            report.mismatch(&format!(
                "Compose service {}: unexpected container",
                actual.service
            ));
        }
    }
    if current
        .get(expected.route_container_id.as_str())
        .is_some_and(|container| container.state == "running")
    {
        let address = kaien_orchestrator::containers::resolve_container_addr(
            std::slice::from_ref(&expected.route_container_id),
            expected.port,
            &state.docker,
        )
        .await?;
        routes(state, app, &[address], report).await;
    }
    report.observed_images = observed
        .iter()
        .map(|container| container.image_digest.clone())
        .collect();
    report.observed_compose = Some(observed);
    Ok(())
}

pub async fn check(state: &AppState, app: &App) -> Result<Report> {
    let mut report = Report::new(app);
    let busy = || kaien_orchestrator::deploy::app_busy(app.id);
    if busy()
        || matches!(
            app.status,
            AppStatus::Building { .. } | AppStatus::Deploying { .. }
        )
    {
        return Ok(report.finish(Verdict::Transitioning, "Deployment in progress"));
    }
    let ids = match &app.status {
        AppStatus::Running { container_ids, .. } => container_ids,
        AppStatus::Idle | AppStatus::Stopped { .. } => {
            return Ok(report.finish(Verdict::Inactive, "Application is intentionally inactive"))
        }
        _ => {
            return Ok(report.finish(
                Verdict::Unavailable,
                "Application has no stable running state",
            ))
        }
    };
    match idle(state, app) {
        Some(IdleObservation::Sleeping) => {
            return Ok(report.finish(Verdict::Sleeping, "Application is intentionally sleeping"))
        }
        Some(IdleObservation::Transitioning) => {
            return Ok(report.finish(Verdict::Transitioning, "Application is waking or sleeping"))
        }
        Some(IdleObservation::Failed) => {
            return Ok(report.finish(Verdict::Unavailable, "Idle gate is in a failed state"))
        }
        _ => {}
    }
    let Some(log) = state.db.get_current_deployment(app.id)? else {
        return Ok(report.finish(Verdict::Unavailable, "No current deployment"));
    };
    report.receipt_id = Some(log.id);
    let receipt = state.db.get_receipt(app.id, log.id)?;
    let Some(receipt) = receipt.filter(|_| matches!(log.status, DeployStatus::Success)) else {
        return Ok(report.finish(Verdict::Unavailable, "No successful deployment receipt"));
    };
    if !super::apps::verify_app_receipt(state, app.id, log.id)
        .ok()
        .flatten()
        .is_some_and(|value| value["verified"] == true)
    {
        return Ok(report.finish(
            Verdict::Unavailable,
            "Current receipt could not be verified",
        ));
    }
    report.expected_commit = receipt.commit.clone();
    report.expected_image = receipt.image_digest.clone();
    report.expected_compose = receipt.compose.clone();
    let image = receipt
        .image_digest
        .as_deref()
        .filter(|id| kaien_state::fleet::is_digest(id));
    if receipt.compose.is_none() && matches!(app.source, AppSource::Compose { .. }) {
        return Ok(report.finish(Verdict::Unavailable, "Compose deployment predates signed service inventory. Redeploy to establish a baseline."));
    }
    if receipt.compose.is_none() && image.is_none() {
        return Ok(report.finish(
            Verdict::Unavailable,
            "Receipt has no immutable runtime image ID",
        ));
    }
    if receipt.app_name != app.name || receipt.domain != app.domain {
        report.mismatch("Application identity or domain differs from signed receipt");
    }
    if log.new_containers.is_empty() || ids.is_empty() {
        return Ok(report.finish(
            Verdict::Unavailable,
            "Deployment has no recorded container identity",
        ));
    }
    if ids != &log.new_containers {
        report.mismatch("Application container IDs differ from the current deployment");
    }
    let observation = tokio::time::timeout(Duration::from_secs(8), async {
        if let Some(expected) = &receipt.compose {
            anyhow::ensure!(
                app.server_id.is_none() && receipt.remote.is_none(),
                "Compose receipt is not local"
            );
            compose(state, app, expected, &receipt, ids, &mut report).await
        } else if app.server_id.is_some() {
            remote(
                state,
                app,
                &receipt,
                image.context("Missing image ID")?,
                &mut report,
            )
            .await
        } else if receipt.remote.is_none() && !matches!(app.source, AppSource::Compose { .. }) {
            local(
                state,
                app,
                ids,
                image.context("Missing image ID")?,
                &mut report,
            )
            .await
        } else {
            anyhow::bail!("Deployment location differs from receipt")
        }
    })
    .await;
    // A deployment or idle transition during the observation invalidates the sample.
    let current = state.db.get_app(app.id)?;
    let stable = current.is_some_and(|a| {
        a.status == app.status && a.updated_at == app.updated_at && a.server_id == app.server_id
    }) && state
        .db
        .get_current_deployment(app.id)?
        .is_some_and(|d| d.id == log.id)
        && !busy()
        && idle(state, app).is_none_or(|phase| phase == IdleObservation::Ready);
    if !stable {
        return Ok(Report::new(app).finish(
            Verdict::Transitioning,
            "Application changed during observation",
        ));
    }
    match observation {
        Ok(Ok(())) if report.findings.is_empty() => {
            report.status = Verdict::InSync;
        }
        Ok(Ok(())) => {}
        // Never leak provider response bodies, credentials or Docker config.
        _ => {
            return Ok(report.finish(
                Verdict::Unavailable,
                "Runtime observation incomplete or unavailable",
            ))
        }
    }
    Ok(report)
}

/// Monitor independently of UI clients. The samples are observations, not
/// deployment authority, so a restart starts with an empty inventory.
pub async fn watch(state: AppState) {
    let mut ticks = tokio::time::interval(Duration::from_secs(60));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticks.tick().await;
        let Ok(apps) = state.db.list_apps() else {
            tracing::warn!("Drift inventory unavailable");
            continue;
        };
        let present: std::collections::HashSet<_> = apps.iter().map(|app| app.id).collect();
        state.drift_samples.retain(|id, _| present.contains(id));
        stream::iter(apps)
            .for_each_concurrent(2, |app| {
                let state = &state;
                async move {
                    let report = check(state, &app).await.unwrap_or_else(|_| {
                        Report::new(&app).finish(Verdict::Unavailable, "Drift observation failed")
                    });
                    save_sample(state, report);
                }
            })
            .await;
    }
}

fn save_sample(state: &AppState, report: Report) {
    use dashmap::mapref::entry::Entry;
    let id = report.app_id;
    match state.drift_samples.entry(id) {
        Entry::Occupied(mut entry) => {
            if entry.get().checked_at > report.checked_at {
                return;
            }
            if report.status == Verdict::Drift && entry.get().status != Verdict::Drift {
                tracing::warn!(app_id=%id, findings=?report.findings, "Deployment drift detected");
            }
            entry.insert(report);
        }
        Entry::Vacant(entry) => {
            if report.status == Verdict::Drift {
                tracing::warn!(app_id=%id, findings=?report.findings, "Deployment drift detected");
            }
            entry.insert(report);
        }
    }
}

fn latest(state: &AppState, app: &App, now: chrono::DateTime<Utc>) -> Report {
    let Some(sample) = state
        .drift_samples
        .get(&app.id)
        .map(|sample| sample.clone())
    else {
        return Report::new(app).finish(Verdict::Unavailable, "No drift sample yet");
    };
    if now.signed_duration_since(sample.checked_at) > chrono::Duration::minutes(3)
        || sample.checked_at > now
        || sample.checked_at < app.updated_at
    {
        return sample.finish(Verdict::Unavailable, "Last drift sample is stale");
    }
    sample
}

pub async fn list(State(state): State<AppState>) -> impl IntoResponse {
    match state.db.list_apps() {
        Ok(apps) => Json(
            apps.iter()
                .map(|app| latest(&state, app, Utc::now()))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn get(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    match state.db.get_app(id) {
        Ok(Some(app)) => match check(&state, &app).await {
            Ok(report) => {
                save_sample(&state, report.clone());
                Json(report).into_response()
            }
            Err(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Drift observation failed",
            )
                .into_response(),
        },
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{admin_get, TestHarness};
    use axum::{body::to_bytes, Router};
    use kaien_state::{receipts::ReceiptSigner, DeployTrigger, DeploymentLog};
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    fn serving(
        h: &TestHarness,
        remote: Option<(&ReceiptSigner, kaien_state::fleet::Observation)>,
    ) -> Result<(App, String)> {
        let mut app: App = serde_json::from_value(json!({
            "id": Uuid::new_v4(), "name": "drift-demo", "domain": "drift.localhost",
            "source": {"type": "Image", "image": "test", "tag": "release"},
            "build": {"build_args": []}, "port": 3000, "replicas": 1,
            "auto_deploy": false, "deploy_token": "fixture", "created_at": Utc::now(),
            "updated_at": Utc::now(), "status": {"state": "Running",
                "container_ids": ["container"], "since": Utc::now(), "health": "Healthy"}
        }))?;
        app.server_id = remote
            .as_ref()
            .map(|(_, observation)| observation.server_id);
        let image = format!("sha256:{}", "a".repeat(64));
        let mut log = DeploymentLog::new(Uuid::new_v4(), app.id, DeployTrigger::Api);
        log.image = image.clone();
        log.new_containers.push("container".into());
        log.finish(DeployStatus::Success);
        h.state.db.create_app(&app)?;
        h.state.db.save_deployment_log(&log)?;
        let mut receipt = DeploymentReceipt {
            id: log.id,
            app_id: app.id,
            app_name: app.name.clone(),
            domain: app.domain.clone(),
            commit: None,
            source: None,
            image_digest: Some(image.clone()),
            image_ref: image.clone(),
            trigger: log.trigger,
            previous_image_digest: None,
            deployed_at: Utc::now(),
            signature: None,
            signing_key_id: None,
            compose: None,
            remote: remote.as_ref().map(|(_, observation)| observation.clone()),
        };
        if let Some((signer, _)) = remote {
            signer.sign(&mut receipt);
        } else {
            ReceiptSigner::load_or_create(&h.state.config.data_dir.join("receipt.key"))?
                .sign(&mut receipt);
        }
        h.state.db.save_receipt(&receipt)?;
        Ok((h.state.db.get_app(app.id)?.unwrap(), image))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn authenticated_drift_report_distinguishes_runtime_drift_and_missing_observation(
    ) -> Result<()> {
        let mut h = TestHarness::new();
        let (app, image) = serving(&h, None)?;
        let actual = json!({
            "Id": "container", "Image": image, "State": { "Running": true },
            "Config": { "Labels": { "kaien.managed": "true", "kaien.app": app.id.to_string() } },
            "NetworkSettings": { "Networks": {"kaien": {"IPAddress": "172.19.0.2"}} }
        });
        let response = Arc::new(Mutex::new((StatusCode::OK, actual.clone())));
        let mock = Router::new().fallback({
            let response = response.clone();
            move || {
                let result = response.lock().unwrap().clone();
                async move { (result.0, Json(result.1)) }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move { axum::serve(listener, mock).await });
        h.state.docker = bollard::Docker::connect_with_http(
            &format!("http://{addr}"),
            2,
            bollard::API_DEFAULT_VERSION,
        )?;
        let target = "172.19.0.2:3000".parse()?;
        h.state.proxy.add_route(app.domain.clone(), target).await;
        let path = format!("/api/apps/{}/drift", app.id);
        let token = [("X-Kaien-CLI-Token", h.state.config.cli_token.as_str())];
        let request = |headers| h.admin_router().oneshot(admin_get(&path, headers));
        assert_eq!(request(&[]).await?.status(), StatusCode::UNAUTHORIZED);
        let result = request(&token).await?;
        assert_eq!(result.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(result.into_body(), 65536).await?)?;
        assert_eq!(body["status"], "in_sync");
        assert_eq!(body["observed_images"], json!([image]));
        assert_eq!(latest(&h.state, &app, Utc::now()).status, Verdict::InSync);
        assert_eq!(
            latest(&h.state, &app, Utc::now() + chrono::Duration::minutes(4)).status,
            Verdict::Unavailable
        );

        h.state
            .proxy
            .add_route(app.domain.clone(), "172.19.0.3:3000".parse()?)
            .await;
        let report = check(&h.state, &app).await?;
        assert!(matches!(report.status, Verdict::Drift));
        assert!(report.findings.iter().any(|f| f.contains("Proxy route")));
        h.state.proxy.add_route(app.domain.clone(), target).await;

        let mut wrong_image = actual.clone();
        wrong_image["Image"] = json!(format!("sha256:{}", "b".repeat(64)));
        *response.lock().unwrap() = (StatusCode::OK, wrong_image);
        assert!(matches!(
            check(&h.state, &app).await?.status,
            Verdict::Drift
        ));
        *response.lock().unwrap() = (StatusCode::NOT_FOUND, json!({"message":"missing"}));
        assert!(matches!(
            check(&h.state, &app).await?.status,
            Verdict::Drift
        ));
        *response.lock().unwrap() = (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"message":"private provider error"}),
        );
        let report = check(&h.state, &app).await?;
        assert!(matches!(report.status, Verdict::Unavailable));
        assert!(!serde_json::to_string(&report)?.contains("private provider error"));

        h.state
            .db
            .update_app_status(app.id, AppStatus::Stopped { at: Utc::now() })?;
        let stopped = h.state.db.get_app(app.id)?.unwrap();
        assert!(matches!(
            check(&h.state, &stopped).await?.status,
            Verdict::Inactive
        ));
        server.abort();
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn remote_drift_requires_a_fresh_signed_observation() -> Result<()> {
        use kaien_state::{
            app_fence::{AppRuntime, SignedAppFence},
            fleet::Observation,
            Server, ServerStatus,
        };
        let h = TestHarness::new();
        let signer = Arc::new(ReceiptSigner::load_or_create(
            &h.state.config.data_dir.join("agent.key"),
        )?);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let id = Uuid::new_v4();
        let key = kaien_state::crypto::decode_encryption_key(&h.state.config.encryption_key)?;
        h.state.db.add_server(&Server {
            id,
            name: "agent".into(),
            hostname: "127.0.0.1".into(),
            agent_url: format!("http://{addr}"),
            agent_token: kaien_state::crypto::encrypt_secret("fixture", &key)?,
            status: ServerStatus::Unknown,
            last_seen: None,
            created_at: Utc::now(),
        })?;
        h.state.db.pin_agent_key(id, Some(&signer.key_id()))?;
        let (app, image) = serving(
            &h,
            Some((
                &signer,
                Observation {
                    server_id: id,
                    container_id: "container".into(),
                    host_port: addr.port(),
                },
            )),
        )?;
        h.state.proxy.add_route(app.domain.clone(), addr).await;
        let runtime = AppRuntime {
            container_id: "container".into(),
            image_digest: image,
            host_port: addr.port(),
        };
        let actual = Arc::new(Mutex::new(Some(runtime.clone())));
        let mock = Router::new().route(
            "/app-fence",
            axum::routing::post({
                let signer = signer.clone();
                let actual = actual.clone();
                move |Json(request): Json<AppFenceRequest>| {
                    let runtime = actual.lock().unwrap().clone();
                    let response = SignedAppFence::sign_with_runtime(
                        &request,
                        u32::from(runtime.is_some()),
                        runtime,
                        &signer,
                    )
                    .unwrap();
                    async move { Json(response) }
                }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, mock).await });
        assert_eq!(check(&h.state, &app).await?.status, Verdict::InSync);
        let mut changed = runtime;
        changed.host_port = if addr.port() == 1 { 2 } else { 1 };
        *actual.lock().unwrap() = Some(changed);
        assert_eq!(check(&h.state, &app).await?.status, Verdict::Drift);
        *actual.lock().unwrap() = None;
        assert_eq!(check(&h.state, &app).await?.status, Verdict::Drift);
        h.state.db.pin_agent_key(id, None)?;
        assert_eq!(check(&h.state, &app).await?.status, Verdict::Unavailable);
        task.abort();
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn compose_signed_inventory_checks_all_services_and_routes() -> Result<()> {
        use axum::http::Uri;
        use std::collections::BTreeMap;
        let mut h = TestHarness::new();
        let app_id = Uuid::new_v4();
        let web = "a".repeat(64);
        let worker = "b".repeat(64);
        let init = "c".repeat(64);
        let one_off = "d".repeat(64);
        let image = format!("sha256:{}", "1".repeat(64));
        let git_url = "https://github.com/demo/compose.git";
        let app: App = serde_json::from_value(json!({
            "id": app_id, "name": "compose-demo", "domain": "compose.localhost",
            "source": {"type":"Compose", "git_url":git_url, "branch":"main", "compose_file":"compose.yaml", "service_name":"web"},
            "build": {"build_args": []}, "port": 3000, "replicas": 1,
            "auto_deploy": false, "deploy_token": "fixture", "created_at": Utc::now(),
            "updated_at": Utc::now(), "status": {"state": "Running",
                "container_ids": [web], "since": Utc::now(), "health": "Healthy"}
        }))?;
        let inspect = |id: &str, service: &str, running: bool, oneoff: bool| {
            json!({
                "Id": id, "Image": image, "State": { "Running": running, "Status": if running { "running" } else { "exited" }, "ExitCode": 0 },
                "Config": { "Labels": { "com.docker.compose.project": format!("kaien-{app_id}"), "com.docker.compose.service": service, "com.docker.compose.config-hash": "f".repeat(64), "com.docker.compose.oneoff": oneoff.to_string() }, "Env": ["SECRET=do-not-expose"] },
                "NetworkSettings": { "Networks": {"default": {"IPAddress": "172.19.0.2"}} }
            })
        };
        let actual = Arc::new(Mutex::new(BTreeMap::from([
            (web.clone(), inspect(&web, "web", true, false)),
            (worker.clone(), inspect(&worker, "worker", true, false)),
            (init.clone(), inspect(&init, "init", false, false)),
            (one_off.clone(), inspect(&one_off, "web", true, true)),
        ])));
        let mock = Router::new().fallback({
            let actual = actual.clone();
            move |uri: Uri| {
                let guard = actual.lock().unwrap();
                let response = if uri.path().ends_with("/containers/json") {
                    (
                        StatusCode::OK,
                        json!(guard
                            .values()
                            .map(
                                |value| json!({"Id":value["Id"],"Labels":value["Config"]["Labels"]})
                            )
                            .collect::<Vec<_>>()),
                    )
                } else {
                    let id = uri.path().split('/').rev().nth(1).unwrap_or_default();
                    guard.get(id).cloned().map_or(
                        (StatusCode::NOT_FOUND, json!({"message":"missing"})),
                        |value| (StatusCode::OK, value),
                    )
                };
                async move { (response.0, Json(response.1)) }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move { axum::serve(listener, mock).await });
        h.state.docker = bollard::Docker::connect_with_http(
            &format!("http://{addr}"),
            2,
            bollard::API_DEFAULT_VERSION,
        )?;
        let baseline = kaien_orchestrator::compose::baseline(
            &h.state.docker,
            &app,
            std::slice::from_ref(&web),
        )
        .await?;
        assert_eq!(baseline.containers.len(), 3);
        assert!(baseline
            .containers
            .iter()
            .any(|entry| entry.service == "init" && entry.exit_code == Some(0)));
        let mut log = DeploymentLog::new(Uuid::new_v4(), app.id, DeployTrigger::Api);
        log.image = "compose".into();
        log.new_containers.push(web.clone());
        log.finish(DeployStatus::Success);
        h.state.db.create_app(&app)?;
        h.state.db.save_deployment_log(&log)?;
        let signer = ReceiptSigner::load_or_create(&h.state.config.data_dir.join("receipt.key"))?;
        let mut receipt = DeploymentReceipt {
            id: log.id,
            app_id: app.id,
            app_name: app.name.clone(),
            domain: app.domain.clone(),
            commit: Some("a".repeat(40)),
            source: Some(git_url.into()),
            image_digest: None,
            image_ref: "compose".into(),
            trigger: log.trigger,
            previous_image_digest: None,
            deployed_at: Utc::now(),
            signature: None,
            signing_key_id: None,
            remote: None,
            compose: Some(baseline.clone()),
        };
        signer.sign(&mut receipt);
        h.state.db.save_receipt(&receipt)?;
        let saved = h.state.db.get_receipt(app.id, log.id)?.unwrap();
        assert_eq!(saved.compose, Some(baseline));
        assert!(kaien_state::receipts::verify(&saved, &signer.key_id()));
        let mut tampered = saved.clone();
        tampered.compose.as_mut().unwrap().containers[0].image_digest =
            format!("sha256:{}", "2".repeat(64));
        assert!(!kaien_state::receipts::verify(&tampered, &signer.key_id()));
        let app = h.state.db.get_app(app.id)?.unwrap();
        h.state
            .proxy
            .add_route(app.domain.clone(), "172.19.0.2:3000".parse()?)
            .await;
        let report = check(&h.state, &app).await?;
        assert_eq!(report.status, Verdict::InSync);
        assert!(!serde_json::to_string(&report)?.contains("do-not-expose"));
        actual.lock().unwrap().get_mut(&worker).unwrap()["Image"] =
            json!(format!("sha256:{}", "3".repeat(64)));
        let report = check(&h.state, &app).await?;
        assert_eq!(report.status, Verdict::Drift);
        assert!(report
            .findings
            .iter()
            .any(|f| f.contains("worker") && f.contains("image")));
        actual
            .lock()
            .unwrap()
            .insert(worker.clone(), inspect(&worker, "worker", false, false));
        assert!(check(&h.state, &app)
            .await?
            .findings
            .iter()
            .any(|f| f.contains("lifecycle")));
        actual.lock().unwrap().remove(&worker);
        assert!(check(&h.state, &app)
            .await?
            .findings
            .iter()
            .any(|f| f.contains("missing")));
        actual
            .lock()
            .unwrap()
            .insert(worker.clone(), inspect(&worker, "worker", true, false));
        let extra = "e".repeat(64);
        actual
            .lock()
            .unwrap()
            .insert(extra.clone(), inspect(&extra, "worker", true, false));
        assert!(check(&h.state, &app)
            .await?
            .findings
            .iter()
            .any(|f| f.contains("unexpected")));
        actual.lock().unwrap().remove(&extra);
        h.state
            .proxy
            .add_route(app.domain.clone(), "172.19.0.9:3000".parse()?)
            .await;
        assert!(check(&h.state, &app)
            .await?
            .findings
            .iter()
            .any(|f| f.contains("Proxy route")));
        // A legacy signed Compose receipt remains valid but cannot establish full-service drift.
        let mut previous = receipt;
        previous.id = Uuid::new_v4();
        previous.compose = None;
        signer.sign(&mut previous);
        let mut legacy = DeploymentLog::new(previous.id, app.id, DeployTrigger::Api);
        legacy.image = "compose".into();
        legacy.new_containers.push(web);
        legacy.finish(DeployStatus::Success);
        h.state.db.save_deployment_log(&legacy)?;
        h.state.db.save_receipt(&previous)?;
        let report = check(&h.state, &app).await?;
        assert_eq!(report.status, Verdict::Unavailable);
        assert!(report.findings.iter().any(|f| f.contains("predates")));
        server.abort();
        Ok(())
    }
}
