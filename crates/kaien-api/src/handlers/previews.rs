//! Private staging is a separate, authenticated traffic target. No public
//! app, service binding or production deployment authority is inherited.
mod migration;
mod model;
mod review_comments;
mod runtime;
#[cfg(test)]
mod tests;
pub mod web;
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
    MigrationPlan {
        source: String,
        expected_commit: String,
    },
    MigrationCreate {
        source: String,
        expected_commit: String,
        plan_hash: String,
        confirm: bool,
    },
    Create {
        source: String,
        #[serde(default)]
        expected_commit: Option<String>,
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
// A wildcard branch opts a configured GitHub source into same-repository PRs.
// Dynamic aliases are derived from the signed PR number, never from a URL or ref.
fn configured_source<'a>(s: &'a AppState, name: &str) -> Option<(&'a PreviewSource, Option<u64>)> {
    if let Some(cfg) = s.config.preview_sources.get(name) {
        return Some((cfg, None));
    }
    let (base, number) = name.rsplit_once("-pr-")?;
    let number: u64 = number.parse().ok()?;
    if number == 0 || name != format!("{base}-pr-{number}") {
        return None;
    }
    let cfg = s.config.preview_sources.get(base)?;
    (cfg.branch == "*" && cfg.github_webhook_secret_file.is_some()).then_some((cfg, Some(number)))
}

async fn resolve_source(s: &AppState, name: &str, git: GitSource) -> Result<git_project::Checkout> {
    match configured_source(s, name).and_then(|(_, n)| n) {
        Some(number) => git_project::resolve_pr(git, number).await,
        None => git_project::resolve(git).await,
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
    let (cfg, number) = configured_source(s, name).context("Unknown preview source")?;
    let mut cfg = cfg.clone();
    if let Some(number) = number {
        let event = Ledger::read(s)?
            .target(name)
            .github_event
            .context("Unknown pull request")?;
        ensure!(
            event.number == number && event.action != "closed",
            "Pull request is closed"
        );
        cfg.branch = event.head_ref.context("Missing pull request head")?;
    } else {
        ensure!(cfg.branch != "*", "Choose a pull request preview alias");
    }
    ensure!(
        (60..=86400).contains(&cfg.ttl_seconds),
        "Preview TTL must be 60 to 86400 seconds"
    );
    if let Some(port) = cfg.web_port {
        ensure!(
            port > 0 && s.config.preview_web.is_some(),
            "Configure the web preview listener and port"
        );
        ensure!(cfg.migration == "none", "Web previews must be stateless");
    }
    ensure!(
        !cfg.vercel
            || (cfg.web_port.is_some()
                && !cfg.preview_first
                && cfg.github_webhook_secret_file.is_none()),
        "Vercel migrations require a manually reviewed web source"
    );
    ensure!(
        cfg.vercel || cfg.preview_env_file.is_none(),
        "Preview inputs require a Vercel migration source"
    );
    let git = GitSource {
        deployment_windows: None,
        impact: None,
        repository: cfg.repository.clone(),
        branch: cfg.branch.clone(),
        subdirectory: cfg.subdirectory.clone(),
        auto_deploy: false,
        token_file: cfg.github_read_token_file.clone(),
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
    (p.web_port.is_none() || t.latest == Some(p.id))
        && p.status != "building"
        && !p.terminal()
        && (protected(p, t) || p.expires_at > Utc::now())
}
fn render(s: &AppState, a: &Actor, db: &Ledger) -> Value {
    let sources:Vec<_>=s.config.preview_sources.keys().chain(db.targets.keys().filter(|name| configured_source(s,name).is_some_and(|(_,number)|number.is_some()))).filter_map(|name|{
        let (cfg,_,identity)=source(s,name).ok()?;
        Some(json!({"name":name,"repository":identity["repository"],"branch":cfg.branch,"preview_first":cfg.preview_first,"web":cfg.web_port.is_some(),"vercel":cfg.vercel}))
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
    reviewed_plan: Option<&str>,
) -> Result<Value> {
    let (cfg, git, _) = source(s, alias)?;
    let checkout = resolve_source(s, alias, git.clone())
        .await
        .map_err(|_| anyhow!("Could not fetch reviewed Git source"))?;
    let commit = checkout.identity["commit"]
        .as_str()
        .context("Missing revision")?
        .to_owned();
    // A dynamic PR must always match the signed webhook, including when a
    // reviewer invokes the manual create endpoint.
    if configured_source(s, alias).is_some_and(|(_, number)| number.is_some()) {
        let event = Ledger::read(s)?
            .target(alias)
            .github_event
            .context("Unknown pull request")?;
        ensure!(
            event.action != "closed" && commit == event.commit,
            "Source revision changed. Wait for the current pull request event"
        );
    }
    // Check the actual frozen checkout before lookup, build or ledger writes.
    if let Some(expected) = expected {
        ensure!(
            commit == expected,
            "Source revision changed. Review the current commit"
        );
    }
    ensure!(
        cfg.vercel == reviewed_plan.is_some(),
        "Review a Vercel migration before building this source"
    );
    let planned_migration = if let Some(hash) = reviewed_plan {
        let planned = migration::plan(s, &cfg, checkout.root.path(), &commit, alias)?;
        ensure!(
            planned.view["status"] == "ready" && planned.view["plan_hash"] == hash,
            "Migration plan changed or is blocked. Review again."
        );
        Some(planned)
    } else {
        None
    };
    let policy_hash = digest(&cfg)?;
    let fingerprint = digest(&(&policy_hash, &commit))?;
    let mut db = Ledger::read(s)?;
    let t = db.target(alias);
    ensure!(t.pending.is_none(), "Staging route is being checked");
    if automatic && t.seen.as_ref() == Some(&fingerprint) {
        return Ok(Value::Null);
    }
    if let Some(p) = db.items.values().find(|p| {
        p.source == alias
            && p.commit == commit
            && p.policy_hash == policy_hash
            && active(p, &t)
            && p.migration_plan_hash.as_deref() == reviewed_plan
    }) {
        ensure!(visible(p, a), "Candidate is owned by a different reviewer");
        return Ok(p.view(&db));
    }
    ensure!(
        db.items.values().filter(|p| !p.cleaned).count() < 8,
        "Preview quota reached. Discard unused previews"
    );
    if cfg.web_port.is_some() && t.latest.is_some() {
        // A superseded link must stay dead even if its replacement fails to build.
        db.targets.entry(alias.into()).or_default().latest = None;
        db.save(s)?;
    }
    let root = checkout.root.path();
    let contract = if cfg.web_port.is_some() {
        // Web previews cannot be promoted. No repository-supplied check URLs.
        Contract {
            route: "/".into(),
            jobs: String::new(),
            migration: "none".into(),
        }
    } else {
        let raw =
            std::fs::read(root.join("kaien-preview.json")).context("Missing kaien-preview.json")?;
        Contract::parse(&raw)?
    };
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
    let env = planned_migration
        .as_ref()
        .map(|m| m.env.clone())
        .unwrap_or_default();
    let mut p = Item {
        routing: planned_migration.and_then(|m| m.routing),
        migration_plan_hash: reviewed_plan.map(str::to_owned),
        web_port: cfg.web_port,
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
        runtime::start(&s.docker, &p, &env).await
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
    let mut responded = false;
    for _ in 0..20 {
        if runtime::sample(&s.docker, &p).await.is_ok() {
            responded = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    if p.web_port.is_some() {
        // The build may have outlived the branch tip it was requested for.
        let current = resolve_source(s, &p.source, git)
            .await
            .is_ok_and(|head| head.identity["commit"] == p.commit);
        let ready = responded && current;
        if !current {
            p.event("source_changed_or_unavailable", &who);
        }
        p.status = if ready { "ready" } else { "blocked" }.into();
        if ready {
            p.checks.route = Verdict::Passed;
            p.checks.runtime = Verdict::Passed;
        }
        p.event(
            if ready {
                "web_ready"
            } else {
                "web_unavailable"
            },
            &who,
        );
    } else if automatic {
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
    let checkout = resolve_source(s, alias, git)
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

fn source_is_promotable(s: &AppState, alias: &str) -> Result<bool> {
    let (cfg, _) = configured_source(s, alias).context("Unknown preview source")?;
    Ok(cfg.web_port.is_none())
}

async fn mutate(s: &AppState, a: &Actor, r: Action) -> Result<Value> {
    use Capability::*;
    let who = identity(a)?;
    let _guard = s.preview_lock.lock().await;
    let (id, cap) = match &r {
        Action::MigrationCreate {
            source,
            expected_commit,
            plan_hash,
            confirm,
        } => {
            ensure!(*confirm, "Explicit migration confirmation required");
            require(a, PreviewInspect)?;
            require(a, PreviewCreate)?;
            if matches!(a, Actor::Agent(_)) {
                require(a, SetEnv)?;
            }
            return stage(s, a, source, false, Some(expected_commit), Some(plan_hash)).await;
        }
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
            ensure!(
                source_is_promotable(s, source)?,
                "Browser previews cannot request promotion"
            );
            let staged = stage(s, a, source, false, Some(expected_commit), None).await?;
            let id = serde_json::from_value(staged["id"].clone()).context("Missing preview ID")?;
            return prepare_review(s, a, id, source, expected_commit).await;
        }
        Action::Create {
            source,
            expected_commit,
        } => {
            require(a, PreviewCreate)?;
            if !source_is_promotable(s, source)? {
                ensure!(
                    expected_commit.as_ref().is_some_and(|sha| sha.len() == 40
                        && sha
                            .bytes()
                            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())),
                    "Web previews require a reviewed Git commit"
                );
            }
            return stage(s, a, source, false, expected_commit.as_deref(), None).await;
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
        ensure!(p.web_port.is_none(), "Browser previews are read-only");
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
        Action::MigrationPlan {
            source,
            expected_commit,
        } => migration::review(s, a, &source, &expected_commit).await,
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
                Action::MigrationCreate { .. } => "migration_create",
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
            let mut names: Vec<String> = s.config.preview_sources.keys().cloned().collect();
            if let Ok(db) = Ledger::read(&s) {
                names.extend(
                    db.targets
                        .keys()
                        .filter(|name| {
                            configured_source(&s, name).is_some_and(|(_, n)| n.is_some())
                        })
                        .cloned(),
                );
            }
            for name in names {
                let Some((cfg, number)) = configured_source(&s, &name) else {
                    continue;
                };
                if cfg.github_webhook_secret_file.is_some() {
                    if cfg.branch == "*" && number.is_none() {
                        continue;
                    }
                    if process_github_event(&s, &name).await.is_err() {
                        tracing::warn!(source = name, "GitHub preview event deferred");
                    }
                    if cfg.github_review_token_file.is_some()
                        && review_comments::sync(&s, &name).await.is_err()
                    {
                        tracing::warn!(source = name, "GitHub review comment deferred");
                    }
                } else if cfg.preview_first {
                    let _guard = s.preview_lock.lock().await;
                    if stage(&s, &Actor::Cli, &name, true, None, None)
                        .await
                        .is_err()
                    {
                        tracing::warn!(source = name, "Preview stage deferred");
                    }
                }
            }
        }
        cycle = (cycle + 1) % 6;
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

/// GitHub pull request notifications for a configured, trusted branch.
pub async fn github_event(
    State(s): State<AppState>,
    Path(name): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    let Some(cfg) = s.config.preview_sources.get(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(secret_file) = &cfg.github_webhook_secret_file else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(secret) = kaien_build::private_input(secret_file) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(signature) = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("sha256="))
        .and_then(|v| hex::decode(v).ok())
    else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    mac.update(&body);
    if mac.verify_slice(&signature).is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if headers.get("x-github-event").and_then(|v| v.to_str().ok()) != Some("pull_request") {
        return StatusCode::OK.into_response();
    }
    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let repository = cfg.repository.trim_end_matches(".git");
    let Some(head) = trusted_pr(&event, repository, &cfg.branch) else {
        return StatusCode::OK.into_response();
    };
    let Some(incoming) = GithubEvent::parse(&event, head) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let _guard = s.preview_lock.lock().await;
    let Ok(mut db) = Ledger::read(&s) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let alias = if cfg.branch == "*" {
        let alias = format!("{name}-pr-{}", incoming.number);
        if alias.len() > 63
            || s.config.preview_sources.contains_key(&alias)
            || s.config.git_sources.contains_key(&alias)
            || s.config.project_sources.contains_key(&alias)
        {
            return StatusCode::BAD_REQUEST.into_response();
        }
        alias
    } else {
        name
    };
    let target = db.targets.entry(alias).or_default();
    if target
        .github_event
        .as_ref()
        .is_some_and(|last| !incoming.follows(last))
    {
        return StatusCode::OK.into_response();
    }
    // Revoke the old preview immediately, even if fetching or building the
    // replacement subsequently fails. A closed PR never retains a live link.
    let obsolete = if incoming.action == "closed" {
        target.latest.take()
    } else {
        target.latest.filter(|id| {
            db.items
                .get(id)
                .is_some_and(|p| p.commit != incoming.commit)
        })
    };
    if let Some(id) = obsolete {
        let retained =
            target.live == Some(id) || target.previous == Some(id) || target.pending == Some(id);
        target.latest = None;
        target.seen = None;
        if !retained {
            if let Some(item) = db.items.get_mut(&id) {
                item.status = "destroyed".into();
                item.invalidate();
                item.event("pull_request_superseded", "github");
            }
        }
    }
    target.github_event = Some(incoming);
    if db.save(&s).is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    StatusCode::ACCEPTED.into_response()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct GithubEvent {
    number: u64,
    updated_at: chrono::DateTime<Utc>,
    action: String,
    commit: String,
    #[serde(default)]
    head_ref: Option<String>,
    #[serde(default)]
    before: Option<String>,
    pending: bool,
}

impl GithubEvent {
    fn parse(event: &Value, commit: String) -> Option<Self> {
        let action = event["action"].as_str()?;
        if !matches!(action, "opened" | "synchronize" | "reopened" | "closed") {
            return None;
        }
        let number = event["number"].as_u64().filter(|n| *n > 0)?;
        let updated_at =
            chrono::DateTime::parse_from_rfc3339(event["pull_request"]["updated_at"].as_str()?)
                .ok()?
                .with_timezone(&Utc);
        Some(Self {
            number,
            updated_at,
            action: action.into(),
            commit,
            head_ref: event["pull_request"]["head"]["ref"]
                .as_str()
                .map(str::to_owned),
            before: event["before"]
                .as_str()
                .filter(|sha| {
                    sha.len() == 40
                        && sha
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
                .map(str::to_owned),
            pending: true,
        })
    }

    fn follows(&self, last: &Self) -> bool {
        self.updated_at > last.updated_at
            || (self.updated_at == last.updated_at
                && self.action == "closed"
                && last.action != "closed"
                && self.number == last.number)
            || (self.updated_at == last.updated_at
                && self.number == last.number
                && last.action != "closed"
                && self.action == "synchronize"
                && self.commit != last.commit
                && self.before.as_deref() == Some(last.commit.as_str()))
    }
}

// One durable event per configured alias. The watcher processes the newest
// event after the webhook has acknowledged receipt and retries after restart.
async fn process_github_event(s: &AppState, name: &str) -> Result<()> {
    let _guard = s.preview_lock.lock().await;
    let mut db = Ledger::read(s)?;
    let target = db.target(name);
    let Some(event) = target.github_event.as_ref().filter(|e| e.pending).cloned() else {
        return Ok(());
    };
    if event.action == "closed" {
        if let Some(id) = target.latest {
            if let Some(p) = db.items.get_mut(&id) {
                if !protected(p, &target) {
                    p.status = "destroyed".into();
                    p.event("pull_request_closed", "github");
                    let target = db.targets.entry(name.into()).or_default();
                    target.seen = None;
                    target.latest = None;
                }
            }
        }
    } else {
        stage(s, &Actor::Cli, name, true, Some(&event.commit), None).await?;
        db = Ledger::read(s)?;
    }
    if let Some(event) = db
        .targets
        .get_mut(name)
        .and_then(|t| t.github_event.as_mut())
    {
        event.pending = false;
    }
    db.save(s)
}

fn valid_pr_branch(branch: &str) -> bool {
    !branch.starts_with('-') && branch.len() <= 255 && git2_valid_branch(branch)
}

fn git2_valid_branch(branch: &str) -> bool {
    // Reuse the same metadata validation as configured Git branches.
    let git = GitSource {
        deployment_windows: None,
        impact: None,
        repository: "https://github.com/example/example.git".into(),
        branch: branch.into(),
        subdirectory: ".".into(),
        auto_deploy: false,
        token_file: None,
        env_file: None,
        webhook_secret_file: None,
    };
    git_project::metadata(&git).is_ok()
}

fn trusted_pr(event: &Value, repository: &str, branch: &str) -> Option<String> {
    let head = &event["pull_request"]["head"];
    let base = &event["repository"];
    let id = base["id"].as_u64()?;
    if head["repo"]["id"].as_u64()? != id
        || base["clone_url"].as_str()?.trim_end_matches(".git") != repository
        || (branch != "*" && head["ref"].as_str()? != branch)
        || !valid_pr_branch(head["ref"].as_str()?)
        || !repository.starts_with("https://github.com/")
    {
        return None;
    }
    let sha = head["sha"].as_str()?;
    (sha.len() == 40
        && sha
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))
    .then(|| sha.to_owned())
}

#[cfg(test)]
mod github_event_tests {
    use super::*;

    #[test]
    fn replay_and_old_close_cannot_replace_newer_event() {
        let event = |action: &str, time: &str| {
            GithubEvent::parse(
                &json!({"action":action,"number":12,"pull_request":{"updated_at":time}}),
                "a".repeat(40),
            )
            .unwrap()
        };
        let opened = event("opened", "2026-12-19T10:00:00Z");
        let closed = event("closed", "2026-12-19T10:01:00Z");
        let reopened = event("reopened", "2026-12-19T10:02:00Z");
        assert!(closed.follows(&opened));
        assert!(!opened.follows(&closed));
        assert!(reopened.follows(&closed));
        assert!(!closed.follows(&reopened));
        assert!(!reopened.follows(&reopened));
        // Provider timestamps have one-second precision. A signed synchronize
        // event can advance within that second if its predecessor is the last head.
        let updated=GithubEvent::parse(&json!({"action":"synchronize","number":12,"before":reopened.commit,"pull_request":{"updated_at":"2026-12-19T10:02:00Z"}}),"b".repeat(40)).unwrap();
        assert!(updated.follows(&reopened));
        assert!(!reopened.follows(&updated));
        assert!(!updated.follows(&updated));
    }

    #[tokio::test]
    async fn unsigned_webhook_is_rejected() {
        use std::os::unix::fs::PermissionsExt;
        use tower::ServiceExt;
        let mut harness = super::tests::configured();
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret");
        std::fs::write(&secret, "a".repeat(32)).unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::sync::Arc::make_mut(&mut harness.state.config)
            .preview_sources
            .get_mut("garden")
            .unwrap()
            .github_webhook_secret_file = Some(secret);
        let request = axum::http::Request::post("/webhooks/previews/github/garden")
            .body(axum::body::Body::from("{}"))
            .unwrap();
        let response = crate::admin_router(harness.state)
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn signed_lifecycle_persists_close_and_rejects_replayed_open() {
        use hmac::{Hmac, Mac};
        use std::os::unix::fs::PermissionsExt;
        use tower::ServiceExt;
        let mut harness = super::tests::configured();
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret");
        let key = "a".repeat(32);
        std::fs::write(&secret, &key).unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cfg = std::sync::Arc::make_mut(&mut harness.state.config)
            .preview_sources
            .get_mut("garden")
            .unwrap();
        cfg.repository = "https://github.com/acme/app.git".into();
        cfg.branch = "feature".into();
        cfg.github_webhook_secret_file = Some(secret);
        let state = &harness.state;
        let existing = super::tests::seed(state);
        let event = |action: &str, updated: &str, sha: String| {
            json!({
                "action":action,"number":1,
                "repository":{"id":42,"clone_url":"https://github.com/acme/app.git"},
                "pull_request":{"head":{"repo":{"id":42},"ref":"feature","sha":sha},"updated_at":updated}
            })
        };
        let send = |payload: Value| {
            let body = payload.to_string();
            let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
            mac.update(body.as_bytes());
            let request = axum::http::Request::post("/webhooks/previews/github/garden")
                .header("x-github-event", "pull_request")
                .header(
                    "x-hub-signature-256",
                    format!("sha256={}", hex::encode(mac.finalize().into_bytes())),
                )
                .body(axum::body::Body::from(body))
                .unwrap();
            crate::admin_router(state.clone()).oneshot(request)
        };
        let open = event("opened", "2026-12-19T00:00:00Z", existing.commit.clone());
        assert_eq!(
            send(open.clone()).await.unwrap().status(),
            StatusCode::ACCEPTED
        );
        // Closing a newer revision must invalidate the currently visible old one,
        // even if the newer build has not yet started.
        let close = event("closed", "2026-12-19T00:00:01Z", "c".repeat(40));
        assert_eq!(send(close).await.unwrap().status(), StatusCode::ACCEPTED);
        process_github_event(state, "garden").await.unwrap();
        let ledger = Ledger::read(state).unwrap();
        assert_eq!(ledger.target("garden").latest, None);
        assert_eq!(ledger.items[&existing.id].status, "destroyed");
        assert_eq!(send(open).await.unwrap().status(), StatusCode::OK);
        let persisted = Ledger::read(state)
            .unwrap()
            .target("garden")
            .github_event
            .unwrap();
        assert_eq!(persisted.action, "closed");
        assert!(!persisted.pending);
    }

    #[tokio::test]
    async fn wildcard_webhooks_isolate_prs_and_reject_forks_and_replays() {
        use hmac::{Hmac, Mac};
        use std::os::unix::fs::PermissionsExt;
        use tower::ServiceExt;
        let mut h = super::tests::configured();
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret");
        let key = "a".repeat(32);
        std::fs::write(&secret, &key).unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        let cfg = std::sync::Arc::make_mut(&mut h.state.config)
            .preview_sources
            .get_mut("garden")
            .unwrap();
        cfg.repository = "https://github.com/acme/app.git".into();
        cfg.branch = "*".into();
        cfg.github_webhook_secret_file = Some(secret);
        let send = |number: u64, branch: &str, repo_id: u64, action: &str, time: &str| {
            let body = json!({"action":action,"number":number,
                "repository":{"id":42,"clone_url":"https://github.com/acme/app.git"},
                "pull_request":{"head":{"repo":{"id":repo_id},"ref":branch,"sha":"a".repeat(40)},"updated_at":time}
            }).to_string();
            let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
            mac.update(body.as_bytes());
            let request = axum::http::Request::post("/webhooks/previews/github/garden")
                .header("x-github-event", "pull_request")
                .header(
                    "x-hub-signature-256",
                    format!("sha256={}", hex::encode(mac.finalize().into_bytes())),
                )
                .body(axum::body::Body::from(body))
                .unwrap();
            crate::admin_router(h.state.clone()).oneshot(request)
        };
        let time = "2026-12-19T00:00:00Z";
        assert_eq!(
            send(12, "feature/a", 42, "opened", time)
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );
        assert_eq!(
            send(13, "feature/b", 42, "opened", time)
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );
        assert_eq!(
            send(14, "fork", 99, "opened", time).await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            send(15, "../bad", 42, "opened", time)
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            send(12, "feature/a", 42, "closed", "2026-12-19T00:01:00Z")
                .await
                .unwrap()
                .status(),
            StatusCode::ACCEPTED
        );
        assert_eq!(
            send(12, "feature/a", 42, "opened", time)
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let db = Ledger::read(&h.state).unwrap();
        assert_eq!(
            db.target("garden-pr-12").github_event.unwrap().action,
            "closed"
        );
        assert_eq!(
            db.target("garden-pr-13")
                .github_event
                .unwrap()
                .head_ref
                .as_deref(),
            Some("feature/b")
        );
        assert!(!db.targets.contains_key("garden-pr-14"));
        assert!(!db.targets.contains_key("garden-pr-15"));
    }

    #[test]
    fn only_same_repository_configured_branch_and_full_sha_are_trusted() {
        let sha = "a".repeat(40);
        let mut event = json!({
            "repository": {"id": 42, "clone_url": "https://github.com/acme/app.git"},
            "pull_request": {"head": {"repo": {"id": 42}, "ref": "feature", "sha": sha}}
        });
        let repo = "https://github.com/acme/app";
        assert_eq!(trusted_pr(&event, repo, "feature"), Some(sha));
        assert!(trusted_pr(&event, repo, "main").is_none());
        event["pull_request"]["head"]["repo"]["id"] = json!(43);
        assert!(trusted_pr(&event, repo, "feature").is_none());
        event["pull_request"]["head"]["repo"]["id"] = json!(42);
        event["pull_request"]["head"]["sha"] = json!("main");
        assert!(trusted_pr(&event, repo, "feature").is_none());
    }
}
