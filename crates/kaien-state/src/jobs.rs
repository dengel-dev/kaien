use crate::StateStore;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use kaien_config::jobs::JobSpec;
use rusqlite::{params, Row};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Planned,
    Starting,
    Unknown,
    Running,
    Stopping,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl JobStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Starting => "starting",
            Self::Unknown => "unknown",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Interrupted => "interrupted",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "planned" => Self::Planned,
            "starting" => Self::Starting,
            "unknown" => Self::Unknown,
            "running" => Self::Running,
            "stopping" => Self::Stopping,
            "succeeded" => Self::Succeeded,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "timed_out" => Self::TimedOut,
            "interrupted" => Self::Interrupted,
            _ => bail!("Unknown job status"),
        })
    }

    fn can_finish(self, outcome: Self) -> bool {
        match self {
            Self::Starting => matches!(outcome, Self::Failed | Self::Interrupted),
            Self::Running => matches!(
                outcome,
                Self::Succeeded | Self::Failed | Self::TimedOut | Self::Interrupted
            ),
            Self::Stopping => matches!(
                outcome,
                Self::Cancelled | Self::TimedOut | Self::Failed | Self::Interrupted
            ),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRun {
    pub id: Uuid,
    pub spec: JobSpec,
    pub status: JobStatus,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub container_id: Option<String>,
    pub exit_code: Option<i64>,
    pub message: Option<String>,
    pub logs: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observed_at: Option<DateTime<Utc>>,
    /// Exact signed remote reply for independent operator inspection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_observation: Option<crate::remote_jobs::SignedJob>,
}

impl JobRun {
    // Even a stalled poller must not present old signed evidence as current.
    // Preserve the receipt and durable state that gate retries and replacement.
    pub fn flag_stale_observation(&mut self, now: DateTime<Utc>) {
        if self.spec.placement.is_none()
            || !matches!(
                self.status,
                JobStatus::Starting | JobStatus::Running | JobStatus::Stopping
            )
            || self.message.is_some()
        {
            return;
        }
        let last = self
            .last_observed_at
            .or(self.started_at)
            .unwrap_or(self.created_at);
        if now.signed_duration_since(last) >= chrono::Duration::seconds(60) {
            self.message = Some(
                "Stale remote observation. Check the reviewed host before taking further action."
                    .into(),
            );
        }
    }
}

const SELECT: &str = "SELECT id,spec,status,created_at,started_at,finished_at,container_id,exit_code,message,logs,last_observed_at,last_observation FROM job_runs";

fn decode(row: &Row<'_>) -> Result<JobRun> {
    let id: String = row.get(0)?;
    let spec: String = row.get(1)?;
    let status: String = row.get(2)?;
    let created: String = row.get(3)?;
    let started: Option<String> = row.get(4)?;
    let finished: Option<String> = row.get(5)?;
    let timestamp = |s: String| -> Result<DateTime<Utc>> {
        Ok(DateTime::parse_from_rfc3339(&s)
            .context("Invalid job timestamp")?
            .with_timezone(&Utc))
    };
    Ok(JobRun {
        id: Uuid::parse_str(&id).context("Invalid job ID")?,
        spec: serde_json::from_str(&spec).context("Invalid stored job specification")?,
        status: JobStatus::parse(&status)?,
        created_at: timestamp(created)?,
        started_at: started.map(timestamp).transpose()?,
        finished_at: finished.map(timestamp).transpose()?,
        container_id: row.get(6)?,
        exit_code: row.get(7)?,
        message: row.get(8)?,
        logs: row.get(9)?,
        last_observation: row
            .get::<_, Option<String>>(11)?
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
        last_observed_at: row
            .get::<_, Option<String>>(10)?
            .map(|s| DateTime::parse_from_rfc3339(&s).map(|t| t.with_timezone(&Utc)))
            .transpose()?,
    })
}

pub(crate) fn insert_job_plan(
    conn: &rusqlite::Connection,
    spec: &JobSpec,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<()> {
    spec.validate()?;
    conn.execute(
        "INSERT INTO job_runs(id,spec,status,created_at) VALUES(?1,?2,'planned',?3)",
        params![
            id.to_string(),
            serde_json::to_string(spec)?,
            now.to_rfc3339()
        ],
    )?;
    Ok(())
}

impl StateStore {
    pub fn create_job_plan(&self, spec: &JobSpec) -> Result<JobRun> {
        spec.validate()?;
        self.check_job_placement(spec)?;
        let id = Uuid::new_v4();
        let now = Utc::now();
        insert_job_plan(&*self.pool.get()?, spec, id, now)?;
        Ok(JobRun {
            id,
            spec: spec.clone(),
            status: JobStatus::Planned,
            created_at: now,
            started_at: None,
            finished_at: None,
            container_id: None,
            exit_code: None,
            message: None,
            logs: String::new(),
            last_observed_at: None,
            last_observation: None,
        })
    }

    pub fn get_job_run(&self, id: Uuid) -> Result<Option<JobRun>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(&format!("{SELECT} WHERE id=?1"))?;
        let mut rows = stmt.query([id.to_string()])?;
        rows.next()?.map(decode).transpose()
    }

    pub fn has_job_runs(&self) -> Result<bool> {
        Ok(self
            .pool
            .get()?
            .query_row("SELECT EXISTS(SELECT 1 FROM job_runs)", [], |row| {
                row.get(0)
            })?)
    }

    pub fn list_job_runs(&self) -> Result<Vec<JobRun>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(&format!(
            "{SELECT} ORDER BY created_at DESC,id DESC LIMIT 100"
        ))?;
        let mut rows = stmt.query([])?;
        let mut runs = Vec::new();
        while let Some(row) = rows.next()? {
            runs.push(decode(row)?);
        }
        Ok(runs)
    }

    pub fn list_active_job_runs(&self) -> Result<Vec<JobRun>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(&format!(
            "{SELECT} WHERE status IN ('starting','running','stopping','unknown') ORDER BY created_at,id"
        ))?;
        let mut rows = stmt.query([])?;
        let mut runs = Vec::new();
        while let Some(row) = rows.next()? {
            runs.push(decode(row)?);
        }
        Ok(runs)
    }

    pub fn claim_job_run(&self, id: Uuid) -> Result<bool> {
        self.claim_job_run_with_secrets(id)
    }

    pub fn mark_job_start_deferred(&self, id: Uuid) -> Result<()> {
        self.pool.get()?.execute(
            "UPDATE job_runs SET message='Start deferred: verify declared secrets and job state' WHERE id=?1 AND status='planned'",
            [id.to_string()],
        )?;
        Ok(())
    }

    pub fn mark_job_running(&self, id: Uuid, container_id: &str) -> Result<bool> {
        anyhow::ensure!(!container_id.trim().is_empty(), "Missing container ID");
        Ok(self.pool.get()?.execute(
            "UPDATE job_runs SET status='running',container_id=?2 WHERE id=?1 AND status='starting'",
            params![id.to_string(), container_id],
        )? == 1)
    }

    pub fn request_job_stop(&self, id: Uuid) -> Result<bool> {
        Ok(self.pool.get()?.execute(
            "UPDATE job_runs SET status='stopping' WHERE id=?1 AND (status='running' OR (status IN ('starting','unknown') AND json_extract(spec,'$.placement') IS NOT NULL))",
            [id.to_string()],
        )? == 1)
    }

    pub fn finish_job_run(
        &self,
        id: Uuid,
        expected: JobStatus,
        outcome: JobStatus,
        exit_code: Option<i64>,
        message: Option<&str>,
        logs: &str,
    ) -> Result<bool> {
        anyhow::ensure!(logs.len() <= 65536, "Job logs exceed 64 KiB");
        anyhow::ensure!(expected.can_finish(outcome), "Invalid job transition");
        let mut conn = self.pool.get()?;
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE job_runs SET status=?3,finished_at=?4,exit_code=?5,message=?6,logs=?7 WHERE id=?1 AND status=?2",
            params![id.to_string(), expected.as_str(), outcome.as_str(), Utc::now().to_rfc3339(), exit_code, message, logs],
        )? == 1;
        if changed {
            tx.execute(
                "DELETE FROM job_run_secrets WHERE run_id=?1",
                [id.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaien_config::jobs::{JobLimits, JobNetwork};

    fn spec() -> JobSpec {
        JobSpec {
            placement: None,
            name: "agent".into(),
            image: format!("registry.example.com/agent@sha256:{}", "a".repeat(64)),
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
        }
    }

    #[test]
    fn transitions_are_durable_and_terminal_states_are_immutable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let store = StateStore::open(&path).unwrap();
        let run = store.create_job_plan(&spec()).unwrap();
        assert_eq!(run.status, JobStatus::Planned);
        assert!(run.logs.is_empty());
        assert!(store.claim_job_run(run.id).unwrap());
        assert_eq!(store.list_active_job_runs().unwrap().len(), 1);
        assert!(!store.claim_job_run(run.id).unwrap());
        assert!(store.mark_job_running(run.id, "container").unwrap());
        assert!(!store.mark_job_running(run.id, "other").unwrap());
        assert!(store.request_job_stop(run.id).unwrap());
        assert!(!store.request_job_stop(run.id).unwrap());
        assert!(!store
            .finish_job_run(
                run.id,
                JobStatus::Running,
                JobStatus::Succeeded,
                Some(0),
                None,
                ""
            )
            .unwrap());
        assert!(store
            .finish_job_run(
                run.id,
                JobStatus::Stopping,
                JobStatus::Cancelled,
                Some(137),
                Some("Stopped"),
                "output"
            )
            .unwrap());
        assert!(store
            .finish_job_run(
                run.id,
                JobStatus::Stopping,
                JobStatus::Cancelled,
                None,
                None,
                ""
            )
            .is_ok_and(|v| !v));
        assert!(store
            .finish_job_run(
                run.id,
                JobStatus::Cancelled,
                JobStatus::Failed,
                None,
                None,
                ""
            )
            .is_err());
        drop(store);
        let reopened = StateStore::open(&path).unwrap();
        let saved = reopened.get_job_run(run.id).unwrap().unwrap();
        assert_eq!(saved.spec, spec());
        assert_eq!(saved.status, JobStatus::Cancelled);
        assert_eq!(saved.logs, "output");
        assert!(reopened.list_active_job_runs().unwrap().is_empty());
        assert_eq!(saved.container_id.as_deref(), Some("container"));
        assert!(saved.started_at.is_some() && saved.finished_at.is_some());
        assert_eq!(reopened.list_job_runs().unwrap().len(), 1);
    }

    #[test]
    fn oversized_logs_do_not_finish_a_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let run = store.create_job_plan(&spec()).unwrap();
        store.claim_job_run(run.id).unwrap();
        store.mark_job_running(run.id, "container").unwrap();
        assert!(store
            .finish_job_run(
                run.id,
                JobStatus::Running,
                JobStatus::Succeeded,
                Some(0),
                None,
                &"x".repeat(65537)
            )
            .is_err());
        assert_eq!(
            store.get_job_run(run.id).unwrap().unwrap().status,
            JobStatus::Running
        );
    }

    #[test]
    fn opens_previous_schema_without_changing_existing_apps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        let conn = rusqlite::Connection::open(&path).unwrap();
        let migrations = crate::schema::MIGRATIONS;
        for (index, migration) in migrations[..12].iter().enumerate() {
            conn.execute_batch(migration).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations(version,applied_at) VALUES(?1,datetime('now'))",
                [index as i64 + 1],
            )
            .unwrap();
        }
        conn.execute("INSERT INTO apps(id,name,domain,source,build,status,created_at,updated_at) VALUES('app-id','old-app','old.example','{}','{}','{}',datetime('now'),datetime('now'))", []).unwrap();
        drop(conn);
        let store = StateStore::open(&path).unwrap();
        assert!(store.list_job_runs().unwrap().is_empty());
        let old: String = store
            .pool
            .get()
            .unwrap()
            .query_row("SELECT name FROM apps WHERE id='app-id'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(old, "old-app");
        store.create_job_plan(&spec()).unwrap();
        assert_eq!(store.list_job_runs().unwrap().len(), 1);
    }

    #[test]
    fn malformed_records_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("state.db")).unwrap();
        let run = store.create_job_plan(&spec()).unwrap();
        store
            .pool
            .get()
            .unwrap()
            .execute(
                "UPDATE job_runs SET spec='{' WHERE id=?1",
                [run.id.to_string()],
            )
            .unwrap();
        assert!(store.get_job_run(run.id).is_err());
        assert!(store.list_job_runs().is_err());
    }
}
