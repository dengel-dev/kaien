//! Follow the published public branch without trusting incoming events.
//! Only a verified, currently serving alias receipt can authorize a repeat.
use super::*;
use futures_util::{stream, StreamExt};
use kaien_state::models::GitSource;
use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

pub(super) fn enabled(src: &GitSource) -> bool {
    src.auto_deploy && git_project::is_dengel(&src.repository)
}

// An attempt only suppresses repeats. It never grants authority. A fresh
// manual deployment creates a different baseline, so it can explicitly retry.
#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Attempt {
    #[serde(default)]
    pub(super) independent: bool,
    pub(super) baseline: Uuid,
    pub(super) commit: String,
    pub(super) job: Uuid,
}

pub(super) fn path(state: &AppState, name: &str) -> PathBuf {
    state
        .config
        .data_dir
        .join("publication-attempts")
        .join(format!("{:x}.json", Sha256::digest(name.as_bytes())))
}

// Only never-indexed records may be absent on legacy installations.
pub(super) fn read_record<T: serde::de::DeserializeOwned>(
    state: &AppState,
    file: PathBuf,
) -> Result<Option<T>> {
    let dir = file.parent().context("Missing publication directory")?;
    let key = file
        .strip_prefix(&state.config.data_dir)?
        .to_str()
        .context("Invalid record path")?;
    let digest = state.db.publication_digest(key)?;
    for (path, directory) in [(dir, true), (file.as_path(), false)] {
        match fs::symlink_metadata(path) {
            Ok(m) => ensure!(
                if directory { m.is_dir() } else { m.is_file() },
                "Invalid publication path"
            ),
            Err(e) if e.kind() == ErrorKind::NotFound && digest.is_none() => return Ok(None),
            Err(e) => return Err(e.into()),
        }
    }
    let bytes = fs::read(&file)?;
    let actual = format!("{:x}", Sha256::digest(&bytes));
    if let Some(ref expected) = digest {
        ensure!(&actual == expected, "Publication record changed");
    }
    let value = serde_json::from_slice(&bytes)?;
    if digest.is_none() {
        // Pin a valid pre-upgrade file the first time we see it. Never
        // overwrite a digest recorded by a racing writer.
        state.db.index_legacy_publication(key, &actual)?;
    }
    Ok(Some(value))
}

pub(super) fn write_record(
    state: &AppState,
    dst: PathBuf,
    record: &impl serde::Serialize,
    reset: Option<(&str, Uuid)>,
) -> Result<()> {
    let parent = dst.parent().context("Missing publication directory")?;
    fs::create_dir_all(parent)?;
    ensure!(
        fs::symlink_metadata(parent)?.is_dir(),
        "Invalid publication directory"
    );
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    let key = dst
        .strip_prefix(&state.config.data_dir)?
        .to_str()
        .context("Invalid record path")?;
    let bytes = serde_json::to_vec(record)?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let tmp = dst.with_extension(Uuid::new_v4().to_string());
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = state
        .db
        .write_publication_record(key, &digest, reset.map(|r| r.0), || {
            if let Some((_, generation)) = reset {
                let prior: Gate = serde_json::from_slice(&fs::read(&dst)?)?;
                ensure!(
                    prior.paused && prior.generation == generation,
                    "Pause changed"
                );
            }
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, &dst)?;
            fs::File::open(parent)?.sync_all()?;
            fs::File::open(&state.config.data_dir)?.sync_all()?;
            Ok(())
        });
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

// A distinct, indexed record in the existing backup inventory. The NUL
// separator cannot occur in a configured source alias. Keep the last actual
// attempt independently so deferral cannot erase its retry suppression.
fn deferred_path(state: &AppState, name: &str) -> PathBuf {
    path(state, &format!("\0deferred:{name}"))
}

fn deferred(state: &AppState, name: &str) -> Result<Option<Attempt>> {
    read_record(state, deferred_path(state, name))
}

fn defer(state: &AppState, name: &str, baseline: Uuid, commit: &str) -> Result<Uuid> {
    if let Some(prior) = deferred(state, name)? {
        if prior.baseline == baseline && prior.commit == commit {
            return Ok(prior.job);
        }
    }
    let job = Uuid::new_v4();
    write_record(
        state,
        deferred_path(state, name),
        &Attempt {
            independent: false,
            baseline,
            commit: commit.into(),
            job,
        },
        None,
    )?;
    Ok(job)
}

pub(super) fn last(state: &AppState, name: &str) -> Result<Option<Attempt>> {
    read_record(state, path(state, name))
}

// Save after fetching the exact revision but before any build or mutation.
// Transport errors can retry. A failed build, changed Score or interrupted
// deployment requires a new publication or a manual review of this commit.
pub(super) fn record(
    state: &AppState,
    name: &str,
    baseline: Uuid,
    commit: &str,
    job: Uuid,
) -> Result<()> {
    persist(state, name, baseline, commit, job, false)
}
pub(super) fn record_skip(
    state: &AppState,
    name: &str,
    baseline: Uuid,
    commit: &str,
    job: Uuid,
) -> Result<()> {
    persist(state, name, baseline, commit, job, true)
}
fn persist(
    state: &AppState,
    name: &str,
    baseline: Uuid,
    commit: &str,
    job: Uuid,
    independent: bool,
) -> Result<()> {
    write_record(
        state,
        path(state, name),
        &Attempt {
            independent,
            baseline,
            commit: commit.into(),
            job,
        },
        None,
    )
    .context("Cannot persist publication attempt")
}

fn approval(state: &AppState, name: &str, src: &GitSource) -> Result<(Uuid, Value)> {
    ensure!(
        enabled(src) && !state.config.project_sources.contains_key(name),
        "Not a publication source"
    );
    git_project::metadata(src)?;
    let current = lookup(state, name)?;
    let policy = push::approved(state, name, &current)?;
    ensure!(
        policy["git"]["policy_hash"] == effective_hash(state, name, src)?
            && policy["git"]["repository"] == src.repository,
        "Source changed. Review manually"
    );
    Ok((
        serde_json::from_value(current["deployment_id"].clone())?,
        policy,
    ))
}

pub(super) fn status(state: &AppState, name: &str, src: &GitSource, actor: &Actor) -> Value {
    let Ok((baseline, policy)) = approval(state, name, src) else {
        return json!({"state":"awaiting_approval"});
    };
    let reg = &state.projects;
    let mut report = json!({"state":"watching","commit":policy["git"]["commit"],
        "serving_commit":policy["git"]["commit"],"receipt_id":baseline});
    let operator = matches!(actor, Actor::Cli | Actor::Session(_));
    if let Some(id) = reg.pushes.get(name).map(|id| *id) {
        if let Some(job) = reg.jobs.get(&id) {
            if let Actor::Publication { commit, .. } = &job.owner {
                report["state"] = json!("deploying");
                report["commit"] = json!(commit);
                if operator {
                    report["job_id"] = json!(id);
                }
                return report;
            }
        }
    }
    let Ok(attempt) = last(state, name) else {
        report["state"] = json!("unavailable");
        return report;
    };
    if let Some(prev) = &attempt {
        if prev.baseline == baseline {
            report["state"] = json!(if prev.independent {
                "unchanged"
            } else {
                "review_required"
            });
            report["commit"] = json!(prev.commit);
        }
        if operator
            && (prev.job == baseline || prev.baseline == baseline)
            && reg.jobs.contains_key(&prev.job)
        {
            report["job_id"] = json!(prev.job);
        }
    }
    if src.deployment_windows.is_some() {
        match deferred(state, name) {
            Ok(Some(pending))
                if pending.baseline == baseline
                    && needs_update(
                        baseline,
                        &policy["git"]["commit"],
                        &pending.commit,
                        attempt.as_ref(),
                    ) =>
            {
                report["state"] = json!("deferred");
                report["commit"] = json!(pending.commit);
                if let Ok(Some(next)) = src.next_window_open(chrono::Utc::now()) {
                    report["next_window_at"] = json!(next);
                }
                report.as_object_mut().unwrap().remove("job_id");
            }
            Err(_) => report["state"] = json!("unavailable"),
            _ => {}
        }
    }
    if reg.unavailable.get(name).is_some_and(|id| *id == baseline) {
        report["state"] = json!("unavailable");
    }
    report
}

pub(super) fn needs_update(
    baseline: Uuid,
    served: &Value,
    tip: &str,
    attempt: Option<&Attempt>,
) -> bool {
    served != tip && !attempt.is_some_and(|a| a.baseline == baseline && a.commit == tip)
}

async fn check_once(state: &AppState, name: &str, src: &GitSource) -> Result<()> {
    let reg = &state.projects;
    if reg.pushes.contains_key(name) {
        return Ok(());
    }
    // Avoid even a remote ref read before approval, after rollback, or
    // when an operator repoints the alias.
    let Ok((baseline, policy)) = approval(state, name, src) else {
        return Ok(());
    };
    let tip = match git_project::published_main(src).await {
        Ok(tip) => tip,
        Err(err) => {
            reg.unavailable.insert(name.to_owned(), baseline);
            return Err(err);
        }
    };
    reg.unavailable.remove(name);
    let actor = Actor::Publication {
        baseline,
        commit: tip,
        job: Uuid::new_v4(),
    };
    admit(state, name, &policy, actor)?;
    Ok(())
}

pub async fn watch(state: AppState) {
    let names: Vec<_> = state
        .config
        .git_sources
        .iter()
        .filter(|(_, src)| enabled(src) || scheduled_push::enabled(src))
        .map(|(name, _)| name.clone())
        .collect();
    if names.is_empty() {
        return;
    }
    let mut ticks = tokio::time::interval(Duration::from_secs(60));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticks.tick().await;
        stream::iter(names.clone())
            .for_each_concurrent(2, |name| {
                let state = &state;
                async move {
                    let src = &state.config.git_sources[&name];
                    let result = if enabled(src) { check_once(state, &name, src).await } else { scheduled_push::check_once(state, &name, src).await };
                    if let Err(err) = result {
                        tracing::warn!(source = name, error = %err, "Automatic Git update check deferred");
                    }
                }
            })
            .await;
    }
}

// The pause and the consent generation are one durable record. A missing
// record preserves the exact policy digest used before this feature.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Gate {
    paused: bool,
    generation: Uuid,
}

fn control_path(state: &AppState, name: &str) -> PathBuf {
    state
        .config
        .data_dir
        .join("publication-control")
        .join(format!("{:x}.json", Sha256::digest(name.as_bytes())))
}

fn gate(state: &AppState, name: &str) -> Result<Option<Gate>> {
    read_record(state, control_path(state, name))
}

fn save_gate(state: &AppState, name: &str, paused: bool, reset: Option<Uuid>) -> Result<()> {
    write_record(
        state,
        control_path(state, name),
        &Gate {
            paused,
            generation: Uuid::new_v4(),
        },
        reset.map(|id| (name, id)),
    )
}

pub(super) fn effective_hash(state: &AppState, name: &str, src: &GitSource) -> Result<String> {
    if enabled(src) {
        if let Some(g) = gate(state, name)? {
            ensure!(!g.paused, "Publication paused for recovery");
            let bytes = serde_json::to_vec(&(src, g.generation))?;
            return Ok(format!("sha256:{:x}", Sha256::digest(bytes)));
        }
    }
    policy_hash(src)
}

fn drained(state: &AppState, name: &str, current: &Value) -> Result<bool> {
    if state.projects.pushes.contains_key(name) {
        return Ok(false);
    }
    let app: Uuid = serde_json::from_value(current["app_id"].clone())?;
    Ok(!kaien_orchestrator::deploy::app_busy(app)
        && !state
            .db
            .list_deployments_summary(app)?
            .iter()
            .any(|d| d.status == kaien_state::DeployStatus::Running)
        // A writer may have finished between the first lookup and this
        // drain check. Never certify the old serving ID in that case.
        && lookup(state, name)? == *current)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Pause { expected_deployment: Uuid },
    Resume { expected_deployment: Uuid },
    ResetUnbound { expected_generation: Uuid },
}

fn control(state: &AppState, name: &str, actor: &Actor, input: Option<Control>) -> Result<Value> {
    ensure!(
        matches!(actor, Actor::Cli | Actor::Session(_)),
        "Operator required"
    );
    let src = state
        .config
        .git_sources
        .get(name)
        .filter(|s| enabled(s))
        .context("Not a watched Dengel source")?;
    ensure!(
        !state.config.project_sources.contains_key(name),
        "Ambiguous source"
    );
    let _guard = state.projects.admission.entry(name.to_owned()).or_default();
    let current = lookup(state, name)?;
    let marker = gate(state, name)?;
    if current.get("app_id").is_none() {
        let idle = !state.projects.pushes.contains_key(name);
        let paused = marker.filter(|g| g.paused);
        match input {
            Some(Control::ResetUnbound {
                expected_generation,
            }) => {
                ensure!(
                    idle && paused.is_some_and(|g| g.generation == expected_generation),
                    "Pause changed or writers active. Refresh status"
                );
                save_gate(state, name, false, Some(expected_generation))?;
                tracing::info!(
                    source = name,
                    "Reset unbound publication. Fresh approval required"
                );
            }
            Some(_) => anyhow::bail!("Alias is unbound"),
            None => {
                if let Some(g) = paused {
                    return Ok(
                        json!({"state":"paused_unbound","generation":g.generation,"deployment_id":null,"drained":idle}),
                    );
                }
            }
        }
        return Ok(json!({"state":"awaiting_approval","deployment_id":null,"drained":idle}));
    }
    let id: Uuid = serde_json::from_value(current["deployment_id"].clone())?;
    let mut paused = marker.is_some_and(|g| g.paused);
    if let Some(req) = input {
        let (pause, expected) = match req {
            Control::Pause {
                expected_deployment,
            } => (true, expected_deployment),
            Control::Resume {
                expected_deployment,
            } => (false, expected_deployment),
            Control::ResetUnbound { .. } => anyhow::bail!("Alias is bound"),
        };
        ensure!(id == expected, "Deployment changed. Refresh status");
        if !pause {
            ensure!(
                paused && drained(state, name, &current)?,
                "Pause and drain writers first"
            );
            let app = serde_json::from_value(current["app_id"].clone())?;
            ensure!(
                apps::verify_app_receipt(state, app, id)?.is_some_and(|r| r["verified"] == true),
                "Verified receipt required"
            );
        }
        if pause != paused {
            save_gate(state, name, pause, None)?;
            paused = pause;
            tracing::info!(source=name,%id,paused,"Dengel publication control changed");
        }
    }
    let idle = drained(state, name, &current)?;
    let mode = if paused {
        json!(if idle { "paused" } else { "draining" })
    } else {
        status(state, name, src, actor)["state"].clone()
    };
    Ok(json!({"state":mode,"deployment_id":id,"drained":idle}))
}

fn respond_control(s: &AppState, name: &str, a: &Actor, input: Option<Control>) -> Response {
    if !matches!(a, Actor::Cli | Actor::Session(_)) {
        return StatusCode::FORBIDDEN.into_response();
    }
    match control(s, name, a, input) {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            tracing::warn!(error=%e,"Publication control refused");
            (StatusCode::CONFLICT,"Cannot change or inspect publication. Check source, current deployment and active writers.").into_response()
        }
    }
}
pub async fn show(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Extension(a): Extension<Actor>,
) -> Response {
    respond_control(&s, &name, &a, None)
}
pub async fn update(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Extension(a): Extension<Actor>,
    Json(input): Json<Control>,
) -> Response {
    respond_control(&s, &name, &a, Some(input))
}

pub(super) fn project_status(
    state: &AppState,
    name: &str,
    src: &GitSource,
    actor: &Actor,
    item: &mut Value,
) -> Result<()> {
    let _guard = state.projects.admission.entry(name.to_owned()).or_default();
    if gate(state, name)?.is_some_and(|g| g.paused) {
        let idle = drained(state, name, &lookup(state, name)?)?;
        item["recovery"] = json!({"state":if idle {"paused"}else{"draining"},"drained":idle});
        if idle {
            // The hosted panel accepts a manual source only without a watcher.
            item["git"]["auto_deploy"] = json!(false);
        } else {
            item["publication"] = json!({"state":"deploying"});
        }
    } else {
        item["publication"] = status(state, name, src, actor);
    }
    Ok(())
}

// The network lookup may have started before a pause, resume or rollback.
// Revalidate under the same short lock that closes writer admission.
fn admit(state: &AppState, name: &str, policy: &Value, actor: Actor) -> Result<()> {
    admit_at(state, name, policy, actor, None)
}

fn admit_at(
    state: &AppState,
    name: &str,
    policy: &Value,
    actor: Actor,
    now: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<()> {
    let _guard = state.projects.admission.entry(name.to_owned()).or_default();
    let src = state
        .config
        .git_sources
        .get(name)
        .context("Unknown source")?;
    let (id, latest) = approval(state, name, src)?;
    ensure!(
        matches!(&actor,Actor::Publication{baseline,..} if *baseline==id) && latest == *policy,
        "Publication approval changed"
    );
    let Actor::Publication {
        baseline,
        commit,
        job,
    } = actor
    else {
        unreachable!()
    };
    let attempt = last(state, name)?;
    if !needs_update(
        baseline,
        &policy["git"]["commit"],
        &commit,
        attempt.as_ref(),
    ) {
        // A reverted publication or previously attempted commit supersedes
        // the deferred candidate, without deleting indexed evidence.
        if src.deployment_windows.is_some() && deferred(state, name)?.is_some() {
            defer(state, name, baseline, &commit)?;
        }
        return Ok(());
    }
    let job = if src.deployment_windows.is_some() {
        let job = defer(state, name, baseline, &commit)?;
        if !src.window_open(now.unwrap_or_else(chrono::Utc::now))? {
            tracing::debug!(source=name,%job,%commit,"Publication deferred until deployment window");
            return Ok(());
        }
        job
    } else {
        job
    };
    let actor = Actor::Publication {
        baseline,
        commit: commit.clone(),
        job,
    };
    push::enqueue(state, name.to_owned(), policy, actor)
        .map_err(|_| anyhow::anyhow!("Deployment queue busy"))?;
    tracing::info!(source=name,%job,%commit,"Queued published Dengel Git revision");
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::test_support::TestHarness;
    use kaien_state::{
        models::DeploymentReceipt, receipts::ReceiptSigner, DeployStatus, DeploymentLog,
    };

    fn fixture() -> TestHarness {
        TestHarness::with_config(|config| {
            let mut src = git_project::direct("demo/site", Some("dengel"), None, None).unwrap();
            src.auto_deploy = true;
            config.git_sources.insert("demo".into(), src);
            config.github_enabled = false;
        })
    }

    pub(crate) fn register(state: &AppState, signed: bool, automatic: bool) -> Uuid {
        let request = serde_json::from_value(json!({
            "name":"demo","domain":"demo.localhost","port":8080,
            "builder":"dockerfile","image":format!("sha256:{}","a".repeat(64)),
            "source_hash":format!("sha256:{}","b".repeat(64)),
            "plan_hash":format!("sha256:{}","c".repeat(64)),
            "variables":{},"bindings":{}
        }))
        .unwrap();
        let (app, _) = prepare(state, request).unwrap();
        let src = &state.config.git_sources["demo"];
        let id = Uuid::new_v4();
        let mut log = DeploymentLog::new(id, app.id, DeployTrigger::Api);
        log.image = format!("sha256:{}", "a".repeat(64));
        log.finish(DeployStatus::Success);
        state.db.save_deployment_log(&log).unwrap();
        let commit = "b".repeat(40);
        let source = workload::git_provenance(&json!({"source":"demo","approvals":{},"git":{
            "commit":commit,"auto_deploy":automatic,"repository":src.repository,"policy_hash":policy_hash(src).unwrap()
        }}));
        let mut receipt = DeploymentReceipt {
            id,
            app_id: app.id,
            app_name: app.name,
            domain: app.domain,
            commit: Some(commit),
            source: Some(source),
            image_digest: Some(log.image.clone()),
            image_ref: log.image,
            trigger: log.trigger,
            previous_image_digest: None,
            deployed_at: chrono::Utc::now(),
            signature: None,
            signing_key_id: None,
            compose: None,
            remote: None,
        };
        let signer =
            ReceiptSigner::load_or_create(&state.config.data_dir.join("receipt.key")).unwrap();
        if signed {
            signer.sign(&mut receipt);
        }
        state.db.save_receipt(&receipt).unwrap();
        id
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn closed_window_persists_latest_candidate_without_starting_a_job() -> Result<()> {
        let h = TestHarness::with_config(|config| {
            let mut src = git_project::direct("demo/site", Some("dengel"), None, None).unwrap();
            src.auto_deploy = true;
            src.deployment_windows = Some(vec![kaien_state::models::DeploymentWindow {
                days: vec![1],
                start: "09:00".into(),
                end: "17:00".into(),
            }]);
            config.git_sources.insert("demo".into(), src);
        });
        let s = &h.state;
        let src = &s.config.git_sources["demo"];
        let baseline = register(s, true, true);
        let (_, policy) = approval(s, "demo", src)?;
        let now = "2026-12-21T18:00:00Z".parse()?;
        let actor = |commit: String| Actor::Publication {
            baseline,
            commit,
            job: Uuid::new_v4(),
        };
        let first = "c".repeat(40);
        let latest = "d".repeat(40);
        admit_at(s, "demo", &policy, actor(first.clone()), Some(now))?;
        let job = deferred(s, "demo")?.unwrap().job;
        admit_at(s, "demo", &policy, actor(first), Some(now))?;
        assert_eq!(deferred(s, "demo")?.unwrap().job, job);
        admit_at(s, "demo", &policy, actor(latest.clone()), Some(now))?;
        assert!(s.projects.jobs.is_empty());
        assert!(last(s, "demo")?.is_none());
        let status = status(s, "demo", src, &Actor::Cli);
        assert_eq!(status["state"], "deferred");
        assert_eq!(status["commit"], latest);
        assert!(status.get("job_id").is_none());
        // Reopening the database reads the indexed record without a live job registry.
        let mut restarted = s.clone();
        restarted.db = kaien_state::StateStore::open(s.config.data_dir.join("test.db"))?;
        restarted.projects = Default::default();
        assert_eq!(deferred(&restarted, "demo")?.unwrap().commit, latest);
        let open = "2026-12-21T09:00:00Z".parse()?;
        // A newer branch tip is used on admission, never an old pending SHA.
        let candidate = "e".repeat(40);
        let _prevent_remote_fetch = restarted.projects.planning.try_acquire_many(2)?;
        admit_at(
            &restarted,
            "demo",
            &policy,
            actor(candidate.clone()),
            Some(open),
        )?;
        let pending = deferred(&restarted, "demo")?.unwrap();
        assert_eq!(pending.commit, candidate);
        assert!(restarted.projects.jobs.contains_key(&pending.job));
        // Missing or changed evidence must stop automatic admissions.
        fs::remove_file(deferred_path(&restarted, "demo"))?;
        assert!(deferred(&restarted, "demo").is_err());
        Ok(())
    }

    // Run on a disposable controller with the backup dependencies installed.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires backup scripts, root and KAIEN_BIN"]
    async fn encrypted_publication_round_trip() -> Result<()> {
        use std::process::Command;
        let h = fixture();
        let s = &h.state;
        let src = &s.config.git_sources["demo"];
        let id = register(s, true, true);
        let job = Uuid::new_v4();
        approval(s, "demo", src)?;
        record(s, "demo", id, &"c".repeat(40), job)?;
        control(
            s,
            "demo",
            &Actor::Cli,
            Some(Control::Pause {
                expected_deployment: id,
            }),
        )?;
        let generation = gate(s, "demo")?.unwrap().generation;

        let root = &s.config.data_dir;
        let staged = root.join("restored");
        let gpg = tempfile::tempdir_in("/tmp")?;
        fs::set_permissions(gpg.path(), fs::Permissions::from_mode(0o700))?;
        let config = include_str!("../../../../../../kaien.example.toml").replace(
            "a_very_long_random_hex_string_generate_me",
            &s.config.encryption_key,
        );
        fs::write(root.join("kaien.toml"), config)?;
        // The API harness uses test.db. Take a consistent live copy under the
        // installed name, including any WAL pages.
        ensure!(Command::new("sqlite3")
            .current_dir(root)
            .args(["test.db", ".backup kaien.db"])
            .status()?
            .success());
        let scripts = std::env::var_os("KAIEN_TEST_SCRIPTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts"));
        let run = |script: &str| {
            let mut cmd = Command::new("bash");
            cmd.arg(scripts.join(script))
                .current_dir(root)
                .env("GNUPGHOME", gpg.path())
                .env("KAIEN_ETC", root)
                .env("KAIEN_VAR", root)
                .env("KAIEN_BACKUP_DIR", root.join("archives"))
                .env("KAIEN_BACKUP_PASSPHRASE_FILE", root.join("passphrase"))
                .env_remove("KAIEN_BACKUP_REMOTE");
            cmd
        };
        ensure!(run("kaien-backup.sh").status()?.success(), "backup failed");
        ensure!(
            run("kaien-restore-drill.sh")
                .arg("--extract-to")
                .arg(&staged)
                .status()?
                .success(),
            "restore failed"
        );
        let mut restored = s.clone();
        restored.projects = Default::default();
        std::sync::Arc::make_mut(&mut restored.config).data_dir = staged.join("var");
        restored.db = kaien_state::StateStore::open(staged.join("var/kaien.db"))?;
        for file in [path(&restored, "demo"), control_path(&restored, "demo")] {
            assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(file.parent().unwrap())?.permissions().mode() & 0o777,
                0o700
            );
        }
        assert_eq!(
            control(&restored, "demo", &Actor::Cli, None)?["state"],
            "paused"
        );
        assert_eq!(gate(&restored, "demo")?.unwrap().generation, generation);
        assert_eq!(last(&restored, "demo")?.unwrap().job, job);
        assert!(approval(&restored, "demo", src).is_err());
        check_once(&restored, "demo", src).await?;
        assert!(restored.projects.jobs.is_empty());
        assert_eq!(
            control(
                &restored,
                "demo",
                &Actor::Cli,
                Some(Control::Resume {
                    expected_deployment: id
                })
            )?["state"],
            "awaiting_approval"
        );
        assert!(approval(&restored, "demo", src).is_err());
        assert_eq!(control(s, "demo", &Actor::Cli, None)?["state"], "paused");
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deleted_alias_requires_operator_and_exact_unbound_generation() {
        let h = fixture();
        let s = &h.state;
        let src = &s.config.git_sources["demo"];
        let id = register(s, true, true);
        let cli = |input| control(s, "demo", &Actor::Cli, input);
        let pause = |id: Uuid| {
            Some(
                serde_json::from_value(json!({"action":"pause","expected_deployment":id})).unwrap(),
            )
        };
        cli(pause(id)).unwrap();
        let delete = || {
            s.db.delete_app(s.db.get_app_by_name("demo").unwrap().unwrap().id)
                .unwrap()
        };
        delete();
        let report = cli(None).unwrap();
        assert_eq!(report["state"], "paused_unbound");
        let generation: Uuid = serde_json::from_value(report["generation"].clone()).unwrap();
        let reset = |expected: Uuid| {
            Some(
                serde_json::from_value(
                    json!({"action":"reset_unbound","expected_generation":expected}),
                )
                .unwrap(),
            )
        };
        assert!(serde_json::from_value::<Control>(json!({"action":"reset_unbound","expected_generation":generation,"expected_deployment":id})).is_err());
        assert!(cli(pause(id)).is_err());
        assert!(cli(reset(Uuid::new_v4())).is_err());
        assert!(control(s, "demo", &Actor::Push("fake".into()), reset(generation)).is_err());
        s.projects.pushes.insert("demo".into(), Uuid::new_v4());
        assert!(cli(reset(generation)).is_err());
        s.projects.pushes.remove("demo");
        let replacement = register(s, true, true);
        assert!(cli(reset(generation)).is_err());
        // Simulate a registration winning the race after the handler lookup.
        assert!(save_gate(s, "demo", false, Some(generation)).is_err());
        assert_eq!(cli(None).unwrap()["deployment_id"], json!(replacement));
        assert!(approval(s, "demo", src).is_err());
        delete();
        assert_eq!(
            cli(reset(generation)).unwrap()["state"],
            "awaiting_approval"
        );
        assert!(cli(reset(generation)).is_err());
        assert_ne!(
            effective_hash(s, "demo", src).unwrap(),
            policy_hash(src).unwrap()
        );
        assert_eq!(
            effective_hash(s, "other", src).unwrap(),
            policy_hash(src).unwrap()
        );
        let next = register(s, true, true);
        assert!(approval(s, "demo", src).is_err());
        cli(pause(next)).unwrap();
        delete();
        assert!(cli(reset(generation)).is_err());
        assert_eq!(cli(None).unwrap()["state"], "paused_unbound");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pre_upgrade_pause_is_pinned_before_reuse() -> Result<()> {
        let h = fixture();
        let s = &h.state;
        register(s, true, true);
        let file = control_path(s, "demo");
        fs::create_dir(file.parent().unwrap())?;
        fs::write(
            &file,
            serde_json::to_vec(&Gate {
                paused: true,
                generation: Uuid::new_v4(),
            })?,
        )?;
        assert_eq!(control(s, "demo", &Actor::Cli, None)?["state"], "paused");
        fs::remove_file(file)?;
        assert!(approval(s, "demo", &s.config.git_sources["demo"]).is_err());
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn missing_publication_records_do_not_restore_legacy_consent() {
        let h = fixture();
        let s = &h.state;
        let id = register(s, true, true);
        let src = &s.config.git_sources["demo"];
        record(s, "demo", id, &"a".repeat(40), Uuid::new_v4()).unwrap();
        fs::remove_file(path(s, "demo")).unwrap();
        assert!(last(s, "demo").is_err());
        let pause =
            serde_json::from_value(json!({"action":"pause","expected_deployment":id})).unwrap();
        control(s, "demo", &Actor::Cli, Some(pause)).unwrap();
        let file = control_path(s, "demo");
        let mut changed: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        changed["paused"] = json!(false);
        fs::write(&file, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(gate(s, "demo").is_err());
        fs::remove_file(file).unwrap();
        assert!(approval(s, "demo", src).is_err());
        assert!(effective_hash(s, "demo", src).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn unsigned_unapproved_or_repointed_sources_never_arm() {
        for (signed, enabled) in [(false, true), (true, false)] {
            let h = fixture();
            let state = &h.state;
            let src = &state.config.git_sources["demo"];
            check_once(state, "demo", src).await.unwrap();
            assert!(state.db.get_app_by_name("demo").unwrap().is_none());
            register(state, signed, enabled);
            check_once(state, "demo", src).await.unwrap();
            assert_eq!(
                status(state, "demo", src, &Actor::Cli)["state"],
                "awaiting_approval"
            );
            assert!(state.projects.jobs.is_empty());
        }
        let h = fixture();
        register(&h.state, true, true);
        let mut other = h.state.config.git_sources["demo"].clone();
        other.subdirectory = "other".into();
        assert!(approval(&h.state, "demo", &other).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn status_separates_serving_and_candidate_and_never_grants_operator_jobs() {
        let h = fixture();
        let state = &h.state;
        let baseline = register(state, true, true);
        let src = &state.config.git_sources["demo"];
        assert_eq!(status(state, "demo", src, &Actor::Cli)["state"], "watching");
        let commit = "c".repeat(40);
        let job = Uuid::new_v4();
        let owner = Actor::Publication {
            baseline,
            commit: commit.clone(),
            job,
        };
        let agent = Actor::Agent(AgentKey {
            id: "agent".into(),
            name: "test".into(),
            created_at: String::new(),
            token_hash: "test".into(),
            capabilities: vec![Capability::DeployProject],
        });
        assert_eq!(
            owner.trigger(),
            DeployTrigger::DengelPublication {
                commit: commit.clone()
            }
        );
        state.projects.pushes.insert("demo".into(), job);
        state.projects.jobs.insert(
            job,
            Job {
                owner,
                value: json!({"status":"running"}),
            },
        );
        let view = status(state, "demo", src, &agent);
        assert!(view.get("job_id").is_none());
        assert_eq!(view["state"], "deploying");
        assert_eq!(view["commit"], commit);
        assert_eq!(view["serving_commit"], "b".repeat(40));
        assert_eq!(view["receipt_id"], json!(baseline));
        assert_eq!(
            status(state, "demo", src, &Actor::Cli)["job_id"],
            json!(job)
        );
        assert!(super::super::status(state, &agent, job).is_err());
        assert!(super::super::status(state, &Actor::Cli, job).is_ok());
        record(state, "demo", baseline, &commit, job).unwrap();
        state.projects.pushes.remove("demo");
        state.projects.jobs.clear();
        let resumed = status(state, "demo", src, &agent);
        assert_eq!(resumed["state"], "review_required");
        assert_eq!(resumed["serving_commit"], "b".repeat(40));
        record_skip(state, "demo", baseline, &commit, job).unwrap();
        let skipped = status(state, "demo", src, &agent);
        assert_eq!(skipped["state"], "unchanged");
        assert_eq!(skipped["serving_commit"], "b".repeat(40));
        let prior = last(state, "demo").unwrap();
        let served = json!("b".repeat(40));
        assert!(!needs_update(baseline, &served, &commit, prior.as_ref()));
        assert!(!needs_update(
            baseline,
            &served,
            &"b".repeat(40),
            prior.as_ref()
        ));
        assert!(needs_update(
            baseline,
            &served,
            &"d".repeat(40),
            prior.as_ref()
        ));
        assert!(needs_update(
            Uuid::new_v4(),
            &served,
            &commit,
            prior.as_ref()
        ));
        fs::write(path(state, "demo"), "incomplete").unwrap();
        assert!(last(state, "demo").is_err());
        assert_eq!(
            status(state, "demo", src, &Actor::Cli)["state"],
            "unavailable"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pause_drains_queued_work_survives_reload_and_revokes_prior_approval() {
        let h = fixture();
        let s = &h.state;
        let name = "demo";
        let src = &s.config.git_sources[name];
        let id = register(s, true, true);
        let old = approval(s, name, src).unwrap().1;
        let pause = |expected_deployment| {
            Some(Control::Pause {
                expected_deployment,
            })
        };
        let resume = |expected_deployment| {
            Some(Control::Resume {
                expected_deployment,
            })
        };
        let cli = |input| control(s, name, &Actor::Cli, input);
        assert!(cli(pause(Uuid::new_v4())).is_err());
        assert!(control(s, name, &Actor::Push("fake".into()), pause(id)).is_err());
        assert_eq!(cli(None).unwrap()["state"], "watching");
        s.projects.pushes.insert(name.into(), Uuid::new_v4());
        assert_eq!(cli(pause(id)).unwrap()["state"], "draining");
        assert!(cli(resume(id)).is_err());
        assert_eq!(
            sources(s, &Actor::Cli).unwrap()["sources"][0]["git"]["auto_deploy"],
            true
        );
        s.projects.pushes.remove(name);
        assert_eq!(cli(None).unwrap()["state"], "paused");
        let projected = &sources(s, &Actor::Cli).unwrap()["sources"][0];
        assert_eq!(projected["git"]["auto_deploy"], false);
        assert!(projected.get("publication").is_none());
        let mut reboot = s.clone();
        reboot.projects = Default::default();
        assert_eq!(
            control(&reboot, name, &Actor::Cli, None).unwrap()["state"],
            "paused"
        );
        assert!(approval(s, name, src).is_err());
        assert!(check_once(s, name, src).await.is_ok());
        let actor = Actor::Publication {
            baseline: id,
            commit: "c".repeat(40),
            job: Uuid::new_v4(),
        };
        assert!(admit(s, name, &old, actor.clone()).is_err());
        assert!(cli(resume(Uuid::new_v4())).is_err());
        assert_eq!(cli(resume(id)).unwrap()["state"], "awaiting_approval");
        assert!(admit(s, name, &old, actor).is_err());
        assert!(s.projects.jobs.is_empty());
        assert_ne!(
            old["git"]["policy_hash"],
            effective_hash(s, name, src).unwrap()
        );
        assert!(approval(s, name, src).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn idle_queue_does_not_hide_an_active_app_writer() {
        let h = fixture();
        let s = &h.state;
        let id = register(s, true, true);
        let app = serde_json::from_value(lookup(s, "demo").unwrap()["app_id"].clone()).unwrap();
        let writer = kaien_orchestrator::deploy::lock_app(app).await;
        let change = |action| control(s, "demo", &Actor::Cli, Some(action));
        let report = change(Control::Pause {
            expected_deployment: id,
        })
        .unwrap();
        assert_eq!(report["state"], "draining");
        assert_eq!(report["drained"], false);
        assert!(change(Control::Resume {
            expected_deployment: id
        })
        .is_err());
        drop(writer);
        let mut stale = lookup(s, "demo").unwrap();
        stale["deployment_id"] = json!(Uuid::new_v4());
        assert!(!drained(s, "demo", &stale).unwrap());
        let report = control(s, "demo", &Actor::Cli, None).unwrap();
        assert_eq!(report["state"], "paused");
        assert_eq!(report["drained"], true);
        assert_eq!(
            change(Control::Resume {
                expected_deployment: id
            })
            .unwrap()["state"],
            "awaiting_approval"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pause_is_per_alias_and_corrupt_state_never_enables_publication() {
        let h = fixture();
        let s = &h.state;
        let id = register(s, true, true);
        let src = &s.config.git_sources["demo"];
        assert_eq!(
            effective_hash(s, "demo", src).unwrap(),
            policy_hash(src).unwrap()
        );
        control(
            s,
            "demo",
            &Actor::Cli,
            Some(Control::Pause {
                expected_deployment: id,
            }),
        )
        .unwrap();
        assert_eq!(
            effective_hash(s, "other", src).unwrap(),
            policy_hash(src).unwrap()
        );
        fs::write(control_path(s, "demo"), b"invalid").unwrap();
        assert!(approval(s, "demo", src).is_err());
        assert!(control(s, "demo", &Actor::Cli, None).is_err());
        let item = &sources(s, &Actor::Cli).unwrap()["sources"][0];
        assert_eq!(item["publication"]["state"], "unavailable");
        assert_eq!(item["git"]["auto_deploy"], true);
        assert!(item.get("recovery").is_none());
    }
}
