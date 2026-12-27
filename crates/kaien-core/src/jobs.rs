//! CLI for reviewed, one-shot agent jobs. The operator config is explicit and
//! only the controller can claim a stored plan for execution.
use crate::operator::Operator;
use anyhow::{ensure, Result};
use kaien_config::jobs::JobSpec;
use kaien_state::{
    job_schedules::{Schedule, ScheduleSpec},
    job_workers::{Worker, WorkerSpec},
    jobs::{JobRun, JobStatus},
    KaienConfig,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::json;
use std::{
    io::{IsTerminal, Read},
    path::PathBuf,
    time::Duration,
};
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
    /// Manage scoped job secret names and encrypted values
    #[command(subcommand)]
    Secrets(SecretAction),
    /// Configure and control durable job schedules
    #[command(subcommand)]
    Schedules(ScheduleAction),
    /// Configure and control persistent worker generations
    #[command(subcommand)]
    Workers(WorkerAction),
}

#[derive(clap::Subcommand)]
enum SecretAction {
    List {
        job: String,
    },
    /// Store a value using a masked prompt or explicitly selected stdin
    Set {
        job: String,
        name: String,
        #[arg(long)]
        stdin: bool,
    },
    Delete {
        job: String,
        name: String,
    },
}

#[derive(clap::Subcommand)]
enum ScheduleAction {
    /// Save a disabled schedule from a JSON specification
    Plan {
        file: PathBuf,
    },
    List,
    Status {
        id: Uuid,
    },
    Enable {
        id: Uuid,
        #[arg(long)]
        yes: bool,
    },
    Pause {
        id: Uuid,
    },
}

#[derive(clap::Subcommand)]
enum WorkerAction {
    /// Save a stopped worker from a JSON specification
    Plan {
        file: PathBuf,
    },
    List,
    Status {
        id: Uuid,
    },
    Start {
        id: Uuid,
        #[arg(long)]
        yes: bool,
    },
    Stop {
        id: Uuid,
    },
    Replace {
        id: Uuid,
        file: PathBuf,
        #[arg(long)]
        yes: bool,
    },
    Rollback {
        id: Uuid,
        #[arg(long)]
        yes: bool,
    },
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn approve(value: &impl Serialize, yes: bool, prompt: &str) -> Result<()> {
    if yes {
        return Ok(());
    }
    ensure!(
        std::io::stdin().is_terminal(),
        "Review the plan and pass --yes for unattended execution"
    );
    eprintln!("{}", serde_json::to_string_pretty(value)?);
    eprintln!("{prompt} [y/N]");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    ensure!(
        matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
        "Action cancelled"
    );
    Ok(())
}

fn read_json<T: DeserializeOwned>(path: &std::path::Path) -> Result<T> {
    let text = kaien_api::workload::read_file(path, None)?;
    Ok(serde_json::from_str(&text)?)
}

fn secret_path(job: &str, name: Option<&str>) -> Result<String> {
    ensure!(kaien_config::jobs::name_valid(job), "Invalid job name");
    if let Some(name) = name {
        ensure!(
            kaien_config::jobs::secret_valid(name),
            "Invalid secret name"
        );
        Ok(format!("/job-secrets/{job}/{name}"))
    } else {
        Ok(format!("/job-secrets/{job}"))
    }
}

async fn secrets(api: &Operator, action: SecretAction) -> Result<()> {
    match action {
        SecretAction::List { job } => {
            let result: Vec<String> = api.get(&secret_path(&job, None)?).await?;
            print_json(&result)
        }
        SecretAction::Set { job, name, stdin } => {
            let path = secret_path(&job, Some(&name))?;
            let value = if stdin {
                let mut value = String::new();
                std::io::stdin().take(65537).read_to_string(&mut value)?;
                value
            } else {
                ensure!(
                    std::io::stdin().is_terminal(),
                    "Use --stdin to supply a value without putting it in arguments"
                );
                rpassword::prompt_password("Secret value: ")?
            };
            ensure!(
                !value.is_empty() && value.len() <= 65536 && !value.contains('\0'),
                "Invalid secret value"
            );
            // Avoid Operator::send's response body error formatting for secret input.
            let response = api
                .request(reqwest::Method::POST, &path)
                .json(&json!({"value":value}))
                .timeout(Duration::from_secs(10))
                .send()
                .await?;
            ensure!(
                response.status().is_success(),
                "Unable to store job secret (HTTP {})",
                response.status()
            );
            print_json(&json!({"job":job,"name":name,"stored":true}))
        }
        SecretAction::Delete { job, name } => {
            let path = secret_path(&job, Some(&name))?;
            Operator::send(
                api.request(reqwest::Method::DELETE, &path)
                    .timeout(Duration::from_secs(10)),
            )
            .await?;
            print_json(&json!({"job":job,"name":name,"deleted":true}))
        }
    }
}

async fn schedules(api: &Operator, action: ScheduleAction) -> Result<()> {
    match action {
        ScheduleAction::Plan { file } => {
            let spec: ScheduleSpec = read_json(&file)?;
            spec.validate()?;
            let result: Schedule = api
                .post("/job-schedules", serde_json::to_value(spec)?)
                .await?
                .json()
                .await?;
            print_json(&result)
        }
        ScheduleAction::List => {
            let result: Vec<Schedule> = api.get("/job-schedules").await?;
            print_json(&result)
        }
        ScheduleAction::Status { id } => {
            let result: Schedule = api.get(&format!("/job-schedules/{id}")).await?;
            print_json(&result)
        }
        ScheduleAction::Enable { id, yes } => {
            let path = format!("/job-schedules/{id}");
            let result: Schedule = api.get(&path).await?;
            approve(&result, yes, "Enable this exact schedule?")?;
            let result: Schedule = api
                .post(
                    &format!("{path}/enable"),
                    json!({"enabled":true,"confirm":true}),
                )
                .await?
                .json()
                .await?;
            print_json(&result)
        }
        ScheduleAction::Pause { id } => {
            let result: Schedule = api
                .post(
                    &format!("/job-schedules/{id}/enable"),
                    json!({"enabled":false,"confirm":true}),
                )
                .await?
                .json()
                .await?;
            print_json(&result)
        }
    }
}

async fn workers(api: &Operator, action: WorkerAction) -> Result<()> {
    match action {
        WorkerAction::Plan { file } => {
            let spec: WorkerSpec = read_json(&file)?;
            spec.validate()?;
            let result: Worker = api
                .post("/job-workers", serde_json::to_value(spec)?)
                .await?
                .json()
                .await?;
            print_json(&result)
        }
        WorkerAction::List => {
            let result: Vec<Worker> = api.get("/job-workers").await?;
            print_json(&result)
        }
        WorkerAction::Status { id } => {
            let result: Worker = api.get(&format!("/job-workers/{id}")).await?;
            print_json(&result)
        }
        WorkerAction::Start { id, yes } => {
            let path = format!("/job-workers/{id}");
            let current: Worker = api.get(&path).await?;
            approve(&current, yes, "Enable this exact worker?")?;
            let result: Worker = api
                .post(
                    &format!("{path}/enable"),
                    json!({"enabled":true,"confirm":true,"expected_generation":current.generation}),
                )
                .await?
                .json()
                .await?;
            print_json(&result)
        }
        WorkerAction::Stop { id } => {
            let path = format!("/job-workers/{id}");
            let current: Worker = api.get(&path).await?;
            let result: Worker = api.post(&format!("{path}/enable"),json!({"enabled":false,"confirm":true,"expected_generation":current.generation})).await?.json().await?;
            print_json(&result)
        }
        WorkerAction::Replace { id, file, yes } => {
            let path = format!("/job-workers/{id}");
            let current: Worker = api.get(&path).await?;
            let spec: WorkerSpec = read_json(&file)?;
            spec.validate()?;
            approve(
                &spec,
                yes,
                "Replace this worker with the exact specification?",
            )?;
            let result: Worker = api
                .post(
                    &format!("{path}/update"),
                    json!({"spec":spec,"confirm":true,"expected_generation":current.generation}),
                )
                .await?
                .json()
                .await?;
            print_json(&result)
        }
        WorkerAction::Rollback { id, yes } => {
            let path = format!("/job-workers/{id}");
            let current: Worker = api.get(&path).await?;
            let previous = current
                .previous_spec
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("No previous worker specification"))?;
            approve(
                previous,
                yes,
                "Restore this exact previous worker specification?",
            )?;
            let result: Worker = api
                .post(
                    &format!("{path}/rollback"),
                    json!({"confirm":true,"expected_generation":current.generation}),
                )
                .await?
                .json()
                .await?;
            print_json(&result)
        }
    }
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
            ensure!(
                plan.status == JobStatus::Planned,
                "Job plan has already been used"
            );
            approve(&plan, yes, "Start this exact job plan?")?;
            let request = api
                .request(reqwest::Method::POST, &format!("{path}/start"))
                .json(&json!({"confirm": true}))
                .timeout(Duration::from_secs(60));
            let result: JobRun = Operator::send(request).await?.json().await?;
            print_json(&result)?;
            if result.status == JobStatus::Unknown {
                anyhow::bail!("Remote acknowledgement missing. Check kaien jobs status {id} before taking further action.");
            }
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
        Action::Secrets(action) => secrets(&api, action).await,
        Action::Schedules(action) => schedules(&api, action).await,
        Action::Workers(action) => workers(&api, action).await,
    }
}
