//! Local, bounded execution of reviewed jobs.
use anyhow::{ensure, Context, Result};
use bollard::{
    container::LogOutput,
    models::{
        ContainerCreateBody, ContainerInspectResponse, HostConfig, HostConfigLogConfig,
        ImageInspect, Mount, MountTypeEnum, Volume, VolumeCreateRequest,
    },
    query_parameters::{
        CreateContainerOptionsBuilder, ListContainersOptionsBuilder, LogsOptionsBuilder,
        RemoveContainerOptionsBuilder, StopContainerOptionsBuilder,
    },
    Docker,
};
use chrono::Utc;
use futures_util::StreamExt;
use kaien_config::jobs::{JobNetwork, JobSpec};
use kaien_state::{
    jobs::{JobRun, JobStatus},
    StateStore,
};
use std::{collections::HashMap, sync::OnceLock, time::Duration};
use tokio::sync::Mutex;
use tokio::time::timeout;
use uuid::Uuid;

const OWNER: &str = "kaien.job";
const LOG_LIMIT: usize = 65536;
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

// A fixed number of locks bounds memory while serializing each run's lifecycle.
pub(super) fn job_lock(id: Uuid) -> &'static Mutex<()> {
    static LOCKS: OnceLock<[Mutex<()>; 64]> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| std::array::from_fn(|_| Mutex::new(())));
    &locks[(id.as_bytes()[0] as usize) % locks.len()]
}

fn canonical_digest(reference: &str) -> String {
    let Some((repo, digest)) = reference.split_once('@') else {
        return reference.into();
    };
    let repo =
        if let Some(path) = repo
            .strip_prefix("docker.io/")
            .or_else(|| repo.strip_prefix("index.docker.io/"))
        {
            path
        } else if repo.split('/').next().is_some_and(|first| {
            !first.contains('.') && !first.contains(':') && first != "localhost"
        }) {
            repo
        } else {
            return reference.into();
        };
    let path = if repo.contains('/') {
        repo.to_owned()
    } else {
        format!("library/{repo}")
    };
    format!("docker.io/{path}@{digest}")
}

fn deadline_reached(run: &JobRun, at: chrono::DateTime<Utc>) -> bool {
    run.started_at.is_some_and(|start| {
        at.signed_duration_since(start).num_seconds() >= i64::from(run.spec.timeout_secs)
    })
}

fn finished_after_deadline(run: &JobRun, finished: Option<&str>) -> Result<bool> {
    let time =
        chrono::DateTime::parse_from_rfc3339(finished.context("Missing container finish time")?)
            .context("Invalid container finish time")?
            .with_timezone(&Utc);
    ensure!(
        run.started_at.is_some_and(|start| time >= start),
        "Invalid container finish time"
    );
    Ok(deadline_reached(run, time))
}

fn container_name(id: Uuid) -> String {
    format!("kaien-job-{id}")
}

fn volume_name(job: &str, logical: &str) -> String {
    format!("kaien-job-{}-{}-{}", job.len(), job, logical)
}

fn volume_owned(volume: &Volume, job: &str, logical: &str) -> bool {
    volume.name == volume_name(job, logical)
        && volume.driver == "local"
        && volume.options.is_empty()
        && volume
            .scope
            .is_none_or(|s| s == bollard::models::VolumeScopeEnum::LOCAL)
        && volume.labels.get("kaien.job-name").map(String::as_str) == Some(job)
        && volume.labels.get("kaien.volume-name").map(String::as_str) == Some(logical)
}

async fn ensure_volume(docker: &Docker, job: &str, logical: &str) -> Result<()> {
    let name = volume_name(job, logical);
    let volume = match timeout(CALL_TIMEOUT, docker.inspect_volume(&name))
        .await
        .context("Volume inspection timed out")?
    {
        Ok(v) => v,
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => {
            let req = VolumeCreateRequest {
                name: Some(name.clone()),
                driver: Some("local".into()),
                labels: Some(HashMap::from([
                    ("kaien.job-name".into(), job.into()),
                    ("kaien.volume-name".into(), logical.into()),
                ])),
                ..Default::default()
            };
            timeout(CALL_TIMEOUT, docker.create_volume(req))
                .await
                .context("Volume creation timed out")??
        }
        Err(_) => anyhow::bail!("Volume inspection failed"),
    };
    ensure!(
        volume_owned(&volume, job, logical),
        "Volume ownership mismatch"
    );
    Ok(())
}

fn body(
    spec: &JobSpec,
    id: Uuid,
    image_id: &str,
    secrets: &[(String, String)],
) -> ContainerCreateBody {
    let memory = i64::from(spec.limits.memory_mb) * 1024 * 1024;
    ContainerCreateBody {
        image: Some(image_id.to_owned()),
        env: Some(
            secrets
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect(),
        ),
        user: Some("65534:65534".into()),
        entrypoint: Some(vec![spec.command[0].clone()]),
        cmd: Some(spec.command[1..].to_vec()),
        labels: Some(HashMap::from([(OWNER.into(), id.to_string())])),
        host_config: Some(HostConfig {
            network_mode: Some(
                match spec.network {
                    JobNetwork::None => "none",
                    JobNetwork::Bridge => "bridge",
                }
                .into(),
            ),
            mounts: Some(
                spec.volumes
                    .iter()
                    .map(|v| Mount {
                        typ: Some(MountTypeEnum::VOLUME),
                        source: Some(volume_name(&spec.name, &v.name)),
                        target: Some(v.mount_path.clone()),
                        read_only: Some(v.read_only),
                        ..Default::default()
                    })
                    .collect(),
            ),
            memory: Some(memory),
            memory_swap: Some(memory),
            nano_cpus: Some(i64::from(spec.limits.cpu_millis) * 1_000_000),
            pids_limit: Some(i64::from(spec.limits.pids)),
            cap_drop: Some(vec!["ALL".into()]),
            security_opt: Some(vec!["no-new-privileges:true".into()]),
            readonly_rootfs: Some(true),
            privileged: Some(false),
            init: Some(true),
            tmpfs: Some(HashMap::from([(
                "/tmp".into(),
                "rw,nosuid,nodev,noexec,size=64m,mode=1777".into(),
            )])),
            log_config: Some(HostConfigLogConfig {
                typ: Some("json-file".into()),
                config: Some(HashMap::from([
                    ("max-size".into(), "1m".into()),
                    ("max-file".into(), "1".into()),
                ])),
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn validate_image(image: &ImageInspect, reference: &str) -> Result<String> {
    ensure!(
        image.repo_digests.as_ref().is_some_and(|ds| ds
            .iter()
            .any(|d| canonical_digest(d) == canonical_digest(reference))),
        "Pinned image digest is not present locally"
    );
    let config = image
        .config
        .as_ref()
        .context("Missing image configuration")?;
    ensure!(
        config.volumes.as_ref().is_none_or(|v| v.is_empty()),
        "Image declares unsupported volumes"
    );
    let id = image
        .id
        .as_deref()
        .context("Missing local image identity")?;
    ensure!(
        id.starts_with("sha256:")
            && id.len() == 71
            && id[7..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "Invalid local image identity"
    );
    Ok(id.into())
}

fn owned(info: &ContainerInspectResponse, id: Uuid) -> bool {
    info.id.as_ref().is_some_and(|s| !s.is_empty())
        && info.name.as_deref() == Some(format!("/{}", container_name(id)).as_str())
        && info
            .config
            .as_ref()
            .and_then(|c| c.labels.as_ref())
            .and_then(|l| l.get(OWNER))
            == Some(&id.to_string())
}

async fn inspect(docker: &Docker, name: &str) -> Result<Option<ContainerInspectResponse>> {
    match timeout(CALL_TIMEOUT, docker.inspect_container(name, None))
        .await
        .context("Container inspection timed out")?
    {
        Ok(info) => Ok(Some(info)),
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 404, ..
        }) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

async fn remove_owned(docker: &Docker, id: Uuid, expected: Option<&str>) -> Result<()> {
    let Some(info) = inspect(docker, &container_name(id)).await? else {
        return Ok(());
    };
    ensure!(owned(&info, id), "Container ownership mismatch");
    let cid = info.id.as_deref().context("Missing container identity")?;
    ensure!(
        expected.is_none_or(|e| e == cid),
        "Container identity changed"
    );
    let options = RemoveContainerOptionsBuilder::default().force(true).build();
    timeout(CALL_TIMEOUT, docker.remove_container(cid, Some(options)))
        .await
        .context("Container removal timed out")??;
    Ok(())
}

/// Missing agent execution records cannot fence a container that outlived its
/// ledger. A stop tombstone may only precede a start when the run name is free.
pub async fn ensure_job_container_absent(docker: &Docker, id: Uuid) -> Result<()> {
    ensure!(
        inspect(docker, &container_name(id)).await?.is_none(),
        "Job container still exists"
    );
    Ok(())
}

pub async fn request_stop(db: &StateStore, id: Uuid) -> Result<bool> {
    let run = db.get_job_run(id)?.context("No such job")?;
    if run.spec.placement.is_some() {
        return db.request_job_stop(id);
    }
    let _guard = job_lock(id).lock().await;
    db.request_job_stop(id)
}

/// No image pulls, grants, new containers or worker launches during review.
pub async fn verify_remote_image(docker: &Docker, spec: &JobSpec) -> Result<()> {
    spec.validate()?;
    ensure!(
        spec.placement.is_some(),
        "Host review needs a remote placement"
    );
    let image = timeout(CALL_TIMEOUT, docker.inspect_image(&spec.image))
        .await
        .context("Image inspection timed out")??;
    validate_image(&image, &spec.image)?;
    Ok(())
}

pub async fn start(db: &StateStore, docker: &Docker, id: Uuid, key: &[u8; 32]) -> Result<JobRun> {
    let run = db.get_job_run(id)?.context("Unknown job")?;
    ensure!(run.status == JobStatus::Planned, "Job is not planned");
    run.spec.validate()?;
    if run.spec.placement.is_some() {
        return crate::remote_jobs::start(db, &run, key).await;
    }
    let _guard = job_lock(id).lock().await;
    ensure!(
        db.claim_job_run_with_secrets(id)?,
        "Job was already claimed"
    );
    let run = db.get_job_run(id)?.context("Job disappeared")?;
    let mut creation_attempted = false;
    let mut creation_uncertain = false;
    let mut execution_attempted = false;
    let result: Result<()> = async {
        let secrets = db
            .job_run_secrets(id, key)
            .context("Job secret unavailable")?;
        let image = timeout(CALL_TIMEOUT, docker.inspect_image(&run.spec.image))
            .await
            .context("Image inspection timed out")?
            .context("Pinned image must already exist locally")?;
        let image_id = validate_image(&image, &run.spec.image)?;
        let name = container_name(id);
        ensure!(
            inspect(docker, &name).await?.is_none(),
            "Job container name already exists"
        );
        for volume in &run.spec.volumes {
            ensure_volume(docker, &run.spec.name, &volume.name).await?;
        }
        let options = CreateContainerOptionsBuilder::default().name(&name).build();
        ensure!(
            !deadline_reached(&run, Utc::now()),
            "Job deadline reached before creation"
        );
        creation_attempted = true;
        let created = timeout(
            CALL_TIMEOUT,
            docker.create_container(Some(options), body(&run.spec, id, &image_id, &secrets)),
        )
        .await
        .map_err(|_| {
            creation_uncertain = true;
            anyhow::anyhow!("Container creation timed out")
        })??;
        let info = inspect(docker, &created.id)
            .await?
            .context("Created container missing")?;
        ensure!(
            owned(&info, id) && info.image.as_deref() == Some(image_id.as_str()),
            "Created container identity mismatch"
        );
        ensure!(
            !deadline_reached(&run, Utc::now()),
            "Job deadline reached before start"
        );
        execution_attempted = true;
        timeout(CALL_TIMEOUT, docker.start_container(&created.id, None))
            .await
            .context("Container start timed out")??;
        ensure!(
            db.mark_job_running(id, &created.id)?,
            "Job state changed during start"
        );
        Ok(())
    }
    .await;
    if result.is_err() {
        // Docker may have accepted a timed out request. Only remove a verified owned container.
        let cleanup = if creation_attempted {
            remove_owned(docker, id, None).await
        } else {
            Ok(())
        };
        let outcome = if cleanup.is_ok() && !creation_uncertain && !execution_attempted {
            JobStatus::Failed
        } else {
            JobStatus::Interrupted
        };
        let message = if cleanup.is_err() {
            "Job startup and cleanup could not be verified"
        } else if execution_attempted || creation_uncertain {
            "Job startup outcome is uncertain; review before rerun"
        } else {
            "Job startup failed"
        };
        db.finish_job_run(id, JobStatus::Starting, outcome, None, Some(message), "")?;
    }
    db.get_job_run(id)?.context("Job disappeared")
}

fn redact_values(text: &str, secrets: &[(String, String)]) -> String {
    // Record the furthest end at each start in the original text so even
    // overlapping values cannot expose suffixes. The memory bound depends
    // on output size rather than how often a secret occurs.
    let mut ends = vec![0; text.len()];
    for (_, value) in secrets {
        if value.is_empty() {
            continue;
        }
        for (start, _) in text.char_indices() {
            if text[start..].starts_with(value.as_str()) {
                ends[start] = ends[start].max(start + value.len());
            }
        }
        // A rotated Docker log can start within a secret, and a live read
        // can end within one. Suppress matching partial values at both edges.
        if !text.is_empty() {
            for (offset, _) in value.char_indices().filter(|(offset, _)| *offset != 0) {
                let suffix = &value[offset..];
                if text.starts_with(suffix) {
                    ends[0] = ends[0].max(suffix.len());
                    break;
                }
            }
            for (offset, _) in value.char_indices().rev() {
                if offset > 0 && text.ends_with(&value[..offset]) {
                    let start = text.len() - offset;
                    ends[start] = text.len();
                    break;
                }
            }
        }
    }
    let mut result = String::new();
    let mut cursor = 0;
    for (start, end) in ends.into_iter().enumerate().filter(|(_, end)| *end != 0) {
        if start >= cursor {
            result.push_str(&text[cursor..start]);
            result.push_str("[redacted]");
        }
        cursor = cursor.max(end);
    }
    result.push_str(&text[cursor..]);
    result
}

/// Fetch bounded, redacted output from the exact active container. The run's
/// encrypted snapshot remains the authority for which values to redact.
pub async fn active_logs(
    db: &StateStore,
    docker: &Docker,
    run: &JobRun,
    key: &[u8; 32],
) -> Result<String> {
    ensure!(
        matches!(run.status, JobStatus::Running | JobStatus::Stopping),
        "Job is not active"
    );
    let cid = run
        .container_id
        .as_deref()
        .context("Container identity unavailable")?;
    let secrets = db.job_run_secrets(run.id, key)?;
    let info = inspect(docker, cid)
        .await?
        .context("Container unavailable")?;
    ensure!(
        owned(&info, run.id) && info.id.as_deref() == Some(cid),
        "Container identity mismatch"
    );
    ensure!(
        info.state.as_ref().and_then(|state| state.running) == Some(true),
        "Container is no longer live"
    );
    timeout(CALL_TIMEOUT, logs(docker, cid, &secrets))
        .await
        .context("Log retrieval timed out")?
}

async fn logs(docker: &Docker, cid: &str, secrets: &[(String, String)]) -> Result<String> {
    let opts = LogsOptionsBuilder::default()
        .stdout(true)
        .stderr(true)
        .tail("all")
        .build();
    let mut stream = docker.logs(cid, Some(opts));
    let mut bytes = Vec::new();
    while let Some(item) = stream.next().await {
        let chunk = match item? {
            LogOutput::StdOut { message }
            | LogOutput::StdErr { message }
            | LogOutput::Console { message } => message,
            LogOutput::StdIn { .. } => continue,
        };
        let remaining = LOG_LIMIT.saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if bytes.len() == LOG_LIMIT {
            break;
        }
    }
    if bytes.len() == LOG_LIMIT && !secrets.is_empty() {
        return Ok("[output suppressed: log limit reached]".into());
    }
    if !secrets.is_empty() && std::str::from_utf8(&bytes).is_err() {
        return Ok("[output suppressed: invalid encoding]".into());
    }
    let text = redact_values(&String::from_utf8_lossy(&bytes), secrets);
    let mut text = text;
    while text.len() > LOG_LIMIT {
        text.pop();
    }
    // Suppress common credential-bearing lines emitted by workloads as an
    // additional precaution.
    let mut redacted = String::new();
    for line in text.split_inclusive('\n') {
        let lower = line.to_ascii_lowercase();
        if [
            "password",
            "passwd",
            "token",
            "secret",
            "authorization",
            "api_key",
            "apikey",
            "private_key",
        ]
        .iter()
        .any(|key| lower.contains(key))
        {
            redacted.push_str("[redacted]\n");
        } else {
            redacted.push_str(line);
        }
    }
    while redacted.len() > LOG_LIMIT {
        redacted.pop();
    }
    Ok(redacted)
}

fn outcome(status: JobStatus, exit: i64, timed_out: bool) -> JobStatus {
    if timed_out {
        JobStatus::TimedOut
    } else if status == JobStatus::Stopping {
        JobStatus::Cancelled
    } else if exit == 0 {
        JobStatus::Succeeded
    } else {
        JobStatus::Failed
    }
}

async fn reconcile_one(
    db: &StateStore,
    docker: &Docker,
    run: JobRun,
    startup: bool,
    key: &[u8; 32],
) -> Result<()> {
    if run.status == JobStatus::Starting {
        let expired = run
            .started_at
            .is_some_and(|t| Utc::now().signed_duration_since(t).num_seconds() > 150);
        if startup || expired {
            let cleanup = remove_owned(docker, run.id, None).await;
            cleanup.context("Startup cleanup deferred")?;
            db.finish_job_run(
                run.id,
                run.status,
                JobStatus::Interrupted,
                None,
                Some("Interrupted during startup"),
                "",
            )?;
        }
        return Ok(());
    }
    let Some(cid) = run.container_id.as_deref() else {
        db.finish_job_run(
            run.id,
            run.status,
            JobStatus::Interrupted,
            None,
            Some("Missing container identity"),
            "",
        )?;
        return Ok(());
    };
    let info = inspect(docker, &container_name(run.id)).await?;
    let Some(info) = info.filter(|i| owned(i, run.id) && i.id.as_deref() == Some(cid)) else {
        db.finish_job_run(
            run.id,
            run.status,
            JobStatus::Interrupted,
            None,
            Some("Container missing or ownership changed"),
            "",
        )?;
        return Ok(());
    };
    let persistent_worker = db.is_worker_run(run.id)?;
    let deadline_now = !persistent_worker && deadline_reached(&run, Utc::now());
    let state = info.state.context("Missing container state")?;
    if state.running == Some(true) && (run.status == JobStatus::Stopping || deadline_now) {
        let opts = StopContainerOptionsBuilder::default().t(5).build();
        timeout(CALL_TIMEOUT, docker.stop_container(cid, Some(opts)))
            .await
            .context("Container stop timed out")??;
    } else if state.running == Some(true) {
        if persistent_worker {
            db.observe_worker_run(run.id, Utc::now())?;
        }
        return Ok(());
    }
    let info = inspect(docker, cid)
        .await?
        .context("Container disappeared before exit was recorded")?;
    ensure!(
        owned(&info, run.id) && info.id.as_deref() == Some(cid),
        "Container identity changed"
    );
    let state = info.state.context("Missing final container state")?;
    if state.running != Some(false) {
        return Ok(());
    }
    let exit = state.exit_code.context("Missing exit code")?;
    let timed_out =
        !persistent_worker && finished_after_deadline(&run, state.finished_at.as_deref())?;
    let output = match db.job_run_secrets(run.id, key) {
        Ok(secrets) => timeout(CALL_TIMEOUT, logs(docker, cid, &secrets))
            .await
            .ok()
            .and_then(Result::ok),
        Err(_) => None,
    };
    let message = output.is_none().then_some("Container log retrieval failed");
    remove_owned(docker, run.id, Some(cid)).await?;
    let result = outcome(run.status, exit, timed_out);
    db.finish_job_run(
        run.id,
        run.status,
        result,
        Some(exit),
        message,
        output.as_deref().unwrap_or_default(),
    )?;
    Ok(())
}

// Sweep only containers explicitly labeled with a valid job ID. A terminal
// database record and exact name, label and recorded ID are required for removal.
pub async fn cleanup_late_containers(db: &StateStore, docker: &Docker) -> Result<()> {
    if !db.has_job_runs()? {
        return Ok(());
    }
    let filters = HashMap::from([("label".to_owned(), vec![OWNER.to_owned()])]);
    let opts = ListContainersOptionsBuilder::default()
        .all(true)
        .filters(&filters)
        .build();
    let containers = timeout(CALL_TIMEOUT, docker.list_containers(Some(opts)))
        .await
        .context("Job container listing timed out")??;
    for container in containers {
        let Some(id) = container
            .labels
            .as_ref()
            .and_then(|l| l.get(OWNER))
            .and_then(|v| Uuid::parse_str(v).ok())
        else {
            continue;
        };
        let _guard = job_lock(id).lock().await;
        let Some(run) = db.get_job_run(id)? else {
            continue;
        };
        if run.spec.placement.is_some()
            || !matches!(run.status, JobStatus::Interrupted | JobStatus::Failed)
        {
            continue;
        }
        let Some(cid) = container.id.as_deref() else {
            continue;
        };
        if run
            .container_id
            .as_deref()
            .is_some_and(|expected| expected != cid)
        {
            continue;
        }
        // Check the listed ID as well as the deterministic name before deleting.
        if let Some(info) = inspect(docker, cid).await? {
            if owned(&info, id) && info.id.as_deref() == Some(cid) {
                remove_owned(docker, id, Some(cid)).await?;
            }
        }
    }
    Ok(())
}

pub async fn reconcile(
    db: &StateStore,
    docker: &Docker,
    startup: bool,
    key: &[u8; 32],
) -> Result<()> {
    for run in db.list_active_job_runs()? {
        if run.spec.placement.is_some() {
            continue;
        }
        let _guard = job_lock(run.id).lock().await;
        let Some(current) = db.get_job_run(run.id)? else {
            continue;
        };
        if !matches!(
            current.status,
            JobStatus::Starting | JobStatus::Running | JobStatus::Stopping
        ) {
            continue;
        }
        if reconcile_one(db, docker, current, startup, key)
            .await
            .is_err()
        {
            tracing::warn!(job_id = %run.id, "Job reconciliation deferred");
        }
    }
    if startup && cleanup_late_containers(db, docker).await.is_err() {
        tracing::warn!("Job cleanup sweep deferred");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaien_config::jobs::JobLimits;

    fn spec() -> JobSpec {
        JobSpec {
            placement: None,
            name: "worker".into(),
            image: format!("registry.example/worker@sha256:{}", "a".repeat(64)),
            command: vec!["/worker".into(), "--run".into()],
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
    fn log_boundaries_redact_incomplete_values() {
        let values = vec![("TOKEN".into(), "abcdef".into())];
        assert_eq!(redact_values("before abc", &values), "before [redacted]");
        assert_eq!(redact_values("def after", &values), "[redacted] after");
        assert_eq!(redact_values("", &values), "");
        assert_eq!(redact_values("unrelated", &values), "unrelated");
        let unicode = vec![("TOKEN".into(), "é🦀Z".into())];
        assert_eq!(redact_values("🦀Z ok", &unicode), "[redacted] ok");
        assert_eq!(redact_values("ok é🦀", &unicode), "ok [redacted]");
    }

    #[test]
    fn scoped_volumes_and_multiline_redaction() {
        assert_ne!(volume_name("a-b", "c"), volume_name("a", "b-c"));
        let mut volume = Volume {
            name: volume_name("worker", "data"),
            driver: "local".into(),
            labels: HashMap::from([
                ("kaien.job-name".into(), "worker".into()),
                ("kaien.volume-name".into(), "data".into()),
            ]),
            ..Default::default()
        };
        assert!(volume_owned(&volume, "worker", "data"));
        assert!(!volume_owned(&volume, "other", "data"));
        volume.options.insert("device".into(), "/".into());
        assert!(!volume_owned(&volume, "worker", "data"));
        let secrets = vec![
            ("A".into(), "abc\ndef".into()),
            ("B".into(), "defghi".into()),
        ];
        assert_eq!(
            redact_values("start abc\ndefghi end.", &secrets),
            "start [redacted] end."
        );
    }

    #[test]
    fn normalizes_only_docker_hub_references() {
        let digest = "a".repeat(64);
        let short = format!("worker@sha256:{digest}");
        let hub = format!("docker.io/library/worker@sha256:{digest}");
        assert_eq!(canonical_digest(&short), canonical_digest(&hub));
        assert_eq!(
            canonical_digest(&format!("index.docker.io/worker@sha256:{digest}")),
            hub
        );
        assert_ne!(
            canonical_digest(&format!("registry.example/worker@sha256:{digest}")),
            hub
        );
    }

    #[test]
    fn image_requires_configuration_digest_and_no_volumes() {
        let reference = spec().image;
        let mut image = ImageInspect {
            id: Some(format!("sha256:{}", "b".repeat(64))),
            repo_digests: Some(vec![reference.clone()]),
            ..Default::default()
        };
        assert!(validate_image(&image, &reference).is_err());
        image.config = Some(Default::default());
        assert!(validate_image(&image, &reference).is_ok());
        image.repo_digests = Some(vec!["other".into()]);
        assert!(validate_image(&image, &reference).is_err());
        image.repo_digests = Some(vec![reference.clone()]);
        image.config.as_mut().unwrap().volumes = Some(vec!["/data".into()]);
        assert!(validate_image(&image, &reference).is_err());
    }

    #[test]
    fn completion_uses_actual_finish_time() {
        let store_dir = tempfile::tempdir().unwrap();
        let db = StateStore::open(store_dir.path().join("jobs.db")).unwrap();
        let mut run = db.create_job_plan(&spec()).unwrap();
        let start = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        run.started_at = Some(start);
        assert!(!finished_after_deadline(&run, Some("2026-01-01T00:00:59Z")).unwrap());
        assert!(finished_after_deadline(&run, Some("2026-01-01T00:01:00Z")).unwrap());
        assert!(finished_after_deadline(&run, Some("0001-01-01T00:00:00Z")).is_err());
        assert!(finished_after_deadline(&run, None).is_err());
    }

    #[test]
    fn isolated_body_and_outcomes() {
        let spec = spec();
        let body = body(&spec, Uuid::nil(), "sha256:local", &[]);
        assert_eq!(body.entrypoint, Some(vec!["/worker".into()]));
        assert_eq!(body.cmd, Some(vec!["--run".into()]));
        assert_eq!(body.user.as_deref(), Some("65534:65534"));
        let host = body.host_config.unwrap();
        assert_eq!(host.network_mode.as_deref(), Some("none"));
        assert_eq!(host.memory, host.memory_swap);
        assert_eq!(host.nano_cpus, Some(1_000_000_000));
        assert_eq!(host.pids_limit, Some(128));
        assert_eq!(host.readonly_rootfs, Some(true));
        assert!(
            host.binds.is_none()
                && host.mounts.as_ref().is_none_or(Vec::is_empty)
                && host.port_bindings.is_none()
        );
        assert_eq!(outcome(JobStatus::Running, 0, false), JobStatus::Succeeded);
        assert_eq!(outcome(JobStatus::Running, 2, false), JobStatus::Failed);
        assert_eq!(outcome(JobStatus::Stopping, 0, false), JobStatus::Cancelled);
        assert_eq!(outcome(JobStatus::Running, 137, true), JobStatus::TimedOut);
    }
}
