use crate::operator::Operator;
use crate::view::{interactive, View};
use anyhow::{bail, ensure, Context, Result};
use kaien_api::workload::{self, env_file, read_file, Bindings, Request};
use kaien_state::{KaienConfig, Service};
use serde_json::{json, Value};
use std::{collections::BTreeMap, io::IsTerminal, path::PathBuf, time::Duration};
use uuid::Uuid;

#[derive(clap::Args)]
#[command(group(clap::ArgGroup::new("git_source").args(["source","repository"])))]
pub struct Deploy {
    /// Manual deploy from a public Dengel Git or GitHub URL. Omit the value to choose interactively.
    #[arg(long,num_args=0..=1,default_missing_value="",conflicts_with_all=["directory","source","list_sources"])]
    repository: Option<String>,
    /// Specify the origin for owner/name (legacy shorthand defaults to GitHub)
    #[arg(long, requires="repository", value_parser=["dengel","github"])]
    provider: Option<String>,
    /// Git branch to review (default main or configured branch)
    #[arg(long, requires = "git_source")]
    branch: Option<String>,
    /// Path within the repository, relative to its root
    #[arg(long, requires = "git_source")]
    subdirectory: Option<String>,
    /// Deploy a saved source. Approve once to enable configured automatic updates.
    #[arg(long, conflicts_with = "directory")]
    source: Option<String>,
    /// Plan a Score image or override a named checkout's workload
    #[arg(long, conflicts_with = "directory")]
    score_file: Option<PathBuf>,
    /// List saved sources, automatic update policies and Dengel publication status as JSON
    #[arg(long,conflicts_with_all=["directory","source","score_file","yes","plan"])]
    list_sources: bool,
    #[arg(default_value = ".")]
    directory: PathBuf,
    /// Review without deploying. Directory reviews are offline
    #[arg(long, conflicts_with = "yes")]
    plan: bool,
    /// Approve this deployment without prompting
    #[arg(long)]
    yes: bool,
    #[arg(long, default_value="auto",value_parser=["auto","railpack","dockerfile"])]
    builder: String,
    #[arg(long)]
    name: Option<String>,
    /// Host without scheme or port (defaults to NAME.localhost for new apps)
    #[arg(long)]
    domain: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    health_path: Option<String>,
    /// Trusted operator configuration outside the checkout
    #[arg(long, default_value = "/etc/kaien/kaien.toml")]
    config: PathBuf,
    /// Runtime KEY=value inputs outside the checkout, one per line
    #[arg(long)]
    env_file: Option<PathBuf>,
    /// Create a managed Score resource, e.g. --provision db=16.7
    #[arg(long, value_name = "RESOURCE=VERSION")]
    provision: Vec<String>,
    /// Allow a Score resource to use an existing healthy service by name
    #[arg(long, value_name = "RESOURCE")]
    bind: Vec<String>,
}

async fn provision(api: &Operator, services: Bindings) -> Result<BTreeMap<String, Uuid>> {
    let mut ids = services.existing;
    for (s, template) in services.create {
        let service = api
            .post("/services", json!({"name":s.name,"template":template}))
            .await?
            .json::<Service>()
            .await?;
        api.service(&service.name, "provision", None)
            .await
            .with_context(|| {
                format!(
                    "Review retained service {} before retrying with --bind",
                    s.name
                )
            })?;
        ids.insert(s.variable.clone(), service.id);
    }
    Ok(ids)
}

async fn receipt(api: &Operator, app: Uuid, op: Uuid) -> Result<Value> {
    let base = format!("/apps/{app}");
    let path = format!("{base}/deployments/{op}");
    let start = tokio::time::Instant::now();
    loop {
        ensure!(
            start.elapsed() < Duration::from_secs(900),
            "Timed out waiting for {op}. Inspect deployment status before retrying"
        );
        let response = api
            .request(reqwest::Method::GET, &path)
            .timeout(Duration::from_secs(10))
            .send()
            .await?;
        if response.status() != reqwest::StatusCode::NOT_FOUND
            || start.elapsed() > Duration::from_secs(15)
        {
            let log = response.error_for_status()?.json::<Value>().await?;
            match log["status"].as_str() {
                Some("Success") => break,
                Some("Running") => (),
                _ => bail!(
                    "Deployment {op} failed. Check the app port, readiness path and deployment log"
                ),
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let proof: Value = api.get(&format!("{base}/receipts/{op}/verify")).await?;
    ensure!(
        proof["verified"] == true && proof["receipt_id"] == json!(op),
        "Invalid deployment signature"
    );
    let receipts: Vec<Value> = api.get(&format!("{base}/receipts")).await?;
    receipts
        .into_iter()
        .find(|r| r["id"] == json!(op) && r["app_id"] == json!(app))
        .context("Missing signed deployment receipt")
}

// Use the resolved repository, including pinned aliases where public URL input
// may be disabled. These descriptions never grant or change deployment policy.
pub(crate) fn update_policy(repo: &str, automatic: bool) -> &'static str {
    if !automatic {
        return "Manual deployment. For automatic updates choose a saved source with auto-deploy enabled.";
    }
    if kaien_build::git_project::is_dengel(repo) {
        "After manual deployment, Kaien checks published main about every 60 seconds and deploys new revisions automatically. Proposals wait."
    } else {
        "After manual deployment, authenticated pushes deploy automatically."
    }
}

pub(crate) const REAPPROVAL: &str =
    "Rollback or changes to Score, settings or services require fresh approval.";

pub(crate) fn publication_for<'a>(
    listing: &'a Value,
    alias: &str,
    repository: &str,
    branch: &str,
    folder: &str,
) -> Option<&'a Value> {
    let source = listing["sources"].as_array()?.iter().find(|row| {
        let git = &row["git"];
        row["name"] == alias
            && git["auto_deploy"] == true
            && git["repository"] == repository
            && git["branch"] == branch
            && git["subdirectory"] == folder
    })?;
    source.get("publication")
}

pub(crate) fn publication_status(status: &Value, details: bool) -> String {
    let label = match status["state"].as_str() {
        Some("awaiting_approval") => {
            "Awaiting approval. Deploy this source manually to start updates."
        }
        Some("watching") => "Watching published main.",
        Some("waiting_for_push") => "Waiting for an authenticated Git push.",
        Some("unchanged") => "Only independent folders changed. No deployment needed.",
        Some("deploying") if status["provider"] == "github" => {
            "Deploying an authenticated Git push."
        }
        Some("deploying") => "Deploying published main.",
        Some("deferred") => "Update deferred until a deployment window opens.",
        Some("review_required") => "Review required. Check the source and deploy manually.",
        Some("unavailable") => "Publication status unavailable. Check source access.",
        _ => return "Publication status unavailable. Check source access.".into(),
    };
    let mut message = label.to_owned();
    for (field, title) in [("serving_commit", "Serving"), ("commit", "Candidate")] {
        if field == "commit" && status["commit"] == status["serving_commit"] {
            continue;
        }
        if let Some(commit) = status[field].as_str().filter(|s| {
            matches!(s.len(), 40 | 64)
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        }) {
            let hash = if details { commit } else { &commit[..12] };
            let title = if field == "commit" && status["state"] == "watching" {
                "Serving"
            } else {
                title
            };
            message += &format!("\n{title}  {hash}");
        }
    }
    if let Some(count) = status["pending_count"].as_u64() {
        message += &format!("\nPending authenticated candidates  {count}");
    }
    if let Some(time) = status["next_window_at"]
        .as_str()
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
    {
        message += &format!(
            "\nNext window  {} UTC",
            time.with_timezone(&chrono::Utc).format("%Y-%m-%d %H:%M")
        );
    }
    if details {
        for (field, title) in [("receipt_id", "Serving receipt"), ("job_id", "Job")] {
            if let Some(id) = status[field].as_str().and_then(|v| Uuid::parse_str(v).ok()) {
                message += &format!("\n{title}  {id}");
            }
        }
    }
    message
}

fn cli_policy(git: &Value) -> String {
    let automatic = git["auto_deploy"] == true;
    let mut text =
        update_policy(git["repository"].as_str().unwrap_or_default(), automatic).to_owned();
    if automatic {
        if git["deployment_windows"].is_array() {
            text += "\nAutomatic admission is limited to the configured UTC deployment windows.";
        }
        text += "\n";
        text += REAPPROVAL;
    } else {
        text += " Use --source NAME.";
    }
    text += " See kaien deploy --list-sources.";
    text
}

fn describe(plan: &Value, view: View) -> Result<String> {
    if !view.guided() {
        return Ok(serde_json::to_string_pretty(plan)?);
    }
    // Display only reviewed settings. Control characters must never reach the terminal.
    let text = |v: &Value| match v {
        Value::String(s) => s.escape_debug().to_string(),
        Value::Array(values) => values
            .iter()
            .map(|item| item.as_str().unwrap_or_default().escape_debug().to_string())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Null => "none".to_owned(),
        _ => v.to_string(),
    };
    let mut lines = vec![];
    let git = &plan["git"];
    let impact = if plan["verified"] == true {
        "Verified release of"
    } else if plan["previous"].is_null() {
        "Deploy"
    } else {
        "Replace the active release of"
    };
    lines.push(format!(
        "{impact} {} at {}.",
        text(&plan["name"]),
        text(&plan["domain"])
    ));
    if !plan["url"].is_null() {
        lines.push(format!("Open {}", text(&plan["url"])))
    }
    if !plan["deployment_id"].is_null() {
        lines.push(format!("Signed receipt {}", text(&plan["deployment_id"])))
    }
    if !git.is_null() {
        let origin = match git["repository"].as_str() {
            Some(url) if url.starts_with("https://git.dengel.dev/") => "Dengel Git (published)",
            Some(url) if url.starts_with("https://github.com/") => "GitHub",
            _ => "Git",
        };
        lines.push(format!(
            "{origin} {} / branch {} / folder {} / commit {}",
            text(&git["repository"]),
            text(&git["branch"]),
            text(&git["subdirectory"]),
            text(&git["commit"])
        ));
        lines.push(cli_policy(git));
    }
    for (field, label) in [
        ("source", "Source"),
        ("image", "Image"),
        ("variable_keys", "Runtime inputs"),
    ] {
        if !plan[field].is_null() && plan[field] != json!([]) {
            lines.push(format!("{label} {}", text(&plan[field])));
        }
    }
    lines.push(format!(
        "Use {} on port {} and check readiness at {}.",
        text(&plan["builder"]),
        plan["port"],
        text(&plan["health_path"])
    ));
    for key in ["analysis", "capacity"] {
        if let Some(line) = plan[key]["summary"].as_str() {
            lines.push(line.to_owned());
        }
    }
    for service in plan["services"].as_array().into_iter().flatten() {
        let name = service["name"].as_str().context("Missing service name")?;
        let action = match plan["approvals"].get(name) {
            None => "Choose --bind or --provision for".into(),
            Some(Value::Null) => "Connect existing".into(),
            Some(version) => format!("Provision or reuse version {} of", text(version)),
        };
        lines.push(format!(
            "{action} {} {name} for {}.",
            text(&service["kind"]),
            text(&service["variable"])
        ));
    }
    if plan["missing_env"]
        .as_array()
        .is_some_and(|v| !v.is_empty())
    {
        lines.push(format!(
            "Supply {} with --env-file and plan again.",
            text(&plan["missing_env"])
        ));
    }
    if plan["capacity"]["monthly_eur_cents"].is_number() {
        lines.push("Estimate only. Check service and provider charges before approving.".into());
    } else {
        lines.push("Price unknown. Check hosting and service costs with your provider.".into());
    }
    Ok(lines.join("\n"))
}
fn confirm(yes: bool, plan: &Value, view: &mut View) -> Result<()> {
    if yes {
        return Ok(());
    }
    crate::brand::approval();
    loop {
        eprintln!("{}", describe(plan, *view)?);
        ensure!(
            std::io::stdin().is_terminal(),
            "Review --plan and pass --yes for unattended deployment"
        );
        if interactive() && !view.guided() && !plan["capacity"]["monthly_eur_cents"].is_number() {
            eprintln!("Price unknown. Check hosting and service costs before approving.");
        }
        let other = if view.guided() { "Developer" } else { "Guided" };
        eprintln!("Deploy and apply listed service approvals? [y/N] or [v] for {other}");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => return Ok(()),
            "v" if interactive() => {
                if let Err(err) = view.toggle() {
                    eprintln!("{err}")
                }
            }
            _ => bail!("Deployment cancelled"),
        }
    }
}

fn display(pref: Option<View>, default: bool, yes: bool) -> View {
    if yes || !interactive() {
        View::Developer
    } else {
        View::select(pref, default)
    }
}

fn guided_job_status(id: Uuid, job: &Value) -> String {
    match job["status"].as_str() {
        Some("failed") => {
            let reason = job["error"]
                .as_str()
                .unwrap_or("Check the deployment logs.");
            format!("Deployment {id} failed. {reason}")
        }
        Some("queued") => format!("Deployment {id} is queued. Check again shortly."),
        Some("running") => format!("Deployment {id} is running. Check again shortly."),
        Some("success") if job["result"]["skipped"] == true => {
            let commit = |key: &str| {
                job["result"][key]
                    .as_str()
                    .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .unwrap_or("unknown")
            };
            format!(
                "Deployment {id} skipped. Only independent paths changed in {}. Still serving {}.",
                commit("candidate"),
                commit("serving_commit")
            )
        }
        Some("success") => format!("Deployment {id} finished without a matching verified receipt."),
        _ => format!("Deployment {id} status is unavailable. Check again shortly."),
    }
}

#[derive(clap::Args)]
pub struct Publication {
    /// Saved source alias matching the deployed app name
    #[arg(value_parser = publication_alias)]
    alias: String,
    /// Trusted operator configuration outside the checkout
    #[arg(long, global = true, default_value = "/etc/kaien/kaien.toml")]
    config: PathBuf,
    #[command(subcommand)]
    action: PublicationAction,
}

#[derive(clap::Subcommand)]
enum PublicationAction {
    /// Read the current deployment ID, publication state and drain status
    Status,
    /// Pause automatic updates. Wait for drained=true before recovery
    Pause {
        /// Current deployment ID from status
        #[arg(long)]
        expected_deployment: Uuid,
    },
    /// Leave the pause. Review and deploy again to authorize automatic updates
    Resume {
        /// Current deployment ID from status after recovery
        #[arg(long)]
        expected_deployment: Uuid,
    },
    /// Clear a deleted app's pause. Requires fresh review before publication
    ResetUnbound {
        /// Generation from paused_unbound status
        #[arg(long)]
        expected_generation: Uuid,
    },
}

fn publication_alias(alias: &str) -> Result<String, String> {
    if (1..=63).contains(&alias.len())
        && !alias.starts_with('-')
        && !alias.ends_with('-')
        && alias
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        Ok(alias.to_owned())
    } else {
        Err("Expected a single lowercase DNS label".into())
    }
}

async fn publication_request(api: &Operator, opts: &Publication) -> Result<Value> {
    let path = format!("/projects/publication/{}", opts.alias);
    let body = match opts.action {
        PublicationAction::Status => return api.get(&path).await,
        PublicationAction::Pause {
            expected_deployment,
        } => json!({"action":"pause","expected_deployment":expected_deployment}),
        PublicationAction::Resume {
            expected_deployment,
        } => json!({"action":"resume","expected_deployment":expected_deployment}),
        PublicationAction::ResetUnbound {
            expected_generation,
        } => json!({"action":"reset_unbound","expected_generation":expected_generation}),
    };
    Ok(api.post(&path, body).await?.json().await?)
}

fn operator_config(path: &std::path::Path) -> Result<KaienConfig> {
    toml::from_str(&read_file(path, None)?).map_err(|_| anyhow::anyhow!("Invalid operator config"))
}

pub async fn publication(opts: Publication) -> Result<()> {
    let cfg = operator_config(&opts.config)?;
    let result = publication_request(&Operator::with_config(&cfg)?, &opts).await?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

pub async fn status(id: Uuid, config: &std::path::Path, preference: Option<View>) -> Result<()> {
    let cfg = operator_config(config)?;
    let job: Value = Operator::with_config(&cfg)?
        .get(&format!("/projects/jobs/{id}"))
        .await?;
    let view = display(preference, cfg.guided_by_default, false);
    if !view.guided() {
        println!("{}", serde_json::to_string_pretty(&job)?);
    } else if job["status"] == "success"
        && job["result"]["verified"] == true
        && job["result"]["deployment_id"] == json!(id)
    {
        println!("{}", describe(&job["result"], view)?);
    } else {
        println!("{}", guided_job_status(id, &job));
        if let Some(app) = job["app_id"]
            .as_str()
            .filter(|_| job["status"] != "success" || job["result"]["skipped"] != true)
        {
            println!("Check readiness and logs in /apps/{app}/deployments before retrying.");
        }
        println!("Full details with kaien project-status {id} --view developer");
    }
    Ok(())
}

async fn remote(
    api: Operator,
    request: Request,
    preview: bool,
    yes: bool,
    mut view: View,
) -> Result<()> {
    let plan: Value = Operator::send(
        api.request(reqwest::Method::POST, "/projects/plan")
            .json(&request)
            .timeout(Duration::from_secs(240)),
    )
    .await?
    .json()
    .await?;
    // Keep the plan and all machine-readable output untouched. Publication state
    // is an advisory snapshot, independent of the exact revision under review.
    let git = &plan["git"];
    if interactive() && !yes && !git.is_null() {
        if !view.guided() {
            eprintln!("{}", cli_policy(git));
        }
        if git["auto_deploy"] == true
            && (git["deployment_windows"].is_array()
                || git["repository"]
                    .as_str()
                    .is_some_and(kaien_build::git_project::is_dengel))
        {
            if let Some(alias) = request.source.as_deref() {
                let listing = api
                    .get::<Value>("/projects/sources")
                    .await
                    .unwrap_or_default();
                let status = publication_for(
                    &listing,
                    alias,
                    git["repository"].as_str().unwrap_or_default(),
                    git["branch"].as_str().unwrap_or_default(),
                    git["subdirectory"].as_str().unwrap_or_default(),
                )
                .unwrap_or(&Value::Null);
                eprintln!("{}", publication_status(status, !view.guided()));
            }
        }
    }
    if preview {
        println!("{}", describe(&plan, view)?);
        return Ok(());
    }
    if plan["plan_id"].is_null() {
        eprintln!("{}", describe(&plan, view)?);
        bail!("Complete the missing inputs and service approvals before deploying");
    }
    confirm(yes, &plan, &mut view)?;
    let queued: Value = api
        .post(
            "/projects/apply",
            json!({"plan_id":plan["plan_id"],"confirm":true}),
        )
        .await?
        .json()
        .await?;
    let id: Uuid = serde_json::from_value(queued["job_id"].clone())?;
    eprintln!(
        "Waiting for deployment {id}. Inspect with kaien project-status {id} --view developer"
    );
    let start = tokio::time::Instant::now();
    loop {
        ensure!(
            start.elapsed() < Duration::from_secs(3600),
            "Timed out waiting for {id}. Inspect the job before retrying"
        );
        let job: Value = api.get(&format!("/projects/jobs/{id}")).await?;
        match job["status"].as_str() {
            Some("queued" | "running") => tokio::time::sleep(Duration::from_secs(1)).await,
            Some("success")
                if job["result"]["verified"] == true
                    && job["result"]["deployment_id"] == json!(id) =>
            {
                println!("{}", describe(&job["result"], view)?);
                return Ok(());
            }
            _ => bail!(
                "{}",
                job["error"].as_str().unwrap_or("Cannot verify deployment")
            ),
        }
    }
}

pub async fn run(mut opts: Deploy, preference: Option<View>) -> Result<()> {
    if opts.repository.as_deref() == Some("") {
        ensure!(
            interactive() && !opts.yes,
            "Provide a repository URL or specify --provider and --repository owner/name"
        );
        if opts.provider.is_none() {
            eprintln!("Choose [d] Dengel Git (published main) or [g] GitHub.");
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            opts.provider = Some(
                match answer.trim().to_ascii_lowercase().as_str() {
                    "d" | "dengel" => "dengel",
                    "g" | "github" => "github",
                    _ => bail!("Choose a provider before planning"),
                }
                .to_owned(),
            );
        }
        eprintln!("Enter owner/name or the HTTPS URL.");
        let mut repo = String::new();
        std::io::stdin().read_line(&mut repo)?;
        ensure!(!repo.trim().is_empty(), "Enter a repository");
        opts.repository = Some(repo.trim().into());
    }
    let controller = opts.repository.is_some()
        || opts.source.is_some()
        || opts.score_file.is_some()
        || opts.list_sources;
    let root = if controller {
        None
    } else {
        let root = opts
            .directory
            .canonicalize()
            .context("Cannot open project directory")?;
        ensure!(
            root.is_dir() && root.parent().is_some(),
            "Choose a project directory"
        );

        Some(root)
    };
    let load = || -> Result<KaienConfig> {
        let raw = read_file(&opts.config, root.as_deref()).context(
            "Start Kaien and point --config to the operator config outside your project",
        )?;
        toml::from_str(&raw).map_err(|_| anyhow::anyhow!("Invalid operator config"))
    };
    if opts.list_sources {
        let aliases: Value = Operator::with_config(&load()?)?
            .get("/projects/sources")
            .await?;
        println!("{}", serde_json::to_string_pretty(&aliases)?);
        return Ok(());
    }
    let inputs = opts
        .env_file
        .as_ref()
        .map(|p| env_file(&read_file(p, root.as_deref())?))
        .transpose()?
        .unwrap_or_default();
    let request = Request {
        source: opts.source,
        repository: opts.repository,
        provider: opts.provider,
        branch: opts.branch,
        subdirectory: opts.subdirectory,
        compose_yaml: None,
        public_service: None,
        static_files: None,
        score_yaml: opts
            .score_file
            .as_ref()
            .map(|p| read_file(p, None))
            .transpose()?,
        builder: Some(opts.builder),
        name: opts.name,
        domain: opts.domain.clone(),
        port: opts.port,
        health_path: opts.health_path,
        inputs,
        bind: opts.bind,
        provision: opts.provision,
    };
    let Some(dir) = root.as_ref() else {
        let cfg = load()?;
        return remote(
            Operator::with_config(&cfg)?,
            request,
            opts.plan,
            opts.yes,
            display(preference, cfg.guided_by_default, opts.yes),
        )
        .await;
    };
    let derived = dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-")
        .trim_matches('-')
        .to_string();

    let mut review = request.review(Some(dir), &derived).await?;
    if let Some(spec) = load().ok().and_then(|c| c.capacity) {
        review.summary["capacity"] = kaien_build::source::analysis::estimate(&spec, 1)?;
    }
    if !opts.plan {
        if let Err(err) = review.complete() {
            if interactive() && !opts.yes {
                eprintln!(
                    "{}",
                    describe(
                        &review.summary,
                        display(
                            preference,
                            load().is_ok_and(|cfg| cfg.guided_by_default),
                            false
                        )
                    )?
                );
            }
            return Err(err);
        }
    }
    let workload::Review {
        summary: mut plan,
        prepared,
        variables: vars,
        services,
        approvals,
        image,
    } = review;
    let name = plan["name"].as_str().context("Missing name")?.to_owned();
    let mut domain = plan["domain"]
        .as_str()
        .context("Missing domain")?
        .to_owned();
    let mut current = json!({});
    let controller = if opts.plan {
        None
    } else {
        let config = load()?;
        let api = Operator::with_config(&config)?;
        current = api
            .get(&format!("/projects/current/{name}"))
            .await
            .context("Check the local Kaien controller and project name")?;
        if let Some(host) = current["domain"].as_str() {
            ensure!(
                opts.domain.is_none() || domain == host,
                "Cannot change an existing project route during deploy"
            );
            domain = host.to_string();
        }
        ensure!(
            !domain.eq_ignore_ascii_case(&config.domain)
                && !config
                    .admin_aliases
                    .iter()
                    .any(|d| domain.eq_ignore_ascii_case(d)),
            "Cannot replace the admin route"
        );
        let apps: Vec<Value> = api.get("/apps").await?;
        ensure!(
            !apps.iter().any(|app| app["id"] != current["app_id"]
                && app["domain"]
                    .as_str()
                    .is_some_and(|domains| domains.split(',').any(|route| route
                        .trim()
                        .split('/')
                        .next()
                        .is_some_and(|host| host.eq_ignore_ascii_case(&domain))))),
            "Domain already in use"
        );
        Some((api, config))
    };

    plan["domain"] = json!(domain);
    plan["previous"] = current["deployment_id"].clone();
    let mut view = display(
        preference,
        controller
            .as_ref()
            .is_none_or(|(_, cfg)| cfg.guided_by_default),
        opts.yes,
    );
    let Some((api, config)) = controller else {
        println!("{}", describe(&plan, view)?);
        return Ok(());
    };

    confirm(opts.yes, &plan, &mut view)?;
    let existing: Vec<Service> = if services.is_empty() {
        vec![]
    } else {
        api.get("/services").await?
    };
    let bindings = workload::check_bindings(&existing, &services, &approvals, &current)?;
    for s in &services {
        if bindings.existing.contains_key(&s.variable) {
            api.service(&s.name, "health", None)
                .await
                .context("Expected a healthy managed service")?;
        }
    }
    let image = match prepared.as_ref() {
        Some(build) => {
            eprintln!("Building {name} with {}", plan["builder"]);
            build
                .build(
                    config
                        .docker_socket
                        .to_str()
                        .context("Invalid socket path")?,
                )
                .await?
        }
        None => image,
    };
    let bindings = provision(&api, bindings).await?;
    let request = json!({
        "name": name,
        "domain": domain,
        "port": plan["port"],
        "health_path": plan["health_path"],
        "image": image,
        "builder": plan["builder"],
        "source_hash": plan["source_hash"],
        "plan_hash": plan["plan_hash"],
        "variables": vars,
        "bindings": bindings,
        "expected_app": current["app_id"],
        "previous": current["deployment_id"]
    });
    let launch = api
        .post("/projects", request)
        .await?
        .json::<Value>()
        .await?;
    let app: Uuid = serde_json::from_value(launch["app_id"].clone())?;
    let op: Uuid = serde_json::from_value(launch["deployment_id"].clone())?;
    eprintln!("Waiting for readiness and receipt for {op}");
    let signed = receipt(&api, app, op)
        .await
        .with_context(|| format!("Inspect deployment {op} for {name}"))?;

    let active: Value = api.get(&format!("/projects/current/{name}")).await?;
    let result =
        workload::verified_result(plan, &signed, &active, &image, app, op, config.https_port)?;
    println!("{}", describe(&result, view)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn publication_requires_a_safe_alias_and_exact_deployment_for_changes() {
        for alias in [
            "",
            ".",
            "..",
            "a/b",
            "a?b",
            "a#b",
            "a%2fb",
            "a-",
            &"x".repeat(64),
        ] {
            assert!(crate::Cli::try_parse_from(["kaien", "publication", alias, "status"]).is_err());
        }
        for action in ["pause", "resume"] {
            let cmd = ["kaien", "publication", "garden", action];
            assert!(crate::Cli::try_parse_from(cmd).is_err());
            assert!(crate::Cli::try_parse_from(
                cmd.into_iter().chain(["--expected-deployment", "bad"])
            )
            .is_err());
        }
    }

    #[tokio::test]
    async fn publication_uses_operator_get_and_conditional_post_without_retry() -> Result<()> {
        use axum::{
            http::{HeaderMap, StatusCode},
            routing::get,
            Json, Router,
        };
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let id = Uuid::new_v4();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let api = Operator::with_config(&KaienConfig {
            admin_port: listener.local_addr()?.port(),
            cli_token: "fixture".into(),
            ..Default::default()
        })?;
        let endpoint = get(move |headers: HeaderMap| async move {
            assert_eq!(headers["x-kaien-cli-token"], "fixture");
            Json(json!({"state":"watching","deployment_id":id,"drained":true}))
        })
        .post(
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["x-kaien-cli-token"], "fixture");
                counter.fetch_add(1, Ordering::SeqCst);
                if body["expected_deployment"] != json!(id)
                    && body["expected_generation"] != json!(id)
                {
                    return Err(StatusCode::CONFLICT);
                }
                Ok(Json(body))
            },
        );
        let app = Router::new().route("/api/projects/publication/garden-1", endpoint);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let parse = |args: &[&str]| -> Result<Publication> {
            let cli = crate::Cli::try_parse_from(
                ["kaien", "publication", "garden-1"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )?;
            let crate::Commands::Publication(opts) = cli.command else {
                unreachable!()
            };
            Ok(opts)
        };
        let status = parse(&["status", "--config", "operator.toml"])?;
        assert_eq!(status.config, PathBuf::from("operator.toml"));
        assert_eq!(
            publication_request(&api, &status).await?,
            json!({"state":"watching","deployment_id":id,"drained":true})
        );
        for action in ["pause", "resume"] {
            let change = parse(&[action, "--expected-deployment", &id.to_string()])?;
            assert_eq!(
                publication_request(&api, &change).await?,
                json!({"action":action,"expected_deployment":id})
            );
        }
        let reset = parse(&["reset-unbound", "--expected-generation", &id.to_string()])?;
        assert_eq!(
            publication_request(&api, &reset).await?,
            json!({"action":"reset_unbound","expected_generation":id})
        );
        assert!(parse(&["reset-unbound"]).is_err());
        assert!(parse(&["reset-unbound", "--expected-deployment", &id.to_string()]).is_err());
        let stale = parse(&[
            "pause",
            "--expected-deployment",
            &Uuid::new_v4().to_string(),
        ])?;
        assert!(publication_request(&api, &stale)
            .await
            .unwrap_err()
            .to_string()
            .contains("409"));
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        server.abort();
        Ok(())
    }

    #[test]
    fn guided_job_messages_explain_failures_and_unverified_results() {
        let id = Uuid::nil();
        let failed = json!({"status":"failed","error":"Review Score."});
        assert_eq!(
            guided_job_status(id, &failed),
            format!("Deployment {id} failed. Review Score.")
        );
        assert!(guided_job_status(id, &json!({"status":"success"}))
            .contains("without a matching verified receipt"));
        for state in ["queued", "running"] {
            assert!(
                guided_job_status(id, &json!({"status":state})).contains(&format!("is {state}."))
            );
        }
        let candidate = "a".repeat(40);
        let serving = "b".repeat(40);
        let mut skipped = json!({"status":"success","result":{"skipped":true,"candidate":candidate,"serving_commit":serving}});
        let message = guided_job_status(id, &skipped);
        assert!(message.contains(&format!("changed in {candidate}. Still serving {serving}.")));
        skipped["result"]["candidate"] = json!("untrusted\ninput");
        assert!(!guided_job_status(id, &skipped).contains("untrusted"));
        assert!(guided_job_status(id, &Value::Null).contains("unavailable"));
    }

    #[test]
    fn switching_presentation_preserves_approval_and_never_renders_input_values() {
        let review = json!({"name":"garden","plan_id":"approved-plan","previous":"old","domain":"garden.example.org","git":{"repository":"https://git.dengel.dev/demo/garden.git","commit":"a".repeat(40),"branch":"main","subdirectory":"site"},"health_path":"/ready","port":3010,"builder":"railpack","variable_keys":["API_KEY"],"missing_env":["API_KEY"],"services":[{"name":"db","kind":"postgres","variable":"DATABASE_URL"}],"approvals":{"db":"16.7"}});
        let mut extra = review.clone();
        extra["inputs"] = json!({"API_KEY":"value-never-displayed"});
        let guided = describe(&extra, View::Guided).unwrap();
        for word in [
            "Dengel Git",
            "Replace",
            "3010",
            "/ready",
            "API_KEY",
            "16.7",
            "Price unknown",
            "--env-file",
        ] {
            assert!(guided.contains(word), "{word}");
        }
        assert!(!guided.contains("value-never-displayed"));
        assert_eq!(
            serde_json::from_str::<Value>(&describe(&review, View::Developer).unwrap()).unwrap(),
            review
        );
        assert_eq!(describe(&review, View::Guided).unwrap(), guided);
    }

    #[test]
    fn git_policy_follows_alias_and_preserves_developer_json() -> Result<()> {
        for (host, trigger) in [
            ("git.dengel.dev", "published main"),
            ("github.com", "authenticated pushes"),
        ] {
            let mut plan = json!({"git":{"repository":format!("https://{host}/demo/site.git"), "auto_deploy":true}});
            let text = describe(&plan, View::Guided)?;
            assert!(
                text.contains(trigger)
                    && text.contains("manual deployment")
                    && text.contains("Rollback")
            );
            assert_eq!(text.contains("60 seconds"), host == "git.dengel.dev");
            assert_eq!(
                serde_json::from_str::<Value>(&describe(&plan, View::Developer)?)?,
                plan
            );
            plan["git"]["auto_deploy"] = json!(false);
            let manual = describe(&plan, View::Guided)?;
            assert!(manual.contains("Manual deployment") && manual.contains("--source NAME"));
            assert!(!manual.contains("deploy automatically"));
        }
        Ok(())
    }

    #[test]
    fn publication_status_only_exposes_known_states_and_valid_identifiers() {
        for (state, expected) in [
            ("awaiting_approval", "Awaiting approval"),
            ("watching", "Watching published main"),
            ("deploying", "Deploying published main"),
            ("unchanged", "No deployment needed"),
            ("review_required", "Review required"),
            ("unavailable", "unavailable"),
            ("hidden", "unavailable"),
        ] {
            let rendered = publication_status(
                &json!({"state":state,"commit":"hidden","job_id":"hidden","error":"hidden"}),
                true,
            );
            assert!(rendered.contains(expected) && !rendered.contains("hidden"));
        }
    }
}
