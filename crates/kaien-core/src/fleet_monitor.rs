//! Observe enrolled hosts and the local controller without moving workloads.
use chrono::Utc;
use kaien_agent_client::AgentClient;
use kaien_api::AppState;
use kaien_config::fleet_metrics::{collect_host_metrics, HostMetrics};
use kaien_state::{
    fleet::{
        FleetIdentity, FleetObservationRequest, FleetSample, FleetStatus, SignedFleetObservation,
    },
    models::{Server, ServerMetricsRecord, ServerStatus},
    notify::{Alert, Notifier},
};
use std::time::Duration;
use uuid::Uuid;

const INTERVAL: Duration = Duration::from_secs(60);

fn remember_sample(state: &AppState, status: &FleetStatus) {
    let Some(sample) = status.sample.as_ref().filter(|sample| {
        matches!(
            status.identity,
            FleetIdentity::Local | FleetIdentity::Verified
        ) && sample.observed_at == status.last_attempt_at
    }) else {
        return;
    };
    let Some(metrics) = sample.metrics.as_legacy() else {
        return;
    };
    let record = ServerMetricsRecord {
        id: None,
        server_id: status.server_id.clone(),
        cpu_percent: f64::from(metrics.cpu_percent),
        memory_used_mb: metrics.memory_used_mb as f64,
        memory_total_mb: metrics.memory_total_mb as f64,
        disk_used_gb: f64::from(metrics.disk_used_gb),
        disk_total_gb: f64::from(metrics.disk_total_gb),
        container_count: i64::from(metrics.container_count),
        recorded_at: sample.observed_at,
    };
    if state
        .db
        .insert_server_metrics(&status.server_id, &record)
        .is_err()
    {
        tracing::warn!(server_id=%status.server_id, "Could not save fleet metric history");
    }
}

fn initial_status(id: String, previous: Option<FleetStatus>) -> FleetStatus {
    let mut observation = previous.unwrap_or_else(|| FleetStatus {
        server_id: id,
        last_attempt_at: Utc::now(),
        last_contact_at: None,
        version: None,
        identity: FleetIdentity::Unavailable,
        key_id: None,
        sample: None,
    });
    observation.last_attempt_at = Utc::now();
    observation.identity = FleetIdentity::Unavailable;
    observation
}

fn accept_signed(
    status: &mut FleetStatus,
    signed: SignedFleetObservation,
    request: &FleetObservationRequest,
    pin: Option<&str>,
) -> bool {
    // An unpinned agent can prove possession of its own asserted key, but
    // neither its identity nor its capacity is trusted until the operator pins it.
    let expected_key = pin.unwrap_or(&signed.key_id);
    if signed.verify(request, expected_key).is_err() {
        status.identity = FleetIdentity::Mismatch;
        status.key_id =
            kaien_state::receipts::validate_public_key(&signed.key_id).then_some(signed.key_id);
        return false;
    }
    status.last_contact_at = Some(status.last_attempt_at);
    status.version = Some(signed.observation.version);
    status.key_id = Some(signed.key_id.clone());
    if pin.is_some() {
        status.identity = FleetIdentity::Verified;
        status.sample = Some(FleetSample {
            observed_at: status.last_attempt_at,
            key_id: Some(signed.key_id),
            metrics: signed.observation.metrics,
        });
    } else {
        status.identity = FleetIdentity::Unpinned;
    }
    true
}

async fn poll_server(state: AppState, notifier: Notifier, server: Server) -> anyhow::Result<()> {
    let id = server.id.to_string();
    let mut observation = initial_status(id.clone(), state.db.get_fleet_status(&id)?);
    let pin = state.db.agent_key(server.id)?;
    let client = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)
        .and_then(|key| kaien_state::crypto::decrypt_secret(&server.agent_token, &key))
        .and_then(|token| AgentClient::new(server.agent_url.clone(), token));
    let start = tokio::time::Instant::now();
    let request = FleetObservationRequest {
        server_id: server.id,
        nonce: Uuid::new_v4(),
    };
    let online = match client {
        Ok(client) => match client.observe(&request).await {
            Ok(Some(signed)) => {
                observation.last_attempt_at = Utc::now();
                accept_signed(&mut observation, signed, &request, pin.as_deref())
            }
            Ok(None) => {
                // The old health endpoint is authenticated, but cannot prove
                // the pinned receipt identity. Its old metrics returned zeros.
                let result = client.check_health().await;
                observation.last_attempt_at = Utc::now();
                match result {
                    Ok(health)
                        if health.ok
                            && !health.version.is_empty()
                            && health.version.len() <= 128
                            && health.version.bytes().all(|b| b.is_ascii_graphic()) =>
                    {
                        observation.identity = FleetIdentity::Legacy;
                        observation.last_contact_at = Some(observation.last_attempt_at);
                        observation.version = Some(health.version);
                        observation.key_id = None;
                        true
                    }
                    _ => false,
                }
            }
            Err(_) => {
                observation.last_attempt_at = Utc::now();
                false
            }
        },
        Err(_) => false,
    };
    let status = if online {
        ServerStatus::Online {
            latency_ms: start.elapsed().as_millis().clamp(1, u32::MAX as u128) as u32,
        }
    } else {
        match &server.status {
            ServerStatus::Offline { since } => ServerStatus::Offline { since: *since },
            _ => ServerStatus::Offline {
                since: observation.last_attempt_at,
            },
        }
    };
    // This write rechecks the currently pinned identity under the state lock;
    // a revoke or enrollment change during the poll cannot store verified data.
    state.db.save_fleet_status(&observation)?;
    state.db.update_server_status(server.id, status.clone())?;
    match (&server.status, &status) {
        (ServerStatus::Online { .. } | ServerStatus::Unknown, ServerStatus::Offline { .. }) => {
            notifier.fire(Alert::ServerOffline {
                server: server.name,
            });
        }
        (ServerStatus::Offline { .. }, ServerStatus::Online { .. }) => {
            notifier.fire(Alert::ServerRecovered {
                server: server.name,
            });
        }
        _ => {}
    }
    remember_sample(&state, &observation);
    Ok(())
}

pub async fn agent_health_loop(state: AppState, notifier: Notifier) {
    let mut interval = tokio::time::interval(INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let servers = match state.db.list_servers() {
            Ok(servers) => servers,
            Err(_) => {
                tracing::warn!("Could not list fleet agents");
                continue;
            }
        };
        // Bound concurrency and finish each pass before starting another. An
        // unavailable agent cannot leave overlapping polls writing old data.
        for chunk in servers.chunks(8) {
            let mut tasks = tokio::task::JoinSet::new();
            for server in chunk {
                tasks.spawn(poll_server(state.clone(), notifier.clone(), server.clone()));
            }
            while let Some(result) = tasks.join_next().await {
                if !matches!(result, Ok(Ok(()))) {
                    tracing::warn!("Fleet observation could not be saved");
                }
            }
        }
    }
}

async fn local_metrics(docker: &bollard::Docker) -> HostMetrics {
    let count = tokio::time::timeout(
        Duration::from_secs(3),
        docker.list_containers(None::<bollard::query_parameters::ListContainersOptions>),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .and_then(|rows| u32::try_from(rows.len()).ok());
    tokio::task::spawn_blocking(move || collect_host_metrics(count))
        .await
        .unwrap_or_default()
}

pub async fn local_metrics_loop(state: AppState) {
    let mut interval = tokio::time::interval(INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        let metrics = local_metrics(&state.docker).await;
        let now = Utc::now();
        let status = FleetStatus {
            server_id: "local".into(),
            last_attempt_at: now,
            last_contact_at: Some(now),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            identity: FleetIdentity::Local,
            key_id: None,
            sample: Some(FleetSample {
                observed_at: now,
                key_id: None,
                metrics,
            }),
        };
        if state.db.save_fleet_status(&status).is_ok() {
            remember_sample(&state, &status);
        } else {
            tracing::warn!("Could not save local fleet observation");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaien_state::receipts::ReceiptSigner;

    #[test]
    fn identity_change_keeps_old_sample_but_never_accepts_new_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let trusted = ReceiptSigner::load_or_create(&dir.path().join("trusted")).unwrap();
        let foreign = ReceiptSigner::load_or_create(&dir.path().join("foreign")).unwrap();
        let request = FleetObservationRequest {
            server_id: Uuid::new_v4(),
            nonce: Uuid::new_v4(),
        };
        let mut status = initial_status(request.server_id.to_string(), None);
        let metrics = HostMetrics {
            container_count: Some(0),
            ..Default::default()
        };
        let signed =
            SignedFleetObservation::sign(&request, "0.15.0", metrics.clone(), &trusted).unwrap();
        assert!(accept_signed(&mut status, signed.clone(), &request, None));
        assert_eq!(status.identity, FleetIdentity::Unpinned);
        assert!(status.sample.is_none());
        assert!(accept_signed(
            &mut status,
            signed,
            &request,
            Some(&trusted.key_id())
        ));
        assert_eq!(status.identity, FleetIdentity::Verified);
        assert_eq!(status.sample.as_ref().unwrap().metrics, metrics);
        let prior_contact = status.last_contact_at;
        let mut status = initial_status(request.server_id.to_string(), Some(status));
        let foreign_sample =
            SignedFleetObservation::sign(&request, "0.15.0", HostMetrics::default(), &foreign)
                .unwrap();
        assert!(!accept_signed(
            &mut status,
            foreign_sample,
            &request,
            Some(&trusted.key_id())
        ));
        assert_eq!(status.identity, FleetIdentity::Mismatch);
        assert_eq!(status.last_contact_at, prior_contact);
        assert_eq!(status.sample.as_ref().unwrap().metrics, metrics);
    }
}
