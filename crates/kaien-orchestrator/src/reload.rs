//! Re-register proxy routes from the state store while the daemon keeps
//! serving.
//!
//! Until now the only way to pick up a routing row written outside the API
//! (an operator inserting a routing-only app straight into `kaien.db`, a
//! restored backup, a container recreated under the same name with a new IP)
//! was `systemctl restart kaien` — which drops every route on the node for
//! the seconds it takes to come back. This module is the same restore walk
//! the daemon performs at startup, made callable at any time.
//!
//! It only ever adds or overwrites. It deliberately never removes a route:
//! an app mid-deploy is `Deploying`, not `Running`, while its previous
//! container is still the live upstream, and a `Failed` deploy leaves the
//! last good container serving. Removal stays with the paths that own it
//! (stop, delete, and the deploy swap).

use std::{net::SocketAddr, time::Duration};

use anyhow::{ensure, Context, Result};
use bollard::Docker;
use kaien_agent_client::{AgentClient, AppFenceProbe};
use kaien_proxy::ProxyHandle;
use kaien_state::{
    app_fence::AppFenceRequest,
    models::{App, AppStatus, DeployStatus, KaienConfig},
    StateStore,
};
use tracing::{info, warn};
use uuid::Uuid;

/// What a reload did, app by app. Every `Running` app in the store lands in
/// exactly one of the two lists.
#[derive(Debug, Default)]
pub struct ReloadReport {
    /// Routes now pointing at a resolved upstream: (app name, domain, addr).
    pub registered: Vec<(String, String, SocketAddr)>,
    /// `Running` apps whose container could not be resolved: (app name, why).
    /// Whatever route they had before the reload is left untouched.
    pub unresolved: Vec<(String, String)>,
}

impl ReloadReport {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "registered": self.registered.iter().map(|(name, domain, addr)| {
                serde_json::json!({ "app": name, "domain": domain, "upstream": addr.to_string() })
            }).collect::<Vec<_>>(),
            "unresolved": self.unresolved.iter().map(|(name, error)| {
                serde_json::json!({ "app": name, "error": error })
            }).collect::<Vec<_>>(),
        })
    }
}

/// Walk every `Running` app in the store and (re)register its routes.
///
/// Each app is registered under its own write of the routing table, so a
/// route is either its old value or its new one — never absent. Resolution
/// failures are reported, not fatal: one app with a vanished container must
/// not stop the others from being restored.
pub async fn reload_routes(
    db: &StateStore,
    docker: &Docker,
    proxy: &ProxyHandle,
) -> Result<ReloadReport> {
    reload_routes_impl(db, docker, proxy, None).await
}

/// The running controller has the credentials needed to verify remote runtime
/// identity as well as local Docker routes.
pub async fn reload_routes_with_config(
    db: &StateStore,
    docker: &Docker,
    proxy: &ProxyHandle,
    config: &KaienConfig,
) -> Result<ReloadReport> {
    reload_routes_impl(db, docker, proxy, Some(config)).await
}

async fn reload_routes_impl(
    db: &StateStore,
    docker: &Docker,
    proxy: &ProxyHandle,
    config: Option<&KaienConfig>,
) -> Result<ReloadReport> {
    let mut report = ReloadReport::default();
    for listed in db.list_apps()? {
        if !matches!(listed.status, AppStatus::Running { .. }) {
            continue;
        }
        // Docker inspection must not race a cutover or suspension. Refetch
        // after acquiring the lock because the list is a point-in-time view.
        if crate::deploy::app_busy(listed.id) {
            report
                .unresolved
                .push((listed.name, "Application is busy".into()));
            continue;
        }
        let _lock = crate::deploy::lock_app(listed.id).await;
        let Some(app) = db.get_app(listed.id)? else {
            continue;
        };
        if proxy
            .routes
            .sleepers
            .get()
            .and_then(|g| g.get(&app.domain))
            .is_some_and(|gate| !gate.is_ready())
        {
            report.unresolved.push((
                app.name,
                "Wake the application before reloading its route".into(),
            ));
            continue;
        }
        let AppStatus::Running { container_ids, .. } = &app.status else {
            continue;
        };
        let address = match (app.server_id, config) {
            (None, _) => crate::resolve_container_addr(container_ids, app.port, docker).await,
            (Some(id), Some(config)) => {
                resolve_remote_route(db, &app, id, container_ids, config).await
            }
            (Some(_), None) => Err(anyhow::anyhow!(
                "Remote route restoration requires controller config"
            )),
        };
        match address {
            Ok(addr) => {
                proxy.add_route(app.domain.clone(), addr).await;
                info!("Restored route: {} → {}", app.domain, addr);
                report.registered.push((app.name, app.domain, addr));
            }
            Err(e) => {
                warn!(
                    "Route for {} ({}) not restored: {:#}",
                    app.name, app.domain, e
                );
                report.unresolved.push((app.name, format!("{e:#}")));
            }
        }
    }
    Ok(report)
}

/// A historical start receipt alone cannot establish that the same container
/// and port are still present. Challenge the enrolled agent and compare its
/// observed runtime to the exact current receipt before re-registering.
async fn resolve_remote_route(
    db: &StateStore,
    app: &App,
    server_id: Uuid,
    container_ids: &[String],
    config: &KaienConfig,
) -> Result<SocketAddr> {
    let server = db.get_server(server_id)?.context("Remote server missing")?;
    let pin = db
        .agent_key(server_id)?
        .context("Remote agent has no pinned key")?;
    let deployment = db
        .get_current_deployment(app.id)?
        .context("Missing current deployment")?;
    ensure!(
        matches!(deployment.status, DeployStatus::Success),
        "Current deployment is not successful"
    );
    let receipt = db
        .get_receipt(app.id, deployment.id)?
        .context("Missing current remote receipt")?;
    let remote = receipt.remote.as_ref().context("Receipt is not remote")?;
    let image = receipt
        .image_digest
        .as_deref()
        .filter(|digest| kaien_state::fleet::is_digest(digest))
        .context("Missing runtime image ID")?;
    ensure!(
        kaien_state::receipts::verify(&receipt, &pin)
            && receipt.app_name == app.name
            && receipt.domain == app.domain
            && remote.server_id == server_id
            && container_ids.len() == 1
            && container_ids[0] == remote.container_id,
        "Current remote receipt does not match the application and pinned agent"
    );
    let key = kaien_state::crypto::decode_encryption_key(&config.encryption_key)?;
    let token = kaien_state::crypto::decrypt_secret(&server.agent_token, &key)?;
    let client = AgentClient::new(server.agent_url.clone(), token)?;
    let request = AppFenceRequest {
        server_id,
        app_id: app.id,
        nonce: Uuid::new_v4(),
    };
    let AppFenceProbe::Observed(proof) = client.check_app_fence(&request).await? else {
        anyhow::bail!("Remote agent is unreachable");
    };
    proof.verify(&request, &pin)?;
    let runtime = proof
        .observation
        .runtime
        .context("Agent could not establish the running app identity")?;
    ensure!(
        runtime.container_id == remote.container_id
            && runtime.image_digest == image
            && runtime.host_port == remote.host_port,
        "Remote runtime no longer matches the current receipt"
    );
    let addr = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::net::lookup_host((server.hostname.as_str(), remote.host_port)),
    )
    .await??
    .next()
    .context("Remote hostname has no address")?;
    if let Some(health) = &app.health_check {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let response = client
            .get(format!("http://{addr}{}", health.path))
            .send()
            .await?;
        ensure!(
            response.status().is_success(),
            "Remote app health check failed"
        );
    } else {
        crate::containers::wait_for_listener_at(addr, Duration::from_secs(3)).await?;
    }
    ensure!(
        db.agent_key(server_id)?.as_deref() == Some(&pin)
            && db
                .get_server(server_id)?
                .is_some_and(|current| current.agent_url == server.agent_url
                    && current.hostname == server.hostname
                    && current.agent_token == server.agent_token),
        "Remote agent enrollment changed during route restoration"
    );
    Ok(addr)
}
