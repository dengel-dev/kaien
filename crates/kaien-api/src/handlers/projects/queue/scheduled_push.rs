//! Durable authenticated push admission. Delivery order is not branch order:
//! retain signed candidates and only admit the actual configured branch tip.
use super::*;
use chrono::{DateTime, Utc};
use kaien_state::models::GitSource;
use std::{collections::BTreeMap, path::PathBuf};

const MAX_CANDIDATES: usize = 32;

#[derive(Clone, Debug, serde::Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Pending {
    baseline: Uuid,
    candidates: BTreeMap<String, Uuid>,
}

pub(super) fn enabled(src: &GitSource) -> bool {
    src.auto_deploy
        && !git_project::is_dengel(&src.repository)
        && src.webhook_secret_file.is_some()
        && src.deployment_windows.is_some()
}

fn path(state: &AppState, name: &str) -> PathBuf {
    publication::path(state, &format!("\0scheduled-push:{name}"))
}

fn read(state: &AppState, name: &str) -> Result<Option<Pending>> {
    let pending: Option<Pending> = publication::read_record(state, path(state, name))?;
    if let Some(record) = &pending {
        ensure!(
            record.candidates.len() <= MAX_CANDIDATES
                && record.candidates.keys().all(|sha| sha.len() == 40
                    && sha
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    && sha.bytes().any(|b| b != b'0')),
            "Invalid scheduled push record"
        );
    }
    Ok(pending)
}

fn save(state: &AppState, name: &str, pending: &Pending) -> Result<()> {
    publication::write_record(state, path(state, name), pending, None)
}

fn approval(state: &AppState, name: &str, src: &GitSource) -> Result<(Uuid, Value)> {
    ensure!(
        enabled(src) && !state.config.project_sources.contains_key(name),
        "Not a scheduled push source"
    );
    let metadata = git_project::metadata(src)?;
    // Check that the webhook credential is still available before admitting a saved event.
    push::secret(src)?;
    let current = lookup(state, name)?;
    let policy = push::approved(state, name, &current)?;
    ensure!(
        policy["git"]["policy_hash"] == policy_hash(src)?
            && policy["git"]["repository"] == metadata["repository"],
        "Source changed. Review manually"
    );
    Ok((
        serde_json::from_value(current["deployment_id"].clone())?,
        policy,
    ))
}

// A successful scheduled deployment is explicitly linked to its prior
// signed baseline. Preserve events received while that job was running.
// A manual deployment, rollback, or unrelated baseline cannot rearm them.
fn rebound(pending: &Pending, baseline: Uuid, policy: &Value) -> Option<Pending> {
    if pending.baseline == baseline {
        return Some(pending.clone());
    }
    if policy["git"]["publication_from"] != json!(pending.baseline) {
        return None;
    }
    let mut pending = pending.clone();
    pending.baseline = baseline;
    if let Some(served) = policy["git"]["commit"].as_str() {
        pending.candidates.remove(served);
    }
    Some(pending)
}

pub(super) fn accept(
    state: &AppState,
    name: &str,
    src: &GitSource,
    commit: &str,
) -> Result<Option<Value>, StatusCode> {
    let _guard = state.projects.admission.entry(name.to_owned()).or_default();
    let (baseline, policy) = approval(state, name, src).map_err(|_| StatusCode::CONFLICT)?;
    let prior = read(state, name).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    if policy["git"]["commit"] == commit {
        return Ok(None);
    }
    if let Some(id) = state.projects.pushes.get(name).map(|id| *id) {
        if let Some(job) = state.projects.jobs.get(&id) {
            if matches!(&job.owner, Actor::ScheduledPush { baseline: owner, commit: active, .. } if *owner == baseline && active == commit)
            {
                return Ok(Some(json!({"job_id":id,"status":job.value["status"]})));
            }
        }
    }
    if let Some(attempt) =
        publication::last(state, name).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    {
        if attempt.baseline == baseline && attempt.commit == commit {
            return Ok(Some(
                json!({"job_id":attempt.job,"status":if attempt.independent { "unchanged" } else { "review_required" }}),
            ));
        }
    }
    let mut pending = prior
        .as_ref()
        .and_then(|value| rebound(value, baseline, &policy))
        .unwrap_or(Pending {
            baseline,
            candidates: BTreeMap::new(),
        });
    if let Some(job) = pending.candidates.get(commit) {
        return Ok(Some(json!({"job_id":job,"status":"deferred"})));
    }
    if pending.candidates.len() >= MAX_CANDIDATES {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let job = Uuid::new_v4();
    pending.candidates.insert(commit.into(), job);
    save(state, name, &pending).map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok(Some(json!({"job_id":job,"status":"deferred"})))
}

pub(super) async fn check_once(state: &AppState, name: &str, src: &GitSource) -> Result<()> {
    if state.projects.pushes.contains_key(name) || !src.window_open(Utc::now())? {
        return Ok(());
    }
    let (policy, snapshot) = {
        let _guard = state.projects.admission.entry(name.to_owned()).or_default();
        let Ok((baseline, policy)) = approval(state, name, src) else {
            return Ok(());
        };
        let Some(prior) = read(state, name)? else {
            return Ok(());
        };
        let Some(snapshot) = rebound(&prior, baseline, &policy) else {
            return Ok(());
        };
        if snapshot.candidates.is_empty() {
            return Ok(());
        }
        (policy, snapshot)
    };
    let tip = match git_project::branch_tip(src.clone()).await {
        Ok(tip) => {
            state.projects.unavailable.remove(name);
            tip
        }
        Err(error) => {
            state
                .projects
                .unavailable
                .insert(name.into(), snapshot.baseline);
            return Err(error);
        }
    };
    admit(state, name, &policy, &snapshot, &tip, None)
}

fn admit(
    state: &AppState,
    name: &str,
    policy: &Value,
    snapshot: &Pending,
    tip: &str,
    now: Option<DateTime<Utc>>,
) -> Result<()> {
    let _guard = state.projects.admission.entry(name.to_owned()).or_default();
    let src = state
        .config
        .git_sources
        .get(name)
        .context("Unknown source")?;
    let baseline = snapshot.baseline;
    let (id, latest) = approval(state, name, src)?;
    ensure!(
        id == baseline && latest == *policy,
        "Push approval changed during branch observation"
    );
    if state.projects.pushes.contains_key(name) || !src.window_open(now.unwrap_or_else(Utc::now))? {
        return Ok(());
    }
    let Some(prior) = read(state, name)? else {
        return Ok(());
    };
    let Some(mut pending) = rebound(&prior, baseline, policy) else {
        return Ok(());
    };
    let attempt = publication::last(state, name)?;
    let candidate = pending.candidates.get(tip).copied();
    if let Some(job) = candidate.filter(|_| {
        publication::needs_update(baseline, &policy["git"]["commit"], tip, attempt.as_ref())
    }) {
        // Drop candidates superseded by this observed tip, but preserve pushes
        // that arrived while the branch fetch was running. Retain the selected
        // candidate until the existing attempt record or new receipt consumes it.
        pending
            .candidates
            .retain(|sha, job| sha == tip || snapshot.candidates.get(sha) != Some(job));
        save(state, name, &pending)?;
        if !src.window_open(now.unwrap_or_else(Utc::now))? {
            return Ok(());
        }
        let actor = Actor::ScheduledPush {
            baseline,
            commit: tip.into(),
            job,
        };
        push::enqueue(state, name.into(), policy, actor)
            .map_err(|_| anyhow::anyhow!("Deployment queue busy"))?;
        tracing::info!(source=name,%job,commit=tip,"Queued authenticated Git push");
    } else {
        // The observed branch has moved beyond the saved candidates, or the
        // current revision was already served/attempted. Retire only events
        // from the pre-fetch snapshot. An unnotified tip cannot authorize work,
        // and a later ref change needs a fresh authenticated event.
        pending
            .candidates
            .retain(|sha, job| snapshot.candidates.get(sha) != Some(job));
        if pending != prior {
            save(state, name, &pending)?;
        }
    }
    Ok(())
}

pub(super) fn status(state: &AppState, name: &str, src: &GitSource, actor: &Actor) -> Value {
    let _guard = state.projects.admission.entry(name.to_owned()).or_default();
    let Ok((baseline, policy)) = approval(state, name, src) else {
        return json!({"state":"awaiting_approval"});
    };
    let mut report = json!({"state":"waiting_for_push","provider":"github","serving_commit":policy["git"]["commit"],"receipt_id":baseline});
    if let Some(id) = state.projects.pushes.get(name).map(|id| *id) {
        if let Some(job) = state.projects.jobs.get(&id) {
            if let Actor::ScheduledPush { commit, .. } = &job.owner {
                report["state"] = json!("deploying");
                report["commit"] = json!(commit);
                if matches!(actor, Actor::Cli | Actor::Session(_)) {
                    report["job_id"] = json!(id);
                }
                return report;
            }
        }
    }
    let (Ok(pending), Ok(attempt)) = (read(state, name), publication::last(state, name)) else {
        return json!({"state":"unavailable"});
    };
    if let Some(mut pending) = pending.as_ref().and_then(|p| rebound(p, baseline, &policy)) {
        pending.candidates.retain(|sha, _| {
            publication::needs_update(baseline, &policy["git"]["commit"], sha, attempt.as_ref())
        });
        if !pending.candidates.is_empty() {
            report["state"] = json!("deferred");
            report["pending_count"] = json!(pending.candidates.len());
            if pending.candidates.len() == 1 {
                report["commit"] = json!(pending.candidates.keys().next());
            }
            if let Ok(Some(next)) = src.next_window_open(Utc::now()) {
                report["next_window_at"] = json!(next);
            }
            if state
                .projects
                .unavailable
                .get(name)
                .is_some_and(|id| *id == baseline)
            {
                report["state"] = json!("unavailable");
            }
            return report;
        }
    }
    if let Some(attempt) = attempt.filter(|a| a.baseline == baseline) {
        report["state"] = json!(if attempt.independent {
            "unchanged"
        } else {
            "review_required"
        });
        report["commit"] = json!(attempt.commit);
        if matches!(actor, Actor::Cli | Actor::Session(_))
            && state.projects.jobs.contains_key(&attempt.job)
        {
            report["job_id"] = json!(attempt.job);
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestHarness;
    use axum::{body::Bytes, http::HeaderMap};
    use hmac::{Hmac, Mac};
    use std::{fs, os::unix::fs::PermissionsExt};

    const KEY: &str = "fixture-github-webhook-key-32-bytes";

    fn fixture() -> TestHarness {
        TestHarness::with_config(|config| {
            let key = config.data_dir.join("push-secret");
            fs::write(&key, KEY).unwrap();
            fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
            let mut src = git_project::direct("demo/site", Some("github"), None, None).unwrap();
            src.auto_deploy = true;
            src.webhook_secret_file = Some(key);
            src.deployment_windows = Some(vec![kaien_state::DeploymentWindow {
                days: vec![1],
                start: "09:00".into(),
                end: "17:00".into(),
            }]);
            config.git_sources.insert("demo".into(), src);
        })
    }

    async fn deliver(state: &AppState, commit: &str, key: &str) -> StatusCode {
        let event = serde_json::to_vec(&json!({"ref":"refs/heads/main","after":commit})).unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
        mac.update(&event);
        let mut headers = HeaderMap::new();
        headers.insert("x-github-event", "push".parse().unwrap());
        headers.insert(
            "x-hub-signature-256",
            format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
                .parse()
                .unwrap(),
        );
        push::receive(
            State(state.clone()),
            Path("demo".into()),
            headers,
            Bytes::from(event),
        )
        .await
        .status()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn authenticated_pushes_survive_restart_and_only_current_tip_is_admitted() -> Result<()> {
        let h = fixture();
        let s = &h.state;
        let src = &s.config.git_sources["demo"];
        let baseline = publication::tests::register(s, true, true);
        let (_, policy) = approval(s, "demo", src)?;
        let old = "c".repeat(40);
        let tip = "d".repeat(40);
        let unknown = "e".repeat(40);
        assert_eq!(
            deliver(s, &unknown, "wrong secret").await,
            StatusCode::UNAUTHORIZED
        );
        assert!(read(s, "demo")?.is_none());
        // GitHub can deliver an older event last.
        assert_eq!(deliver(s, &tip, KEY).await, StatusCode::ACCEPTED);
        assert_eq!(deliver(s, &old, KEY).await, StatusCode::ACCEPTED);
        let pending = read(s, "demo")?.unwrap();
        assert_eq!(pending.baseline, baseline);
        assert_eq!(deliver(s, &tip, KEY).await, StatusCode::ACCEPTED);
        assert_eq!(read(s, "demo")?.unwrap(), pending);
        assert!(s.projects.jobs.is_empty());
        let job = pending.candidates[&tip];
        s.projects.jobs.insert(
            job,
            Job {
                owner: Actor::ScheduledPush {
                    baseline,
                    commit: tip.clone(),
                    job,
                },
                value: json!({"job_id":job,"status":"running"}),
            },
        );
        s.projects.pushes.insert("demo".into(), job);
        let duplicate = accept(s, "demo", src, &tip).unwrap().unwrap();
        assert_eq!(duplicate["job_id"], json!(job));
        assert_eq!(duplicate["status"], "running");
        s.projects.pushes.remove("demo");
        s.projects.jobs.remove(&job);
        let closed = "2026-12-21T18:00:00Z".parse()?;
        let open = "2026-12-21T10:00:00Z".parse()?;
        admit(s, "demo", &policy, &pending, &tip, Some(closed))?;
        assert!(s.projects.jobs.is_empty());
        let mut restarted = s.clone();
        restarted.db = kaien_state::StateStore::open(s.config.data_dir.join("test.db"))?;
        restarted.projects = Default::default();
        assert_eq!(read(&restarted, "demo")?.unwrap(), pending);
        admit(&restarted, "demo", &policy, &pending, &unknown, Some(open))?;
        assert!(restarted.projects.jobs.is_empty());
        assert!(read(&restarted, "demo")?.unwrap().candidates.is_empty());
        // A new signed delivery is required after an unrelated tip supersedes prior events.
        assert_eq!(deliver(&restarted, &tip, KEY).await, StatusCode::ACCEPTED);
        assert_eq!(deliver(&restarted, &old, KEY).await, StatusCode::ACCEPTED);
        let pending = read(&restarted, "demo")?.unwrap();
        let job = pending.candidates[&tip];
        // A newer delivery received during the branch read must remain pending.
        assert_eq!(
            deliver(&restarted, &unknown, KEY).await,
            StatusCode::ACCEPTED
        );
        let _prevent_fetch = restarted.projects.planning.try_acquire_many(2)?;
        admit(&restarted, "demo", &policy, &pending, &tip, Some(open))?;
        assert!(restarted.projects.jobs.contains_key(&job));
        let deferred = read(&restarted, "demo")?.unwrap();
        assert_eq!(deferred.candidates.len(), 2);
        assert!(
            deferred.candidates.contains_key(&tip) && deferred.candidates.contains_key(&unknown)
        );
        assert!(!deferred.candidates.contains_key(&old));
        fs::remove_file(path(&restarted, "demo"))?;
        assert!(read(&restarted, "demo").is_err());
        assert_eq!(
            deliver(&restarted, &unknown, KEY).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        Ok(())
    }

    #[test]
    fn only_a_linked_automatic_baseline_can_carry_pending_pushes_forward() {
        let baseline = Uuid::new_v4();
        let next = Uuid::new_v4();
        let served = "c".repeat(40);
        let pending_sha = "d".repeat(40);
        let pending = Pending {
            baseline,
            candidates: BTreeMap::from([
                (served.clone(), Uuid::new_v4()),
                (pending_sha.clone(), Uuid::new_v4()),
            ]),
        };
        assert!(rebound(&pending, next, &json!({"git":{"commit":served}})).is_none());
        let carried = rebound(
            &pending,
            next,
            &json!({"git":{"commit":served,"publication_from":baseline}}),
        )
        .unwrap();
        assert_eq!(carried.baseline, next);
        assert_eq!(carried.candidates.len(), 1);
        assert!(carried.candidates.contains_key(&pending_sha));
    }
}
