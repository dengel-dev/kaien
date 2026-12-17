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

use std::net::SocketAddr;

use anyhow::Result;
use bollard::Docker;
use kaien_proxy::ProxyHandle;
use kaien_state::{models::AppStatus, StateStore};
use tracing::{info, warn};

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
        match crate::resolve_container_addr(container_ids, app.port, docker).await {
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
