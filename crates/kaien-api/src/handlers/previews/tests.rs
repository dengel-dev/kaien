use super::*;
use crate::test_support::{admin_get, response_of, TestHarness};
use kaien_state::agents::{AgentKey, Capability::*};
use std::os::unix::fs::PermissionsExt;

fn agent(name: &str, capabilities: Vec<Capability>) -> Actor {
    Actor::Agent(AgentKey {
        id: name.to_string(),
        name: name.to_string(),
        token_hash: "not-shared".into(),
        created_at: Utc::now().to_rfc3339(),
        capabilities,
    })
}
pub(super) fn configured() -> TestHarness {
    TestHarness::with_config(|cfg| {
        cfg.preview_sources.insert(
            "garden".into(),
            PreviewSource {
                vercel: false,
                preview_env_file: None,
                github_read_token_file: None,
                github_review_token_file: None,
                github_review_origin: None,
                github_webhook_secret_file: None,
                web_port: None,
                repository: "/operator/private-folder".into(),
                subdirectory: ".".into(),
                branch: "main".into(),
                ttl_seconds: 300,
                preview_first: false,
                migration: "none".into(),
            },
        );
    })
}
pub(super) fn seed(s: &AppState) -> Item {
    let id = Uuid::new_v4();
    let item = Item {
        routing: None,
        migration_plan_hash: None,
        id,
        web_port: None,
        source: "garden".into(),
        owner: "agent:author".into(),
        repository: "local".into(),
        commit: "b".repeat(40),
        image_digest: format!("sha256:{}", "d".repeat(64)),
        config_hash: digest(&"config").unwrap(),
        policy_hash: digest(&s.config.preview_sources["garden"]).unwrap(),
        migration: "none".into(),
        contract: Contract {
            route: "/version".into(),
            jobs: "/jobs".into(),
            migration: "none".into(),
        },
        expires_at: Utc::now() + chrono::Duration::minutes(10),
        status: "ready".into(),
        checks: Checks {
            route: Verdict::Passed,
            worker: Verdict::Passed,
            runtime: Verdict::Passed,
        },
        events: vec![],
        approval_id: None,
        requester: None,
        reviewer: None,
        receipt: None,
        generation: 0,
        previous_live_id: None,
        previous_revision: None,
        verified_job: Some("a".repeat(32)),
        cleaned: false,
    };
    let mut db = Ledger::default();
    db.targets.insert(
        "garden".into(),
        Target {
            latest: Some(id),
            ..Default::default()
        },
    );
    db.items.insert(id, item.clone());
    db.save(s).unwrap();
    item
}

#[tokio::test]
async fn authenticated_preview_routes_only_and_no_filesystem_leaks() {
    let h = configured();
    for route in [
        "/api/previews",
        "/api/previews/live/garden",
        "/api/previews/00000000-0000-0000-0000-000000000000/events",
        "/api/previews/00000000-0000-0000-0000-000000000000/open",
    ] {
        let (status, _) = response_of(h.admin_router(), admin_get(route, &[])).await;
        assert_eq!(status, 401, "{route}");
    }
    let (status, mime) = response_of(
        h.admin_router(),
        admin_get(
            "/api/previews",
            &[("X-Kaien-CLI-Token", "kaien_cli_test_token")],
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert!(mime.starts_with("application/json"));
    let p = seed(&h.state);
    let list = execute(&h.state, &Actor::Cli, json!({"action":"list"}))
        .await
        .unwrap();
    assert_eq!(list["previews"][0]["id"], json!(p.id));
    assert!(!list.to_string().contains("private-folder"));
    let invalid = execute(
        &h.state,
        &Actor::Cli,
        json!({"action":"create","source":"garden","token":"do-not-return"}),
    )
    .await
    .unwrap_err();
    assert!(!invalid.to_string().contains("do-not-return"));
    let m = std::fs::metadata(h.state.config.data_dir.join("preview-state-v1.json")).unwrap();
    assert_eq!(m.permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn credentials_are_scoped_and_creator_cannot_self_approve() {
    let h = configured();
    let s = &h.state;
    let p = seed(s);
    let who = agent(
        "author",
        vec![PreviewInspect, PromotionRequest, PromotionApprove],
    );
    let other = agent(
        "another",
        vec![PreviewInspect, PreviewDestroy, PreviewVerify],
    );
    let old = agent("old", vec![Read, Deploy, DeployProject, Rollback]);
    let query = json!({"action":"list"});
    assert!(execute(s, &old, query.clone()).await.is_err());
    assert_eq!(
        execute(s, &other, query).await.unwrap()["previews"],
        json!([])
    );
    for action in ["inspect", "open", "verify", "request"] {
        assert!(execute(s, &other, json!({"action":action,"id":p.id}))
            .await
            .is_err());
    }
    assert!(execute(
        s,
        &other,
        json!({"action":"destroy","id":p.id,"confirm":true})
    )
    .await
    .is_err());
    let ask = json!({"action":"request","id":p.id});
    let review = execute(s, &who, ask.clone()).await.unwrap();
    assert_eq!(execute(s, &who, ask).await.unwrap(), review);
    assert!(!review.to_string().contains("not-shared"));
    let accept =
        json!({"action":"approve","id":p.id,"approval_id":review["approval_id"],"confirm":true});
    assert!(execute(s, &who, accept.clone()).await.is_err());
    let reviewer = agent("reviewer", vec![PreviewInspect, PromotionApprove]);
    let mut wrong = accept.clone();
    wrong["confirm"] = json!(false);
    assert!(execute(s, &reviewer, wrong).await.is_err());
    let accepted = execute(s, &reviewer, accept.clone()).await.unwrap();
    assert_eq!(accepted["status"], "approved");
    assert_eq!(accepted["receipt"]["payload"]["actor"], "agent:reviewer");
    assert_eq!(
        execute(s, &reviewer, accept.clone()).await.unwrap(),
        accepted
    );
    let mut run = accept;
    run["action"] = json!("promote");
    assert!(execute(s, &reviewer, run.clone()).await.is_err());
    let exec = agent("executor", vec![PromotionExecute]);
    // The test Docker endpoint cannot reply. No traffic change may result.
    assert!(execute(s, &exec, run).await.is_err());
    let db = Ledger::read(s).unwrap();
    assert!(db.target("garden").live.is_none());
    assert_eq!(db.items[&p.id].status, "blocked");
    assert!(db.items[&p.id].approval_id.is_none());
}

#[test]
fn approval_cannot_be_replayed_against_another_artifact_config_or_live_generation() {
    let h = configured();
    let s = &h.state;
    let mut p = seed(s);
    let mut t = Ledger::read(s).unwrap().target("garden");
    let signer = key(s).unwrap();
    p.request(&t, &signer, "author").unwrap();
    let id = p.approval_id.clone();
    let valid = |p: &Item, t: &Target| p.guard(t, &signer, id.as_deref(), "request").is_ok();
    assert!(valid(&p, &t));
    assert!(p.guard(&t, &signer, Some("other"), "request").is_err());
    for name in [
        "verified_job",
        "previous_revision",
        "image_digest",
        "commit",
        "config_hash",
        "policy_hash",
        "source",
        "repository",
        "migration",
    ] {
        let mut v = serde_json::to_value(&p).unwrap();
        v[name] = json!("changed");
        assert!(!valid(&serde_json::from_value(v).unwrap(), &t), "{name}");
    }
    let mut altered = p.clone();
    altered.checks.worker = Verdict::Inconclusive;
    assert!(!valid(&altered, &t));
    let mut expired = p.clone();
    expired.expires_at = Utc::now();
    assert!(!valid(&expired, &t));
    t.latest = Some(Uuid::new_v4());
    assert!(!valid(&p, &t));
    t.latest = Some(p.id);
    t.live = Some(Uuid::new_v4());
    assert!(!valid(&p, &t));
    t.live = None;
    t.generation += 1;
    assert!(!valid(&p, &t));
}

#[test]
fn missing_evidence_and_unreviewed_migrations_never_grant_approval() {
    let h = configured();
    let s = &h.state;
    let p = seed(s);
    let target = Ledger::read(s).unwrap().target("garden");
    for risk in ["unknown", "destructive", "incompatible"] {
        let mut change = p.clone();
        change.migration = risk.into();
        assert!(change
            .request(&target, &key(s).unwrap(), "operator")
            .is_err());
    }
    for result in [Verdict::Failed, Verdict::Inconclusive] {
        let mut change = p.clone();
        change.checks.worker = result;
        assert!(change
            .request(&target, &key(s).unwrap(), "operator")
            .is_err());
    }
    for path in [
        "https://example.test",
        "//internal",
        "/../admin",
        "/a?secret",
        "/",
    ] {
        let raw = json!({"route":path,"jobs":"/jobs","migration":"none"}).to_string();
        assert!(Contract::parse(raw.as_bytes()).is_err());
    }
}

#[tokio::test]
async fn retained_and_expired_previews_have_distinct_cleanup_rules() {
    let h = configured();
    let s = &h.state;
    let mut p = seed(s);
    let mut db = Ledger::read(s).unwrap();
    p.expires_at = Utc::now() - chrono::Duration::seconds(1);
    db.items.insert(p.id, p.clone());
    db.save(s).unwrap();
    let inspect = json!({"action":"inspect","id":p.id});
    assert!(execute(s, &Actor::Cli, inspect.clone()).await.is_err());
    let t = db.targets.get_mut("garden").unwrap();
    t.live = Some(p.id);
    db.save(s).unwrap();
    assert!(execute(s, &Actor::Cli, inspect).await.is_ok());
    assert!(execute(
        s,
        &Actor::Cli,
        json!({"action":"destroy","id":p.id,"confirm":true})
    )
    .await
    .is_err());
    let t = db.targets.get_mut("garden").unwrap();
    t.pending = Some(Uuid::new_v4());
    db.save(s).unwrap();
    recover_routes(s).unwrap();
    let t = Ledger::read(s).unwrap().target("garden");
    assert_eq!(t.live, Some(p.id));
    assert_eq!(t.pending, None);
}

#[tokio::test]
async fn local_reviewed_export_rejects_moved_commit_before_build() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "fixture git command failed");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "first",
    ]);
    let reviewed = git(&["rev-parse", "HEAD"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "moved",
    ]);
    let h = TestHarness::with_config(|cfg| {
        cfg.preview_sources.insert(
            "export".into(),
            PreviewSource {
                repository: dir.path().to_str().unwrap().into(),
                branch: "main".into(),
                subdirectory: ".".into(),
                github_review_token_file: None,
                github_read_token_file: None,
                github_review_origin: None,
                github_webhook_secret_file: None,
                web_port: Some(8080),
                vercel: false,
                preview_env_file: None,
                ttl_seconds: 300,
                preview_first: false,
                migration: "none".into(),
            },
        );
        cfg.preview_web = Some(kaien_state::models::WebPreviewListener {
            domain: "review.example.invalid".into(),
            bind: "127.0.0.1:8443".parse().unwrap(),
            certificate: "/unused/cert".into(),
            key: "/unused/key".into(),
        });
    });
    let err = execute(
        &h.state,
        &Actor::Cli,
        json!({"action":"create","source":"export","expected_commit":reviewed}),
    )
    .await
    .unwrap_err();
    assert!(
        err.to_string().contains("Source revision changed"),
        "{err:#}"
    );
    assert!(Ledger::read(&h.state).unwrap().items.is_empty());
}

#[tokio::test]
async fn prepare_validates_grants_and_exact_revision_before_side_effects() {
    let h = configured();
    let s = &h.state;
    let all = [
        PreviewInspect,
        PreviewCreate,
        PreviewVerify,
        PromotionRequest,
    ];
    for missing in all {
        let actor = agent(
            "author",
            all.into_iter().filter(|c| *c != missing).collect(),
        );
        let err = execute(
            s,
            &actor,
            json!({"action":"prepare","source":"missing","expected_commit":"c".repeat(40)}),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains(missing.as_str()));
    }
    for sha in [
        "main".into(),
        "C".repeat(40),
        "b".repeat(39),
        "0".repeat(41),
        "g".repeat(40),
    ] {
        let err = execute(
            s,
            &Actor::Cli,
            json!({"action":"prepare","source":"garden","expected_commit":sha}),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("full lowercase Git commit"));
    }
    assert!(execute(s,&Actor::Cli,json!({"action":"prepare","source":"garden","expected_commit":"a".repeat(40),"confirm":true})).await.is_err());
    assert!(Ledger::read(s).unwrap().items.is_empty());
}

#[tokio::test]
async fn prepare_retries_preserve_signed_review_and_never_switch_traffic() {
    let h = configured();
    let s = &h.state;
    let p = seed(s);
    let author = agent(
        "author",
        vec![
            PreviewInspect,
            PreviewCreate,
            PreviewVerify,
            PromotionRequest,
        ],
    );
    let requested = execute(s, &author, json!({"action":"request","id":p.id}))
        .await
        .unwrap();
    let replay = || prepare_review(s, &author, p.id, "garden", &p.commit);
    assert_eq!(replay().await.unwrap(), requested);
    let approved = execute(
        s,
        &agent("reviewer", vec![PromotionApprove]),
        json!({"action":"approve","id":p.id,"approval_id":requested["approval_id"],"confirm":true}),
    )
    .await
    .unwrap();
    assert_eq!(replay().await.unwrap(), approved);
    assert!(prepare_review(s, &author, p.id, "garden", &"a".repeat(40))
        .await
        .is_err());
    let mut db = Ledger::read(s).unwrap();
    assert_eq!(db.items.len(), 1);
    assert!(db.target("garden").live.is_none());
    db.targets.get_mut("garden").unwrap().generation += 1;
    db.save(s).unwrap();
    assert!(replay().await.is_err());
    assert_eq!(
        Ledger::read(s).unwrap().items[&p.id]
            .receipt
            .as_ref()
            .unwrap(),
        &approved["receipt"]
    );
}
