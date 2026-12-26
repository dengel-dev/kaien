//! Project-owned settings. An existing operator registration cannot be
//! adopted by deploying a same-named checkout.
use crate::{App, HealthCheck, StateStore};
use anyhow::{ensure, Result};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub struct ProjectRevision {
    pub previous: Option<Uuid>,
    pub provenance: String,
    pub commit: Option<String>,
    /// Ciphertexts only. Never include these in deployment or receipt data.
    pub encrypted: BTreeMap<String, String>,
    pub bindings: BTreeMap<String, Uuid>,
}

/// Encrypted settings captured when a project deployment was promoted.
pub struct ProjectSnapshot {
    pub encrypted: BTreeMap<String, String>,
    pub port: u16,
    pub health_check: Option<HealthCheck>,
    pub provenance: String,
}

impl StateStore {
    pub fn project_keys(&self, id: Uuid) -> Result<Option<BTreeSet<String>>> {
        let keys: Option<String> = self
            .pool
            .get()?
            .query_row(
                "SELECT env_keys FROM projects WHERE app_id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        keys.map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    /// A failed first review has no signed release to reconstruct. Never
    /// start its public image on its own through generic restart.
    pub fn pending_project_source(&self, id: Uuid) -> Result<Option<String>> {
        Ok(self
            .pool
            .get()?
            .query_row(
                "SELECT provenance FROM projects WHERE app_id=?1 AND deployment IS NULL",
                [id.to_string()],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    pub fn project_source(&self, id: Uuid, deployment: Uuid) -> Result<Option<String>> {
        Ok(self
            .pool
            .get()?
            .query_row(
                "SELECT provenance FROM projects WHERE app_id=?1 AND deployment=?2",
                params![id.to_string(), deployment.to_string()],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn project_snapshot(&self, id: Uuid, deployment: Uuid) -> Result<Option<ProjectSnapshot>> {
        let row: Option<(String, u16, Option<String>, String)> = self.pool.get()?.query_row(
            "SELECT encrypted,port,health_check,provenance FROM project_snapshots WHERE app_id=?1 AND deployment=?2",
            params![id.to_string(), deployment.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ).optional()?;
        row.map(|(encrypted, port, health_check, provenance)| {
            Ok(ProjectSnapshot {
                encrypted: serde_json::from_str(&encrypted)?,
                port,
                health_check: health_check
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?,
                provenance,
            })
        })
        .transpose()
    }

    pub(crate) fn reserve_project(
        tx: &Transaction<'_>,
        app: &App,
        revision: &ProjectRevision,
    ) -> Result<()> {
        let id = app.id.to_string();
        ensure!(
            revision.previous.is_none(),
            "New project cannot replace an existing release"
        );
        tx.execute(
            "INSERT INTO projects(app_id,env_keys,provenance) VALUES (?1,'[]',?2)",
            params![id, revision.provenance],
        )?;
        for (key, service) in &revision.bindings {
            ensure!(tx.execute("INSERT INTO service_bindings(service_id,app_id,key) SELECT service_id,?1,?2 FROM managed_services WHERE service_id=?3 AND restoring=0",
                params![id,key,service.to_string()])?==1,"Missing or incomplete managed service");
        }
        // Keep a failed first deployment retryable with the intended settings.
        Self::write_project_env(tx, &id, revision)?;
        Ok(())
    }

    fn write_project_env(tx: &Transaction<'_>, id: &str, revision: &ProjectRevision) -> Result<()> {
        let keys: String =
            tx.query_row("SELECT env_keys FROM projects WHERE app_id=?1", [id], |r| {
                r.get(0)
            })?;
        for key in serde_json::from_str::<Vec<String>>(&keys)? {
            tx.execute(
                "DELETE FROM env_vars WHERE app_id=?1 AND key=?2",
                params![id, key],
            )?;
        }
        for (key, value) in &revision.encrypted {
            tx.execute(
                "INSERT INTO env_vars(id,app_id,key,value,created_at) VALUES(?1,?2,?3,?4,?5)",
                params![
                    Uuid::new_v4().to_string(),
                    id,
                    key,
                    value,
                    chrono::Utc::now().to_rfc3339()
                ],
            )?;
        }
        tx.execute(
            "UPDATE projects SET env_keys=?1 WHERE app_id=?2",
            params![
                serde_json::to_string(&revision.encrypted.keys().collect::<Vec<_>>())?,
                id
            ],
        )?;
        Ok(())
    }

    pub fn promote_project(
        &self,
        app: &App,
        revision: &ProjectRevision,
        operation: Uuid,
    ) -> Result<()> {
        let id = app.id.to_string();
        let mut conn = self.pool.get()?;
        // Acquire the WAL writer before reading env_keys. Upgrading a read
        // snapshot while another project commits can fail immediately with
        // SQLITE_BUSY even with a busy timeout. Keep the lock local to SQL.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::write_project_env(&tx, &id, revision)?;
        ensure!(tx.execute("UPDATE apps SET source=?1,port=?2,health_check=?3,updated_at=?4 WHERE id=?5 AND domain=?6 AND server_id IS NULL",
            params![serde_json::to_string(&app.source)?,app.port,app.health_check.as_ref().map(serde_json::to_string).transpose()?,chrono::Utc::now().to_rfc3339(),id,app.domain])?==1,"Project routing changed during deploy");
        tx.execute(
            "UPDATE projects SET provenance=?1,deployment=?2 WHERE app_id=?3",
            params![revision.provenance, operation.to_string(), id],
        )?;
        tx.execute(
            "INSERT INTO project_snapshots(app_id,deployment,encrypted,port,health_check,provenance) VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id,
                operation.to_string(),
                serde_json::to_string(&revision.encrypted)?,
                app.port,
                app.health_check.as_ref().map(serde_json::to_string).transpose()?,
                revision.provenance
            ],
        )?;
        tx.commit()?;
        Ok(())
    }
}
