//! Follow the published public branch without trusting incoming events.
//! Only a verified, currently serving alias receipt can authorize a repeat.
use super::*;
use futures_util::{stream, StreamExt};
use kaien_state::models::GitSource;
use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
};

pub(super) fn enabled(src: &GitSource) -> bool {
    src.auto_deploy && git_project::is_dengel(&src.repository)
}

// An attempt only suppresses repeats. It never grants authority. A fresh
// manual deployment creates a different baseline, so it can explicitly retry.
#[derive(serde::Serialize, Deserialize)]
struct Attempt {
    baseline: Uuid,
    commit: String,
    job: Uuid,
}

fn path(state: &AppState, name: &str) -> PathBuf {
    state
        .config
        .data_dir
        .join("publication-attempts")
        .join(format!("{:x}.json", Sha256::digest(name.as_bytes())))
}

fn last(state: &AppState, name: &str) -> Result<Option<Attempt>> {
    match fs::read(path(state, name)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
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
    let dst = path(state, name);
    let parent = dst
        .parent()
        .context("Missing publication state directory")?;
    fs::create_dir_all(parent)?;
    let tmp = dst.with_extension(job.to_string());
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = (|| -> Result<()> {
        file.write_all(&serde_json::to_vec(&Attempt {
            baseline,
            commit: commit.into(),
            job,
        })?)?;
        file.sync_all()?;
        fs::rename(&tmp, &dst)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result.context("Cannot persist publication attempt")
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
        policy["git"]["policy_hash"] == policy_hash(src)?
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
    if let Some(prev) = attempt {
        if prev.baseline == baseline {
            report["state"] = json!("review_required");
            report["commit"] = json!(prev.commit);
        }
        if operator
            && (prev.job == baseline || prev.baseline == baseline)
            && reg.jobs.contains_key(&prev.job)
        {
            report["job_id"] = json!(prev.job);
        }
    }
    if reg.unavailable.get(name).is_some_and(|id| *id == baseline) {
        report["state"] = json!("unavailable");
    }
    report
}

fn needs_update(baseline: Uuid, served: &Value, tip: &str, attempt: Option<&Attempt>) -> bool {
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
    if !needs_update(
        baseline,
        &policy["git"]["commit"],
        &tip,
        last(state, name)?.as_ref(),
    ) {
        return Ok(());
    }
    let job = Uuid::new_v4();
    let actor = Actor::Publication {
        baseline,
        commit: tip.clone(),
        job,
    };
    push::enqueue(state, name.to_owned(), &policy, actor)
        .map_err(|_| anyhow::anyhow!("Deployment queue busy"))?;
    tracing::info!(source=name,%job,commit=tip,"Queued published Dengel Git revision");
    Ok(())
}

pub async fn watch(state: AppState) {
    let names: Vec<_> = state
        .config
        .git_sources
        .iter()
        .filter(|(_, src)| enabled(src))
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
                    if let Err(err) = check_once(state, &name, src).await {
                        tracing::warn!(source = name, error = %err, "Dengel Git publication check deferred");
                    }
                }
            })
            .await;
    }
}

#[cfg(test)]
mod tests {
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

    fn register(state: &AppState, signed: bool, automatic: bool) -> Uuid {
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
        let source = workload::git_provenance(&json!({"source":"demo","git":{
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
}
