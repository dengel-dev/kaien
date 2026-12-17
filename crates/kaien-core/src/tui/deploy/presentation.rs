//! Present the same immutable plan in two ways. Keep only allowlisted metadata.
use super::{clean, form, repository_label};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Review {
    pub guided: String,
    pub developer: String,
    pub revision: Option<(String, String)>,
    pub missing_inputs: bool,
    pub missing_services: bool,
}

fn names(value: &Value) -> String {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(clean)
        .collect::<Vec<_>>()
        .join(", ")
}

fn field(value: &Value) -> String {
    match value {
        Value::String(s) => clean(s),
        Value::Number(n) => n.to_string(),
        _ => "unknown".into(),
    }
}

impl Review {
    pub fn from_plan(plan: &Value, form: &form::Form) -> Self {
        let git = &plan["git"];
        let revision = git["commit"]
            .as_str()
            .zip(git["tree"].as_str())
            .map(|(commit, tree)| (commit.to_owned(), tree.to_owned()));
        let mut guided = String::new();
        let missing_inputs = !names(&plan["missing_env"]).is_empty();
        let missing_services = !names(&plan["missing_services"]).is_empty();
        if missing_inputs {
            guided += &format!("Missing inputs   {}\n", names(&plan["missing_env"]));
            guided += if form.managed_inputs() {
                "Ask the operator to update the saved inputs.\n"
            } else {
                "Press i to select an external inputs file.\n"
            };
        }
        if missing_services {
            guided += &format!(
                "Missing services   {}\nk Bind existing   v Create new\n",
                names(&plan["missing_services"])
            );
        }
        let name = field(&plan["name"]);
        let domain = field(&plan["domain"]);
        guided += if plan["previous"].is_string() {
            "Update "
        } else {
            "Publish "
        };
        guided += &format!("{name} at {domain}\n");
        if let Some((commit, _)) = &revision {
            let repo = repository_label(git["repository"].as_str().unwrap_or_default());
            let provider = form::provider_label(repo);
            let name = repo.strip_suffix(".git").unwrap_or(repo);
            let name = name
                .strip_prefix("https://")
                .and_then(|v| v.split_once('/'))
                .map_or(name, |(_, name)| name);
            let label = if form.public_dengel() || form.follows_publication() {
                "Published "
            } else {
                ""
            };
            guided += &format!(
                "{}  {}\n{}{}  {}\n",
                provider,
                clean(name),
                label,
                field(&git["branch"]),
                commit.chars().take(12).collect::<String>()
            );
            guided += &super::policy(repo, form.automatic());
        } else {
            guided += "Future changes need your approval.\n";
        }
        let health = plan["health_path"]
            .as_str()
            .map_or_else(|| "Port check".to_owned(), |v| format!("GET {}", clean(v)));
        guided += &format!(
            "\nBuild   {}    Port   {}\nHealth  {health}\n",
            field(&plan["builder"]),
            field(&plan["port"])
        );
        if let Some(image) = plan["image"].as_str() {
            guided += &format!("Image   {}\n", clean(image));
        }
        if let Some(approvals) = plan["approvals"].as_object().filter(|v| !v.is_empty()) {
            for (resource, version) in approvals {
                let action = match version.as_str() {
                    Some(version) => format!("Provision {}={}", clean(resource), clean(version)),
                    None => format!("Bind {}", clean(resource)),
                };
                guided += &format!("{action}\n");
            }
        } else if !missing_services {
            guided += "No service changes requested.\n";
        }
        for key in ["analysis", "capacity"] {
            if let Some(line) = plan[key]["summary"].as_str() {
                guided += &format!("{}\n", clean(line));
            }
        }
        let mut developer = super::summary(plan);
        if plan["capacity"]["monthly_eur_cents"].is_number() {
            guided += "Estimate only. Check service and provider charges.\n";
            developer += "Estimate only. Check service and provider charges.\n";
        } else {
            guided += "Cost unknown. Check your provider.\n";
            developer += "Cost             Unknown\n";
        }
        guided += &form.custom();
        Self {
            guided,
            developer,
            revision,
            missing_inputs,
            missing_services,
        }
    }
}

// API errors, compiler output and Docker diagnostics may contain user-provided
// text. Keep the remediation useful without reflecting arbitrary server bodies.
pub(super) fn guidance(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["health", "readiness", "listener"]) {
        "Check readiness. Review the port and health path before retrying."
    } else if has(&["expired", "changed", "stale", "unknown plan"]) {
        "The plan may be out of date. Review the project again."
    } else if has(&["403", "denied", "disabled", "permission", "unavailable"]) {
        "Access unavailable. Check your permissions or choose a saved source."
    } else if has(&["git", "branch", "repository", "published", "revision"]) {
        "Check the repository and branch. Dengel Git requires published main."
    } else if has(&["service", "provision", "binding"]) {
        "Check Services before retrying. Some changes may already be in place."
    } else if has(&["build", "docker", "railpack", "start command"]) {
        "Review the build method, project folder and start command."
    } else if has(&["score", "input", "variable", "environment"]) {
        "Check Score and the required inputs. Use an external inputs file."
    } else if has(&["ambiguous", "multiple", "directory", "subdirectory"]) {
        "Choose the app folder with u and review again."
    } else if has(&["receipt", "evidence", "identity", "mismatch"]) {
        "Cannot verify the release. Check deployment history and receipts."
    } else {
        "Inspect deployment history and the selected project settings."
    }
}

// The project pipeline deliberately omits raw BuildKit output. Retain the
// controller's deployment milestones only. Unknown log contents stay private.
pub(super) fn milestones(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines().take(4096) {
        let message = line.split_once("] ").map_or(line, |(_, msg)| msg);
        let event = match message {
            "Starting new containers..."
            | "Containers are running."
            | "Waiting for health check..."
            | "Switching traffic to new containers..."
            | "Draining old containers..."
            | "Building Docker image..."
            | "Promotion failed after cutover, restored the previous upstream" => message,
            s if s.starts_with("Health check failed:") => {
                "Health check failed. Review the health path."
            }
            s if s.starts_with("Listener check failed:") => {
                "Listener check failed. Review the container port."
            }
            s if s.starts_with("No health check configured") => {
                "Waiting for the app port to accept connections."
            }
            s if s.starts_with("Deploy failed:") => "Deployment failed.",
            _ => continue,
        };
        lines.push(event);
        if lines.len() == 80 {
            break;
        }
    }
    if lines.is_empty() {
        "No public deployment events available.".to_owned()
    } else {
        lines.join("\n")
    }
}
