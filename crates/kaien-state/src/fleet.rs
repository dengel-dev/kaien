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
        let count = self.pool.get()?.execute(
            "UPDATE servers SET signing_key_id=?1 WHERE id=?2 AND
             (?1 IS NULL OR signing_key_id IS NULL OR signing_key_id=?1)",
            rusqlite::params![key, server_id.to_string()],
        )?;
        ensure!(
            count == 1,
            "server not found or key changed, revoke before re-pinning"
        );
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
