//! Read-only fleet inventory. Controller workload records and host observations
//! have different authorities; a stale sample never becomes live capacity.
use crate::AppState;
use axum::{extract::State, http::StatusCode, Json};
use chrono::{DateTime, Utc};
use kaien_proxy::idle::IdleObservation;
use kaien_state::{
    fleet::{FleetIdentity, FleetSample, FleetStatus},
    models::{App, AppStatus, ServerStatus},
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const STALE_SECONDS: i64 = 180;

#[derive(Default, Serialize)]
pub struct AppCounts {
    registered: usize,
    running: usize,
    sleeping: usize,
    pub(super) transitioning: usize,
    pub(super) building: usize,
    pub(super) deploying: usize,
    idle: usize,
    failed: usize,
    stopped: usize,
    pub(super) configured_memory_mb: u64,
    pub(super) unbounded_apps: usize,
}

impl AppCounts {
    fn add(&mut self, app: &App, idle: Option<IdleObservation>) {
        self.registered += 1;
        if let Some(limit) = app.memory_limit_mb {
            self.configured_memory_mb += u64::from(limit) * u64::from(app.replicas);
        } else {
            self.unbounded_apps += 1;
        }
        match &app.status {
            AppStatus::Idle => self.idle += 1,
            AppStatus::Building { .. } => self.building += 1,
            AppStatus::Deploying { .. } => self.deploying += 1,
            AppStatus::Failed { .. } => self.failed += 1,
            AppStatus::Stopped { .. } => self.stopped += 1,
            AppStatus::Running { .. } => match idle {
                Some(IdleObservation::Sleeping) => self.sleeping += 1,
                Some(IdleObservation::Transitioning) => self.transitioning += 1,
                Some(IdleObservation::Failed) => self.failed += 1,
                _ => self.running += 1,
            },
        }
    }
}

#[derive(Serialize)]
pub struct JobCounts {
    active_jobs: usize,
    active_workers: usize,
    enabled_workers: usize,
    enabled_schedules: usize,
}

#[derive(Serialize)]
pub struct FleetHost {
    pub(super) id: String,
    pub(super) name: String,
    hostname: Option<String>,
    pub(super) agent_url: Option<String>,
    pub(super) local: bool,
    pub(super) maintenance: bool,
    pub(super) status: ServerStatus,
    pub(super) identity: FleetIdentity,
    version: Option<String>,
    pub(super) key_id: Option<String>,
    pub(super) last_contact_at: Option<DateTime<Utc>>,
    pub(super) last_attempt_at: Option<DateTime<Utc>>,
    pub(super) sample: Option<FleetSample>,
    sample_age_seconds: Option<i64>,
    pub(super) sample_stale: bool,
    pub(super) app_counts: AppCounts,
    job_counts: Option<JobCounts>,
}

#[derive(Serialize)]
pub struct FleetOverview {
    pub(super) hosts: Vec<FleetHost>,
}

fn age(now: DateTime<Utc>, time: DateTime<Utc>) -> Option<i64> {
    let seconds = now.signed_duration_since(time).num_seconds();
    (seconds >= 0 && time <= now).then_some(seconds)
}

fn fresh(now: DateTime<Utc>, time: DateTime<Utc>) -> bool {
    age(now, time).is_some_and(|seconds| seconds <= STALE_SECONDS)
}

impl FleetHost {
    fn observe(
        &mut self,
        observation: Option<FleetStatus>,
        pin: Option<&str>,
        ambiguous: bool,
        now: DateTime<Utc>,
    ) {
        if let Some(observation) = observation {
            self.version = observation.version;
            self.key_id = observation.key_id;
            self.last_contact_at = observation.last_contact_at;
            self.last_attempt_at = Some(observation.last_attempt_at);
            self.identity = observation.identity;
            self.sample = observation.sample;
        }
        // A pin can be revoked between health polls. No historical sample can
        // then be advertised as belonging to a currently verified agent.
        if !self.local && self.identity == FleetIdentity::Verified && self.key_id.as_deref() != pin
        {
            self.identity = if pin.is_none() {
                FleetIdentity::Unpinned
            } else {
                FleetIdentity::Mismatch
            };
        }
        if ambiguous {
            self.identity = FleetIdentity::Mismatch;
        }
        if !self.local
            && matches!(self.status, ServerStatus::Online { .. })
            && (!self.last_attempt_at.is_some_and(|time| fresh(now, time))
                || self.identity == FleetIdentity::Mismatch)
        {
            self.status = ServerStatus::Unknown;
        }
        self.sample_age_seconds = self
            .sample
            .as_ref()
            .and_then(|sample| age(now, sample.observed_at));
        self.sample_stale = !self
            .sample_age_seconds
            .is_some_and(|seconds| seconds <= STALE_SECONDS)
            || !matches!(self.status, ServerStatus::Online { .. })
            || !matches!(
                self.identity,
                FleetIdentity::Verified | FleetIdentity::Local
            )
            || (!self.local
                && self
                    .sample
                    .as_ref()
                    .is_none_or(|sample| sample.key_id.as_deref() != pin));
    }
}

fn empty_remote(server: kaien_state::models::Server, counts: AppCounts) -> FleetHost {
    FleetHost {
        id: server.id.to_string(),
        name: server.name,
        hostname: Some(server.hostname),
        agent_url: Some(server.agent_url),
        local: false,
        maintenance: false,
        status: server.status,
        identity: FleetIdentity::Unavailable,
        version: None,
        key_id: None,
        last_contact_at: None,
        last_attempt_at: None,
        sample: None,
        sample_age_seconds: None,
        sample_stale: true,
        app_counts: counts,
        job_counts: None,
    }
}

pub(super) fn build_overview(
    state: &AppState,
    now: DateTime<Utc>,
) -> anyhow::Result<FleetOverview> {
    overview_excluding(state, now, None)
}

/// During the second placement check, exclude the newly registered app itself.
pub(super) fn overview_excluding(
    state: &AppState,
    now: DateTime<Utc>,
    skip: Option<Uuid>,
) -> anyhow::Result<FleetOverview> {
    let mut counts: HashMap<Option<Uuid>, AppCounts> = HashMap::new();
    for app in state.db.list_apps()? {
        if Some(app.id) == skip {
            continue;
        }
        let idle = if app.server_id.is_none() {
            state
                .proxy
                .routes
                .sleepers
                .get()
                .and_then(|gates| gates.get(&app.domain))
                .map(|gate| gate.observation())
        } else {
            None
        };
        counts.entry(app.server_id).or_default().add(&app, idle);
    }
    let active = state.db.list_active_job_runs()?;
    let active_ids: HashSet<_> = active.iter().map(|run| run.id).collect();
    let workers = state.db.list_job_workers()?;
    let worker_ids: HashSet<_> = workers
        .iter()
        .filter_map(|worker| worker.current_run_id)
        .collect();
    let jobs = JobCounts {
        active_jobs: active_ids.difference(&worker_ids).count(),
        active_workers: active_ids.intersection(&worker_ids).count(),
        enabled_workers: workers.iter().filter(|worker| worker.enabled).count(),
        enabled_schedules: state
            .db
            .list_job_schedules()?
            .iter()
            .filter(|schedule| schedule.enabled)
            .count(),
    };
    let mut local = FleetHost {
        id: "local".into(),
        name: "Local controller".into(),
        hostname: None,
        agent_url: None,
        local: true,
        maintenance: false,
        status: ServerStatus::Online { latency_ms: 0 },
        identity: FleetIdentity::Local,
        version: Some(env!("CARGO_PKG_VERSION").into()),
        key_id: None,
        last_contact_at: None,
        last_attempt_at: None,
        sample: None,
        sample_age_seconds: None,
        sample_stale: true,
        app_counts: counts.remove(&None).unwrap_or_default(),
        job_counts: Some(jobs),
    };
    local.observe(state.db.get_fleet_status("local")?, None, false, now);
    let mut hosts = vec![local];
    let servers = state.db.list_servers()?;
    let mut pins: HashMap<Uuid, Option<String>> = HashMap::new();
    let mut key_counts: HashMap<String, usize> = HashMap::new();
    let mut url_counts: HashMap<String, usize> = HashMap::new();
    for server in &servers {
        let pin = state.db.agent_key(server.id)?;
        if let Some(key) = &pin {
            *key_counts.entry(key.clone()).or_default() += 1;
        }
        *url_counts
            .entry(server.agent_url.trim_end_matches('/').to_owned())
            .or_default() += 1;
        pins.insert(server.id, pin);
    }
    for server in servers {
        let id = server.id;
        let pin = pins.get(&id).and_then(|pin| pin.as_deref());
        let ambiguous = url_counts
            .get(server.agent_url.trim_end_matches('/'))
            .copied()
            .unwrap_or(0)
            > 1
            || pin.is_some_and(|key| key_counts.get(key).copied().unwrap_or(0) > 1);
        let mut host = empty_remote(server, counts.remove(&Some(id)).unwrap_or_default());
        host.maintenance = state.db.server_in_maintenance(id)?;
        host.observe(state.db.get_fleet_status(&host.id)?, pin, ambiguous, now);
        hosts.push(host);
    }
    Ok(FleetOverview { hosts })
}

pub async fn get_fleet(State(state): State<AppState>) -> Result<Json<FleetOverview>, StatusCode> {
    build_overview(&state, Utc::now())
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaien_config::fleet_metrics::HostMetrics;
    use kaien_state::models::Server;

    #[test]
    fn old_sample_is_stale_on_disconnect_or_revoked_pin() {
        let now = Utc::now();
        let server = Server {
            id: Uuid::new_v4(),
            name: "host".into(),
            hostname: "host".into(),
            agent_url: "https://host.test".into(),
            agent_token: "".into(),
            status: ServerStatus::Online { latency_ms: 1 },
            last_seen: None,
            created_at: now,
        };
        let mut host = empty_remote(server.clone(), AppCounts::default());
        let status = FleetStatus {
            server_id: server.id.to_string(),
            last_attempt_at: now,
            last_contact_at: Some(now),
            version: Some("0.15.0".into()),
            identity: FleetIdentity::Verified,
            key_id: Some("key".into()),
            sample: Some(FleetSample {
                observed_at: now,
                key_id: Some("key".into()),
                metrics: HostMetrics {
                    cpu_percent: Some(0.0),
                    ..Default::default()
                },
            }),
        };
        host.observe(Some(status.clone()), Some("key"), false, now);
        assert!(!host.sample_stale);
        assert_eq!(host.sample.as_ref().unwrap().metrics.cpu_percent, Some(0.0));
        let mut host = empty_remote(server.clone(), AppCounts::default());
        host.observe(Some(status.clone()), None, false, now);
        assert_eq!(host.identity, FleetIdentity::Unpinned);
        assert!(host.sample_stale);
        let mut host = empty_remote(server.clone(), AppCounts::default());
        host.observe(Some(status.clone()), Some("key"), true, now);
        assert_eq!(host.identity, FleetIdentity::Mismatch);
        assert!(host.sample_stale);
        let mut host = empty_remote(server, AppCounts::default());
        host.observe(
            Some(status),
            Some("key"),
            false,
            now + chrono::Duration::seconds(181),
        );
        assert!(host.sample_stale);
        assert!(matches!(host.status, ServerStatus::Unknown));
    }
}
