//! Request a reviewed migration preview from the authenticated controller.
use crate::operator::Operator;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::Path;

pub(crate) fn plan_request(source: &str, commit: &str) -> Result<Value> {
    ensure!(
        !source.is_empty()
            && source.len() <= 63
            && source
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "Choose a configured preview source alias"
    );
    crate::preview::check_commit(commit)?;
    Ok(json!({"action":"migration_plan","source":source,"expected_commit":commit}))
}

pub(crate) fn create_request(
    source: &str,
    commit: &str,
    plan: &Value,
    confirmed: bool,
) -> Result<Value> {
    plan_request(source, commit)?;
    ensure!(
        plan["status"] == "ready",
        "Migration plan is blocked or unavailable"
    );
    let hash = plan["plan_hash"]
        .as_str()
        .context("Controller returned no plan hash")?;
    ensure!(
        hash.strip_prefix("sha256:").is_some_and(|h| h.len() == 64
            && h.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))),
        "Controller returned an invalid plan hash"
    );
    ensure!(
        plan["source"] == source && plan["commit"] == commit,
        "Controller returned a plan for another source or commit"
    );
    ensure!(confirmed, "Review the plan and pass --yes to confirm");
    Ok(
        json!({"action":"migration_create","source":source,"expected_commit":commit,"plan_hash":hash,"confirm":true}),
    )
}

pub(crate) fn check_result(source: &str, commit: &str, result: &Value) -> Result<()> {
    ensure!(
        result["source"] == source
            && result["commit"] == commit
            && result["web"] == true
            && result["status"] == "ready",
        "The controller did not return a ready preview for the reviewed source"
    );
    Ok(())
}

pub async fn run(
    source: Option<&str>,
    commit: Option<&str>,
    yes: bool,
    config: Option<&Path>,
) -> Result<()> {
    let source = source.context("Provide --source for the preview")?;
    let commit = commit.context("Provide --commit for the preview")?;
    let request = plan_request(source, commit)?;
    let api = match config {
        Some(path) => {
            let contents = std::fs::read_to_string(path).context("Reading controller config")?;
            let config = toml::from_str(&contents).context("Parsing controller config")?;
            Operator::with_config(&config)?
        }
        None => Operator::connect()?,
    };
    let plan: Value = api.post("/previews", request).await?.json().await?;
    eprintln!("{}", serde_json::to_string_pretty(&plan)?);
    if plan["status"] == "blocked" {
        bail!("Migration plan is blocked");
    }
    let confirmed = if yes {
        true
    } else {
        ensure!(
            std::io::IsTerminal::is_terminal(&io::stdin()),
            "Review the plan and pass --yes to confirm"
        );
        eprint!("Create this private preview? Type yes to confirm: ");
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        answer.trim() == "yes"
    };
    let request = create_request(source, commit, &plan, confirmed)?;
    // Building can take longer than the ordinary operator request timeout.
    let response = Operator::send(
        api.request(reqwest::Method::POST, "/previews")
            .json(&request)
            .timeout(std::time::Duration::from_secs(900)),
    )
    .await?;
    let result: Value = response.json().await?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    check_result(source, commit, &result)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_bind_source_commit_and_confirmed_plan() {
        let commit = "a".repeat(40);
        let plan = json!({"status":"ready","plan_hash":format!("sha256:{}","b".repeat(64)),"source":"site","commit":commit});
        assert_eq!(
            plan_request("site", &commit).unwrap()["action"],
            "migration_plan"
        );
        assert!(plan_request("site", "main").is_err());
        assert!(plan_request("../site", &commit).is_err());
        assert!(create_request("site", &commit, &plan, false).is_err());
        let request = create_request("site", &commit, &plan, true).unwrap();
        assert_eq!(request["action"], "migration_create");
        assert_eq!(request["plan_hash"], plan["plan_hash"]);
        assert_eq!(request["expected_commit"], commit);
    }

    #[test]
    fn blocked_or_incomplete_plans_never_create() {
        let commit = "b".repeat(40);
        assert!(create_request(
            "site",
            &commit,
            &json!({"status":"blocked","plan_hash":"x"}),
            true
        )
        .is_err());
        assert!(create_request("site", &commit, &json!({"status":"ready"}), true).is_err());
    }
}
