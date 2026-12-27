//! Remote runs never enter the controller's Docker code. Only an authenticated
//! reply to this poll may turn an uncertain outcome into a known one.
use anyhow::{ensure, Context, Result};
use futures_util::{stream, StreamExt};
use kaien_agent_client::AgentClient;
use kaien_state::{
    crypto::decrypt_secret,
    jobs::{JobRun, JobStatus},
    remote_jobs::JobAction,
    StateStore,
};
use uuid::Uuid;

fn client(db: &StateStore, run: &JobRun, key: &[u8; 32]) -> Result<AgentClient> {
    let target = run
        .spec
        .placement
        .as_ref()
        .context("Remote host required")?;
    let host = db
        .get_server(target.server_id)?
        .context("Remote host removed")?;
    db.check_job_placement(&run.spec)?;
    AgentClient::new(host.agent_url, decrypt_secret(&host.agent_token, key)?)
}

async fn exchange(
    db: &StateStore,
    peer: &AgentClient,
    run: &JobRun,
    action: JobAction,
) -> Result<()> {
    let request = db.remote_request(run, action)?;
    let response = peer.remote_job(&request).await?;
    ensure!(
        db.record_remote_job(&request, &response)?,
        "Remote observation no longer applicable"
    );
    if response.observation.status == JobStatus::Running {
        db.observe_worker_run(run.id, chrono::Utc::now())?;
    }
    Ok(())
}

pub(super) async fn start(db: &StateStore, run: &JobRun, key: &[u8; 32]) -> Result<JobRun> {
    let target = run
        .spec
        .placement
        .as_ref()
        .context("Remote host required")?;
    ensure!(
        !db.server_in_maintenance(target.server_id)?,
        "Selected agent is in maintenance"
    );
    let _guard = remote_lock(run.id).lock().await;
    let peer = client(db, run, key)?;
    let probe = kaien_state::fleet::FleetObservationRequest {
        server_id: target.server_id,
        nonce: Uuid::new_v4(),
    };
    let proof = peer
        .observe(&probe)
        .await?
        .context("Remote jobs require a signed agent")?;
    proof.verify(&probe, &target.agent_key)?;
    let probe = db.remote_request(run, JobAction::Probe)?;
    let acceptance = peer.remote_job(&probe).await?;
    acceptance.verify(&probe)?;
    ensure!(
        acceptance.observation.status == JobStatus::Planned,
        "Host declined this plan"
    );
    ensure!(
        db.claim_remote_job(run)?,
        "Remote plan already claimed or enrollment changed"
    );
    if exchange(db, &peer, run, JobAction::Start).await.is_err() {
        db.remote_job_unconfirmed(run.id)?;
    }
    db.get_job_run(run.id)?.context("Remote job disappeared")
}

// A single in-flight challenge per run. Do not share stripes with Docker:
// a controller-side stop must be recordable even if a remote exchange hangs.
fn remote_lock(id: Uuid) -> &'static tokio::sync::Mutex<()> {
    static LOCKS: std::sync::OnceLock<[tokio::sync::Mutex<()>; 64]> = std::sync::OnceLock::new();
    &LOCKS.get_or_init(|| std::array::from_fn(|_| tokio::sync::Mutex::new(())))
        [usize::from(id.as_bytes()[0]) % 64]
}

async fn poll(db: &StateStore, id: Uuid, key: &[u8; 32]) -> Result<()> {
    let _guard = remote_lock(id).lock().await;
    let run = db.get_job_run(id)?.context("Remote job missing")?;
    if !matches!(
        run.status,
        JobStatus::Unknown | JobStatus::Starting | JobStatus::Running | JobStatus::Stopping
    ) {
        return Ok(());
    }
    let peer = client(db, &run, key)?;
    let action = if run.status == JobStatus::Stopping {
        JobAction::Stop
    } else {
        JobAction::Observe
    };
    exchange(db, &peer, &run, action).await
}

/// Runs independently of the local Docker monitor. An unresponsive host
/// must not prevent local jobs from enforcing their deadlines.
pub async fn reconcile(db: &StateStore, key: &[u8; 32]) -> Result<()> {
    let runs = db.list_active_job_runs()?;
    stream::iter(runs.into_iter().filter(|run| run.spec.placement.is_some()))
        .for_each_concurrent(8, |run| async move {
            if poll(db, run.id, key).await.is_err() {
                if let Err(e) = db.remote_job_unconfirmed(run.id) {
                    tracing::warn!(job_id=%run.id,"Failed to record remote job uncertainty: {e}");
                }
            }
        })
        .await;
    Ok(())
}
