use crate::{jobs::insert_job_plan, remote_jobs::check_pinned_placement, StateStore};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use kaien_config::jobs::JobSpec;
use rusqlite::{params, Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorkerSpec {
    pub job: JobSpec,
    pub restart_limit: u8,
    pub restart_backoff_secs: u32,
}

impl WorkerSpec {
    pub fn validate(&self) -> Result<()> {
        self.job.validate()?;
        ensure!(self.restart_limit <= 5, "Restart limit must be at most 5");
        ensure!(
            (1..=3600).contains(&self.restart_backoff_secs),
            "Restart backoff must be 1..3600 seconds"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worker {
    pub id: Uuid,
    pub spec: WorkerSpec,
    pub previous_spec: Option<WorkerSpec>,
    pub enabled: bool,
    pub generation: i64,
    pub current_run_id: Option<Uuid>,
    pub last_run_id: Option<Uuid>,
    pub restart_count: u8,
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub retry_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct WorkerActions {
    pub start: Vec<Uuid>,
    pub stop: Vec<Uuid>,
}

fn timestamp(s: String) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(&s)
        .context("Invalid worker timestamp")?
        .with_timezone(&Utc))
}

fn read(conn: &Connection, id: Uuid) -> Result<Option<Worker>> {
    let mut stmt = conn.prepare("SELECT spec,previous_spec,enabled,generation,current_run_id,restart_count,last_heartbeat_at,last_error,retry_at,created_at,updated_at,(SELECT run_id FROM worker_attempts WHERE worker_id=job_workers.id ORDER BY generation DESC,attempt DESC LIMIT 1) FROM job_workers WHERE id=?1")?;
    let mut rows = stmt.query([id.to_string()])?;
    let Some(r) = rows.next()? else {
        return Ok(None);
    };
    let spec: String = r.get(0)?;
    let previous: Option<String> = r.get(1)?;
    let run: Option<String> = r.get(4)?;
    let heartbeat: Option<String> = r.get(6)?;
    let retry: Option<String> = r.get(8)?;
    let last_run: Option<String> = r.get(11)?;
    Ok(Some(Worker {
        id,
        spec: serde_json::from_str(&spec)?,
        previous_spec: previous.map(|s| serde_json::from_str(&s)).transpose()?,
        enabled: r.get(2)?,
        generation: r.get(3)?,
        current_run_id: run.map(|s| Uuid::parse_str(&s)).transpose()?,
        last_run_id: last_run.map(|s| Uuid::parse_str(&s)).transpose()?,
        restart_count: r.get(5)?,
        last_heartbeat_at: heartbeat.map(timestamp).transpose()?,
        last_error: r.get(7)?,
        retry_at: retry.map(timestamp).transpose()?,
        created_at: timestamp(r.get(9)?)?,
        updated_at: timestamp(r.get(10)?)?,
    }))
}

impl StateStore {
    pub fn create_job_worker(&self, spec: &WorkerSpec, now: DateTime<Utc>) -> Result<Worker> {
        spec.validate()?;
        self.check_job_placement(&spec.job)?;
        let id = Uuid::new_v4();
        let conn = self.pool.get()?;
        conn.execute(
            "INSERT INTO job_workers(id,name,spec,created_at,updated_at) VALUES(?1,?2,?3,?4,?4)",
            params![
                id.to_string(),
                spec.job.name,
                serde_json::to_string(spec)?,
                now.to_rfc3339()
            ],
        )?;
        read(&conn, id)?.context("Worker missing")
    }

    pub fn get_job_worker(&self, id: Uuid) -> Result<Option<Worker>> {
        read(&*self.pool.get()?, id)
    }

    pub fn list_job_workers(&self) -> Result<Vec<Worker>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare("SELECT id FROM job_workers ORDER BY name")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|s| read(&conn, Uuid::parse_str(&s)?)?.context("Worker missing"))
            .collect()
    }

    pub fn set_job_worker_enabled(
        &self,
        id: Uuid,
        expected_generation: i64,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Worker>> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(w) = read(&tx, id)? {
            ensure!(
                w.generation == expected_generation,
                "Stale worker generation"
            );
            if enabled && !w.enabled {
                check_pinned_placement(&tx, &w.spec.job)?;
            }
            if w.enabled != enabled {
                tx.execute("UPDATE job_workers SET enabled=?2,generation=generation+?3,restart_count=0,retry_at=NULL,last_error=NULL,updated_at=?4 WHERE id=?1", params![id.to_string(),enabled,1,now.to_rfc3339()])?;
                if !enabled {
                    cancel_planned(&tx, w.current_run_id, now)?;
                }
            }
        }
        let result = read(&tx, id)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn update_job_worker(
        &self,
        id: Uuid,
        expected_generation: i64,
        spec: &WorkerSpec,
        now: DateTime<Utc>,
    ) -> Result<Option<Worker>> {
        spec.validate()?;
        self.replace_worker(id, expected_generation, Some(spec), now)
    }

    pub fn rollback_job_worker(
        &self,
        id: Uuid,
        expected_generation: i64,
        now: DateTime<Utc>,
    ) -> Result<Option<Worker>> {
        self.replace_worker(id, expected_generation, None, now)
    }

    fn replace_worker(
        &self,
        id: Uuid,
        expected_generation: i64,
        spec: Option<&WorkerSpec>,
        now: DateTime<Utc>,
    ) -> Result<Option<Worker>> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(w) = read(&tx, id)? {
            ensure!(
                w.generation == expected_generation,
                "Stale worker generation"
            );
            let new = spec
                .or(w.previous_spec.as_ref())
                .context("No previous worker specification")?;
            ensure!(new.job.name == w.spec.job.name, "Worker name cannot change");
            check_pinned_placement(&tx, &new.job)?;
            if new != &w.spec {
                tx.execute("UPDATE job_workers SET previous_spec=spec,spec=?2,generation=generation+1,restart_count=0,retry_at=NULL,last_error=NULL,updated_at=?3 WHERE id=?1", params![id.to_string(),serde_json::to_string(new)?,now.to_rfc3339()])?;
                cancel_planned(&tx, w.current_run_id, now)?;
            }
        }
        let result = read(&tx, id)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn is_worker_run(&self, id: Uuid) -> Result<bool> {
        Ok(self.pool.get()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_attempts WHERE run_id=?1 UNION ALL SELECT 1 FROM agent_job_bindings WHERE run_id=?1 AND worker_id IS NOT NULL)",
            [id.to_string()],
            |r| r.get(0),
        )?)
    }

    pub fn observe_worker_run(&self, id: Uuid, now: DateTime<Utc>) -> Result<()> {
        self.pool.get()?.execute("UPDATE job_workers SET last_heartbeat_at=?2 WHERE current_run_id=?1 AND enabled=1 AND EXISTS(SELECT 1 FROM worker_attempts WHERE run_id=?1 AND generation=job_workers.generation) AND EXISTS(SELECT 1 FROM job_runs WHERE id=?1 AND status='running') AND (last_heartbeat_at IS NULL OR julianday(last_heartbeat_at)<julianday(?2))",params![id.to_string(),now.to_rfc3339()])?;
        Ok(())
    }

    pub fn tick_job_workers(&self, now: DateTime<Utc>) -> Result<WorkerActions> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ids = {
            let mut stmt = tx.prepare("SELECT id FROM job_workers WHERE enabled=1 OR current_run_id IS NOT NULL ORDER BY name")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut actions = WorkerActions::default();
        for id in ids {
            let id = Uuid::parse_str(&id)?;
            let w = read(&tx, id)?.context("Worker missing")?;
            if let Some(run) = w.current_run_id {
                let (status, generation, exit_code): (String,i64,Option<i64>) = tx.query_row("SELECT r.status,a.generation,r.exit_code FROM job_runs r JOIN worker_attempts a ON a.run_id=r.id WHERE r.id=?1",[run.to_string()],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
                let obsolete = !w.enabled || generation != w.generation;
                match status.as_str() {
                    "planned" if obsolete => {
                        cancel_planned(&tx, Some(run), now)?;
                    }
                    "planned" => {
                        actions.start.push(run);
                        continue;
                    }
                    "starting" | "running" | "stopping" | "unknown" => {
                        if obsolete {
                            actions.stop.push(run);
                        }
                        continue;
                    }
                    "succeeded" | "failed" | "cancelled" | "timed_out" | "interrupted" => {
                        tx.execute(
                            "UPDATE job_workers SET current_run_id=NULL,updated_at=?2 WHERE id=?1",
                            params![id.to_string(), now.to_rfc3339()],
                        )?;
                        if !obsolete {
                            if status == "failed"
                                && exit_code.is_some_and(|code| code != 0)
                                && w.restart_count < w.spec.restart_limit
                            {
                                let retry =
                                    now + Duration::seconds(i64::from(w.spec.restart_backoff_secs));
                                tx.execute("UPDATE job_workers SET restart_count=restart_count+1,retry_at=?2,last_error='Worker failed',updated_at=?3 WHERE id=?1",params![id.to_string(),retry.to_rfc3339(),now.to_rfc3339()])?;
                            } else {
                                let error = if status == "succeeded" {
                                    None
                                } else {
                                    Some(format!(
                                        "Worker ended: {status}; explicit enable required"
                                    ))
                                };
                                tx.execute("UPDATE job_workers SET enabled=0,generation=generation+1,retry_at=NULL,last_error=?2,updated_at=?3 WHERE id=?1",params![id.to_string(),error,now.to_rfc3339()])?;
                            }
                        }
                    }
                    _ => anyhow::bail!("Unknown worker run status"),
                }
                if status == "planned" {
                    tx.execute(
                        "UPDATE job_workers SET current_run_id=NULL,updated_at=?2 WHERE id=?1",
                        params![id.to_string(), now.to_rfc3339()],
                    )?;
                }
                continue;
            }
            if !w.enabled || w.retry_at.is_some_and(|t| t > now) {
                continue;
            }
            let run = Uuid::new_v4();
            insert_job_plan(&tx, &w.spec.job, run, now)?;
            tx.execute("INSERT INTO worker_attempts(run_id,worker_id,generation,attempt) VALUES(?1,?2,?3,?4)",params![run.to_string(),id.to_string(),w.generation,w.restart_count])?;
            tx.execute("UPDATE job_workers SET current_run_id=?2,retry_at=NULL,last_heartbeat_at=NULL,updated_at=?3 WHERE id=?1",params![id.to_string(),run.to_string(),now.to_rfc3339()])?;
            actions.start.push(run);
        }
        tx.commit()?;
        Ok(actions)
    }
}

fn cancel_planned(conn: &Connection, run: Option<Uuid>, now: DateTime<Utc>) -> Result<()> {
    if let Some(run) = run {
        conn.execute("UPDATE job_runs SET status='cancelled',finished_at=?2,message='Worker stopped before start' WHERE id=?1 AND status='planned'",params![run.to_string(),now.to_rfc3339()])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::JobStatus;
    use kaien_config::jobs::{JobLimits, JobNetwork};

    fn spec() -> WorkerSpec {
        WorkerSpec {
            job: JobSpec {
                placement: None,
                name: "queue".into(),
                image: format!("registry.example.com/worker@sha256:{}", "a".repeat(64)),
                command: vec!["run".into()],
                secrets: vec![],
                volumes: vec![],
                limits: JobLimits {
                    memory_mb: 512,
                    cpu_millis: 1000,
                    pids: 128,
                },
                timeout_secs: 60,
                network: JobNetwork::None,
            },
            restart_limit: 1,
            restart_backoff_secs: 10,
        }
    }

    fn fail(store: &StateStore, run: Uuid) {
        assert!(store.claim_job_run(run).unwrap());
        assert!(store.mark_job_running(run, "container").unwrap());
        assert!(store
            .finish_job_run(
                run,
                JobStatus::Running,
                JobStatus::Failed,
                Some(1),
                None,
                ""
            )
            .unwrap());
    }

    #[test]
    fn retry_recovery_and_exhaustion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let store = StateStore::open(&path).unwrap();
        let now = Utc::now();
        let w = store.create_job_worker(&spec(), now).unwrap();
        assert!(store.tick_job_workers(now).unwrap().start.is_empty());
        store
            .set_job_worker_enabled(w.id, w.generation, true, now)
            .unwrap();
        let run = store.tick_job_workers(now).unwrap().start[0];
        assert!(store.is_worker_run(run).unwrap());
        drop(store);
        let store = StateStore::open(&path).unwrap();
        assert_eq!(store.tick_job_workers(now).unwrap().start, vec![run]);
        fail(&store, run);
        assert!(store.tick_job_workers(now).unwrap().start.is_empty());
        assert!(store
            .tick_job_workers(now + Duration::seconds(9))
            .unwrap()
            .start
            .is_empty());
        let next = store
            .tick_job_workers(now + Duration::seconds(10))
            .unwrap()
            .start[0];
        fail(&store, next);
        store.tick_job_workers(now + Duration::seconds(10)).unwrap();
        let w = store.get_job_worker(w.id).unwrap().unwrap();
        assert!(!w.enabled && w.restart_count == 1 && w.last_error.is_some());
    }

    #[test]
    fn unknown_startup_outcome_requires_explicit_review() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let now = Utc::now();
        let w = store.create_job_worker(&spec(), now).unwrap();
        store
            .set_job_worker_enabled(w.id, w.generation, true, now)
            .unwrap();
        let run = store.tick_job_workers(now).unwrap().start[0];
        assert!(store.claim_job_run(run).unwrap());
        assert!(store
            .finish_job_run(run, JobStatus::Starting, JobStatus::Failed, None, None, "")
            .unwrap());
        assert!(store.tick_job_workers(now).unwrap().start.is_empty());
        let w = store.get_job_worker(w.id).unwrap().unwrap();
        assert!(!w.enabled && w.restart_count == 0 && w.last_error.is_some());
        assert_eq!(w.last_run_id, Some(run));
        assert!(store
            .tick_job_workers(now + Duration::seconds(60))
            .unwrap()
            .start
            .is_empty());
    }

    #[test]
    fn replacement_waits_for_stop_and_rollback_preserves_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let now = Utc::now();
        let w = store.create_job_worker(&spec(), now).unwrap();
        store
            .set_job_worker_enabled(w.id, w.generation, true, now)
            .unwrap();
        let run = store.tick_job_workers(now).unwrap().start[0];
        store.claim_job_run(run).unwrap();
        store.mark_job_running(run, "container").unwrap();
        store.observe_worker_run(run, now).unwrap();
        store
            .observe_worker_run(run, now - Duration::seconds(1))
            .unwrap();
        assert_eq!(
            store
                .get_job_worker(w.id)
                .unwrap()
                .unwrap()
                .last_heartbeat_at,
            Some(now)
        );
        let mut changed = spec();
        changed.job.command.push("new".into());
        store.update_job_worker(w.id, 2, &changed, now).unwrap();
        assert_eq!(store.tick_job_workers(now).unwrap().stop, vec![run]);
        store.request_job_stop(run).unwrap();
        store
            .finish_job_run(
                run,
                JobStatus::Stopping,
                JobStatus::Cancelled,
                None,
                None,
                "",
            )
            .unwrap();
        store.tick_job_workers(now).unwrap();
        let next = store.tick_job_workers(now).unwrap().start[0];
        assert_ne!(run, next);
        store.rollback_job_worker(w.id, 3, now).unwrap();
        assert_eq!(store.get_job_worker(w.id).unwrap().unwrap().spec, spec());
        assert!(!store.claim_job_run(next).unwrap());
        store.tick_job_workers(now).unwrap();
        assert_eq!(store.tick_job_workers(now).unwrap().start.len(), 1);
    }

    #[test]
    fn stale_control_requests_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let now = Utc::now();
        let w = store.create_job_worker(&spec(), now).unwrap();
        store
            .set_job_worker_enabled(w.id, w.generation, true, now)
            .unwrap();
        assert!(store
            .set_job_worker_enabled(w.id, w.generation, true, now)
            .is_err());
        let mut changed = spec();
        changed.job.command.push("changed".into());
        store.update_job_worker(w.id, 2, &changed, now).unwrap();
        assert!(store.rollback_job_worker(w.id, 2, now).is_err());
        assert_eq!(store.get_job_worker(w.id).unwrap().unwrap().spec, changed);
    }

    #[test]
    fn pause_cancels_pending_and_rejects_renames() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let now = Utc::now();
        let w = store.create_job_worker(&spec(), now).unwrap();
        store
            .set_job_worker_enabled(w.id, w.generation, true, now)
            .unwrap();
        let run = store.tick_job_workers(now).unwrap().start[0];
        store.set_job_worker_enabled(w.id, 2, false, now).unwrap();
        assert!(!store.claim_job_run(run).unwrap());
        assert_eq!(
            store.get_job_run(run).unwrap().unwrap().status,
            JobStatus::Cancelled
        );
        assert!(store.tick_job_workers(now).unwrap().start.is_empty());
        let mut renamed = spec();
        renamed.job.name = "other".into();
        assert!(store.update_job_worker(w.id, 2, &renamed, now).is_err());
    }
}
