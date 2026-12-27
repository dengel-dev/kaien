//! Signed, run-scoped agent requests. The agent's SQLite run is the durable
//! acceptance record. Only the transaction that creates it may launch Docker.
use crate::{
    jobs::{insert_job_plan, JobRun, JobStatus},
    receipts::{verify_signature, ReceiptSigner},
    StateStore,
};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use kaien_config::jobs::JobSpec;
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    /// Network-only capability test. Never reserve or launch this run.
    Probe,
    Start,
    Observe,
    Stop,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WorkerAttempt {
    pub worker_id: Uuid,
    pub generation: i64,
    pub attempt: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JobRequest {
    pub worker: Option<WorkerAttempt>,
    pub id: Uuid,
    pub spec: JobSpec,
    pub action: JobAction,
    pub nonce: Uuid,
}

type Binding = (String, Option<String>, Option<i64>, Option<i64>);

impl JobRequest {
    fn binding(&self) -> Result<Binding> {
        let host = self
            .spec
            .placement
            .as_ref()
            .context("Missing placement")?
            .server_id;
        Ok((
            host.to_string(),
            self.worker.as_ref().map(|w| w.worker_id.to_string()),
            self.worker.as_ref().map(|w| w.generation),
            self.worker.as_ref().map(|w| w.attempt),
        ))
    }

    pub fn local_spec(&self, signer: &ReceiptSigner) -> Result<JobSpec> {
        self.spec.validate()?;
        let target = self.spec.placement.as_ref().context("Missing placement")?;
        ensure!(
            target.agent_key == signer.key_id(),
            "Unexpected execution host"
        );
        let mut local = self.spec.clone();
        local.placement = None;
        Ok(local)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobObservation {
    pub request: JobRequest,
    pub status: JobStatus,
    pub exit_code: Option<i64>,
    pub logs: String,
}

impl JobObservation {
    pub(crate) fn signing_bytes(&self) -> Result<Vec<u8>> {
        ensure!(self.logs.len() <= 65536, "Remote output too large");
        let mut bytes = b"kaien-agent-job-v1\0".to_vec();
        bytes.extend(serde_json::to_vec(self)?);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedJob {
    pub observation: JobObservation,
    pub signature: String,
}

impl SignedJob {
    pub fn sign(request: JobRequest, run: &JobRun, signer: &ReceiptSigner) -> Result<Self> {
        ensure!(
            request.id == run.id && request.local_spec(signer)? == run.spec,
            "Run identity changed"
        );
        let observation = JobObservation {
            request,
            status: run.status,
            exit_code: run.exit_code,
            logs: run.logs.clone(),
        };
        Self::signed_observation(observation, signer)
    }

    pub fn signed_observation(observation: JobObservation, signer: &ReceiptSigner) -> Result<Self> {
        observation.request.local_spec(signer)?;
        ensure!(
            (observation.request.action == JobAction::Probe)
                == (observation.status == JobStatus::Planned),
            "Observation action and status differ"
        );
        let signature = signer.sign_job_observation(&observation)?;
        Ok(Self {
            observation,
            signature,
        })
    }

    pub fn verify(&self, request: &JobRequest) -> Result<()> {
        let target = request
            .spec
            .placement
            .as_ref()
            .context("Missing job placement")?;
        ensure!(
            self.observation.request == *request,
            "Remote run or challenge mismatch"
        );
        ensure!(
            verify_signature(
                &target.agent_key,
                &self.observation.signing_bytes()?,
                &self.signature
            ),
            "Remote job signature mismatch"
        );
        Ok(())
    }
}

/// Recheck enrollment inside the same transaction as worker or schedule approval.
pub(crate) fn check_pinned_placement(conn: &rusqlite::Connection, spec: &JobSpec) -> Result<()> {
    if let Some(target) = &spec.placement {
        let pinned: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM servers WHERE id=?1 AND signing_key_id=?2)",
            params![target.server_id.to_string(), target.agent_key],
            |r| r.get(0),
        )?;
        ensure!(
            pinned,
            "Remote placement requires the enrolled host's pinned signing key"
        );
    }
    Ok(())
}

impl StateStore {
    pub fn remote_request(&self, run: &JobRun, action: JobAction) -> Result<JobRequest> {
        use rusqlite::OptionalExtension;
        let worker = self
            .pool
            .get()?
            .query_row(
                "SELECT worker_id,generation,attempt FROM worker_attempts WHERE run_id=?1",
                [run.id.to_string()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?
            .map(|(id, generation, attempt)| -> Result<_> {
                Ok(WorkerAttempt {
                    worker_id: Uuid::parse_str(&id)?,
                    generation,
                    attempt,
                })
            })
            .transpose()?;
        Ok(JobRequest {
            id: run.id,
            spec: run.spec.clone(),
            nonce: Uuid::new_v4(),
            action,
            worker,
        })
    }

    pub fn check_job_placement(&self, spec: &JobSpec) -> Result<()> {
        check_pinned_placement(&*self.pool.get()?, spec)
    }

    /// The controller commits uncertainty *before* sending a start. Cancellation,
    /// transport loss or a crash cannot leave a re-dispatchable plan behind.
    pub fn claim_remote_job(&self, run: &JobRun) -> Result<bool> {
        let target = run
            .spec
            .placement
            .as_ref()
            .context("Expected remote placement")?;
        run.spec.validate()?;
        let changed=self.pool.get()?.execute(
            "UPDATE job_runs SET status='unknown',started_at=?2,message='Awaiting signed remote observation'
             WHERE id=?1 AND status='planned' AND spec=?3
             AND EXISTS (SELECT 1 FROM servers WHERE id=?4 AND signing_key_id=?5)
             AND NOT EXISTS (SELECT 1 FROM server_maintenance WHERE server_id=?4)",
            params![run.id.to_string(),Utc::now().to_rfc3339(),serde_json::to_string(&run.spec)?,target.server_id.to_string(),target.agent_key],
        )?;
        Ok(changed == 1)
    }

    /// Agent-only store. A duplicate delivery may read the original result, but
    /// only the inserter owns dispatch. Stop racing ahead of start leaves a tombstone.
    pub fn accept_agent_job(&self, req: &JobRequest, signer: &ReceiptSigner) -> Result<bool> {
        ensure!(
            req.action != JobAction::Probe,
            "An admission probe cannot launch a job"
        );
        let local = req.local_spec(signer)?;
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<String> = {
            use rusqlite::OptionalExtension;
            tx.query_row(
                "SELECT spec FROM job_runs WHERE id=?1",
                [req.id.to_string()],
                |r| r.get(0),
            )
            .optional()?
        };
        if let Some(spec) = existing {
            ensure!(
                serde_json::from_str::<JobSpec>(&spec)? == local,
                "Run ID already reserved for another plan"
            );
            let binding=tx.query_row("SELECT server_id,worker_id,generation,attempt FROM agent_job_bindings WHERE run_id=?1",
                [req.id.to_string()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<i64>>(2)?,r.get::<_,Option<i64>>(3)?)))?;
            ensure!(binding == req.binding()?, "Run binding changed");
            if req.action == JobAction::Stop {
                tx.execute("UPDATE job_runs SET status='cancelled',finished_at=?2 WHERE id=?1 AND status='planned'",
                    params![req.id.to_string(),Utc::now().to_rfc3339()])?;
            }
            tx.commit()?;
            return Ok(false);
        }
        if req.action == JobAction::Observe {
            return Ok(false);
        }
        let (host, worker, generation, attempt) = req.binding()?;
        if let Some(worker_id) = &worker {
            let conflict: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_job_bindings b JOIN job_runs j ON j.id=b.run_id
                 WHERE b.worker_id=?1 AND (b.generation>?2 OR (b.generation=?2 AND b.attempt>=?3)
                 OR j.status IN ('planned','starting','running','stopping')))",
                params![worker_id, generation, attempt],
                |r| r.get(0),
            )?;
            ensure!(!conflict, "Worker generation is stale or already running");
        }
        insert_job_plan(&tx, &local, req.id, Utc::now())?;
        tx.execute("INSERT INTO agent_job_bindings(run_id,server_id,worker_id,generation,attempt) VALUES(?1,?2,?3,?4,?5)",
            params![req.id.to_string(),host,worker,generation,attempt])?;
        if req.action == JobAction::Stop {
            tx.execute(
                "UPDATE job_runs SET status='cancelled',finished_at=?2 WHERE id=?1",
                params![req.id.to_string(), Utc::now().to_rfc3339()],
            )?;
        }
        tx.commit()?;
        Ok(req.action == JobAction::Start)
    }
}

impl StateStore {
    /// Apply only a live reply for the reviewed host and exact run. The controller
    /// never records the agent's Docker ID as a local container authority.
    pub fn record_remote_job(&self, request: &JobRequest, reply: &SignedJob) -> Result<bool> {
        ensure!(
            request.action != JobAction::Probe,
            "Probe is not run evidence"
        );
        reply.verify(request)?;
        let observed = &reply.observation;
        let target = request
            .spec
            .placement
            .as_ref()
            .context("No remote placement")?;
        let status = observed.status;
        ensure!(
            observed.exit_code.is_none()
                || matches!(
                    status,
                    JobStatus::Succeeded
                        | JobStatus::Failed
                        | JobStatus::TimedOut
                        | JobStatus::Cancelled
                ),
            "Invalid remote exit evidence"
        );
        ensure!(
            !matches!(status, JobStatus::Planned | JobStatus::Unknown),
            "No execution evidence yet"
        );
        let done = !matches!(
            status,
            JobStatus::Running | JobStatus::Starting | JobStatus::Stopping
        );
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE job_runs SET last_observed_at=?2,
             status=CASE WHEN status='stopping' AND ?3 IS NULL THEN 'stopping' ELSE ?4 END,
             finished_at=?3,exit_code=?5,message=NULL,logs=?6,last_observation=?10
             WHERE id=?1 AND spec=?7 AND status IN ('unknown','starting','running','stopping')
             AND EXISTS (SELECT 1 FROM servers WHERE id=?8 AND signing_key_id=?9)",
            params![
                request.id.to_string(),
                Utc::now().to_rfc3339(),
                done.then(|| Utc::now().to_rfc3339()),
                status.as_str(),
                observed.exit_code,
                observed.logs,
                serde_json::to_string(&request.spec)?,
                target.server_id.to_string(),
                target.agent_key,
                serde_json::to_string(reply)?
            ],
        )?;
        tx.commit()?;
        Ok(changed == 1)
    }

    pub fn remote_job_unconfirmed(&self, id: Uuid) -> Result<()> {
        self.pool.get()?.execute(
            "UPDATE job_runs SET status=CASE WHEN status='stopping' THEN 'stopping' ELSE 'unknown' END,
             message='Remote outcome unknown. Verify the pinned host before recovery. No fallback or automatic restart.'
             WHERE id=?1 AND status IN ('unknown','starting','running','stopping') AND json_extract(spec,'$.placement') IS NOT NULL",
            [id.to_string()])?;
        Ok(())
    }
}
