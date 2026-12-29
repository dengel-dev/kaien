//! Authenticated review / apply shared by HTTP and MCP. A plan owns its
//! frozen checkout and private variables. Neither crosses the review boundary.
pub mod publication;
pub mod push;
mod scheduled_push;
use super::{super::services, *};
use crate::workload::{self, Request, Review};
use axum::{extract::rejection::JsonRejection, Extension};
use dashmap::DashMap;
use kaien_build::git_project;
use kaien_state::agents::{AgentKey, Capability};
use kaien_state::models::WebhookProvider;
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const TTL: Duration = Duration::from_secs(600);

#[derive(Clone)]
pub enum Actor {
    Cli,
    Session([u8; 32]),
    Agent(AgentKey),
    Push(String),
    ScheduledPush {
        baseline: Uuid,
        commit: String,
        job: Uuid,
    },
    Publication {
        baseline: Uuid,
        commit: String,
        job: Uuid,
    },
}

impl Actor {
    pub(crate) fn session(token: &str) -> Self {
        Self::Session(Sha256::digest(token).into())
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Cli, Self::Cli) => true,
            (Self::Publication { job: a, .. }, Self::Publication { job: b, .. })
            | (Self::ScheduledPush { job: a, .. }, Self::ScheduledPush { job: b, .. }) => a == b,
            (Self::Push(a), Self::Push(b)) => a == b,
            (Self::Session(a), Self::Session(b)) => a == b,
            (Self::Agent(a), Self::Agent(b)) => a.id == b.id && a.token_hash == b.token_hash,
            _ => false,
        }
    }
    fn require(&self, c: Capability) -> Result<()> {
        if let Self::Agent(a) = self {
            ensure!(a.can(c), "Requires the {} capability", c.as_str());
        }
        Ok(())
    }
    fn trigger(&self) -> DeployTrigger {
        match self {
            Self::Publication { commit, .. } => DeployTrigger::DengelPublication {
                commit: commit.clone(),
            },
            Self::Push(commit) | Self::ScheduledPush { commit, .. } => DeployTrigger::Webhook {
                provider: WebhookProvider::GitHub,
                commit: commit.clone(),
                author: "signed project push".into(),
            },
            Self::Agent(agent) => DeployTrigger::Agent {
                agent_id: agent.id.clone(),
                agent_name: agent.name.clone(),
            },
            _ => DeployTrigger::Manual {
                user: "kaien deploy".into(),
            },
        }
    }
}

struct Saved {
    owner: Actor,
    created: Instant,
    _slot: OwnedSemaphorePermit,
    review: Review,
    static_files: Option<Vec<kaien_build::static_site::Asset>>,
    current: Value,
    bound: BTreeMap<String, Uuid>,
}
struct Job {
    owner: Actor,
    value: Value,
}

pub(crate) struct Registry {
    plans: DashMap<Uuid, Saved>,
    jobs: DashMap<Uuid, Job>,
    slots: Arc<Semaphore>,
    planning: Semaphore,
    running: Arc<Semaphore>,
    admission: DashMap<String, ()>,
    pushes: DashMap<String, Uuid>,
    unavailable: DashMap<String, Uuid>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            plans: Default::default(),
            jobs: Default::default(),
            slots: Arc::new(Semaphore::new(8)),
            planning: Semaphore::new(2),
            running: Arc::new(Semaphore::new(2)),
            admission: Default::default(),
            pushes: Default::default(),
            unavailable: Default::default(),
        }
    }
}

fn dengel_enabled(state: &AppState) -> bool {
    state
        .config
        .dengel_enabled
        .unwrap_or(state.config.github_enabled)
}

pub fn sources(state: &AppState, actor: &Actor) -> Result<Value> {
    actor.require(Capability::DeployProject)?;
    let mut names=state.config.project_sources.iter().map(|(name,s)|json!({
        "name":name,"has_score":s.path.join("score.yaml").is_file(),"has_inputs":s.env_file.is_some()
    })).collect::<Vec<_>>();
    for (name, src) in &state.config.git_sources {
        ensure!(
            !state.config.project_sources.contains_key(name),
            "Ambiguous source alias"
        );
        let git = git_project::metadata(src)?;
        let mut item =
            json!({"name":name,"has_score":false,"has_inputs":src.env_file.is_some(),"git":git});
        if publication::enabled(src) {
            if let Err(error) = publication::project_status(state, name, src, actor, &mut item) {
                // Missing app or unreadable local state must not disable
                // unrelated aliases or advertise a safe recovery window.
                tracing::warn!(source=name,%error,"Cannot determine publication state");
                item["publication"] = json!({"state":"unavailable"});
            }
        }
        if scheduled_push::enabled(src) {
            item["publication"] = scheduled_push::status(state, name, src, actor);
        }
        names.push(item);
    }
    let github = state.config.github_enabled && actor.require(Capability::DeployRepository).is_ok();
    let dengel = dengel_enabled(state) && actor.require(Capability::DeployDengelRepository).is_ok();
    Ok(
        json!({"sources":names,"github_enabled":github,"dengel_enabled":dengel,"guided_by_default":state.config.guided_by_default}),
    )
}

fn bindings(state: &AppState, r: &Review, current: &Value) -> Result<workload::Bindings> {
    let found = workload::check_bindings(
        &state
            .db
            .list_services()
            .context("Cannot inspect services")?,
        &r.services,
        &r.approvals,
        current,
    )?;
    for id in found.existing.values() {
        ensure!(
            state
                .db
                .service_runtime(*id)
                .context("Cannot inspect service")?
                .managed,
            "Bind only provisioned services"
        );
    }
    Ok(found)
}

fn check(state: &AppState, actor: &Actor, r: &Review) -> Result<Value> {
    actor.require(Capability::DeployProject)?;
    actor.require(Capability::Deploy)?;
    let name = r.summary["name"].as_str().context("Missing project name")?;
    let domain = r.summary["domain"]
        .as_str()
        .context("Missing project domain")?;
    let current = lookup(state, name).context("Choose another name. Cannot adopt this app")?;
    let existing: Option<Uuid> = serde_json::from_value(current["app_id"].clone())?;
    check_target(state, name, domain, existing)
        .context("Route unavailable. Check the domain and project name")?;
    if existing.is_none() {
        actor.require(Capability::CreateApp)?;
    } else {
        ensure!(
            current["domain"] == domain,
            "Cannot change the project's domain"
        );
    }
    if !r.variables.is_empty()
        || !r.services.is_empty()
        || existing.is_some_and(
            |id| !matches!(state.db.project_keys(id),Ok(Some(keys)) if keys.is_empty()),
        )
    {
        actor.require(Capability::SetEnv)?;
    }
    if !r.services.is_empty() {
        actor.require(Capability::ManageServices)?;
    }
    Ok(current)
}

fn policy_hash(src: &kaien_state::models::GitSource) -> Result<String> {
    let bytes = serde_json::to_vec(src).context("Cannot describe source policy")?;
    Ok(format!("sha256:{:x}", Sha256::digest(bytes)))
}

// Keep only the bounded payload in the review registry. A controller restart
// must not strand a directory of public files for an unapproved release.
async fn static_context(
    files: Vec<kaien_build::static_site::Asset>,
) -> Result<(tempfile::TempDir, Value)> {
    let count = files.len();
    let (dir, bytes) =
        tokio::task::spawn_blocking(move || kaien_build::static_site::stage(files)).await??;
    Ok((
        dir,
        json!({
            "files":count, "bytes":bytes, "server":kaien_build::static_site::SERVER_IMAGE
        }),
    ))
}

fn validate_static(req: &mut Request) -> Result<()> {
    ensure!(
        req.source.is_none()
            && req.repository.is_none()
            && req.provider.is_none()
            && req.branch.is_none()
            && req.subdirectory.is_none()
            && req.score_yaml.is_none()
            && req.builder.is_none()
            && req.port.is_none()
            && req.health_path.is_none()
            && req.inputs.is_empty()
            && req.bind.is_empty()
            && req.provision.is_empty(),
        "Choose only a static folder. Use a Git project for server code, secrets or services"
    );
    let name = req.name.as_deref().context("Name the static site")?;
    let domain = req
        .domain
        .clone()
        .unwrap_or_else(|| format!("{name}.localhost"));
    validate_route(name, &domain, 80, Some("/index.html"))?;
    req.builder = Some("dockerfile".into());
    req.port = Some(80);
    req.health_path = Some("/index.html".into());
    Ok(())
}

pub async fn plan(state: &AppState, actor: &Actor, mut request: Request) -> Result<Value> {
    actor.require(Capability::DeployProject)?;
    actor.require(Capability::Deploy)?;
    let reg = &state.projects;
    let _planning = reg
        .planning
        .try_acquire()
        .context("Planner busy. Retry shortly")?;
    let slot = reg
        .slots
        .clone()
        .try_acquire_owned()
        .context("Review capacity reached. Apply or wait for plans to expire")?;
    let compose = request.import_compose()?;
    let static_files = request.static_files.take();
    let site = if let Some(files) = &static_files {
        validate_static(&mut request)?;
        Some(static_context(files.clone()).await?)
    } else {
        None
    };
    let mut alias = request.source.clone().unwrap_or_default();
    let mut root = site.as_ref().map(|(dir, _)| dir.path().to_owned());
    let mut checkout = None;
    let mut env_file = None;
    let mut input_exclusion = None;
    let config = &state.config;
    ensure!(
        request.provider.is_none() || request.repository.is_some(),
        "Choose a repository with the provider"
    );
    let git = if let Some(repository) = request.repository.take() {
        ensure!(request.source.is_none(), "Choose one project source");
        // A dual-provider agent is new in RC2. Never guess its intended host.
        // Old GitHub-only calls and CLI shorthand keep their original meaning.
        if matches!(actor, Actor::Agent(_))
            && request.provider.is_none()
            && !repository.starts_with("https://")
            && actor.require(Capability::DeployDengelRepository).is_ok()
            && actor.require(Capability::DeployRepository).is_ok()
        {
            anyhow::bail!("Choose Dengel Git or GitHub with provider, or paste the full HTTPS URL");
        }
        let src = git_project::direct(
            &repository,
            request.provider.take().as_deref(),
            request.branch.take(),
            request.subdirectory.take(),
        )?;
        if git_project::is_dengel(&src.repository) {
            actor.require(Capability::DeployDengelRepository)?;
            ensure!(
                dengel_enabled(state),
                "Direct Dengel Git selection is unavailable"
            );
        } else {
            actor.require(Capability::DeployRepository)?;
            ensure!(
                config.github_enabled,
                "Direct GitHub selection is unavailable"
            );
        }
        alias = src
            .repository
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .trim_end_matches(".git")
            .to_ascii_lowercase()
            .replace(['.', '_'], "-")
            .trim_matches('-')
            .to_string();
        Some(src)
    } else if let Some(name) = &request.source {
        if let Some(mut src) = config.git_sources.get(name).cloned() {
            ensure!(
                !config.project_sources.contains_key(name),
                "Ambiguous source alias"
            );
            if src.auto_deploy || src.env_file.is_some() || src.token_file.is_some() {
                ensure!(
                    request.branch.as_ref().is_none_or(|b| b == &src.branch)
                        && request
                            .subdirectory
                            .as_ref()
                            .is_none_or(|d| d == &src.subdirectory),
                    "This Git branch and directory are pinned"
                );
            }
            if let Some(branch) = request.branch.take() {
                src.branch = branch;
            }
            if let Some(dir) = request.subdirectory.take() {
                src.subdirectory = dir;
            }
            if src.auto_deploy {
                ensure!(
                    request.inputs.is_empty()
                        && request.score_yaml.is_none()
                        && request.name.as_ref().is_none_or(|n| n == name),
                    "Automatic deployments require the configured workload, inputs and name"
                );
                if publication::enabled(&src) {
                    git_project::metadata(&src)?;
                } else {
                    push::secret(&src)?;
                }
            }
            if src.token_file.is_some() || src.env_file.is_some() {
                ensure!(
                    request.score_yaml.is_none(),
                    "Cannot override a protected Git workload"
                );
            }
            if std::path::Path::new(&src.repository).is_absolute() {
                input_exclusion = Some(
                    std::path::Path::new(&src.repository)
                        .canonicalize()
                        .context("Cannot access repository")?,
                );
            }
            env_file = src.env_file.clone();
            Some(src)
        } else {
            let src = config
                .project_sources
                .get(name)
                .context("Unknown project source")?;
            ensure!(
                src.path.is_absolute() && src.path.is_dir() && !src.path.is_symlink(),
                "Project source is unavailable"
            );
            let dir = src
                .path
                .canonicalize()
                .context("Cannot access project source")?;
            ensure!(dir.parent().is_some(), "Invalid project root");
            env_file = src.env_file.clone();
            input_exclusion = Some(dir.clone());
            root = Some(dir);
            None
        }
    } else {
        None
    };
    ensure!(
        request.branch.is_none() && request.subdirectory.is_none(),
        "Choose a Git repository before specifying a branch or subdirectory"
    );
    if let Some(path) = env_file {
        actor.require(Capability::SetEnv)?;
        ensure!(
            path.is_absolute() && request.inputs.is_empty() && request.score_yaml.is_none(),
            "Cannot override an operator's runtime inputs or workload"
        );
        request.inputs = workload::env_file(
            &workload::read_file(&path, input_exclusion.as_deref())
                .context("Cannot load configured runtime inputs")?,
        )?;
    }
    if let Some(src) = git {
        let hash = publication::effective_hash(state, &alias, &src)?;
        let mut git = git_project::resolve(src.clone()).await?;
        match actor {
            Actor::Push(commit) => ensure!(
                !git_project::is_dengel(&src.repository) && git.identity["commit"] == *commit,
                "Pushed commit is no longer the branch tip"
            ),
            Actor::ScheduledPush {
                baseline,
                commit,
                job,
            } => {
                ensure!(
                    scheduled_push::enabled(&src) && git.identity["commit"] == *commit,
                    "Pushed commit is no longer the branch tip"
                );
                publication::record(state, &alias, *baseline, commit, *job)?;
                git.identity["publication_from"] = json!(baseline);
            }
            Actor::Publication {
                baseline,
                commit,
                job,
            } => {
                ensure!(
                    publication::enabled(&src) && git.identity["commit"] == *commit,
                    "Publication changed during fetch"
                );
                publication::record(state, &alias, *baseline, commit, *job)?;
                // Local v1 signatures cover project provenance, not trigger metadata.
                git.identity["publication_from"] = json!(baseline);
            }
            _ => (),
        }
        let dir = git.root.path();
        let file = dir.join("score.yaml");
        if file.is_file() {
            let yaml = workload::read_file(&file, None).context("Cannot read Score manifest")?;
            git.identity["score_hash"] =
                json!(format!("sha256:{:x}", Sha256::digest(yaml.as_bytes())));
        }
        // Never expose local paths or credential files. The policy fingerprint
        // changes when the operator repoints the alias to a different source.
        git.identity["policy_hash"] = json!(hash);
        root = Some(dir.to_owned());
        checkout = Some(git);
    }
    let use_registered_domain = request.domain.is_none();
    let mut review = request.review(root.as_deref(), &alias).await.context(
        "Cannot plan project. Check Score, builder availability, port and service approvals",
    )?;
    if let Some(import) = compose {
        review.summary["compose_import"] = import;
    }
    if let Some((_, info)) = site {
        review.summary["static_site"] = info;
        review.prepared = None;
    }
    if let Some(spec) = &state.config.capacity {
        review.summary["capacity"] = kaien_build::source::analysis::estimate(spec, 1)?;
    }
    if let Some(git) = checkout {
        if git.identity["auto_deploy"] == true {
            ensure!(
                review.summary["name"] == alias && review.prepared.is_some(),
                "Automatic deployments require a matching source alias and a source build"
            );
        }
        review.summary["git"] = git.identity;
    }
    if use_registered_domain {
        let name = review.summary["name"]
            .as_str()
            .context("Missing project name")?;
        if let Some(app) = state
            .db
            .get_app_by_name(name)
            .context("Cannot inspect project")?
        {
            review.summary["domain"] = json!(app.domain);
        }
    }
    let current = check(state, actor, &review)?;
    if let Actor::Publication { baseline, .. } | Actor::ScheduledPush { baseline, .. } = actor {
        ensure!(
            current["deployment_id"] == json!(baseline),
            "Approval changed during publication check"
        );
    }
    if matches!(
        actor,
        Actor::Push(_) | Actor::Publication { .. } | Actor::ScheduledPush { .. }
    ) {
        push::check_policy(state, &review.summary, &current)?;
        let prior = push::approved(state, &alias, &current)?;
        if push::independent(&prior, &review.summary) {
            if let Actor::Publication {
                baseline,
                commit,
                job,
            }
            | Actor::ScheduledPush {
                baseline,
                commit,
                job,
            } = actor
            {
                publication::record_skip(state, &alias, *baseline, commit, *job)?;
            }
            tracing::info!(source=%alias,"Skipping independent Git change");
            return Ok(
                json!({"skipped":true,"reason":"Independent paths changed","serving_commit":prior["git"]["commit"],"candidate":review.summary["git"]["commit"],"impact":review.summary["git"]["impact"]}),
            );
        }
    }
    let mut result = review.summary.clone();
    result["previous"] = current["deployment_id"].clone();
    result["plan_id"] = Value::Null;
    result["expires_in"] = json!(0);
    if review.complete().is_err() {
        return Ok(result);
    }
    let bound = bindings(state, &review, &current)?.existing;
    let id = Uuid::new_v4();
    reg.plans.insert(
        id,
        Saved {
            owner: actor.clone(),
            created: Instant::now(),
            _slot: slot,
            static_files,
            review,
            current,
            bound,
        },
    );
    let weak = Arc::downgrade(reg);
    tokio::spawn(async move {
        tokio::time::sleep(TTL).await;
        if let Some(reg) = weak.upgrade() {
            reg.plans.remove(&id);
        }
    });
    result["plan_id"] = json!(id);
    result["expires_in"] = json!(TTL.as_secs());
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    plan_id: Uuid,
    confirm: bool,
}

impl Saved {
    fn recheck(&self, state: &AppState, actor: &Actor) -> Result<workload::Bindings> {
        ensure!(
            check(state, actor, &self.review)? == self.current,
            "Project changed. Review it again"
        );
        let b = bindings(state, &self.review, &self.current)?;
        ensure!(
            b.existing == self.bound,
            "Service changed. Review the project again"
        );
        Ok(b)
    }
    async fn restore_static(&mut self) -> Result<()> {
        let Some(files) = self.static_files.take() else {
            return Ok(());
        };
        let (dir, info) = static_context(files).await?;
        let prepared = kaien_build::source::prepare(dir.path(), "dockerfile").await?;
        ensure!(
            info == self.review.summary["static_site"]
                && prepared.summary["source_hash"] == self.review.summary["source_hash"]
                && prepared.summary["plan_hash"] == self.review.summary["plan_hash"],
            "Static snapshot changed. Review the folder again"
        );
        self.review.prepared = Some(prepared);
        Ok(())
    }

    async fn run(mut self, state: &AppState, actor: &Actor, id: Uuid) -> Result<Value> {
        self.recheck(state, actor)?;
        for service in self.bound.values() {
            kaien_orchestrator::services::execute(
                &state.db,
                &state.config,
                *service,
                "health",
                Default::default(),
            )
            .await
            .context("Bound service health check failed")?;
        }
        self.restore_static().await?;
        let image = match &self.review.prepared {
            Some(build) => build
                .build(
                    state
                        .config
                        .docker_socket
                        .to_str()
                        .context("Invalid Docker socket")?,
                )
                .await
                .context(
                    "Build failed. Check BuildKit, buildctl, Docker and project dependencies",
                )?,
            None => self.review.image.clone(),
        };
        let mut b = self.recheck(state, actor)?;
        for (binding, template) in b.create {
            let service = services::register(
                state,
                services::CreateServiceRequest {
                    name: binding.name,
                    template,
                },
            )
            .context("Service registration failed. Review services before retrying")?;
            kaien_orchestrator::services::execute(
                &state.db,
                &state.config,
                service.id,
                "provision",
                Default::default(),
            )
            .await
            .context("Provisioning failed. Inspect registered services before retrying")?;
            b.existing.insert(binding.variable, service.id);
        }
        let plan = self.review.summary;
        let launch = Launch {
            import_identity: plan["compose_import"]
                .is_object()
                .then(|| workload::image_provenance(&plan)),
            name: serde_json::from_value(plan["name"].clone())?,
            domain: serde_json::from_value(plan["domain"].clone())?,
            port: serde_json::from_value(plan["port"].clone())?,
            health_path: serde_json::from_value(plan["health_path"].clone())?,
            builder: serde_json::from_value(plan["builder"].clone())?,
            source_hash: serde_json::from_value(plan["source_hash"].clone())?,
            plan_hash: serde_json::from_value(plan["plan_hash"].clone())?,
            variables: self.review.variables,
            bindings: b.existing,
            image: image.clone(),
            expected_app: serde_json::from_value(self.current["app_id"].clone())?,
            previous: serde_json::from_value(self.current["deployment_id"].clone())?,
        };
        let (app, mut revision) = prepare(state, launch)
            .context("Project registration failed. Review the current app and services")?;
        if let Some(commit) = plan["git"]["commit"].as_str() {
            revision.commit = Some(commit.to_owned());
            revision.provenance = workload::git_provenance(&plan);
        }
        kaien_orchestrator::deploy::deploy_candidate(
            &app,
            &state.docker,
            &state.proxy,
            &state.db,
            (actor.trigger(), Some(&revision)),
            &state.config,
            id,
        )
        .await
        .context("Deployment failed. Inspect app history and service health")?;
        let verified = apps::verify_app_receipt(state, app.id, id)
            .context("Cannot verify receipt")?
            .context("Missing deployment receipt")?;
        ensure!(verified["verified"] == true, "Invalid deployment signature");
        let receipt = state
            .db
            .get_receipt(app.id, id)
            .context("Cannot read receipt")?
            .context("Missing receipt")?;
        workload::verified_result(
            plan,
            &serde_json::to_value(receipt)?,
            &lookup(state, &app.name).context("Cannot check current release")?,
            &image,
            app.id,
            id,
            state.config.https_port,
        )
    }
}

fn take(state: &AppState, actor: &Actor, input: Approval) -> Result<Saved> {
    actor.require(Capability::DeployProject)?;
    actor.require(Capability::Deploy)?;
    ensure!(input.confirm, "Explicit confirmation required");
    let reg = &state.projects;
    ensure!(
        reg.jobs.len() < 1024,
        "Deployment history full. Retry later"
    );
    let (_, saved) = reg
        .plans
        .remove_if(&input.plan_id, |_, s| s.owner.same(actor))
        .context("Unknown or expired plan. Review the project again")?;
    ensure!(
        saved.created.elapsed() < TTL,
        "Plan expired. Review the project again"
    );
    saved.recheck(state, actor)?;
    Ok(saved)
}

pub fn apply(state: &AppState, actor: &Actor, input: Approval) -> Result<Value> {
    let reg = &state.projects;
    let permit = reg
        .running
        .clone()
        .try_acquire_owned()
        .context("Builders busy. Retry shortly")?;
    let saved = take(state, actor, input)?;
    let id = Uuid::new_v4();
    let (job_state, owner) = (state.clone(), actor.clone());
    let name = saved.review.summary["name"]
        .as_str()
        .context("Missing app name")?;
    let tracked = if let Some(src) = state
        .config
        .git_sources
        .get(name)
        .filter(|s| publication::enabled(s))
    {
        let _guard = reg.admission.entry(name.to_owned()).or_default();
        let hash = publication::effective_hash(state, name, src)?;
        ensure!(
            saved.review.summary["source"] == name
                && saved.review.summary["git"]["policy_hash"] == hash,
            "Review the watched source again"
        );
        ensure!(!reg.pushes.contains_key(name), "Deployment already pending");
        reg.pushes.insert(name.to_owned(), id);
        Some(name.to_owned())
    } else {
        None
    };
    Ok(start_job(state, actor, id, tracked, async move {
        let _permit = permit;
        saved.run(&job_state, &owner, id).await
    }))
}

fn start_job(
    state: &AppState,
    actor: &Actor,
    id: Uuid,
    push: Option<String>,
    job: impl std::future::Future<Output = Result<Value>> + Send + 'static,
) -> Value {
    let db = state.db.clone();
    let reg = state.projects.clone();
    let response = json!({"job_id":id,"status":"queued"});
    reg.jobs.insert(
        id,
        Job {
            owner: actor.clone(),
            value: response.clone(),
        },
    );
    tokio::spawn(async move {
        reg.jobs.get_mut(&id).unwrap().value = json!({"job_id":id,"status":"running"});
        let result = tokio::spawn(job)
            .await
            .context("Deployment interrupted")
            .and_then(|r| r);
        let value = match result {
            Ok(result) => json!({"job_id":id,"status":"success","result":result}),
            Err(error) => {
                let mut failed = json!({"job_id":id,"status":"failed","error":error.to_string()});
                if let Some(check) = error.downcast_ref::<kaien_orchestrator::PrivateReadiness>() {
                    failed["private_readiness"] =
                        json!({"service":check.service,"port":check.port});
                }
                if let Ok(Some(log)) = db.get_deployment(id) {
                    failed["app_id"] = json!(log.app_id);
                    failed["deployment_id"] = json!(log.id);
                }
                failed
            }
        };
        reg.jobs.get_mut(&id).unwrap().value = value;
        if let Some(name) = push {
            reg.pushes.remove(&name);
        }
        let weak = Arc::downgrade(&reg);
        drop(reg);
        tokio::time::sleep(Duration::from_secs(3600)).await;
        if let Some(reg) = weak.upgrade() {
            reg.jobs.remove(&id);
        }
    });
    response
}

pub fn status(state: &AppState, actor: &Actor, id: Uuid) -> Result<Value> {
    actor.require(Capability::DeployProject)?;
    state
        .projects
        .jobs
        .get(&id)
        .filter(|j| {
            j.owner.same(actor)
                || (matches!(
                    j.owner,
                    Actor::Push(_) | Actor::Publication { .. } | Actor::ScheduledPush { .. }
                ) && matches!(actor, Actor::Cli | Actor::Session(_)))
        })
        .map(|j| j.value.clone())
        .context("Unknown or expired job")
}

fn respond(result: Result<Value>, ok: StatusCode) -> Response {
    match result {
        Ok(value) => (ok, Json(value)).into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response(),
    }
}
pub async fn list(State(s): State<AppState>, Extension(a): Extension<Actor>) -> Response {
    respond(sources(&s, &a), StatusCode::OK)
}
pub async fn review(
    State(s): State<AppState>,
    Extension(a): Extension<Actor>,
    body: Result<Json<Request>, JsonRejection>,
) -> Response {
    let Ok(Json(req)) = body else {
        return (StatusCode::BAD_REQUEST, "Invalid project request").into_response();
    };
    respond(plan(&s, &a, req).await, StatusCode::OK)
}
pub async fn submit(
    State(s): State<AppState>,
    Extension(a): Extension<Actor>,
    body: Result<Json<Approval>, JsonRejection>,
) -> Response {
    let Ok(Json(req)) = body else {
        return (StatusCode::BAD_REQUEST, "Invalid approval").into_response();
    };
    respond(apply(&s, &a, req), StatusCode::ACCEPTED)
}
pub async fn poll(
    State(s): State<AppState>,
    Extension(a): Extension<Actor>,
    Path(id): Path<Uuid>,
) -> Response {
    respond(status(&s, &a, id), StatusCode::OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestHarness;
    use kaien_state::models::ProjectSource;
    use std::fs;
    use Capability::*;

    const IMAGE: &str = include_str!("../../../../../examples/score.yaml");
    fn input() -> Request {
        Request {
            score_yaml: Some(IMAGE.into()),
            ..Default::default()
        }
    }
    fn approval(v: &Value) -> Approval {
        Approval {
            plan_id: serde_json::from_value(v["plan_id"].clone()).unwrap(),
            confirm: true,
        }
    }
    fn agent(caps: &[Capability]) -> Actor {
        Actor::Agent(AgentKey {
            id: "runner".into(),
            name: "Runner".into(),
            token_hash: "test".into(),
            created_at: String::new(),
            capabilities: caps.to_vec(),
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn compose_private_inputs_are_required_and_private_ports_are_never_published() {
        let harness = TestHarness::new();
        let state = &harness.state;
        let yaml = "services: {web: {image: 'nginx:alpine', expose: [80]}, worker: {image: 'api:v1', expose: [9000], environment: [TOKEN]}}";
        let mut draft = json!({"name":"import-group","compose_yaml":yaml,"public_service":"web"});
        let submit = |v| plan(state, &Actor::Cli, serde_json::from_value(v).unwrap());
        let preview = submit(draft.clone()).await.unwrap();
        assert_eq!(preview["missing_env"], json!(["TOKEN"]));
        assert!(preview["plan_id"].is_null());
        draft["inputs"] = json!({"TOKEN":"private-worker-value"});
        let result = submit(draft).await.unwrap();
        assert_eq!(result["port"], 80);
        assert_eq!(result["compose_import"]["public_environment"], json!([]));
        assert_eq!(result["compose_import"]["peers"]["worker"]["port"], 9000);
        assert!(!result.to_string().contains("private-worker-value"));
        let mut approved = result.clone();
        let peer = &mut approved["compose_import"]["peers"]["worker"];
        peer["digest"] = json!(format!("sha256:{}", "1".repeat(64)));
        let app = Uuid::new_v4();
        let op = Uuid::new_v4();
        let active = json!({"app_id":app,"deployment_id":op});
        let signed = json!({"id":op,"app_id":app,"domain":result["domain"],"image_digest":format!("sha256:{}","2".repeat(64)),
            "source":workload::image_provenance(&approved)});
        let verify = |input| {
            workload::verified_result(input, &signed, &active, "nginx:alpine", app, op, 443)
        };
        assert!(verify(result.clone()).is_ok());
        let mut changed = result;
        changed["compose_import"]["peers"]["worker"]["port"] = json!(7000);
        assert!(verify(changed).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn compose_import_requires_explicit_runtime_inputs_and_binds_the_approved_service() {
        let harness = TestHarness::new();
        let state = &harness.state;
        let yaml = "services: {web: {image: 'nginx:alpine', expose: [80], environment: [MODE]}}";
        let draft = json!({"name":"web-import","compose_yaml":yaml,"public_service":"web","health_path":"/"});
        let submit = |v| plan(state, &Actor::Cli, serde_json::from_value(v).unwrap());
        let preview = submit(draft.clone()).await.unwrap();
        assert_eq!(preview["missing_env"], json!(["MODE"]));
        assert!(preview["plan_id"].is_null());
        for extra in [
            json!({"public_service":"worker"}),
            json!({"port":9000}),
            json!({"inputs":{"UNDECLARED":"test"}}),
            json!({"source":"demo"}),
            json!({"score_yaml":IMAGE}),
            json!({"static_files":[]}),
            json!({"compose_yaml":"services: {web: {image: 'nginx:alpine', expose: [80], privileged: true}}"}),
        ] {
            let mut value = draft.clone();
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(submit(value).await.is_err());
        }
        let mut value = draft.clone();
        value["inputs"] = json!({"MODE":"synthetic-private-value"});
        let plan = submit(value).await.unwrap();
        assert_eq!(plan["image"], "nginx:alpine");
        assert_eq!(plan["port"], 80);
        assert_eq!(plan["compose_import"]["service"], "web");
        assert_eq!(plan["builder"], "image");
        assert!(plan["plan_id"].is_string());
        assert!(!plan.to_string().contains("synthetic-private-value"));
        let provenance = workload::image_provenance(&plan);
        assert!(provenance.contains("project:compose-import:"));
        assert!(!provenance.contains("synthetic-private-value"));
        let mut changed = plan.clone();
        changed["port"] = json!(8080);
        assert_ne!(workload::image_provenance(&changed), provenance);
        let saved = take(state, &Actor::Cli, approval(&plan)).unwrap();
        assert_eq!(saved.review.variables["MODE"], "synthetic-private-value");
        assert_eq!(saved.review.image, "nginx:alpine");
        assert!(saved.review.prepared.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn static_review_freezes_the_folder_and_rejects_source_overrides() {
        let harness = TestHarness::new();
        let state = &harness.state;
        let draft = |body: &str| {
            json!({
                "name":"docs-site", "domain":"docs.example",
                "static_files":[{"path":"index.html","base64":body}]
            })
        };
        let submit = |v| plan(state, &Actor::Cli, serde_json::from_value(v).unwrap());
        let a = submit(draft("aGVsbG8=")).await.unwrap();
        assert_eq!(a["static_site"]["files"], 1);
        assert_eq!(a["static_site"]["bytes"], 5);
        assert_eq!(a["builder"], "dockerfile");
        assert_eq!(a["port"], 80);
        assert_eq!(a["health_path"], "/index.html");
        assert!(a["plan_id"].is_string());
        assert!(!a.to_string().contains("aGVsbG8="));
        let b = submit(draft("d29ybGQ=")).await.unwrap();
        assert_ne!(a["source_hash"], b["source_hash"]);
        assert!(take(state, &Actor::Session([9; 32]), approval(&a)).is_err());
        let mut saved = take(state, &Actor::Cli, approval(&a)).unwrap();
        assert!(saved.review.prepared.is_none());
        let original = saved.static_files.clone();
        saved.static_files.as_mut().unwrap()[0].base64 = "d29ybGQ=".into();
        assert!(saved.restore_static().await.is_err());
        saved.static_files = original;
        saved.restore_static().await.unwrap();
        assert_eq!(
            saved.review.prepared.unwrap().summary["source_hash"],
            a["source_hash"]
        );
        assert!(take(state, &Actor::Cli, approval(&a)).is_err());

        let key = approval(&b).plan_id;
        state.projects.plans.get_mut(&key).unwrap().created -= TTL;
        assert!(take(state, &Actor::Cli, approval(&b)).is_err());
        assert!(!state.projects.plans.contains_key(&key));
        let changed = json!({"plan_id":a["plan_id"],"confirm":true,"static_files":[]});
        assert!(serde_json::from_value::<Approval>(changed).is_err());
        for extra in [
            json!({"repository":"owner/repo"}),
            json!({"source":"demo"}),
            json!({"builder":"dockerfile"}),
            json!({"score_yaml":IMAGE}),
            json!({"inputs":{"TOKEN":"example"}}),
            json!({"port":3000}),
            json!({"static_files":[{"path":"../index.html","base64":"YQ=="}]}),
        ] {
            let mut value = draft("aGVsbG8=");
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(submit(value).await.is_err());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dashboard_image_plan_uses_the_reviewed_manifest_and_keeps_inputs_private() {
        let harness = TestHarness::new();
        let body = include_str!("../../../../../ui/test/fixtures/docker-plan.json");
        let request: Request = serde_json::from_str(body).unwrap();
        let result = plan(&harness.state, &Actor::Cli, request).await.unwrap();
        assert_eq!(result["builder"], "image");
        assert_eq!(result["name"], "orders");
        assert_eq!(result["port"], 3000);
        assert_eq!(result["health_path"], "/ready");
        assert_eq!(result["domain"], "orders.example");
        assert_eq!(result["variable_keys"], json!(["API_TOKEN"]));
        assert_eq!(
            result["image"],
            format!("registry.example:5000/team/app@sha256:{}", "a".repeat(64))
        );
        assert!(!result.to_string().contains("private-secret-value"));
        let saved = harness
            .state
            .projects
            .plans
            .get(&approval(&result).plan_id)
            .unwrap();
        assert!(saved.review.prepared.is_none());
        assert_eq!(saved.review.variables["API_TOKEN"], "private-secret-value");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn direct_repository_permissions_do_not_cross_origins() {
        let h = TestHarness::new();
        let s = &h.state;
        let both = agent(&[
            DeployProject,
            Deploy,
            DeployRepository,
            DeployDengelRepository,
        ]);
        let shorthand = Request {
            repository: Some("demo/app".into()),
            ..Default::default()
        };
        assert!(plan(s, &both, shorthand)
            .await
            .unwrap_err()
            .to_string()
            .contains("provider"));
        let old = agent(&[DeployProject, Deploy, DeployRepository]);
        let new = agent(&[DeployProject, Deploy, DeployDengelRepository]);
        for (actor, github) in [(&old, true), (&new, false)] {
            let offerings = sources(s, actor).unwrap();
            assert_eq!(offerings["github_enabled"], github);
            assert_eq!(offerings["dengel_enabled"], !github);
        }
        for body in [
            json!({"repository":"https://git.dengel.dev/demo/app.git"}),
            json!({"repository":"https://dengel.dev/demo/app"}),
            json!({"provider":"dengel","repository":"demo/app"}),
        ] {
            let msg = plan(s, &old, serde_json::from_value(body).unwrap())
                .await
                .unwrap_err();
            assert!(msg.to_string().contains("deploy_dengel_repository"));
        }
        let github = json!({"repository":"demo/app"});
        assert!(plan(s, &new, serde_json::from_value(github).unwrap())
            .await
            .unwrap_err()
            .to_string()
            .contains("deploy_repository"));
        let disabled = TestHarness::with_config(|c| c.github_enabled = false);
        assert_eq!(
            sources(&disabled.state, &Actor::Cli).unwrap()["dengel_enabled"],
            false
        );
        let only_dengel = TestHarness::with_config(|c| {
            c.github_enabled = false;
            c.dengel_enabled = Some(true);
        });
        let allowed = sources(&only_dengel.state, &Actor::Cli).unwrap();
        assert_eq!(allowed["github_enabled"], false);
        assert_eq!(allowed["dengel_enabled"], true);
        for body in [
            json!({"provider":"dengel","source":"demo"}),
            json!({"provider":"github","repository":"https://dengel.dev/demo/app"}),
            json!({"provider":"dengel","repository":"https://github.com/demo/app"}),
            json!({"provider":"dengel","repository":"demo/app","branch":"candidate"}),
        ] {
            assert!(plan(s, &Actor::Cli, serde_json::from_value(body).unwrap())
                .await
                .is_err());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn existing_agents_do_not_gain_direct_repository_access() {
        let h = TestHarness::new();
        let actor = agent(&[DeployProject, Deploy, CreateApp, SetEnv]);
        let s = &h.state;
        assert_eq!(sources(s, &actor).unwrap()["github_enabled"], false);
        assert_eq!(sources(s, &Actor::Cli).unwrap()["github_enabled"], true);
        let request = Request {
            repository: Some("owner/repo".into()),
            ..Default::default()
        };
        let error = plan(s, &actor, request).await.unwrap_err();
        assert!(error.to_string().contains("deploy_repository"));
        for body in [
            json!({"branch":"test"}),
            json!({"source":"demo","repository":"owner/repo"}),
            json!({"repository":"file:///tmp/source"}),
        ] {
            assert!(plan(s, &Actor::Cli, serde_json::from_value(body).unwrap())
                .await
                .is_err());
        }
        let h = TestHarness::with_config(|config| config.github_enabled = false);
        let request = Request {
            repository: Some("owner/repo".into()),
            ..Default::default()
        };
        assert!(plan(&h.state, &Actor::Cli, request).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn router_rejects_anonymous_paths_and_mutable_approvals() {
        use crate::test_support::status_of;
        use axum::{body::Body, http::Request};
        let h = TestHarness::new();
        for (method, path) in [
            ("GET", "sources"),
            ("POST", "plan"),
            ("POST", "apply"),
            ("GET", "jobs/bad"),
        ] {
            let req = Request::builder()
                .method(method)
                .uri(format!("/api/projects/{path}"))
                .body(Body::empty())
                .unwrap();
            assert_eq!(status_of(h.admin_router(), req).await, 401);
        }
        for (path, body) in [
            ("plan", json!({"path":"/tmp"})),
            (
                "apply",
                json!({"plan_id":Uuid::new_v4(),"confirm":true,"domain":"changed.test"}),
            ),
        ] {
            let req = Request::post(format!("/api/projects/{path}"))
                .header("X-Kaien-CLI-Token", &h.state.config.cli_token)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            assert_eq!(status_of(h.admin_router(), req).await, 400);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plans_are_single_use_expiring_and_scoped_to_the_session() {
        let h = TestHarness::new();
        let s = &h.state;
        let a = Actor::session("first");
        let b = Actor::session("second");
        let p = plan(s, &a, input()).await.unwrap();
        assert!(apply(s, &b, approval(&p)).is_err());
        assert!(apply(
            s,
            &a,
            Approval {
                confirm: false,
                ..approval(&p)
            }
        )
        .is_err());
        let job = apply(s, &a, approval(&p)).unwrap();
        let id = serde_json::from_value(job["job_id"].clone()).unwrap();
        assert!(apply(s, &a, approval(&p)).is_err());
        assert!(status(s, &b, id).is_err());
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let job = status(s, &a, id).unwrap();
                if job["status"] == "failed" {
                    assert!(!job.to_string().contains("127.0.0.1"));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let p = plan(s, &a, input()).await.unwrap();
        s.projects
            .plans
            .get_mut(&approval(&p).plan_id)
            .unwrap()
            .created -= TTL;
        assert!(apply(s, &a, approval(&p)).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn missing_inputs_and_service_grants_never_authorize_mutations() {
        let h = TestHarness::new();
        let s = &h.state;
        let caps = [DeployProject, Deploy, CreateApp, SetEnv];
        for missing in 0..3 {
            let mut list = caps.to_vec();
            list.remove(missing);
            assert!(plan(s, &agent(&list), input()).await.is_err());
        }
        let env = || Request {
            score_yaml: Some(
                include_str!("../../../../../examples/score-env.yaml")
                    .replace("image: .", "image: nginx:alpine"),
            ),
            ..Default::default()
        };
        assert!(plan(s, &agent(&caps[..3]), env()).await.is_err());
        let result = plan(s, &agent(&caps), env()).await.unwrap();
        assert_eq!(result["missing_env"], json!(["API_TOKEN", "STAGE"]));
        assert!(result["plan_id"].is_null());
        let services = || Request {
            score_yaml: Some(
                include_str!("../../../../../examples/score-services.yaml")
                    .replace("image: .", "image: nginx:alpine"),
            ),
            ..Default::default()
        };
        assert!(plan(s, &agent(&caps), services()).await.is_err());
        let actor = agent(&[DeployProject, Deploy, CreateApp, SetEnv, ManageServices]);
        let result = plan(s, &actor, services()).await.unwrap();
        assert_eq!(result["missing_services"].as_array().unwrap().len(), 2);
        assert!(result["plan_id"].is_null());
        assert!(s.projects.plans.is_empty());
        let result = plan(
            s,
            &actor,
            Request {
                provision: vec!["db=16.6".into(), "cache=8.0.2".into()],
                ..services()
            },
        )
        .await
        .unwrap();
        assert!(result["plan_id"].is_string());
        assert!(apply(s, &agent(&caps), approval(&result)).is_err());
        assert!(s.db.list_services().unwrap().is_empty());
        assert!(s.db.list_apps().unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn operator_checkout_and_inputs_are_private_and_frozen() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("checkout");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("Dockerfile"), "FROM scratch").unwrap();
        let file = tmp.path().join("runtime");
        fs::write(&file, "KEY=synthetic-private-input").unwrap();
        let h = TestHarness::with_config(|c| {
            c.project_sources.insert(
                "demo".into(),
                ProjectSource {
                    path: path.clone(),
                    env_file: Some(file.clone()),
                },
            );
        });
        let s = &h.state;
        let req = || Request {
            source: Some("demo".into()),
            ..Default::default()
        };
        assert!(plan(
            s,
            &Actor::Cli,
            Request {
                source: Some("../demo".into()),
                ..Default::default()
            }
        )
        .await
        .is_err());
        assert!(plan(
            s,
            &Actor::Cli,
            Request {
                source: Some("demo".into()),
                ..input()
            }
        )
        .await
        .is_err());
        let p = plan(s, &Actor::Cli, req()).await.unwrap();
        let public = json!([sources(s, &Actor::Cli).unwrap(), p]).to_string();
        assert!(
            !public.contains(tmp.path().to_str().unwrap())
                && !public.contains("synthetic-private-input")
        );
        fs::write(path.join("Dockerfile"), "FROM alpine").unwrap();
        fs::write(&file, "KEY=changed").unwrap();
        let other = plan(s, &Actor::Cli, req()).await.unwrap();
        assert_ne!(other["source_hash"], p["source_hash"]);
        let saved = s.projects.plans.get(&approval(&p).plan_id).unwrap();
        assert_eq!(saved.review.variables["KEY"], "synthetic-private-input");
        assert_eq!(
            saved.review.prepared.as_ref().unwrap().summary["source_hash"],
            p["source_hash"]
        );
    }
}
