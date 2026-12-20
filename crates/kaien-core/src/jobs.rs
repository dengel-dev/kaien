//! CLI for reviewed, one-shot agent jobs. The operator config is explicit and
//! only the controller can claim a stored plan for execution.
use crate::operator::Operator;
use anyhow::{ensure, Result};
use kaien_config::jobs::JobSpec;
use kaien_state::{
    jobs::{JobRun, JobStatus},
    KaienConfig,
};
use serde::Serialize;
use serde_json::json;
use std::{io::IsTerminal, path::PathBuf, time::Duration};
use uuid::Uuid;

#[derive(clap::Args)]
pub struct Options {
    /// Trusted operator configuration outside the checkout
    #[arg(long, global = true, default_value = "/etc/kaien/kaien.toml")]
    config: PathBuf,
    #[command(subcommand)]
    action: Action,
}

#[derive(clap::Subcommand)]
enum Action {
    /// Check a job manifest offline without creating a plan
    Validate { file: PathBuf },
    /// Save an exact immutable plan on the controller; no execution
    Plan { file: PathBuf },
    /// Start a previously reviewed run exactly once
    Start {
        id: Uuid,
        /// Approve the stored plan without an interactive prompt
        #[arg(long)]
        yes: bool,
    },
    /// Show the run and its retained bounded terminal output
    Status { id: Uuid },
    /// List recent runs without their terminal output
    List,
    /// Request a graceful stop of a running job
    Stop { id: Uuid },
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn approve(run: &JobRun, yes: bool) -> Result<()> {
    ensure!(
        run.status == JobStatus::Planned,
        "Job plan has already been used"
    );
    ensure!(
        run.spec.secrets.is_empty() && run.spec.volumes.is_empty(),
        "This job runner does not yet support secrets or named volumes"
    );
    if yes {
        return Ok(());
    }
    ensure!(
        std::io::stdin().is_terminal(),
        "Review the plan and pass --yes for unattended execution"
    );
    eprintln!("{}", serde_json::to_string_pretty(run)?);
    eprintln!("Start this exact job plan? [y/N]");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    ensure!(
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
        "Job start cancelled"
    );
    Ok(())
}

pub async fn run(options: Options) -> Result<()> {
    let Options { config, action } = options;
    if let Action::Validate { file } = &action {
        return print_json(&JobSpec::from_file(file)?);
    }
    let cfg: KaienConfig = toml::from_str(&kaien_api::workload::read_file(&config, None)?)
        .map_err(|_| anyhow::anyhow!("Invalid operator config"))?;
    let api = Operator::with_config(&cfg)?;
    match action {
        Action::Validate { .. } => unreachable!(),
        Action::Plan { file } => {
            let spec = JobSpec::from_file(file)?;
            let result: JobRun = api
                .post("/jobs", serde_json::to_value(spec)?)
                .await?
                .json()
                .await?;
            print_json(&result)
        }
        Action::Start { id, yes } => {
            let path = format!("/jobs/{id}");
            let plan: JobRun = api.get(&path).await?;
            approve(&plan, yes)?;
            let request = api
                .request(reqwest::Method::POST, &format!("{path}/start"))
                .json(&json!({"confirm": true}))
                .timeout(Duration::from_secs(60));
            let result: JobRun = Operator::send(request).await?.json().await?;
            print_json(&result)?;
            ensure!(
                matches!(
                    result.status,
                    JobStatus::Starting | JobStatus::Running | JobStatus::Succeeded
                ),
                "Job did not start successfully; inspect its run status"
            );
            Ok(())
        }
        Action::Status { id } => {
            let result: JobRun = api.get(&format!("/jobs/{id}")).await?;
            print_json(&result)
        }
        Action::List => {
            let result: Vec<JobRun> = api.get("/jobs").await?;
            print_json(&result)
        }
        Action::Stop { id } => {
            let result: JobRun = api
                .post(&format!("/jobs/{id}/stop"), json!({}))
                .await?
                .json()
                .await?;
            print_json(&result)
        }
    }
}
