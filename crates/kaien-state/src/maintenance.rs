//! Operator controlled host maintenance and offline stateless recovery.
use crate::{
    fleet::{self},
    receipts, AppSource, AppStatus, StateStore,
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FleetRecoveryPlan {
    pub id: Uuid,
    pub app_id: Uuid,
    pub source_id: Uuid,
    pub source_key: String,
    pub target_id: Uuid,
    pub target_key: String,
    pub receipt_id: Uuid,
    pub image_digest: String,
    pub domain: String,
    pub created_at: DateTime<Utc>,
    pub applied_at: Option<DateTime<Utc>>,
    pub fence_evidence: Option<String>,
    #[serde(default)]
    pub source_fence_verified: Option<bool>,
    #[serde(default)]
    pub completed_receipt_id: Option<Uuid>,
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
}

fn pin(conn: &Connection, id: Uuid) -> Result<String> {
    let key: Option<Option<String>> = conn
        .query_row(
            "SELECT signing_key_id FROM servers WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let key = key.flatten().context("server missing or unpinned")?;
    ensure!(receipts::validate_public_key(&key), "invalid server pin");
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM servers WHERE signing_key_id=?1",
        [&key],
        |r| r.get(0),
    )?;
    ensure!(count == 1, "ambiguous server pin");
    let urls: i64 = conn.query_row(
        "SELECT count(*) FROM servers a JOIN servers b ON lower(rtrim(a.agent_url,'/'))=lower(rtrim(b.agent_url,'/')) WHERE a.id=?1",
        [id.to_string()], |r| r.get(0)
    )?;
    ensure!(urls == 1, "ambiguous server URL");
    Ok(key)
}

fn maintenance(conn: &Connection, id: Uuid) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM server_maintenance WHERE server_id=?1)",
        [id.to_string()],
        |r| r.get(0),
    )?)
}

// Hash the complete operational app row and encrypted environment values. This
// prevents a plan from silently applying after a configuration change.
fn snapshot(conn: &Connection, id: Uuid) -> Result<String> {
    let app: String = conn.query_row(
        "SELECT json_array(id,server_id,name,domain,source,build,port,replicas,auto_deploy,health_check,status,deploy_token,volumes,created_at,updated_at,last_deployed_at,memory_limit_mb) FROM apps WHERE id=?1",
        [id.to_string()], |r| r.get(0)
    ).optional()?.context("app missing")?;
    let mut hash = Sha256::new();
    hash.update(app.as_bytes());
    let mut stmt = conn.prepare("SELECT key,value FROM env_vars WHERE app_id=?1 ORDER BY key")?;
    let rows = stmt.query_map([id.to_string()], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        hash.update(serde_json::to_vec(&row?)?);
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl StateStore {
    pub fn server_in_maintenance(&self, id: Uuid) -> Result<bool> {
        let conn = self.pool.get()?;
        maintenance(&conn, id)
    }

    pub fn set_server_maintenance(&self, id: Uuid, enabled: bool) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM servers WHERE id=?1)",
            [id.to_string()],
            |r| r.get(0),
        )?;
        ensure!(exists, "server missing");
        let previous = maintenance(&tx, id)?;
        if enabled {
            pin(&tx, id)?;
            tx.execute(
                "INSERT OR IGNORE INTO server_maintenance(server_id) VALUES (?1)",
                [id.to_string()],
            )?;
        } else {
            tx.execute(
                "DELETE FROM server_maintenance WHERE server_id=?1",
                [id.to_string()],
            )?;
        }
        if previous != enabled {
            tx.execute(
                "DELETE FROM fleet_recoveries WHERE applied=0 AND (source_id=?1 OR target_id=?1)",
                [id.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn validate_recovery(
        &self,
        conn: &Connection,
        app_id: Uuid,
        target_id: Uuid,
    ) -> Result<(Uuid, String, String, crate::DeploymentReceipt, String)> {
        let row: (Option<String>, String, String, String, String, u8) = conn
            .query_row(
                "SELECT server_id,name,domain,source,status,replicas FROM apps WHERE id=?1",
                [app_id.to_string()],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?
            .context("app missing")?;
        let source_id = Uuid::parse_str(row.0.as_deref().context("app is local")?)?;
        ensure!(
            source_id != target_id && row.5 == 1,
            "recovery requires a different host and one replica"
        );
        let source_key = pin(conn, source_id)?;
        let target_key = pin(conn, target_id)?;
        ensure!(
            maintenance(conn, source_id)? && !maintenance(conn, target_id)?,
            "source must be in maintenance and target eligible"
        );
        let distinct: bool = conn.query_row(
            "SELECT lower(rtrim(a.agent_url,'/')) <> lower(rtrim(b.agent_url,'/')) FROM servers a, servers b WHERE a.id=?1 AND b.id=?2",
            params![source_id.to_string(), target_id.to_string()], |r| r.get(0)
        )?;
        ensure!(distinct, "source and target share an agent URL");
        let (volumes, bindings): (String, bool) = conn.query_row(
            "SELECT volumes, EXISTS(SELECT 1 FROM service_bindings WHERE app_id=?1) FROM apps WHERE id=?1",
            [app_id.to_string()], |r| Ok((r.get(0)?,r.get(1)?))
        )?;
        let volumes: Vec<crate::VolumeMount> = serde_json::from_str(&volumes)?;
        ensure!(
            volumes.is_empty() && !bindings,
            "recovery requires a stateless unbound app"
        );
        ensure!(
            matches!(
                serde_json::from_str::<AppSource>(&row.3)?,
                AppSource::Image { .. }
            ),
            "recovery requires an image app"
        );
        let app_status: AppStatus = serde_json::from_str(&row.4)?;
        let receipt_id: String = conn.query_row(
            "SELECT r.id FROM deployment_receipts r JOIN deployments d ON d.id=r.id AND d.app_id=r.app_id WHERE r.app_id=?1 AND d.is_current=1 AND d.status=char(34)||'Success'||char(34) ORDER BY r.deployed_at DESC, r.id DESC LIMIT 1",
            [app_id.to_string()], |r| r.get(0)
        ).optional()?.context("no deployment receipt")?;
        let receipt = self
            .get_receipt(app_id, Uuid::parse_str(&receipt_id)?)?
            .context("invalid receipt")?;
        let remote = receipt.remote.as_ref().context("receipt is not remote")?;
        ensure!(
            receipts::verify(&receipt, &source_key)
                && remote.server_id == source_id
                && receipt.app_name == row.1
                && receipt.domain == row.2
                && receipt
                    .image_digest
                    .as_deref()
                    .is_some_and(fleet::is_digest),
            "receipt does not match app and source"
        );
        match app_status {
            AppStatus::Running { container_ids, .. } => ensure!(
                container_ids.len() == 1 && container_ids[0] == remote.container_id,
                "running container does not match receipt"
            ),
            AppStatus::Stopped { .. } => (),
            _ => anyhow::bail!("app must be running or stopped"),
        }
        Ok((source_id, source_key, target_key, receipt, row.2))
    }

    pub fn prepare_fleet_recovery(
        &self,
        app_id: Uuid,
        target_id: Uuid,
    ) -> Result<FleetRecoveryPlan> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (source_id, source_key, target_key, receipt, domain) =
            self.validate_recovery(&tx, app_id, target_id)?;
        let plan = FleetRecoveryPlan {
            id: Uuid::new_v4(),
            app_id,
            source_id,
            source_key,
            target_id,
            target_key,
            receipt_id: receipt.id,
            image_digest: receipt.image_digest.context("missing image")?,
            domain,
            created_at: Utc::now(),
            applied_at: None,
            fence_evidence: None,
            source_fence_verified: None,
            completed_receipt_id: None,
            completed_at: None,
        };
        let snap = snapshot(&tx, app_id)?;
        tx.execute("INSERT INTO fleet_recoveries(id,app_id,source_id,target_id,plan,snapshot) VALUES (?1,?6,?2,?3,?4,?5)",
            params![plan.id.to_string(), source_id.to_string(), target_id.to_string(), serde_json::to_string(&plan)?, snap, app_id.to_string()])?;
        tx.commit()?;
        Ok(plan)
    }

    pub fn get_fleet_recovery(&self, id: Uuid) -> Result<Option<FleetRecoveryPlan>> {
        let conn = self.pool.get()?;
        let data: Option<String> = conn
            .query_row(
                "SELECT plan FROM fleet_recoveries WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        data.map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    pub fn pending_fleet_recovery(&self, app_id: Uuid) -> Result<Option<FleetRecoveryPlan>> {
        let conn = self.pool.get()?;
        Self::pending_fleet_recovery_in(&conn, app_id)
    }

    fn pending_fleet_recovery_in(
        conn: &Connection,
        app_id: Uuid,
    ) -> Result<Option<FleetRecoveryPlan>> {
        let data: Option<String> = conn.query_row(
            "SELECT plan FROM fleet_recoveries WHERE app_id=?1 AND applied=1 ORDER BY rowid DESC LIMIT 1",
            [app_id.to_string()], |r| r.get(0)
        ).optional()?;
        let plan: Option<FleetRecoveryPlan> = data.map(|s| serde_json::from_str(&s)).transpose()?;
        Ok(plan.filter(|p| p.completed_receipt_id.is_none()))
    }

    pub fn fleet_recovery_pending_deploy(&self, app_id: Uuid) -> Result<bool> {
        Ok(self.pending_fleet_recovery(app_id)?.is_some())
    }

    // Called in the same transaction that marks the deployment successful.
    // Missing or mismatched evidence leaves the recovery pending.
    pub(crate) fn complete_fleet_recovery(
        &self,
        conn: &Connection,
        log: &crate::DeploymentLog,
    ) -> Result<()> {
        if !matches!(log.trigger, crate::DeployTrigger::Manual { .. }) {
            return Ok(());
        }
        let Some(mut plan) = Self::pending_fleet_recovery_in(conn, log.app_id)? else {
            return Ok(());
        };
        let Some(applied) = plan.applied_at else {
            return Ok(());
        };
        if log.started_at < applied
            || log.image != plan.image_digest
            || log.new_containers.len() != 1
        {
            return Ok(());
        }
        let app: Option<(Option<String>, String, String, String)> = conn
            .query_row(
                "SELECT server_id,domain,name,source FROM apps WHERE id=?1",
                [log.app_id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((server, domain, name, source)) = app else {
            return Ok(());
        };
        if server.as_deref() != Some(&plan.target_id.to_string())
            || !matches!(serde_json::from_str::<AppSource>(&source), Ok(AppSource::Image { registry: None, image, tag }) if image == plan.image_digest && tag.is_empty())
        {
            return Ok(());
        }
        let Ok(key) = pin(conn, plan.target_id) else {
            return Ok(());
        };
        let Some(receipt) = self.get_receipt(log.app_id, log.id)? else {
            return Ok(());
        };
        if receipt.domain != domain
            || receipt.app_name != name
            || receipt.trigger != log.trigger
            || receipt.image_digest.as_deref() != Some(&plan.image_digest)
            || receipt.image_ref != plan.image_digest
            || !receipt.remote.as_ref().is_some_and(|r| {
                r.server_id == plan.target_id && r.container_id == log.new_containers[0]
            })
            || !receipts::verify(&receipt, &key)
        {
            return Ok(());
        }
        plan.completed_receipt_id = Some(receipt.id);
        plan.completed_at = Some(Utc::now());
        conn.execute(
            "UPDATE fleet_recoveries SET plan=?1 WHERE id=?2 AND applied=1",
            params![serde_json::to_string(&plan)?, plan.id.to_string()],
        )?;
        Ok(())
    }

    pub fn apply_fleet_recovery(
        &self,
        id: Uuid,
        fence_evidence: &str,
        source_fence_verified: bool,
    ) -> Result<FleetRecoveryPlan> {
        ensure!(
            !fence_evidence.trim().is_empty() && fence_evidence.len() <= 2048,
            "fence evidence required"
        );
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (data, snap): (String, String) = tx
            .query_row(
                "SELECT plan,snapshot FROM fleet_recoveries WHERE id=?1",
                [id.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .context("plan missing")?;
        let mut plan: FleetRecoveryPlan = serde_json::from_str(&data)?;
        if plan.applied_at.is_some() {
            ensure!(
                plan.fence_evidence.as_deref() == Some(fence_evidence),
                "different evidence for applied plan"
            );
            return Ok(plan);
        }
        ensure!(
            snapshot(&tx, plan.app_id)? == snap,
            "app changed since plan"
        );
        let (source, source_key, target_key, receipt, domain) =
            self.validate_recovery(&tx, plan.app_id, plan.target_id)?;
        ensure!(
            source == plan.source_id
                && source_key == plan.source_key
                && target_key == plan.target_key
                && receipt.id == plan.receipt_id
                && receipt.image_digest.as_deref() == Some(&plan.image_digest)
                && domain == plan.domain,
            "recovery identity changed"
        );
        let now = Utc::now();
        let source = AppSource::Image {
            registry: None,
            image: plan.image_digest.clone(),
            tag: String::new(),
        };
        let status = AppStatus::Stopped { at: now };
        tx.execute("UPDATE apps SET server_id=?1,source=?2,status=?3,auto_deploy=0,updated_at=?4 WHERE id=?5",
            params![plan.target_id.to_string(), serde_json::to_string(&source)?, serde_json::to_string(&status)?, now.to_rfc3339(), plan.app_id.to_string()])?;
        plan.applied_at = Some(now);
        plan.fence_evidence = Some(fence_evidence.into());
        plan.source_fence_verified = Some(source_fence_verified);
        tx.execute(
            "UPDATE fleet_recoveries SET plan=?1,applied=1 WHERE id=?2",
            params![serde_json::to_string(&plan)?, id.to_string()],
        )?;
        tx.commit()?;
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::Observation;
    use crate::{DeployTrigger, DeploymentReceipt};

    #[tokio::test(flavor = "multi_thread")]
    async fn offline_recovery_is_bound_to_receipt_and_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let db = StateStore::open(dir.path().join("state.db")).unwrap();
        let signer = receipts::ReceiptSigner::load_or_create(&dir.path().join("source")).unwrap();
        let target_signer =
            receipts::ReceiptSigner::load_or_create(&dir.path().join("target")).unwrap();
        let source = Uuid::new_v4();
        let target = Uuid::new_v4();
        let app = Uuid::new_v4();
        let conn = db.pool.get().unwrap();
        for (id, key) in [(source, signer.key_id()), (target, target_signer.key_id())] {
            conn.execute("INSERT INTO servers(id,name,hostname,agent_url,agent_token,status,created_at,signing_key_id) VALUES (?1,?1,?1,?2,'token','unknown',?3,?4)",
                params![id.to_string(), format!("http://{id}"), Utc::now().to_rfc3339(), key]).unwrap();
        }
        let stopped = serde_json::to_string(&AppStatus::Stopped { at: Utc::now() }).unwrap();
        let src = serde_json::to_string(&AppSource::Image {
            registry: None,
            image: "demo".into(),
            tag: "latest".into(),
        })
        .unwrap();
        conn.execute("INSERT INTO apps(id,server_id,name,domain,source,build,status,deploy_token,created_at,updated_at) VALUES (?1,?2,'demo','demo.test',?3,'{}',?4,'token',?5,?5)",
            params![app.to_string(), source.to_string(), src, stopped, Utc::now().to_rfc3339()]).unwrap();
        drop(conn);
        let mut receipt = DeploymentReceipt {
            id: Uuid::new_v4(),
            app_id: app,
            app_name: "demo".into(),
            domain: "demo.test".into(),
            commit: None,
            source: None,
            image_digest: Some(format!("sha256:{}", "a".repeat(64))),
            image_ref: "demo:latest".into(),
            trigger: DeployTrigger::Api,
            previous_image_digest: None,
            deployed_at: Utc::now(),
            signature: None,
            signing_key_id: None,
            compose: None,
            remote: Some(Observation {
                server_id: source,
                container_id: "container".into(),
                host_port: 1234,
            }),
        };
        signer.sign(&mut receipt);
        let record_success = |id: Uuid| {
            let conn = db.pool.get().unwrap();
            conn.execute(
                "UPDATE deployments SET is_current=0 WHERE app_id=?1",
                [app.to_string()],
            )
            .unwrap();
            conn.execute("INSERT INTO deployments(id,app_id,trigger,status,image,started_at,is_current) VALUES (?1,?2,'{}','\"Success\"','demo',?3,1)",
                params![id.to_string(), app.to_string(), Utc::now().to_rfc3339()]).unwrap();
        };
        record_success(receipt.id);
        db.save_receipt(&receipt).unwrap();
        assert!(db.prepare_fleet_recovery(app, target).is_err());
        db.set_server_maintenance(source, true).unwrap();
        let stale = db.prepare_fleet_recovery(app, target).unwrap();
        db.set_server_maintenance(source, false).unwrap();
        db.set_server_maintenance(source, true).unwrap();
        assert!(db
            .apply_fleet_recovery(stale.id, "old fence", false)
            .is_err());
        let plan = db.prepare_fleet_recovery(app, target).unwrap();

        assert!(db.apply_fleet_recovery(plan.id, "", false).is_err());
        let applied = db
            .apply_fleet_recovery(plan.id, "operator fenced source", false)
            .unwrap();
        assert!(applied.applied_at.is_some());
        assert!(db.fleet_recovery_pending_deploy(app).unwrap());
        assert!(db
            .apply_fleet_recovery(plan.id, "operator fenced source", false)
            .is_ok());
        assert!(db
            .apply_fleet_recovery(plan.id, "different", false)
            .is_err());
        let conn = db.pool.get().unwrap();
        let (host, source_json, auto): (String, String, bool) = conn
            .query_row(
                "SELECT server_id,source,auto_deploy FROM apps WHERE id=?1",
                [app.to_string()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(host, target.to_string());
        assert!(!auto);
        assert!(
            matches!(serde_json::from_str::<AppSource>(&source_json).unwrap(),
            AppSource::Image { image, .. } if Some(&image) == receipt.image_digest.as_ref())
        );
        drop(conn);
        let replacement =
            receipts::ReceiptSigner::load_or_create(&dir.path().join("replacement")).unwrap();
        db.pin_agent_key(target, None).unwrap();
        db.pin_agent_key(target, Some(&replacement.key_id()))
            .unwrap();
        db.pool
            .get()
            .unwrap()
            .execute(
                "UPDATE apps SET domain='changed.test' WHERE id=?1",
                [app.to_string()],
            )
            .unwrap();
        receipt.id = Uuid::new_v4();
        receipt.domain = "changed.test".into();
        receipt.deployed_at = Utc::now() - chrono::Duration::hours(2);
        receipt.remote.as_mut().unwrap().server_id = target;
        receipt.trigger = DeployTrigger::Manual {
            user: "admin".into(),
        };
        receipt.image_ref = plan.image_digest.clone();
        replacement.sign(&mut receipt);
        let mut log = crate::DeploymentLog::new(receipt.id, app, receipt.trigger.clone());
        log.image = plan.image_digest.clone();
        log.new_containers = vec!["container".into()];
        log.finish(crate::DeployStatus::Success);
        db.save_receipt(&receipt).unwrap();
        assert!(db.fleet_recovery_pending_deploy(app).unwrap());
        db.save_deployment_log(&log).unwrap();
        assert!(!db.fleet_recovery_pending_deploy(app).unwrap());
        let completed = db.get_fleet_recovery(plan.id).unwrap().unwrap();
        assert_eq!(completed.completed_receipt_id, Some(receipt.id));
        db.pin_agent_key(target, None).unwrap();
        assert!(!db.fleet_recovery_pending_deploy(app).unwrap());
    }
}
