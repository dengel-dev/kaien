//! Prepare a review of the exact source selected by the operator. Values only
//! enter the disposable runtime after the reviewed plan is confirmed.
use super::*;
use kaien_build::source::analysis::vercel::{self, RoutingPlan};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

pub(super) struct Migration {
    pub view: Value,
    pub routing: Option<RoutingPlan>,
    pub env: Vec<String>,
}

pub(super) fn plan(
    s: &AppState,
    cfg: &PreviewSource,
    root: &std::path::Path,
    commit: &str,
    alias: &str,
) -> Result<Migration> {
    ensure!(
        cfg.vercel && cfg.web_port.is_some(),
        "Choose a configured Vercel web preview source"
    );
    // The exported checkout lives in an operator-created temporary directory.
    // On macOS /var is a symlink, which the analyzer deliberately rejects.
    let root = root
        .canonicalize()
        .map_err(|_| anyhow!("Cannot resolve the reviewed checkout"))?;
    let report =
        vercel::analyze(&root).map_err(|_| anyhow!("Cannot analyze the reviewed source"))?;
    let inputs = if let Some(path) = &cfg.preview_env_file {
        let metadata = path
            .symlink_metadata()
            .map_err(|_| anyhow!("Missing preview inputs"))?;
        ensure!(
            path.is_absolute() && metadata.is_file() && metadata.permissions().mode() & 0o077 == 0,
            "Preview inputs must be an operator-owned private file"
        );
        let canonical = path
            .canonicalize()
            .map_err(|_| anyhow!("Cannot resolve preview inputs"))?;
        ensure!(
            !canonical.starts_with(&root),
            "Keep preview inputs outside the project"
        );
        // The analyzed checkout is temporary. Check a local source's original
        // directory too, so secrets cannot accidentally be committed with it.
        let original = std::path::Path::new(&cfg.repository);
        if original.is_absolute() {
            let original = original
                .canonicalize()
                .map_err(|_| anyhow!("Cannot resolve local source"))?;
            ensure!(
                !canonical.starts_with(original),
                "Keep preview inputs outside the source repository"
            );
        }
        let file = std::fs::File::open(path).map_err(|_| anyhow!("Cannot open preview inputs"))?;
        let opened = file
            .metadata()
            .map_err(|_| anyhow!("Cannot inspect preview inputs"))?;
        ensure!(
            opened.is_file()
                && opened.dev() == metadata.dev()
                && opened.ino() == metadata.ino()
                && opened.permissions().mode() & 0o077 == 0
                && opened.len() <= 1024 * 1024,
            "Preview inputs changed or are not private"
        );
        let mut contents = String::new();
        file.take(1024 * 1024 + 1)
            .read_to_string(&mut contents)
            .map_err(|_| anyhow!("Cannot read preview inputs"))?;
        ensure!(contents.len() <= 1024 * 1024, "Preview inputs too large");
        crate::workload::env_file(&contents)?
    } else {
        BTreeMap::new()
    };
    let missing: Vec<_> = report
        .variable_names()
        .iter()
        .filter(|name| !inputs.contains_key(*name))
        .collect();
    ensure!(
        inputs
            .keys()
            .all(|key| report.variable_names().contains(key)
                && !matches!(
                    key.as_str(),
                    "PORT" | "HOST" | "NODE_OPTIONS" | "LD_PRELOAD" | "PATH"
                )),
        "Unexpected or reserved preview input"
    );
    let routing = report.routing_plan().ok();
    let ready = report.ready_for_preview() && routing.is_some() && missing.is_empty();
    let report_json = serde_json::to_value(&report)?;
    let mut view = json!({
        "status": if ready {"ready"} else {"blocked"},
        "source":alias,"commit":commit,"project_root":cfg.subdirectory,
        "builder":if root.join("Dockerfile").is_file() {"dockerfile"} else {"railpack"},
        "port":cfg.web_port, "framework":report.framework(), "build":report.build_command(), "variables":report.variable_names(), "translation":report_json["translation"], "findings":report_json["findings"], "missing_inputs":missing
    });
    if ready {
        use hmac::{Hmac, Mac};
        let mut mac = Hmac::<Sha256>::new_from_slice(s.config.encryption_key.as_bytes())?;
        // Never expose a plain hash of low-entropy secrets in the review.
        mac.update(&serde_json::to_vec(&(cfg, &view, &inputs))?);
        view["plan_hash"] = json!(format!(
            "sha256:{}",
            hex::encode(mac.finalize().into_bytes())
        ));
    }
    Ok(Migration {
        view,
        routing,
        env: inputs
            .into_iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect(),
    })
}

pub(super) async fn review(s: &AppState, a: &Actor, alias: &str, expected: &str) -> Result<Value> {
    require(a, Capability::PreviewInspect)?;
    let (cfg, git, _) = source(s, alias)?;
    let checkout = git_project::resolve(git)
        .await
        .map_err(|_| anyhow!("Could not fetch reviewed Git source"))?;
    ensure!(
        checkout.identity["commit"] == expected,
        "Source revision changed. Review the current commit"
    );
    Ok(plan(s, &cfg, checkout.root.path(), expected, alias)?.view)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_review_binds_secret_inputs_without_disclosing_them() {
        let h = super::super::tests::configured();
        let mut cfg = h.state.config.preview_sources["garden"].clone();
        cfg.vercel = true;
        cfg.web_port = Some(8080);
        let source = tempfile::tempdir().unwrap();
        let root = source.path().canonicalize().unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
        )
        .unwrap();
        std::fs::write(root.join("page.jsx"), "process.env.GREETING").unwrap();
        cfg.repository = root.to_string_lossy().into_owned();
        let commit = "a".repeat(40);
        let missing = plan(&h.state, &cfg, &root, &commit, "garden").unwrap();
        assert_eq!(missing.view["status"], "blocked");
        assert_eq!(missing.view["missing_inputs"], json!(["GREETING"]));
        let inputs = tempfile::tempdir().unwrap();
        let file = inputs
            .path()
            .join("preview.env")
            .canonicalize()
            .unwrap_or_else(|_| inputs.path().canonicalize().unwrap().join("preview.env"));
        std::fs::write(&file, "GREETING=first-secret\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        let internal = root.join("preview.env");
        std::fs::write(&internal, "GREETING=internal-secret\n").unwrap();
        std::fs::set_permissions(&internal, std::fs::Permissions::from_mode(0o600)).unwrap();
        cfg.preview_env_file = Some(internal);
        assert!(plan(&h.state, &cfg, &root, &commit, "garden").is_err());
        cfg.preview_env_file = Some(file.clone());
        let first = plan(&h.state, &cfg, &root, &commit, "garden").unwrap();
        assert_eq!(first.view["status"], "ready");
        assert!(!first.view.to_string().contains("first-secret"));
        std::fs::write(&file, "GREETING=second-secret\n").unwrap();
        let second = plan(&h.state, &cfg, &root, &commit, "garden").unwrap();
        assert_ne!(first.view["plan_hash"], second.view["plan_hash"]);
        assert!(!second.view.to_string().contains("second-secret"));
        assert_ne!(
            second.view["plan_hash"],
            plan(&h.state, &cfg, &root, &"b".repeat(40), "garden")
                .unwrap()
                .view["plan_hash"]
        );
    }
}
