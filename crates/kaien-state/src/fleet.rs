//! Runtime evidence for the controller-to-agent protocol. A remote signature
//! attests to the observed container start. The controller checks readiness
//! separately before changing routing and recording a successful deployment.
use crate::{receipts, DeployTrigger, DeploymentReceipt, StateStore};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use kaien_config::types::{DeployJob, DeployResponse};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Observation {
    pub server_id: Uuid,
    pub container_id: String,
    pub host_port: u16,
}

#[derive(Serialize, Deserialize)]
pub struct AgentJob {
    #[serde(flatten)]
    pub job: DeployJob,
    pub server_id: Uuid,
    pub trigger: DeployTrigger,
    pub previous_image_digest: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct AgentResult {
    #[serde(flatten)]
    pub response: DeployResponse,
    pub receipt: Option<DeploymentReceipt>,
}

pub fn is_digest(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}

impl AgentJob {
    pub fn sign_start(
        &self,
        signer: &receipts::ReceiptSigner,
        container_id: String,
        host_port: u16,
        image_digest: String,
    ) -> Result<DeploymentReceipt> {
        ensure!(is_digest(&image_digest), "missing runtime image ID");
        ensure!(
            host_port != 0 && !container_id.is_empty(),
            "missing published container"
        );
        let mut receipt = DeploymentReceipt {
            id: self.job.job_id,
            app_id: self.job.app_id,
            app_name: self.job.app_name.clone(),
            domain: self.job.domain.clone(),
            commit: None,
            source: None,
            image_digest: Some(image_digest),
            image_ref: self.job.image.clone(),
            trigger: self.trigger.clone(),
            previous_image_digest: self.previous_image_digest.clone(),
            deployed_at: Utc::now(),
            signature: None,
            signing_key_id: None,
            compose: None,
            remote: Some(Observation {
                server_id: self.server_id,
                container_id,
                host_port,
            }),
        };
        signer.sign(&mut receipt);
        Ok(receipt)
    }

    pub fn verify_start(&self, result: &AgentResult, pin: &str) -> Result<()> {
        let r = result.receipt.as_ref().context("missing remote receipt")?;
        let remote = r.remote.as_ref().context("missing remote observation")?;
        ensure!(receipts::verify(r, pin), "untrusted agent signature");
        ensure!(
            r.id == self.job.job_id
                && r.app_id == self.job.app_id
                && r.app_name == self.job.app_name
                && r.domain == self.job.domain
                && r.trigger == self.trigger
                && r.image_ref == self.job.image
                && r.previous_image_digest == self.previous_image_digest
                && remote.server_id == self.server_id
                && remote.host_port != 0
                && Some(remote.host_port) == result.response.host_port
                && !remote.container_id.is_empty()
                && Some(&remote.container_id) == result.response.container_id.as_ref(),
            "agent receipt does not match the requested deployment"
        );
        let digest = r
            .image_digest
            .as_deref()
            .context("missing runtime image ID")?;
        ensure!(is_digest(digest), "malformed runtime image ID");
        if is_digest(&self.job.image) {
            ensure!(digest == self.job.image, "rollback digest mismatch");
        }
        Ok(())
    }
}

impl StateStore {
    pub fn pin_agent_key(&self, server_id: Uuid, key: Option<&str>) -> Result<()> {
        if let Some(key) = key {
            ensure!(
                receipts::validate_public_key(key),
                "invalid agent signing key"
            );
        }
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(key) = key {
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM servers WHERE signing_key_id=?1 AND id<>?2)",
                rusqlite::params![key, server_id.to_string()],
                |r| r.get(0),
            )?;
            ensure!(!duplicate, "duplicate agent signing key");
        }
        let previous: Option<Option<String>> = {
            use rusqlite::OptionalExtension;
            tx.query_row(
                "SELECT signing_key_id FROM servers WHERE id=?1",
                [server_id.to_string()],
                |r| r.get(0),
            )
            .optional()?
        };
        let count = tx.execute(
            "UPDATE servers SET signing_key_id=?1 WHERE id=?2 AND
             (?1 IS NULL OR signing_key_id IS NULL OR signing_key_id=?1)",
            rusqlite::params![key, server_id.to_string()],
        )?;
        ensure!(
            count == 1,
            "server not found or key changed, revoke before re-pinning"
        );
        if previous.flatten().as_deref() != key {
            // In-flight remote work becomes uncertain immediately on revocation.
            tx.execute("UPDATE job_runs SET status=CASE WHEN status='stopping' THEN 'stopping' ELSE 'unknown' END,
                message='Remote host trust changed. Verify the original execution before recovery.'
                WHERE json_extract(spec,'$.placement.server_id')=?1 AND status IN ('unknown','starting','running','stopping')",
                [server_id.to_string()])?;
            tx.execute(
                "DELETE FROM fleet_recoveries WHERE applied=0 AND (source_id=?1 OR target_id=?1)",
                [server_id.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn agent_key(&self, server_id: Uuid) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        let conn = self.pool.get()?;
        Ok(conn
            .query_row(
                "SELECT signing_key_id FROM servers WHERE id=?1",
                [server_id.to_string()],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::receipts::ReceiptSigner;

    #[test]
    fn signs_the_observed_image_and_rejects_replay_and_wrong_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let signer = ReceiptSigner::load_or_create(&dir.path().join("key")).unwrap();
        let key = signer.key_id();
        let mut req = AgentJob {
            server_id: Uuid::new_v4(),
            trigger: DeployTrigger::Api,
            previous_image_digest: None,
            job: DeployJob {
                job_id: Uuid::new_v4(),
                app_id: Uuid::new_v4(),
                app_name: "demo".into(),
                image: "demo:v1".into(),
                domain: "demo.test".into(),
                aliases: vec![],
                port: 80,
                env: Default::default(),
                health_check_path: None,
                network: "bridge".into(),
            },
        };
        let observed = format!("sha256:{}", "a".repeat(64));
        let receipt = req
            .sign_start(&signer, "container".into(), 33001, observed.clone())
            .unwrap();
        let mut result = AgentResult {
            response: DeployResponse {
                success: true,
                message: String::new(),
                container_id: Some("container".into()),
                host_port: Some(33001),
            },
            receipt: Some(receipt),
        };
        req.verify_start(&result, &key).unwrap();
        assert!(req.verify_start(&result, &"é".repeat(32)).is_err());
        result.response.host_port = Some(33002);
        assert!(req.verify_start(&result, &key).is_err());
        result.response.host_port = Some(33001);
        let id = req.job.job_id;
        req.job.job_id = Uuid::new_v4();
        assert!(req.verify_start(&result, &key).is_err());
        req.job.job_id = id;
        req.server_id = Uuid::new_v4();
        assert!(req.verify_start(&result, &key).is_err());
        let r = result.receipt.as_mut().unwrap();
        r.remote.as_mut().unwrap().server_id = req.server_id;
        assert!(!receipts::verify(r, &key));
        req.job.image = format!("sha256:{}", "b".repeat(64));
        result.receipt = Some(
            req.sign_start(&signer, "container".into(), 33001, observed)
                .unwrap(),
        );
        assert!(req.verify_start(&result, &key).is_err());
    }
}

use chrono::DateTime;
use kaien_config::fleet_metrics::HostMetrics;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetObservationRequest {
    pub server_id: Uuid,
    pub nonce: Uuid,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetObservation {
    pub server_id: Uuid,
    pub nonce: Uuid,
    pub version: String,
    pub metrics: HostMetrics,
}

impl FleetObservation {
    pub(crate) fn signing_bytes(&self) -> Result<Vec<u8>> {
        ensure!(
            !self.version.is_empty()
                && self.version.len() <= 128
                && self.version.bytes().all(|b| b.is_ascii_graphic()),
            "invalid version"
        );
        self.metrics.validate()?;
        let mut bytes = b"kaien-fleet-observation-v1\0".to_vec();
        bytes.extend(serde_json::to_vec(self)?);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedFleetObservation {
    pub observation: FleetObservation,
    pub key_id: String,
    pub signature: String,
}

impl SignedFleetObservation {
    pub fn sign(
        request: &FleetObservationRequest,
        version: &str,
        metrics: HostMetrics,
        signer: &receipts::ReceiptSigner,
    ) -> Result<Self> {
        let observation = FleetObservation {
            server_id: request.server_id,
            nonce: request.nonce,
            version: version.into(),
            metrics,
        };
        let signature = signer.sign_fleet_observation(&observation)?;
        Ok(Self {
            observation,
            key_id: signer.key_id(),
            signature,
        })
    }

    pub fn verify(&self, request: &FleetObservationRequest, pin: &str) -> Result<()> {
        ensure!(
            self.observation.server_id == request.server_id
                && self.observation.nonce == request.nonce
                && self.key_id == pin,
            "observation identity mismatch"
        );
        ensure!(
            receipts::verify_signature(pin, &self.observation.signing_bytes()?, &self.signature),
            "invalid observation signature"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FleetIdentity {
    Local,
    Verified,
    Unpinned,
    Legacy,
    Mismatch,
    Unavailable,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetSample {
    pub observed_at: DateTime<Utc>,
    pub key_id: Option<String>,
    pub metrics: HostMetrics,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetStatus {
    pub server_id: String,
    pub last_attempt_at: DateTime<Utc>,
    pub last_contact_at: Option<DateTime<Utc>>,
    pub version: Option<String>,
    pub identity: FleetIdentity,
    pub key_id: Option<String>,
    pub sample: Option<FleetSample>,
}

impl StateStore {
    pub fn get_fleet_status(&self, id: &str) -> Result<Option<FleetStatus>> {
        use rusqlite::OptionalExtension;
        let conn = self.pool.get()?;
        let value: Option<String> = conn
            .query_row(
                "SELECT status FROM fleet_status WHERE server_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        value
            .map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    pub fn save_fleet_status(&self, status: &FleetStatus) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if status.server_id != "local" {
            Uuid::parse_str(&status.server_id)?;
            let pin: Option<Option<String>> = {
                use rusqlite::OptionalExtension;
                tx.query_row(
                    "SELECT signing_key_id FROM servers WHERE id=?1",
                    [&status.server_id],
                    |r| r.get(0),
                )
                .optional()?
            };
            let pin = pin.context("server no longer exists")?;
            if status.identity == FleetIdentity::Verified {
                ensure!(
                    status.key_id.is_some()
                        && status.key_id == pin
                        && status.sample.as_ref().is_some_and(|s| s.key_id == pin),
                    "verified key no longer pinned"
                );
            }
        } else {
            ensure!(
                status.identity != FleetIdentity::Verified,
                "local status cannot be remote verified"
            );
        }
        if let Some(sample) = &status.sample {
            sample.metrics.validate()?;
        }
        let previous: Option<String> = {
            use rusqlite::OptionalExtension;
            tx.query_row(
                "SELECT status FROM fleet_status WHERE server_id=?1",
                [&status.server_id],
                |r| r.get(0),
            )
            .optional()?
        };
        if let Some(previous) = previous {
            let previous: FleetStatus = serde_json::from_str(&previous)?;
            if previous.last_attempt_at >= status.last_attempt_at {
                return Ok(());
            }
        }
        tx.execute("INSERT INTO fleet_status(server_id,status) VALUES (?1,?2) ON CONFLICT(server_id) DO UPDATE SET status=excluded.status", rusqlite::params![status.server_id, serde_json::to_string(status)?])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn signed_observations_survive_json_roundtrip_for_linux_float_samples() {
        let dir = tempfile::tempdir().unwrap();
        let signer = receipts::ReceiptSigner::load_or_create(&dir.path().join("key")).unwrap();
        let request = FleetObservationRequest {
            server_id: Uuid::new_v4(),
            nonce: Uuid::new_v4(),
        };
        let metrics = HostMetrics {
            cpu_percent: Some(14.0 / 15.0 * 100.0),
            disk_used_gb: Some(12.3456789012345),
            disk_total_gb: Some(98.22472381591797),
            ..Default::default()
        };
        let signed =
            SignedFleetObservation::sign(&request, "fixture", metrics.clone(), &signer).unwrap();
        let decoded: SignedFleetObservation =
            serde_json::from_slice(&serde_json::to_vec(&signed).unwrap()).unwrap();
        assert_eq!(decoded.observation.metrics, metrics);
        decoded.verify(&request, &signer.key_id()).unwrap();
    }

    #[test]
    fn rejects_replay_wrong_target_and_modified_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let signer = receipts::ReceiptSigner::load_or_create(&dir.path().join("key")).unwrap();
        let req = FleetObservationRequest {
            server_id: Uuid::new_v4(),
            nonce: Uuid::new_v4(),
        };
        let signed =
            SignedFleetObservation::sign(&req, "0.15", HostMetrics::default(), &signer).unwrap();
        let pin = signer.key_id();
        signed.verify(&req, &pin).unwrap();
        assert!(signed
            .verify(
                &FleetObservationRequest {
                    nonce: Uuid::new_v4(),
                    ..req.clone()
                },
                &pin
            )
            .is_err());
        assert!(signed
            .verify(
                &FleetObservationRequest {
                    server_id: Uuid::new_v4(),
                    ..req.clone()
                },
                &pin
            )
            .is_err());
        let mut modified = signed;
        modified.observation.metrics.cpu_percent = Some(42.0);
        assert!(modified.verify(&req, &pin).is_err());
    }

    #[test]
    fn status_survives_restart_and_ignores_older_attempts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let store = StateStore::open(&path).unwrap();
        let now = Utc::now();
        let mut status = FleetStatus {
            server_id: "local".into(),
            last_attempt_at: now,
            last_contact_at: Some(now),
            version: Some("0.15".into()),
            identity: FleetIdentity::Local,
            key_id: None,
            sample: Some(FleetSample {
                observed_at: now,
                key_id: None,
                metrics: HostMetrics::default(),
            }),
        };
        store.save_fleet_status(&status).unwrap();
        status.last_attempt_at -= Duration::seconds(1);
        status.identity = FleetIdentity::Unavailable;
        store.save_fleet_status(&status).unwrap();
        drop(store);
        let reopened = StateStore::open(&path).unwrap();
        assert_eq!(
            reopened
                .get_fleet_status("local")
                .unwrap()
                .unwrap()
                .identity,
            FleetIdentity::Local
        );
    }

    #[test]
    fn legacy_cannot_claim_verified_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let status = FleetStatus {
            server_id: Uuid::new_v4().to_string(),
            last_attempt_at: Utc::now(),
            last_contact_at: None,
            version: None,
            identity: FleetIdentity::Verified,
            key_id: None,
            sample: None,
        };
        assert!(store.save_fleet_status(&status).is_err());
    }
    #[test]
    fn deleting_bound_server_does_not_detach_apps() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let id = Uuid::new_v4().to_string();
        {
            let conn = store.pool.get().unwrap();
            conn.execute("INSERT INTO servers(id,name,hostname,agent_url,agent_token,created_at) VALUES (?1,'s','h','u','t','2026-01-01T00:00:00Z')", [&id]).unwrap();
            conn.execute("INSERT INTO apps(id,name,domain,source,build,status,created_at,updated_at,server_id) VALUES ('a','a','a','{}','{}','{}','now','now',?1)", [&id]).unwrap();
        }
        assert!(!store.delete_server(Uuid::parse_str(&id).unwrap()).unwrap());
        let conn = store.pool.get().unwrap();
        let binding: String = conn
            .query_row("SELECT server_id FROM apps WHERE id='a'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(binding, id);
    }
    #[test]
    fn rejects_duplicate_urls_and_signing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let mut server = crate::Server {
            id: Uuid::new_v4(),
            name: "first".into(),
            hostname: "host".into(),
            agent_url: "http://EXAMPLE.com:80/".into(),
            agent_token: "test".into(),
            status: crate::ServerStatus::Unknown,
            last_seen: None,
            created_at: Utc::now(),
        };
        store.add_server(&server).unwrap();
        let first = server.id;
        server.id = Uuid::new_v4();
        server.name = "second".into();
        server.agent_url = "http://example.com".into();
        assert!(store
            .add_server(&server)
            .unwrap_err()
            .to_string()
            .contains("duplicate agent URL"));
        server.agent_url = "http://other.example".into();
        store.add_server(&server).unwrap();
        let signer = receipts::ReceiptSigner::load_or_create(&dir.path().join("key")).unwrap();
        let key = signer.key_id();
        store.pin_agent_key(first, Some(&key)).unwrap();
        assert!(store
            .pin_agent_key(server.id, Some(&key))
            .unwrap_err()
            .to_string()
            .contains("duplicate"));
        store.pin_agent_key(first, None).unwrap();
        store.pin_agent_key(server.id, Some(&key)).unwrap();
    }
}
