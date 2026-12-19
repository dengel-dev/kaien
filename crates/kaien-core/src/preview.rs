//! Private preview operations shared by the operator CLI and dashboard.
//! The controller owns eligibility, authorization and release identity.
mod presentation;
#[cfg(test)]
mod tests;

use crate::{
    operator::Operator,
    view::{interactive, View},
};
use anyhow::{bail, ensure, Context, Result};
use clap::{Args, Subcommand};
use kaien_state::{fleet::is_digest, KaienConfig};
pub(crate) use presentation::{describe, field};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

#[derive(Args)]
pub struct Options {
    /// Local operator config, outside the project being reviewed
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Clone, Args)]
pub(crate) struct Gate {
    /// Preview ID
    pub id: Uuid,
    /// Exact sha256 digest returned by request
    #[arg(long)]
    pub approval_id: String,
    /// Confirm the specified digest without prompting
    #[arg(long)]
    pub yes: bool,
}

#[derive(Clone, Subcommand)]
pub(crate) enum Action {
    /// List configured preview sources and visible previews
    List,
    /// Build or reuse a private preview for a configured source alias
    Create {
        source: String,
        #[arg(long)]
        commit: Option<String>,
    },
    /// Build and verify an exact commit and request review without promoting
    Prepare {
        /// Configured source alias from preview list
        source: String,
        /// Full reviewed Git commit, 40 lowercase hexadecimal characters
        #[arg(long)]
        commit: String,
    },
    /// Read the preview, current checks and release identity
    Inspect { id: Uuid },
    /// Read the preview's private response through the authenticated controller
    Open { id: Uuid },
    /// Run route, worker and runtime checks again. This invalidates prior approval
    Verify { id: Uuid },
    /// Request promotion of the verified candidate to staging
    Request { id: Uuid },
    /// Approve the exact requested release without deploying
    Approve(Gate),
    /// Promote the approved image to staging
    Promote(Gate),
    /// Return staging to its previous compatible release
    Rollback {
        id: Uuid,
        /// Current live_id from inspect
        #[arg(long)]
        expected_live: Uuid,
        /// Confirm recovery of the previous release without prompting
        #[arg(long)]
        yes: bool,
    },
    /// Discard a private preview and its disposable data
    Destroy {
        id: Uuid,
        /// Confirm discard without prompting
        #[arg(long)]
        yes: bool,
    },
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Create { .. } => "create",
            Self::Prepare { .. } => "prepare",
            Self::Inspect { .. } => "inspect",
            Self::Open { .. } => "open",
            Self::Verify { .. } => "verify",
            Self::Request { .. } => "request",
            Self::Approve(_) => "approve",
            Self::Promote(_) => "promote",
            Self::Rollback { .. } => "rollback",
            Self::Destroy { .. } => "destroy",
        }
    }

    fn id(&self) -> Option<Uuid> {
        match self {
            Self::List | Self::Create { .. } | Self::Prepare { .. } => None,
            Self::Inspect { id }
            | Self::Open { id }
            | Self::Verify { id }
            | Self::Request { id }
            | Self::Rollback { id, .. }
            | Self::Destroy { id, .. } => Some(*id),
            Self::Approve(gate) | Self::Promote(gate) => Some(gate.id),
        }
    }

    fn yes(&self) -> bool {
        match self {
            Self::Approve(g) | Self::Promote(g) => g.yes,
            Self::Rollback { yes, .. } | Self::Destroy { yes, .. } => *yes,
            _ => false,
        }
    }

    pub fn confirmation(&self) -> Option<&'static str> {
        Some(match self {
            Self::Approve(_) => "Approve this exact staging release? This does not deploy it.",
            Self::Promote(_) => "Replace the staging release with this approved image?",
            Self::Rollback { .. } => {
                "Restore the previous staging release? Data and queues stay as they are."
            }
            Self::Destroy { .. } => "Discard this private preview and its disposable data?",
            _ => return None,
        })
    }

    pub fn question(&self, item: &Value) -> Option<&'static str> {
        if matches!(self, Self::Verify { .. }) && item["approval_id"].is_string() {
            Some("Verify again and invalidate the current approval?")
        } else {
            self.confirmation()
        }
    }

    // Consent applies only to the immutable operation shown at the prompt.
    // The controller rechecks freshness and permission at execution time.
    pub fn check_review(&self, item: &Value) -> Result<()> {
        ensure!(
            self.id().is_some_and(|id| item["id"] == json!(id)),
            "Wrong preview. Inspect again."
        );
        match self {
            Self::Approve(g) | Self::Promote(g) => ensure!(
                is_digest(&g.approval_id) && item["approval_id"] == g.approval_id,
                "Approval changed. Inspect the latest request."
            ),
            Self::Rollback {
                id, expected_live, ..
            } => ensure!(
                id == expected_live && item["live_id"] == json!(expected_live),
                "Select the current staging release and inspect it again."
            ),
            _ => {}
        }
        Ok(())
    }

    fn payload(&self, confirmed: bool) -> Result<Value> {
        let mut body = json!({"action": self.name()});
        if let Some(id) = self.id() {
            body["id"] = json!(id);
        }
        match self {
            Self::Create { source, .. } | Self::Prepare { source, .. } => {
                ensure!(
                    (1..=63).contains(&source.len())
                        && source
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                    "Use a configured preview source from kaien preview list"
                );
                body["source"] = json!(source);
                if let Self::Prepare { commit, .. }
                | Self::Create {
                    commit: Some(commit),
                    ..
                } = self
                {
                    check_commit(commit)?;
                    body["expected_commit"] = json!(commit);
                }
            }
            Self::Approve(g) | Self::Promote(g) => {
                ensure!(
                    is_digest(&g.approval_id),
                    "Use the exact sha256 approval_id from request"
                );
                body["approval_id"] = json!(g.approval_id);
            }
            Self::Rollback { expected_live, .. } => body["expected_live"] = json!(expected_live),
            _ => {}
        }
        if self.confirmation().is_some() {
            ensure!(
                confirmed,
                "Confirmation required. Review this preview and pass --yes to confirm."
            );
            body["confirm"] = json!(true);
        }
        Ok(body)
    }

    pub async fn execute(&self, api: &Operator, confirmed: bool) -> Result<Value> {
        let request = if matches!(self, Self::List) {
            api.request(Method::GET, "/previews")
        } else {
            api.request(Method::POST, "/previews")
                .json(&self.payload(confirmed)?)
        };
        let timeout = match self {
            Self::List | Self::Inspect { .. } | Self::Open { .. } => 30,
            _ => 3600,
        };
        let response = request
            .timeout(Duration::from_secs(timeout))
            .send()
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "Controller did not respond. Inspect preview status before retrying."
                )
            })?;
        let status = response.status();
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            bail!("Access denied. Check your operator permissions.");
        }
        // Only the controller's structured, safe rejection is public. Never
        // render a proxy error, raw response body or transport diagnostics.
        let body: Value = response
            .json()
            .await
            .map_err(|_| anyhow::anyhow!("Invalid controller response. Inspect preview status."))?;
        if !status.is_success() {
            if status == StatusCode::BAD_REQUEST {
                if let Some(reason) = body["error"].as_str() {
                    bail!(
                        "Preview rejected. {}",
                        reason.escape_debug().take(360).collect::<String>()
                    );
                }
            }
            bail!(
                "Preview request failed (HTTP {}). Inspect preview status.",
                status.as_u16()
            );
        }
        if matches!(self, Self::List) {
            ensure!(
                body["previews"].is_array() && body["sources"].is_array(),
                "Missing preview listing"
            );
        } else {
            let id = uuid_field(&body, "id")?;
            ensure!(
                self.id().is_none_or(|expected| id == expected),
                "Unexpected preview ID. Inspect again."
            );
            match self {
                Self::Create { source, commit } => ensure!(
                    body["source"] == *source
                        && commit.as_ref().is_none_or(|sha| body["commit"] == *sha),
                    "Unexpected preview source. Inspect again."
                ),
                Self::Prepare { source, commit } => check_preparation(&body, source, commit)?,
                Self::Open { .. } => ensure!(
                    body["commit"].is_string() && body["response"]["revision"] == body["commit"],
                    "Private response does not match the preview revision."
                ),
                Self::Rollback { .. } if !body["recovery"].is_null() => {
                    let recovered = &body["recovery"];
                    ensure!(
                        uuid_field(recovered, "id")? == uuid_field(&body, "live_id")?
                            && recovered["commit"].is_string()
                            && recovered["commit"] == body["live_commit"]
                            && recovered["image_digest"].as_str().is_some_and(is_digest),
                        "Recovery evidence does not match staging. Inspect the live release."
                    );
                }
                _ => {}
            }
        }
        Ok(body)
    }
}

pub(crate) fn check_commit(commit: &str) -> Result<()> {
    ensure!(
        commit.len() == 40
            && commit
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        "Enter the full reviewed Git commit, 40 lowercase hexadecimal characters."
    );
    Ok(())
}

// The authenticated controller is the authority. Check consistency of the
// returned receipt with its own public key and the exact operation selected.
fn check_preparation(item: &Value, source: &str, commit: &str) -> Result<()> {
    ensure!(
        item["source"] == source && item["commit"] == commit && item["environment"] == "staging",
        "Unexpected prepared candidate. Inspect the source and revision."
    );
    let action = match item["status"].as_str() {
        Some("blocked") => {
            ensure!(
                item["checks"].is_object() && item["approval_id"].is_null(),
                "Invalid blocked preview. Inspect the candidate."
            );
            return Ok(());
        }
        Some("requested") => "request",
        Some("approved") => "approve",
        _ => bail!("Unexpected preparation status. Inspect the preview."),
    };
    let receipt = &item["receipt"];
    let payload = &receipt["payload"];
    ensure!(
        payload["type"] == "kaien-preview-v1"
            && payload["action"] == action
            && item["approval_id"].as_str().is_some_and(is_digest)
            && item["image_digest"].as_str().is_some_and(is_digest)
            && ["route", "worker", "runtime"]
                .iter()
                .all(|k| item["checks"][k] == "passed")
            && [
                "id",
                "source",
                "commit",
                "environment",
                "repository",
                "image_digest",
                "config_hash",
                "migration",
                "checks",
                "verified_job",
                "expires_at",
                "approval_id"
            ]
            .iter()
            .all(|k| !item[k].is_null() && payload[k] == item[k])
            && payload["previous_live_id"] == item["live_id"]
            && kaien_state::receipts::verify_signature(
                receipt["signing_key_id"].as_str().unwrap_or_default(),
                &serde_json::to_vec(payload)?,
                receipt["signature"].as_str().unwrap_or_default(),
            ),
        "Invalid review receipt. Inspect the preview before continuing."
    );
    Ok(())
}

pub(crate) fn uuid_field(item: &Value, key: &str) -> Result<Uuid> {
    item[key]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .context("Missing release identity. Inspect the preview first.")
}

fn config(path: Option<PathBuf>) -> Result<KaienConfig> {
    let path = path.unwrap_or_else(|| {
        let local = PathBuf::from("kaien.toml");
        if local.is_file() {
            local
        } else {
            PathBuf::from("/etc/kaien/kaien.toml")
        }
    });
    let text = kaien_api::workload::read_file(&path, None)?;
    toml::from_str(&text).map_err(|_| anyhow::anyhow!("Invalid operator config"))
}

fn prompt(action: &Action, item: &Value, question: &str, view: &mut View) -> Result<()> {
    action.check_review(item)?;
    loop {
        eprintln!("{}", describe(item, view.guided()));
        eprintln!("{question} Type yes to confirm or v to switch view.");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        match line.trim() {
            "yes" => return Ok(()),
            "v" => {
                if view.toggle().is_err() {
                    eprintln!("Cannot save view preference.");
                }
            }
            _ => bail!("Cancelled"),
        }
    }
}

pub async fn run(options: Options, preference: Option<View>) -> Result<()> {
    let action = options.action;
    let mut confirmed = action.yes();
    let terminal = interactive();
    ensure!(
        terminal || confirmed || action.confirmation().is_none(),
        "Review this preview and pass --yes to confirm non-interactively."
    );
    let cfg = config(options.config)?;
    let api = Operator::with_config(&cfg)?;
    let mut view = View::select(preference, cfg.guided_by_default);
    if terminal
        && !confirmed
        && (action.confirmation().is_some() || matches!(action, Action::Verify { .. }))
    {
        let id = action.id().context("Missing preview ID")?;
        let item = Action::Inspect { id }.execute(&api, false).await?;
        if let Some(question) = action.question(&item) {
            prompt(&action, &item, question, &mut view)?;
            confirmed = true;
        }
    }
    let item = action.execute(&api, confirmed).await?;
    println!(
        "{}",
        describe(&item, terminal && !action.yes() && view.guided())
    );
    // Keep evidence on stdout but signal unsuccessful preparation to automation.
    if matches!(action, Action::Prepare { .. }) && item["status"] == "blocked" {
        bail!("Preparation blocked. Inspect the verification results.");
    }
    Ok(())
}
