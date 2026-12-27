use crate::{crypto, StateStore};
use anyhow::{ensure, Context, Result};
use kaien_config::jobs::{name_valid, secret_valid, JobSpec};
use rusqlite::{params, TransactionBehavior};
use uuid::Uuid;

impl StateStore {
    pub fn set_job_secret(
        &self,
        job_name: &str,
        name: &str,
        value: &str,
        key: &[u8; 32],
    ) -> Result<()> {
        ensure!(
            name_valid(job_name) && secret_valid(name),
            "Invalid secret identity"
        );
        ensure!(
            !value.is_empty() && !value.contains('\0') && value.len() <= 65536,
            "Invalid secret value"
        );
        let encrypted = crypto::encrypt_secret(value, key)?;
        self.pool.get()?.execute(
            "INSERT INTO job_secrets(job_name,name,encrypted_value) VALUES(?1,?2,?3)
             ON CONFLICT(job_name,name) DO UPDATE SET encrypted_value=excluded.encrypted_value",
            params![job_name, name, encrypted],
        )?;
        Ok(())
    }

    pub fn list_job_secret_names(&self, job_name: &str) -> Result<Vec<String>> {
        ensure!(name_valid(job_name), "Invalid job name");
        let conn = self.pool.get()?;
        let mut stmt =
            conn.prepare("SELECT name FROM job_secrets WHERE job_name=?1 ORDER BY name")?;
        let rows = stmt.query_map([job_name], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn delete_job_secret(&self, job_name: &str, name: &str) -> Result<bool> {
        ensure!(
            name_valid(job_name) && secret_valid(name),
            "Invalid secret identity"
        );
        Ok(self.pool.get()?.execute(
            "DELETE FROM job_secrets WHERE job_name=?1 AND name=?2",
            params![job_name, name],
        )? == 1)
    }

    pub fn claim_job_run_with_secrets(&self, id: Uuid) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored: Option<String> = {
            use rusqlite::OptionalExtension;
            tx.query_row(
                "SELECT spec FROM job_runs WHERE id=?1 AND status='planned'",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?
        };
        let Some(stored) = stored else {
            return Ok(false);
        };
        let spec: JobSpec =
            serde_json::from_str(&stored).context("Invalid stored job specification")?;
        spec.validate()?;
        ensure!(
            spec.placement.is_none(),
            "Remote plans cannot use the local executor"
        );
        for name in &spec.secrets {
            use rusqlite::OptionalExtension;
            let encrypted: Option<String> = tx
                .query_row(
                    "SELECT encrypted_value FROM job_secrets WHERE job_name=?1 AND name=?2",
                    params![spec.name, name],
                    |r| r.get(0),
                )
                .optional()?;
            let encrypted = encrypted.context("Required job secret is unavailable")?;
            ensure!(
                crypto::is_encrypted_secret(&encrypted),
                "Invalid encrypted job secret"
            );
            tx.execute(
                "INSERT INTO job_run_secrets(run_id,name,encrypted_value) VALUES(?1,?2,?3)",
                params![id.to_string(), name, encrypted],
            )?;
        }
        tx.execute(
            "UPDATE job_runs SET status='starting',started_at=?2,message=NULL WHERE id=?1 AND status='planned'",
            params![id.to_string(), chrono::Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn job_run_secrets(&self, id: Uuid, key: &[u8; 32]) -> Result<Vec<(String, String)>> {
        let conn = self.pool.get()?;
        let spec: String = conn.query_row(
            "SELECT spec FROM job_runs WHERE id=?1",
            [id.to_string()],
            |r| r.get(0),
        )?;
        let spec: JobSpec =
            serde_json::from_str(&spec).context("Invalid stored job specification")?;
        spec.validate()?;
        let mut stmt = conn.prepare(
            "SELECT name,encrypted_value FROM job_run_secrets WHERE run_id=?1 ORDER BY name",
        )?;
        let rows = stmt.query_map([id.to_string()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut values = Vec::new();
        for row in rows {
            let (name, encrypted) = row?;
            ensure!(
                spec.secrets.contains(&name) && crypto::is_encrypted_secret(&encrypted),
                "Invalid job secret snapshot"
            );
            values.push((
                name,
                crypto::decrypt_secret(&encrypted, key)
                    .map_err(|_| anyhow::anyhow!("Job secret decryption failed"))?,
            ));
        }
        ensure!(
            values.len() == spec.secrets.len(),
            "Incomplete job secret snapshot"
        );
        Ok(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaien_config::jobs::{JobLimits, JobNetwork};

    fn spec() -> JobSpec {
        JobSpec {
            placement: None,
            name: "worker".into(),
            image: format!("registry.example/worker@sha256:{}", "a".repeat(64)),
            command: vec!["run".into()],
            secrets: vec!["TOKEN".into()],
            volumes: vec![],
            limits: JobLimits {
                memory_mb: 512,
                cpu_millis: 1000,
                pids: 128,
            },
            timeout_secs: 60,
            network: JobNetwork::None,
        }
    }

    #[test]
    fn scoped_encrypted_snapshots_survive_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let db = StateStore::open(dir.path().join("state.db")).unwrap();
        let key = [7; 32];
        let run = db.create_job_plan(&spec()).unwrap();
        db.set_job_secret("other", "TOKEN", "other-value", &key)
            .unwrap();
        assert!(db.claim_job_run_with_secrets(run.id).is_err());
        assert_eq!(
            db.get_job_run(run.id).unwrap().unwrap().status,
            crate::jobs::JobStatus::Planned
        );
        db.set_job_secret("worker", "TOKEN", "first-value", &key)
            .unwrap();
        let ciphertext: String = db
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT encrypted_value FROM job_secrets WHERE job_name='worker'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!ciphertext.contains("first-value"));
        assert!(db.claim_job_run_with_secrets(run.id).unwrap());
        db.set_job_secret("worker", "TOKEN", "second-value", &key)
            .unwrap();
        assert_eq!(
            db.job_run_secrets(run.id, &key).unwrap()[0].1,
            "first-value"
        );
        assert!(db.job_run_secrets(run.id, &[8; 32]).is_err());
        assert_eq!(db.list_job_secret_names("worker").unwrap(), vec!["TOKEN"]);
        assert!(db.delete_job_secret("worker", "TOKEN").unwrap());
        assert_eq!(
            db.job_run_secrets(run.id, &key).unwrap()[0].1,
            "first-value"
        );
        db.finish_job_run(
            run.id,
            crate::jobs::JobStatus::Starting,
            crate::jobs::JobStatus::Failed,
            None,
            None,
            "",
        )
        .unwrap();
        let count: i64 = db
            .pool
            .get()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM job_run_secrets WHERE run_id=?1",
                [run.id.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}
