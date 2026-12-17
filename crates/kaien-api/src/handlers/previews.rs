//! Private staging is a separate, authenticated traffic target. No public
//! app, service binding or production deployment authority is inherited.
mod model;
mod runtime;
#[cfg(test)]
mod tests;
use super::projects::queue::Actor;
use crate::AppState;
use anyhow::{anyhow, bail, ensure, Context, Result};
use axum::{
    extract::{rejection::JsonRejection, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Extension, Json,
};
use chrono::Utc;
use kaien_build::git_project;
use kaien_state::{
    agents::Capability,
    models::{GitSource, PreviewSource},
    receipts::ReceiptSigner,
};
use model::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    List {},
    Create {
        source: String,
    },
    Prepare {
        source: String,
        expected_commit: String,
    },
    Inspect {
        id: Uuid,
    },
    Open {
        id: Uuid,
    },
    Verify {
        id: Uuid,
    },
    Request {
        id: Uuid,
    },
    Approve {
        id: Uuid,
        approval_id: String,
        confirm: bool,
    },
    Promote {
        id: Uuid,
        approval_id: String,
        confirm: bool,
    },
    Rollback {
        id: Uuid,
        expected_live: Uuid,
        confirm: bool,
    },
    Destroy {
        id: Uuid,
        confirm: bool,
    },
}

fn identity(actor: &Actor) -> Result<String> {
    Ok(match actor {
        Actor::Cli => "operator".into(),
        Actor::Session(hash) => format!("session:{}", hex::encode(&hash[..8])),
        Actor::Agent(a) => format!("agent:{}", a.id),
        _ => bail!("Preview access denied"),
    })
}
fn require(actor: &Actor, c: Capability) -> Result<()> {
    if let Actor::Agent(a) = actor {
        ensure!(a.can(c), "Requires the {} capability", c.as_str());
    }
    Ok(())
}
fn visible(p: &Item, a: &Actor) -> bool {
    match a {
        Actor::Agent(k) => {
            p.owner == format!("agent:{}", k.id)
                || k.can(Capability::PromotionApprove)
                || k.can(Capability::PromotionExecute)
        }
        Actor::Cli | Actor::Session(_) => true,
        _ => false,
    }
}
fn source(s: &AppState, name: &str) -> Result<(PreviewSource, GitSource, Value)> {
    ensure!(
        !name.is_empty()
            && name.len() <= 63
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && !s.config.git_sources.contains_key(name)
            && !s.config.project_sources.contains_key(name),
        "Choose a dedicated preview alias"
    );
    let cfg = s
        .config
        .preview_sources
        .get(name)
        .context("Unknown preview source")?
        .clone();
    ensure!(
        (60..=86400).contains(&cfg.ttl_seconds),
        "Preview TTL must be 60 to 86400 seconds"
    );
    let git = GitSource {
        impact: None,
        repository: cfg.repository.clone(),
        branch: cfg.branch.clone(),
        subdirectory: cfg.subdirectory.clone(),
        auto_deploy: false,
        token_file: None,
        env_file: None,
        webhook_secret_file: None,
    };
    let identity =
        git_project::metadata(&git).map_err(|_| anyhow!("Check preview source settings"))?;
    Ok((cfg, git, identity))
}

fn protected(p: &Item, t: &Target) -> bool {
    t.live == Some(p.id) || t.previous == Some(p.id) || t.pending == Some(p.id)
}
fn active(p: &Item, t: &Target) -> bool {
    p.status != "building" && !p.terminal() && (protected(p, t) || p.expires_at > Utc::now())
}
fn render(s: &AppState, a: &Actor, db: &Ledger) -> Value {
    let sources:Vec<_>=s.config.preview_sources.keys().filter_map(|name|{
        let (cfg,_,identity)=source(s,name).ok()?;
        Some(json!({"name":name,"repository":identity["repository"],"branch":cfg.branch,"preview_first":cfg.preview_first}))
    }).collect();
    let previews: Vec<_> = db
        .items
        .values()
        .filter(|p| visible(p, a) && active(p, &db.target(&p.source)))
        .map(|p| p.view(db))
        .collect();
    json!({"sources":sources,"previews":previews})
}
fn key(s: &AppState) -> Result<ReceiptSigner> {
    ReceiptSigner::load_or_create(&s.config.data_dir.join("receipt.key"))
        .map_err(|_| anyhow!("Cannot access controller receipt key"))
}

async fn stage(
    s: &AppState,
    a: &Actor,
    alias: &str,
    automatic: bool,
    expected: Option<&str>,
) -> Result<Value> {
    let (cfg, git, _) = source(s, alias)?;
    let checkout = git_project::resolve(git)
        .await
        .map_err(|_| anyhow!("Could not fetch reviewed Git source"))?;
    let commit = checkout.identity["commit"]
        .as_str()
        .context("Missing revision")?
        .to_owned();
    // Check the actual frozen checkout before lookup, build or ledger writes.
    if let Some(expected) = expected {
        ensure!(
            commit == expected,
            "Source revision changed. Review the current commit"
        );
    }
    let policy_hash = digest(&cfg)?;
    let fingerprint = digest(&(&policy_hash, &commit))?;
    let mut db = Ledger::read(s)?;
    let t = db.target(alias);
    ensure!(t.pending.is_none(), "Staging route is being checked");
    if automatic && t.seen.as_ref() == Some(&fingerprint) {
        return Ok(Value::Null);
    }
    if let Some(p) = db.items.values().find(|p| {
        p.source == alias && p.commit == commit && p.policy_hash == policy_hash && active(p, &t)
    }) {
        ensure!(visible(p, a), "Candidate is owned by a different reviewer");
        return Ok(p.view(&db));
    }
    ensure!(
        db.items.values().filter(|p| !p.cleaned).count() < 8,
        "Preview quota reached. Discard unused previews"
    );
    let root = checkout.root.path();
    let raw =
        std::fs::read(root.join("kaien-preview.json")).context("Missing kaien-preview.json")?;
    let contract = Contract::parse(&raw)?;
    let migration = if contract.migration == cfg.migration {
        cfg.migration.clone()
    } else {
        "unknown".to_string()
    };
    // A reserved build input lets both processes report the actual frozen source.
    let marker = root.join("kaien-revision");
    ensure!(
        !marker.exists(),
        "Reserved kaien-revision file already exists"
    );
    std::fs::write(marker, &commit).context("Cannot prepare revision marker")?;
    let plan = kaien_build::source::prepare(root, "auto")
        .await
        .map_err(|_| anyhow!("Cannot prepare preview build"))?;
    let id = Uuid::new_v4();
    let who = if automatic {
        "controller".into()
    } else {
        identity(a)?
    };
    let mut p = Item {
        id,
        source: alias.to_owned(),
        repository: checkout.identity["repository"]
            .as_str()
            .unwrap_or("local")
            .to_string(),
        config_hash: digest(&(&cfg, &contract, &plan.summary))?,
        migration,
        policy_hash,
        contract,
        owner: who.clone(),
        commit,
        expires_at: Utc::now() + chrono::Duration::seconds(cfg.ttl_seconds as i64),
        image_digest: String::new(),
        status: "building".into(),
        checks: Default::default(),
        events: vec![],
        approval_id: None,
        requester: None,
        reviewer: None,
        receipt: None,
        generation: t.generation,
        previous_live_id: t.live,
        previous_revision: None,
        verified_job: None,
        cleaned: false,
    };
    p.event("building", &who);
    db.items.insert(id, p.clone());
    db.save(s)?;
    let result = async {
        p.image_digest = plan
            .build_preview(
                s.config
                    .docker_socket
                    .to_str()
                    .context("Check Docker socket")?,
                id,
            )
            .await?;
        runtime::start(&s.docker, &p).await
    }
    .await;
    let target = db.targets.entry(alias.into()).or_default();
    target.seen = Some(fingerprint);
    if result.is_err() {
        p.status = "destroyed".into();
        p.event("build_or_start_failed", &who);
        p.cleaned = runtime::cleanup(&s.docker, &p).await.is_ok();
        db.items.insert(id, p);
        db.save(s)?;
        bail!("Preview build or start failed. Check builder and workload configuration")
    }
    target.latest = Some(id);
    p.status = "staged".into();
    p.expires_at = Utc::now() + chrono::Duration::seconds(cfg.ttl_seconds as i64);
    p.event("staged", &who);
    // Give the checked-in application a bounded startup window. A timeout is
    // recorded by verification rather than interpreted as a passing start.
    for _ in 0..20 {
        if runtime::sample(&s.docker, &p).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    if automatic {
        verify_item(s, &mut p, &who).await;
    }
    db.items.insert(id, p);
    db.save(s)?;
    Ok(db.items[&id].view(&db))
}

async fn verify_item(s: &AppState, p: &mut Item, who: &str) {
    p.invalidate();
    (p.checks, p.verified_job) = runtime::check(&s.docker, p).await;
    let ok = p.checks.passed() && p.safe();
    p.status = if ok { "ready" } else { "blocked" }.into();
    p.event(
        if ok {
            "verified"
        } else {
            "verification_blocked"
        },
        who,
    );
}

fn recheck_policy(s: &AppState, p: &Item) -> Result<()> {
    let (cfg, _, _) = source(s, &p.source)?;
    ensure!(
        digest(&cfg)? == p.policy_hash,
        "Preview settings changed. Stage again"
    );
    Ok(())
}

fn baseline(db: &Ledger, live: Option<Uuid>) -> Result<Option<Value>> {
    let Some(id) = live else { return Ok(None) };
    let item = db
        .items
        .get(&id)
        .context("Previous staging record missing")?;
    Ok(Some(
        json!({"id":id,"commit":item.commit,"image_digest":item.image_digest,"config_hash":item.config_hash}),
    ))
}

async fn observed_baseline(
    s: &AppState,
    db: &Ledger,
    p: &Item,
    t: &Target,
) -> Result<Option<Value>> {
    let current = baseline(db, t.live)?;
    if let Some(ref identity) = current {
        let observed = serving(s, &p.source).await?;
        ensure!(
            observed["revision"] == identity["commit"],
            "Unexpected serving revision"
        );
    }
    Ok(current)
}

async fn switch(s: &AppState, db: &mut Ledger, id: Uuid, who: &str, rollback: bool) -> Result<()> {
    let key = key(s)?;
    let mut candidate = db.items[&id].clone();
    let name = candidate.source.clone();
    let t = db.target(&name);
    recheck_policy(s, &candidate)?;
    ensure!(candidate.safe(), "Migration recovery plan required");
    let (checks, job) = runtime::check(&s.docker, &candidate).await;
    if !checks.passed() {
        if !rollback {
            candidate.status = "blocked".into();
            candidate.invalidate();
            candidate.checks = checks;
            candidate.verified_job = job;
        }
        candidate.event("cutover_blocked", who);
        db.items.insert(id, candidate);
        db.save(s)?;
        bail!("Serving checks did not pass. Existing route retained")
    }
    ensure!(
        rollback || candidate.expires_at > Utc::now(),
        "Expired approval"
    );
    // Only the authenticated staging route consults this pointer. Persist a
    // provisional switch before probing so a crash can return to the old route.
    db.targets.entry(name.clone()).or_default().pending = Some(id);
    db.save(s)?;
    let routed = serving(s, &name).await;
    let (after, after_job) = runtime::check(&s.docker, &candidate).await;
    if !after.passed() || !routed.is_ok_and(|v| v["revision"] == candidate.commit) {
        db.targets.insert(name.clone(), t.clone());
        if !rollback {
            candidate.invalidate();
            candidate.status = "blocked".into();
            candidate.checks = after;
            candidate.verified_job = after_job;
        }
        candidate.event("cutover_reverted", who);
        db.items.insert(id, candidate);
        db.save(s)?;
        if let Some(old) = t.live.and_then(|id| db.items.get(&id)) {
            let restored = serving(s, &name).await;
            let (checks, _) = runtime::check(&s.docker, old).await;
            let ok = checks.passed() && restored.is_ok_and(|v| v["revision"] == old.commit);
            db.items.get_mut(&id).unwrap().event(
                if ok {
                    "recovery_verified"
                } else {
                    "recovery_inconclusive"
                },
                who,
            );
            db.save(s)?;
            ensure!(
                ok,
                "Cutover failed. Previous route selected but recovery is unverified"
            );
            bail!("Cutover failed. Previous release verified again")
        }
        bail!("Cutover failed. No previous release")
    }
    if let Some(old) = t.live {
        let item = db
            .items
            .get_mut(&old)
            .context("Previous staging record missing")?;
        item.status = if rollback {
            "rolled_back"
        } else {
            "superseded"
        }
        .into();
        item.event(
            if rollback {
                "rolled_back"
            } else {
                "superseded"
            },
            who,
        );
    }
    candidate.verified_job = after_job;
    candidate.checks = after;
    candidate.generation = t.generation;
    candidate.previous_live_id = t.live;
    candidate.previous_revision = baseline(db, t.live)?;
    candidate.status = "live".into();
    let action = if rollback { "rollback" } else { "promote" };
    candidate.event(action, who);
    candidate.sign(&key, action, who)?;
    db.items.insert(id, candidate);
    let next = db.targets.get_mut(&name).unwrap();
    next.pending = None;
    next.live = Some(id);
    next.previous = if rollback { None } else { t.live };
    next.generation += 1;
    db.save(s)
}

// Caller holds preview_lock across checkout, staging, verification and signing.
// A retry must never revoke an existing approval or change staging traffic.
async fn prepare_review(
    s: &AppState,
    a: &Actor,
    id: Uuid,
    alias: &str,
    expected: &str,
) -> Result<Value> {
    let who = identity(a)?;
    let mut db = Ledger::read(s)?;
    let mut p = db
        .items
        .get(&id)
        .filter(|p| visible(p, a))
        .context("Unknown preview")?
        .clone();
    let t = db.target(alias);
    ensure!(
        p.commit == expected
            && p.source == alias
            && active(&p, &t)
            && t.pending.is_none()
            && !protected(&p, &t)
            && t.latest == Some(id),
        "Review the latest unexpired candidate"
    );
    recheck_policy(s, &p)?;
    match p.status.as_str() {
        "requested" | "approved" => {
            let action = if p.status == "approved" {
                "approve"
            } else {
                "request"
            };
            p.guard(&t, &key(s)?, p.approval_id.as_deref(), action)?;
            ensure!(
                p.previous_revision == observed_baseline(s, &db, &p, &t).await?,
                "Serving revision changed. Review again"
            );
            return Ok(p.view(&db));
        }
        "staged" | "ready" | "blocked" => (),
        _ => bail!("Candidate is no longer available for review"),
    }
    verify_item(s, &mut p, &who).await;
    db.items.insert(id, p.clone());
    db.save(s)?;
    if p.status == "blocked" {
        return Ok(p.view(&db));
    }
    // A build can take minutes. Refuse to request approval if the branch
    // has advanced during that time. The signed image always stays pinned.
    let (_, git, _) = source(s, alias)?;
    let checkout = git_project::resolve(git)
        .await
        .map_err(|_| anyhow!("Could not recheck reviewed Git source"))?;
    ensure!(
        checkout.identity["commit"] == expected,
        "Source revision changed. Review the current commit"
    );
    p.previous_revision = observed_baseline(s, &db, &p, &t).await?;
    ensure!(p.expires_at > Utc::now(), "Preview expired before review");
    p.request(&t, &key(s)?, &who)?;
    p.event("requested", &who);
    db.items.insert(id, p.clone());
    db.save(s)?;
    Ok(p.view(&db))
}

async fn mutate(s: &AppState, a: &Actor, r: Action) -> Result<Value> {
    use Capability::*;
    let who = identity(a)?;
    let _guard = s.preview_lock.lock().await;
    let (id, cap) = match &r {
        Action::Prepare {
            source,
            expected_commit,
        } => {
            for capability in [
                PreviewInspect,
                PreviewCreate,
                PreviewVerify,
                PromotionRequest,
            ] {
                require(a, capability)?;
            }
            ensure!(
                expected_commit.len() == 40
                    && expected_commit
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "Expected the full lowercase Git commit"
            );
            let staged = stage(s, a, source, false, Some(expected_commit)).await?;
            let id = serde_json::from_value(staged["id"].clone()).context("Missing preview ID")?;
            return prepare_review(s, a, id, source, expected_commit).await;
        }
        Action::Create { source } => {
            require(a, PreviewCreate)?;
            return stage(s, a, source, false, None).await;
        }
        Action::Verify { id } => (*id, PreviewVerify),
        Action::Request { id } => (*id, PromotionRequest),
        Action::Approve {
            id, confirm: true, ..
        } => (*id, PromotionApprove),
        Action::Promote {
            id, confirm: true, ..
        } => (*id, PromotionExecute),
        Action::Rollback {
            id, confirm: true, ..
        } => {
            require(a, Rollback)?;
            (*id, PromotionExecute)
        }
        Action::Destroy { id, confirm: true } => (*id, PreviewDestroy),
        _ => bail!("Explicit confirmation required"),
    };
    require(a, cap)?;
    let mut db = Ledger::read(s)?;
    let mut p = db
        .items
        .get(&id)
        .filter(|p| visible(p, a))
        .context("Unknown preview")?
        .clone();
    let t = db.target(&p.source);
    ensure!(t.pending.is_none(), "Staging route is being checked");
    if matches!(r, Action::Destroy { .. }) && p.cleaned {
        return Ok(p.view(&db));
    }
    ensure!(active(&p, &t), "Preview expired or discarded");
    if !matches!(r, Action::Destroy { .. }) {
        recheck_policy(s, &p)?;
    }
    match r {
        Action::Verify { .. } => {
            ensure!(!protected(&p, &t), "Retained release cannot be edited");
            verify_item(s, &mut p, &who).await
        }
        Action::Request { .. } => {
            if p.status != "requested" {
                p.previous_revision = observed_baseline(s, &db, &p, &t).await?;
                p.request(&t, &key(s)?, &who)?;
                p.event("requested", &who);
            } else {
                p.guard(&t, &key(s)?, p.approval_id.as_deref(), "request")?;
            }
        }
        Action::Approve { approval_id, .. } => {
            let signer = key(s)?;
            ensure!(
                !matches!(a, Actor::Agent(_))
                    || (p.owner != who && p.requester.as_ref() != Some(&who)),
                "A different reviewer must approve this candidate"
            );
            if p.status == "approved" {
                p.guard(&t, &signer, Some(&approval_id), "approve")?;
            } else {
                ensure!(p.status == "requested", "Request promotion first");
                p.guard(&t, &signer, Some(&approval_id), "request")?;
                p.status = "approved".into();
                p.reviewer = Some(who.clone());
                p.event("approved", &who);
                p.sign(&signer, "approve", &who)?;
            }
        }
        Action::Promote { approval_id, .. } => {
            if t.live == Some(id) && p.approval_id.as_ref() == Some(&approval_id) {
                p.check_signature(&key(s)?, "promote")?;
                return Ok(p.view(&db));
            }
            ensure!(p.status == "approved", "Approval required");
            p.guard(&t, &key(s)?, Some(&approval_id), "approve")?;
            ensure!(
                p.previous_revision == observed_baseline(s, &db, &p, &t).await?,
                "Serving revision changed. Review again"
            );
            switch(s, &mut db, id, &who, false).await?;
            return Ok(db.items[&id].view(&db));
        }
        Action::Rollback { expected_live, .. } => {
            ensure!(
                expected_live == id && t.live == Some(id) && p.safe(),
                "Stale or incompatible rollback"
            );
            let previous = t.previous.context("No retained staging release")?;
            let old = db
                .items
                .get(&previous)
                .context("Recovery target unavailable")?;
            ensure!(
                p.previous_live_id == Some(previous)
                    && p.previous_revision == baseline(&db, t.previous)?,
                "Recovery target differs from the signed release"
            );
            let signer = key(s)?;
            p.check_signature(&signer, "promote")?;
            if old.check_signature(&signer, "promote").is_err() {
                old.check_signature(&signer, "rollback")?;
            }
            switch(s, &mut db, previous, &who, true).await?;
            let restored = &db.items[&previous];
            let mut view = db.items[&id].view(&db);
            view["recovery"] = json!({"id":previous,"commit":restored.commit,"image_digest":restored.image_digest,"checks":restored.checks,"receipt":restored.receipt});
            return Ok(view);
        }
        Action::Destroy { .. } => {
            ensure!(
                !protected(&p, &t),
                "Cannot discard a serving or retained release"
            );
            p.status = "destroyed".into();
            p.event("destroyed", &who);
            db.items.insert(id, p.clone());
            db.save(s)?;
            runtime::cleanup(&s.docker, &p)
                .await
                .map_err(|_| anyhow!("Cleanup deferred. Controller will retry"))?;
            p.cleaned = true;
        }
        _ => bail!("Invalid action"),
    }
    db.items.insert(id, p);
    db.save(s)?;
    Ok(db.items[&id].view(&db))
}

pub async fn execute(s: &AppState, a: &Actor, args: Value) -> Result<Value> {
    identity(a)?;
    let r: Action =
        serde_json::from_value(args).map_err(|_| anyhow!("Invalid preview arguments"))?;
    match r {
        Action::List {} => {
            require(a, Capability::PreviewInspect)?;
            Ok(render(s, a, &Ledger::read(s)?))
        }
        Action::Inspect { id } | Action::Open { id } => {
            require(a, Capability::PreviewInspect)?;
            let db = Ledger::read(s)?;
            let p = db
                .items
                .get(&id)
                .filter(|p| visible(p, a) && active(p, &db.target(&p.source)))
                .context("Unknown or expired preview")?;
            let mut item = p.view(&db);
            if matches!(r, Action::Open { .. }) {
                ensure!(p.expires_at > Utc::now(), "Preview URL expired");
                item["response"] = runtime::sample(&s.docker, p)
                    .await
                    .map_err(|_| anyhow!("Preview unavailable or revision mismatch"))?;
            }
            Ok(item)
        }
        _ => {
            // A disconnected client must not cancel a cutover or resource cleanup.
            let (s, a) = (s.clone(), a.clone());
            let action = match r {
                Action::Prepare { .. } => "prepare",
                Action::Create { .. } => "create",
                Action::Verify { .. } => "verify",
                Action::Request { .. } => "request",
                Action::Approve { .. } => "approve",
                Action::Promote { .. } => "promote",
                Action::Rollback { .. } => "rollback",
                Action::Destroy { .. } => "destroy",
                _ => unreachable!(),
            };
            let who = identity(&a)?;
            tokio::spawn(async move {
                let result = mutate(&s, &a, r).await;
                if result.is_err() {
                    tracing::warn!(actor = %who, action, "Preview operation refused or failed");
                }
                result
            })
            .await
            .context("Preview operation interrupted")?
        }
    }
}

async fn serving(s: &AppState, name: &str) -> Result<Value> {
    let db = Ledger::read(s)?;
    let t = db.target(name);
    let p = t
        .pending
        .or(t.live)
        .and_then(|id| db.items.get(&id))
        .context("No staging release")?;
    runtime::sample(&s.docker, p)
        .await
        .map_err(|_| anyhow!("Staging route unavailable"))
}

fn response(v: Result<Value>) -> Response {
    let (code, body) = match v {
        Ok(v) => (StatusCode::OK, v),
        Err(e) => (StatusCode::BAD_REQUEST, json!({"error":e.to_string()})),
    };
    (code, [("cache-control", "private, no-store")], Json(body)).into_response()
}
pub async fn list(State(s): State<AppState>, Extension(a): Extension<Actor>) -> Response {
    response(execute(&s, &a, json!({"action":"list"})).await)
}
pub async fn post(
    State(s): State<AppState>,
    Extension(a): Extension<Actor>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let Ok(Json(body)) = body else {
        return response(Err(anyhow!("Invalid preview request")));
    };
    response(execute(&s, &a, body).await)
}
pub async fn open(
    State(s): State<AppState>,
    Extension(a): Extension<Actor>,
    Path(id): Path<Uuid>,
) -> Response {
    response(
        execute(&s, &a, json!({"action":"open","id":id}))
            .await
            .map(|v| v["response"].clone()),
    )
}
pub async fn live(
    State(s): State<AppState>,
    Extension(_a): Extension<Actor>,
    Path(name): Path<String>,
) -> Response {
    response(serving(&s, &name).await)
}

pub async fn events(
    State(s): State<AppState>,
    Extension(a): Extension<Actor>,
    Path(id): Path<Uuid>,
) -> Response {
    response((|| -> Result<Value> {
        identity(&a)?;
        require(&a, Capability::PreviewInspect)?;
        let db = Ledger::read(&s)?;
        let p = db
            .items
            .get(&id)
            .filter(|p| visible(p, &a))
            .context("Unknown preview")?;
        Ok(json!({"id":id,"events":p.events}))
    })())
}

// Resolve interrupted switches before opening any authenticated listener.
pub fn recover_routes(s: &AppState) -> Result<()> {
    let mut db = Ledger::read(s)?;
    let mut dirty = false;
    for t in db.targets.values_mut() {
        if let Some(id) = t.pending.take() {
            if let Some(p) = db.items.get_mut(&id) {
                p.event("cutover_interrupted", "controller");
            }
            dirty = true;
        }
    }
    if dirty {
        db.save(s)?;
    }
    Ok(())
}

async fn sweep(s: &AppState) -> Result<()> {
    let _guard = s.preview_lock.lock().await;
    let mut db = Ledger::read(s)?;
    let mut dirty = false;
    for t in db.targets.values_mut() {
        dirty |= t.pending.take().is_some();
    }
    for p in db.items.values_mut() {
        let t = db.targets.get(&p.source).cloned().unwrap_or_default();
        if !p.cleaned && !protected(p, &t) && (p.status == "building" || !active(p, &t)) {
            if !p.terminal() {
                p.status = "expired".into();
                p.event("expired", "controller");
            }
            p.cleaned = runtime::cleanup(&s.docker, p).await.is_ok();
            dirty = true;
        }
    }
    if dirty {
        db.save(s)?;
    }
    Ok(())
}

pub async fn watch(s: AppState) {
    let mut cycle = 0;
    loop {
        if sweep(&s).await.is_err() {
            tracing::warn!("Preview cleanup deferred");
        }
        if cycle == 0 {
            for (name, cfg) in &s.config.preview_sources {
                if cfg.preview_first {
                    let _guard = s.preview_lock.lock().await;
                    if stage(&s, &Actor::Cli, name, true, None).await.is_err() {
                        tracing::warn!(source = name, "Preview stage deferred");
                    }
                }
            }
        }
        cycle = (cycle + 1) % 6;
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}
