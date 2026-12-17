//! Operator opt-in for single-container stateless HTTP workloads.
//! Keep the exact container, release its IP, and re-resolve after start.
use crate::{deploy::lock_app, resolve_container_addr};
use anyhow::{ensure, Context, Result};
use bollard::{query_parameters::StopContainerOptionsBuilder, Docker};
use kaien_proxy::{idle::Gate, ProxyHandle};
use kaien_state::{App, AppSource, AppStatus, KaienConfig, StateStore};
use std::{collections::HashMap, fs, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::{sleep, timeout};
use tracing::{info, warn};

// Docker can take longer than the stop deadline if every route expires
// together. Only queue background stops. Wake and active traffic never
// wait for a permit. Release each idle guard before the next await.
async fn idle_slot<'a>(
    gate: &Gate,
    after: Duration,
    stops: &'a Semaphore,
) -> Option<SemaphorePermit<'a>> {
    drop(gate.idle(after)?);
    let permit = stops.acquire().await.ok()?;
    drop(gate.idle(after)?);
    Some(permit)
}

// Waking needs the application lock. Hold a reader from before that
// lock until promotion or recovery so the previous route stays available.
pub(crate) async fn hold_for_deploy(
    proxy: &ProxyHandle,
    domain: &str,
) -> Result<Option<kaien_proxy::idle::Active>> {
    let Some(gate) = proxy.routes.sleepers.get().and_then(|g| g.get(domain)) else {
        return Ok(None);
    };
    Ok(Some(gate.enter().await.context(
        "Unable to wake the serving workload before deployment",
    )?))
}

struct Runtime {
    stops: Arc<Semaphore>,
    db: StateStore,
    docker: Docker,
    proxy: ProxyHandle,
    host: String,
    name: String,
    dir: PathBuf,
}

fn target<'a>(app: &'a App, host: &str) -> Option<&'a str> {
    let AppStatus::Running { container_ids, .. } = &app.status else {
        return None;
    };
    if app.domain != host
        || app.server_id.is_some()
        || !app.volumes.is_empty()
        || app.replicas != 1
        || container_ids.len() != 1
        || matches!(app.source, AppSource::Compose { .. })
        || !app
            .health_check
            .as_ref()
            .is_some_and(|c| c.path.starts_with('/') && !c.path.starts_with("//"))
    {
        return None;
    }
    Some(&container_ids[0])
}

impl Runtime {
    fn marker(&self, app: &App) -> PathBuf {
        self.dir.join(app.id.to_string())
    }
    fn sleeping(&self) -> Result<bool> {
        let Some(app) = self.db.get_app_by_name(&self.name)? else {
            return Ok(false);
        };
        Ok(target(&app, &self.host)
            .is_some_and(|id| fs::read_to_string(self.marker(&app)).is_ok_and(|s| s == id)))
    }

    async fn suspend(&self, gate: &Gate, after: Duration) -> Result<()> {
        let Some(_permit) = idle_slot(gate, after, &self.stops).await else {
            return Ok(());
        };
        let Some(app) = self.db.get_app_by_name(&self.name)? else {
            return Ok(());
        };
        let _lock = lock_app(app.id).await;
        let Some(app) = self.db.get_app(app.id)? else {
            return Ok(());
        };
        let Some(id) = target(&app, &self.host) else {
            return Ok(());
        };
        let info = self.docker.inspect_container(id, None).await?;
        ensure!(
            info.id.as_deref() == Some(id) && info.mounts.as_ref().is_none_or(Vec::is_empty),
            "Unknown container or persistent mount"
        );
        let addr = resolve_container_addr(&[id.into()], app.port, &self.docker).await?;
        let routes = self.proxy.routes.read().await;
        ensure!(
            routes.get(&self.host) == Some(&addr)
                && routes.values().filter(|v| **v == addr).count() == 1,
            "Shared or replaced route"
        );
        // No new readers between the idle check, withdrawal and Docker stop.
        let Some(mut transition) = gate.idle(after) else {
            return Ok(());
        };
        fs::create_dir_all(&self.dir)?;
        let marker = self.marker(&app);
        let temp = marker.with_extension("tmp");
        fs::write(&temp, id)?;
        fs::File::open(&temp)?.sync_all()?;
        fs::rename(&temp, &marker)?;
        fs::File::open(&self.dir)?.sync_all()?;
        transition.asleep();
        self.proxy.remove_upstream(&self.host).await;
        timeout(
            Duration::from_secs(8),
            self.docker.stop_container(
                id,
                Some(StopContainerOptionsBuilder::default().t(5).build()),
            ),
        )
        .await??;
        info!(app=%app.name,"Idle HTTP workload asleep");
        Ok(())
    }

    async fn resume(&self) -> Result<()> {
        let Some(app) = self.db.get_app_by_name(&self.name)? else {
            return Ok(());
        };
        let _lock = lock_app(app.id).await;
        let Some(app) = self.db.get_app(app.id)? else {
            return Ok(());
        };
        let Some(id) = target(&app, &self.host) else {
            return Ok(());
        };
        // An intervening replacement owns its own route. Do not start a retired ID.
        if !self.sleeping()? {
            return Ok(());
        }
        let info = self.docker.inspect_container(id, None).await?;
        ensure!(info.id.as_deref() == Some(id), "Changed workload");
        if !info.state.and_then(|s| s.running).unwrap_or(false) {
            self.docker
                .start_container(id, None::<bollard::query_parameters::StartContainerOptions>)
                .await?;
        }
        let addr = resolve_container_addr(&[id.into()], app.port, &self.docker).await?;
        let path = &app
            .health_check
            .as_ref()
            .context("Missing readiness check")?
            .path;
        let url = format!("http://{addr}{path}");
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(1))
            .build()?;
        loop {
            if client
                .get(&url)
                .send()
                .await
                .is_ok_and(|r| r.status().is_success())
            {
                break;
            }
            sleep(Duration::from_millis(75)).await;
        }
        ensure!(
            self.proxy
                .resolve(&self.host)
                .await
                .is_none_or(|a| a == addr),
            "Changed route"
        );
        self.proxy.add_route(self.host.clone(), addr).await;
        fs::remove_file(self.marker(&app))?;
        info!(app=%app.name,"HTTP workload awake and ready");
        Ok(())
    }
}

pub fn install(
    config: &KaienConfig,
    db: &StateStore,
    docker: &Docker,
    proxy: &ProxyHandle,
) -> Result<()> {
    if config.sleep.is_empty() {
        return Ok(());
    }
    let mut gates = HashMap::new();
    let stops = Arc::new(Semaphore::new(8));
    for (host, policy) in &config.sleep {
        ensure!(
            policy.stateless_http
                && !host.is_empty()
                && !host.ends_with('.')
                && host.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'.' | b'-'))
                && !config.domain.eq_ignore_ascii_case(host)
                && !config
                    .admin_aliases
                    .iter()
                    .any(|a| a.eq_ignore_ascii_case(host))
                && (10..=86400).contains(&policy.idle_seconds),
            "Invalid stateless HTTP sleep policy"
        );
        let runtime = Runtime {
            stops: Arc::clone(&stops),
            db: db.clone(),
            docker: docker.clone(),
            proxy: proxy.clone(),
            host: host.clone(),
            name: policy.app.clone(),
            dir: config.data_dir.join("sleep"),
        };
        let (gate, mut rx) = Gate::new(runtime.sleeping()?);
        gates.insert(host.clone(), Arc::clone(&gate));
        let after = Duration::from_secs(policy.idle_seconds);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(transition)=rx.recv()=>{
                        let ready=matches!(timeout(Duration::from_secs(11),runtime.resume()).await,Ok(Ok(())));
                        if !ready{warn!(app=%runtime.name,"Wake failed, traffic withheld");}
                        transition.complete(ready);
                    },
                    _=sleep(Duration::from_secs(2))=>{
                        if let Err(e)=runtime.suspend(&gate,after).await{warn!(app=%runtime.name,error=%e,"Cannot suspend app");}
                    }
                }
            }
        });
    }
    ensure!(
        proxy.routes.sleepers.set(gates).is_ok(),
        "Sleep policies already installed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sleeping_deploy_wakes_before_swap_and_preserves_rollback() {
        let proxy = ProxyHandle::new();
        let host = "app.test";
        assert!(hold_for_deploy(&proxy, host).await.unwrap().is_none());
        let (gate, mut rx) = Gate::new(true);
        assert!(proxy
            .routes
            .sleepers
            .set(HashMap::from([(host.into(), gate.clone())]))
            .is_ok());
        let mut pending = Box::pin(hold_for_deploy(&proxy, host));
        assert!(futures_util::poll!(&mut pending).is_pending());
        let wake = rx.recv().await.unwrap();
        let old = "127.0.0.1:8080".parse().unwrap();
        proxy.add_route(host.into(), old).await;
        wake.complete(true);
        let active = pending.await.unwrap().unwrap();
        assert!(gate.idle(Duration::ZERO).is_none());
        assert!(gate.enter().await.is_some());
        let drain = proxy
            .swap_and_drain(host, "127.0.0.1:8081".parse().unwrap())
            .await;
        assert_eq!(drain.previous(), Some(old));
        let mut switched = true;
        crate::deploy::restore_after_failed_promotion(
            &proxy,
            host,
            drain.previous(),
            &mut switched,
        )
        .await;
        assert!(!switched);
        assert_eq!(proxy.routes.read().await.get(host), Some(&old));
        drop(active);
        gate.idle(Duration::ZERO).unwrap().asleep();
        let mut pending = Box::pin(hold_for_deploy(&proxy, host));
        assert!(futures_util::poll!(&mut pending).is_pending());
        rx.recv().await.unwrap().complete(false);
        assert!(pending.await.is_err());
    }

    #[tokio::test]
    async fn suspend_queue_never_blocks_or_stops_new_traffic() {
        let stops = Semaphore::new(1);
        let occupied = stops.acquire().await.unwrap();
        let (gate, _) = Gate::new(false);
        let mut queued = Box::pin(idle_slot(&gate, Duration::ZERO, &stops));
        assert!(futures_util::poll!(&mut queued).is_pending());
        let active = gate.enter().await.unwrap();
        drop(occupied);
        assert!(queued.await.is_none());
        assert_eq!(stops.available_permits(), 1);
        drop(active);
        let slot = idle_slot(&gate, Duration::ZERO, &stops).await.unwrap();
        assert_eq!(stops.available_permits(), 0);
        drop(slot);
        assert!(idle_slot(&gate, Duration::from_secs(30), &stops)
            .await
            .is_none());
    }
}
