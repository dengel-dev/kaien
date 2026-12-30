//! Authenticated Git pushes can repeat an approved release. They cannot
//! register a project, change its policy or supply deployment parameters.
use super::*;
use axum::http::HeaderMap;
use hmac::{Hmac, Mac};
use kaien_state::models::GitSource;

pub(super) fn secret(src: &GitSource) -> Result<String> {
    let file = src
        .webhook_secret_file
        .as_deref()
        .context("Configure a project webhook secret")?;
    let key = kaien_build::private_input(file).context("Cannot load the project webhook secret")?;
    ensure!(key.len() >= 32, "Use at least 32 bytes of webhook secret");
    Ok(key)
}

#[derive(Deserialize)]
struct Event {
    r#ref: String,
    after: String,
    #[serde(default)]
    deleted: bool,
}

fn authenticate(src: &GitSource, headers: &HeaderMap, bytes: &[u8]) -> Result<Event> {
    ensure!(
        src.auto_deploy
            && !git_project::is_dengel(&src.repository)
            && headers.get("x-github-event").is_some_and(|v| v == "push"),
        "Push disabled"
    );
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("sha256="))
        .context("Missing signature")?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret(src)?.as_bytes())?;
    mac.update(bytes);
    mac.verify_slice(&hex::decode(signature)?)?;
    let event: Event = serde_json::from_slice(bytes)?;
    ensure!(
        !event.deleted
            && event.r#ref == format!("refs/heads/{}", src.branch)
            && event.after.len() == 40
            && event
                .after
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && !event.after.bytes().all(|b| b == b'0'),
        "Not an eligible branch update"
    );
    Ok(event)
}

pub(super) fn approved(state: &AppState, name: &str, current: &Value) -> Result<Value> {
    let app: Uuid = serde_json::from_value(current["app_id"].clone())?;
    let id: Uuid = serde_json::from_value(current["deployment_id"].clone())?;
    let receipt = state
        .db
        .get_receipt(app, id)?
        .context("No signed release")?;
    ensure!(
        apps::verify_app_receipt(state, app, id)?.is_some_and(|r| r["verified"] == true)
            && receipt.app_name == name
            && current["domain"] == receipt.domain,
        "Unverified project"
    );
    let source = receipt
        .source
        .as_deref()
        .and_then(|s| s.strip_prefix("project:git:"))
        .context("Manual Git approval required")?;
    let policy: Value = serde_json::from_str(source)?;
    ensure!(
        policy["source"] == name
            && policy["git"]["auto_deploy"] == true
            && receipt.commit.is_some()
            && policy["git"]["commit"] == json!(receipt.commit),
        "Source not authorized"
    );
    Ok(policy)
}

pub(super) fn check_policy(state: &AppState, plan: &Value, current: &Value) -> Result<()> {
    let name = plan["name"].as_str().context("Missing name")?;
    let previous = approved(state, name, current).context("Review the current release manually")?;
    compare(&previous, plan)
}
fn compare(previous: &Value, plan: &Value) -> Result<()> {
    ensure!(
        previous["git"]["commit"] != plan["git"]["commit"],
        "Already deployed"
    );
    for key in [
        "score_hash",
        "policy_hash",
        "branch",
        "repository",
        "subdirectory",
    ] {
        ensure!(
            previous["git"][key] == plan["git"][key],
            "Git policy or Score changed. Review manually"
        );
    }
    for key in [
        "source",
        "builder",
        "health_path",
        "port",
        "services",
        "approvals",
    ] {
        ensure!(
            previous[key] == plan[key],
            "Release settings changed. Review manually"
        );
    }
    Ok(())
}

pub(super) fn independent(previous: &Value, plan: &Value) -> bool {
    let key = &previous["git"]["impact"]["sha256"];
    key.as_str().is_some_and(|s| s.len() == 64)
        && key == &plan["git"]["impact"]["sha256"]
        && previous["git"]["selected_tree"].is_string()
        && previous["git"]["selected_tree"] == plan["git"]["selected_tree"]
        && ["source_hash", "plan_hash"]
            .iter()
            .all(|k| previous[k].is_string() && previous[k] == plan[k])
}

fn repeat(name: String, policy: &Value) -> Result<Request> {
    let mut req = Request {
        source: Some(name),
        builder: serde_json::from_value(policy["builder"].clone())?,
        port: serde_json::from_value(policy["port"].clone())?,
        health_path: serde_json::from_value(policy["health_path"].clone())?,
        ..Default::default()
    };
    for (name, version) in policy["approvals"]
        .as_object()
        .context("Missing approvals")?
    {
        match version.as_str() {
            Some(v) => req.provision.push(format!("{name}={v}")),
            None => req.bind.push(name.clone()),
        }
    }
    Ok(req)
}

pub async fn receive(
    State(state): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let Some(src) = state.config.git_sources.get(&name) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(event) = authenticate(src, &headers, &body) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if src.deployment_windows.is_some() {
        return match scheduled_push::accept(&state, &name, src, &event.after) {
            Ok(Some(value)) => (StatusCode::ACCEPTED, Json(value)).into_response(),
            Ok(None) => StatusCode::NO_CONTENT.into_response(),
            Err(status) => status.into_response(),
        };
    }
    let Ok(policy) = lookup(&state, &name).and_then(|current| approved(&state, &name, &current))
    else {
        return (
            StatusCode::CONFLICT,
            "Deploy this Git source manually first",
        )
            .into_response();
    };
    if policy["git"]["commit"] == event.after {
        return StatusCode::NO_CONTENT.into_response();
    }
    match enqueue(&state, name, &policy, Actor::Push(event.after)) {
        Ok(value) => (StatusCode::ACCEPTED, Json(value)).into_response(),
        Err(status) => status.into_response(),
    }
}

/// Both authenticated pushes and observed publications must repeat a signed
/// baseline through the same review, queue, concurrency and promotion checks.
pub(super) fn enqueue(
    state: &AppState,
    name: String,
    policy: &Value,
    actor: Actor,
) -> Result<Value, StatusCode> {
    let request = repeat(name.clone(), policy).map_err(|_| StatusCode::CONFLICT)?;
    let reg = &state.projects;
    let id = match &actor {
        Actor::Push(_) => Uuid::new_v4(),
        Actor::Publication { job, .. } | Actor::ScheduledPush { job, .. } => *job,
        _ => return Err(StatusCode::FORBIDDEN),
    };
    // Deduplicate simultaneous deliveries. A distinct push while busy must be
    // retried. Never return a successful acknowledgement for a dropped push.
    match reg.pushes.entry(name.clone()) {
        dashmap::mapref::entry::Entry::Occupied(e) => {
            let existing = *e.get();
            if reg
                .jobs
                .get(&existing)
                .is_some_and(|j| j.owner.same(&actor))
            {
                return Ok(json!({"job_id":existing}));
            }
            return Err(StatusCode::CONFLICT);
        }
        dashmap::mapref::entry::Entry::Vacant(e) => {
            // A retry consumes no new job capacity. Apply backpressure only
            // after checking whether this delivery is already admitted.
            if reg.jobs.len() >= 1024 {
                return Err(StatusCode::SERVICE_UNAVAILABLE);
            }
            e.insert(id);
        }
    }
    let job_state = state.clone();
    let owner = actor.clone();
    let future = async move {
        let review = plan(&job_state, &owner, request).await?;
        if review["skipped"] == true {
            return Ok(review);
        }
        let plan_id =
            serde_json::from_value(review["plan_id"].clone()).context("Manual review required")?;
        let saved = take(
            &job_state,
            &owner,
            Approval {
                plan_id,
                confirm: true,
            },
        )?;
        let _slot = job_state.projects.running.clone().acquire_owned().await?;
        ensure!(saved.created.elapsed() < TTL, "Plan expired");
        saved.run(&job_state, &owner, id).await
    };
    Ok(start_job(state, &actor, id, Some(name), future))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_push_returns_its_job_even_when_the_queue_is_full() {
        let harness = crate::test_support::TestHarness::new();
        let state = &harness.state;
        let commit = "a".repeat(40);
        let existing = Uuid::new_v4();
        state.projects.pushes.insert("demo".into(), existing);
        state.projects.jobs.insert(
            existing,
            Job {
                owner: Actor::Push(commit.clone()),
                value: json!({"job_id":existing,"status":"running"}),
            },
        );
        for _ in 1..1024 {
            state.projects.jobs.insert(
                Uuid::new_v4(),
                Job {
                    owner: Actor::Cli,
                    value: Value::Null,
                },
            );
        }
        let policy =
            json!({"builder":"railpack","port":8080,"health_path":"/ready","approvals":{}});
        let duplicate = enqueue(state, "demo".into(), &policy, Actor::Push(commit)).unwrap();
        assert_eq!(duplicate["job_id"], json!(existing));
        assert_eq!(state.projects.jobs.len(), 1024);
        assert_eq!(
            enqueue(state, "demo".into(), &policy, Actor::Push("b".repeat(40))),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            enqueue(state, "other".into(), &policy, Actor::Push("c".repeat(40))),
            Err(StatusCode::SERVICE_UNAVAILABLE)
        );
        assert!(!state.projects.pushes.contains_key("other"));
    }

    #[test]
    fn skipping_requires_all_signed_fingerprints() {
        let a = json!({"git":{"impact":{"sha256":"a".repeat(64)},"selected_tree":"t"},"source_hash":"s","plan_hash":"p"});
        assert!(independent(&a, &a));
        for key in ["git", "source_hash", "plan_hash"] {
            let mut b = a.clone();
            b[key] = Value::Null;
            assert!(!independent(&a, &b));
            assert!(!independent(&b, &b));
        }
    }

    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_a_signed_push_to_the_configured_branch_is_eligible() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("key");
        let key = Uuid::new_v4().simple().to_string();
        std::fs::write(&path, &key).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut src = git_project::github("owner/repo", None, None).unwrap();
        src.webhook_secret_file = Some(path.clone());
        let signed = |branch: &str, sha: &str| {
            let bytes = serde_json::to_vec(&json!({"ref":branch,"after":sha})).unwrap();
            let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
            mac.update(&bytes);
            let mut headers = HeaderMap::new();
            headers.insert("x-github-event", "push".parse().unwrap());
            headers.insert(
                "x-hub-signature-256",
                format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
                    .parse()
                    .unwrap(),
            );
            (headers, bytes)
        };
        let sha = "a".repeat(40);
        let (headers, bytes) = signed("refs/heads/main", &sha);
        assert!(authenticate(&src, &headers, &bytes).is_err());
        src.auto_deploy = true;
        assert_eq!(authenticate(&src, &headers, &bytes).unwrap().after, sha);
        assert!(authenticate(&src, &headers, &[bytes.clone(), vec![b' ']].concat()).is_err());
        for (h, b) in [
            signed("refs/heads/other", &sha),
            signed("refs/tags/main", &sha),
            signed("refs/heads/main", &"0".repeat(40)),
        ] {
            assert!(authenticate(&src, &h, &b).is_err());
        }
        let mut published = src.clone();
        published.repository = "https://git.dengel.dev/demo/app.git".into();
        assert!(authenticate(&published, &headers, &bytes).is_err());
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(authenticate(&src, &headers, &bytes).is_err());
    }

    #[test]
    fn only_repeat_reviewed_settings() {
        let previous = json!({"git":{"repository":"local","policy_hash":"same","branch":"main","subdirectory":"site","commit":"a"},
          "source":"demo","builder":"railpack","port":8080,"health_path":"/ready","services":[],"approvals":{"db":null,"cache":"8.0.2"}});
        let request = repeat("demo".into(), &previous).unwrap();
        assert_eq!(request.provision, ["cache=8.0.2"]);
        assert_eq!(request.bind, ["db"]);
        assert!(compare(&previous, &previous).is_err());
        let mut next = previous.clone();
        next["git"]["commit"] = json!("b");
        next["git"]["tree"] = json!("updated");
        compare(&previous, &next).unwrap();
        for field in [
            "policy_hash",
            "subdirectory",
            "branch",
            "repository",
            "score_hash",
        ] {
            let mut changed = next.clone();
            changed["git"][field] = json!("changed");
            assert!(compare(&previous, &changed).is_err());
        }
        next["approvals"] = json!({});
        assert!(compare(&previous, &next).is_err());
    }
}
