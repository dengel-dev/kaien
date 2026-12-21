use super::*;
use std::fs;

fn fixture() -> Project {
    let mut form = Form::default();
    form.sources = serde_json::from_value(json!([
        {"name":"demo","has_score":false,"has_inputs":false},
        {"name":"preset","has_score":true,"has_inputs":true},
    ]))
    .unwrap();
    Project {
        form,
        stage: Stage::Edit,
        text: String::new(),
        guided: String::new(),
        review: Review::default(),
        operation: None,
        log: None,
        scroll: 0,
        input: None,
        pending: None,
        error: String::new(),
    }
}

#[test]
fn form_serializes_inputs_but_never_displays_them() -> Result<()> {
    let mut flow = fixture();
    let form = &mut flow.form;
    assert!(form.request().is_err());
    form.set(Field::Source, "demo")?;
    form.key(KeyCode::Char('b'))?;
    assert_eq!(
        form.request()?,
        json!({"source":"demo","builder":"railpack"})
    );
    form.key(KeyCode::Char('b'))?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("runtime.env");
    fs::write(&file, "KEY=secret_test_value\n")?;
    for (field, val) in [
        (Field::Inputs, file.to_str().unwrap()),
        (Field::Health, "/ready"),
        (Field::Port, "8080"),
        (Field::Name, "demo"),
        (Field::Domain, "demo.test"),
        (Field::Bind, "cache db"),
        (Field::Provision, "jobs=8.0.2"),
    ] {
        form.set(field, val)?;
    }
    assert_eq!(
        form.request()?,
        json!({"source":"demo","builder":"dockerfile","inputs":{"KEY":"secret_test_value"},
        "port":8080,"name":"demo","domain":"demo.test","health_path":"/ready","bind":["cache","db"],"provision":["jobs=8.0.2"]})
    );
    for compact in [true, false] {
        assert!(!form.summary(compact).contains("secret_test_value"));
        assert!(!form.summary(compact).contains("runtime.env"));
    }
    form.set(Field::Port, "0")?;
    assert!(form.request().is_err());
    form.key(KeyCode::Down)?;
    assert_eq!(form.request()?, json!({"source":"preset","builder":"auto"}));
    assert!(form.key(KeyCode::Char('i')).is_err());
    assert!(form.key(KeyCode::Char('o')).is_err());
    Ok(())
}

#[test]
fn local_score_or_checkout_override_are_distinct_and_bounded() -> Result<()> {
    let mut flow = fixture();
    let form = &mut flow.form;
    let dir = tempfile::tempdir()?;
    let yaml = dir.path().join("score.yaml");
    fs::write(&yaml, "data")?;
    form.set(Field::Source, "demo")?;
    form.set(Field::Override, yaml.to_str().unwrap())?;
    assert_eq!(
        form.request()?,
        json!({"source":"demo","builder":"auto","score_yaml":"data"})
    );
    form.set(Field::Score, yaml.to_str().unwrap())?;
    assert_eq!(
        form.request()?,
        json!({"builder":"auto","score_yaml":"data"})
    );
    let env = dir.path().join(".env");
    fs::write(&env, "TOKEN=value")?;
    form.set(Field::Inputs, env.to_str().unwrap())?;
    assert!(form.request().is_err());
    form.set(Field::Inputs, "")?;
    fs::write(&yaml, "x".repeat(65537))?;
    assert!(form.request().is_err());
    Ok(())
}

#[tokio::test]
async fn incomplete_expired_and_unconfirmed_plans_cannot_apply() -> Result<()> {
    let api = Operator::with_config(&kaien_state::KaienConfig::default())?;
    let mut flow = fixture();
    let mut plan = json!({"name":"demo","inputs":{"KEY":"secret_test_value"},"plan_id":"private-plan","expires_in":300,"missing_services":[],"missing_env":["KEY"]});
    flow.receive(&Request::Plan, plan.clone())?;
    assert!(!flow.text.contains("private-plan") && !flow.text.contains("secret_test_value"));
    assert!(flow.text.contains("Missing inputs"));
    assert!(flow.approved().is_none());
    plan["missing_env"] = json!([]);
    plan["expires_in"] = json!(0);
    flow.receive(&Request::Plan, plan.clone())?;
    assert!(flow.approved().is_none());
    plan["expires_in"] = json!(300);
    flow.receive(&Request::Plan, plan)?;
    assert_eq!(flow.approved(), Some("private-plan"));
    flow.on_key(KeyCode::Char('a'), &api);
    flow.on_key(KeyCode::Enter, &api);
    assert!(flow.pending.is_none());
    assert_eq!(flow.error, "Deployment cancelled");
    flow.on_key(KeyCode::Char('e'), &api);
    assert!(flow.approved().is_none());
    Ok(())
}

#[test]
fn only_matching_verified_jobs_display_receipt_success() -> Result<()> {
    let mut flow = fixture();
    let (job, app, receipt) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    flow.receive(&Request::Apply, json!({"job_id":job,"status":"queued"}))?;
    assert!(flow.text.contains("queued"));
    let mut body = json!({"job_id":job,"status":"success","result":{"app_id":app,"deployment_id":receipt,
        "image_digest":format!("sha256:{}","1".repeat(64)),"verified":false,"url":"https://demo.test"}});
    assert!(flow
        .receive(&Request::Status(Uuid::new_v4()), body.clone())
        .is_err());
    flow.receive(&Request::Status(job), body.clone())?;
    assert!(flow.app().is_none());
    assert!(!flow.error.is_empty());
    body["result"]["verified"] = json!(true);
    flow.receive(&Request::Status(job), body)?;
    assert_eq!(flow.app(), Some(app));
    assert!(flow.text.contains(&receipt.to_string()));
    flow.receive(
        &Request::Status(job),
        json!({"job_id":job,"status":"failed","error":"readiness failed"}),
    )?;
    assert!(flow.app().is_none() && flow.error.contains("readiness"));
    Ok(())
}

#[test]
fn narrow_publication_status_keeps_words_and_exact_unicode() {
    let text = "Kaien checks published main every 60 seconds";
    let lines = rows(text, 16);
    assert_eq!(lines[0].to_string(), "Kaien checks ");
    assert_eq!(lines[1].to_string(), "published main ");
    for text in [text, "Café 東京 branch eeeeeeeeeeeeeeeeeee"] {
        for width in [6, 12, 16, 24] {
            let lines = rows(text, width);
            assert!(lines.iter().all(|l| l.width() <= width));
            assert_eq!(
                lines.iter().map(ToString::to_string).collect::<String>(),
                text
            );
        }
    }
}

#[test]
fn narrow_plan_keeps_hashes_and_exact_service_approvals() {
    let digest = format!("sha256:{}", "a".repeat(64));
    let text = summary(&json!({
        "approvals": {"cache": null, "db": "16.7"},
        "services": [{"name": "db", "kind": "postgres", "variable": "DATABASE_URL", "extra":"private"}],
        "plan_hash": digest
    }));
    assert!(text.contains("Bind cache"));
    assert!(text.contains("Provision db=16.7"));
    assert!(text.contains("db (postgres) -> DATABASE_URL"));
    assert!(!text.contains("private"));
    for width in [35, 44, 80] {
        let lines = rows(&text, width);
        assert!(lines.iter().all(|l| l.width() <= width));
        assert!(lines
            .iter()
            .map(ToString::to_string)
            .collect::<String>()
            .ends_with(&digest));
    }
}

#[test]
fn changing_local_workload_clears_inputs_and_approvals() -> Result<()> {
    let mut form = Form::default();
    form.set(Field::Score, "one.yaml")?;
    form.set(Field::Inputs, "private.env")?;
    form.set(Field::Bind, "db")?;
    form.set(Field::Provision, "cache=8.0.2")?;
    form.set(Field::Score, "two.yaml")?;
    let text = form.summary(false);
    assert!(!text.contains("External file") && !text.contains("db") && !text.contains("cache"));
    Ok(())
}

#[test]
fn github_is_opt_in_and_git_changes_reset_overrides() -> Result<()> {
    let mut flow = fixture();
    let form = &mut flow.form;
    assert!(form.key(KeyCode::Char('g')).is_err());
    assert!(form.set(Field::Repository, "org/repo").is_err());
    form.github_enabled = true;
    form.set(Field::Source, "demo")?;
    assert!(form.key(KeyCode::Char('r')).is_err());
    assert!(form.key(KeyCode::Char('u')).is_err());
    for repo in [
        "https://private@github.com/org/repo",
        "org/name?secret",
        "/tmp/repo",
        "../name",
    ] {
        assert!(form.set(Field::Repository, repo).is_err());
    }
    form.set(Field::Repository, "org/repo")?;
    assert_eq!(
        form.request()?,
        json!({"provider":"github","repository":"https://github.com/org/repo.git","builder":"auto"})
    );
    form.set(Field::Override, "/private/score.yaml")?;
    form.set(Field::Inputs, "/private/inputs")?;
    form.set(Field::Bind, "db")?;
    form.set(Field::Provision, "cache=8.0.2")?;
    form.set(Field::Branch, "release/1")?;
    form.set(Field::Subdirectory, "apps/web")?;
    assert_eq!(
        form.request()?,
        json!({"provider":"github","repository":"https://github.com/org/repo.git","builder":"auto","branch":"release/1","subdirectory":"apps/web"})
    );
    form.set(Field::Source, "demo")?;
    assert_eq!(form.request()?, json!({"source":"demo","builder":"auto"}));
    Ok(())
}

#[test]
fn review_requires_exact_git_evidence_and_respects_pins() -> Result<()> {
    let mut flow = fixture();
    let git = json!({"repository":"local","branch":"production","subdirectory":"apps/web","auto_deploy":true});
    flow.form.sources.push(serde_json::from_value(
        json!({"name":"site","has_inputs":false,"has_score":false,"git":git}),
    )?);
    flow.form.set(Field::Source, "site")?;
    assert!(flow.form.summary(false).contains("apps/web"));
    for key in ['i', 'o', 'n', 'r', 'u'] {
        assert!(flow.form.key(KeyCode::Char(key)).is_err());
    }
    let mut body = json!({"git":git,"plan_id":"private-plan","expires_in":300,"missing_services":[],"missing_env":[]});
    assert!(flow.receive(&Request::Plan, body.clone()).is_err());
    body["git"]["commit"] = json!("a".repeat(40));
    body["git"]["tree"] = json!("b".repeat(40));
    body["git"]["repository"] = json!("https://secret@example.test/demo");
    assert!(flow.receive(&Request::Plan, body.clone()).is_err());
    assert!(!summary(&body).contains("secret"));
    body["git"]["repository"] = json!("local");
    flow.receive(&Request::Plan, body)?;
    assert!(flow.approved().is_some());
    for field in [
        "production",
        "apps/web",
        "authenticated pushes",
        &"a".repeat(40),
        &"b".repeat(40),
    ] {
        assert!(flow.text.contains(field));
    }
    Ok(())
}

#[test]
fn fleet_displays_only_connection_metadata() {
    let text = super::super::connection_summary(
        &json!({"state":"online","app_id":"app-test","verified":false,"operation_id":"deploy-test","token":"hidden"}),
    );
    assert!(text.contains("online") && text.contains("app-test") && text.contains("deploy-test"));
    assert!(text.contains("Unverified") && !text.contains("hidden"));
}

#[test]
fn explicit_choices_and_pasted_urls_obey_each_approved_origin() -> Result<()> {
    let mut flow = fixture();
    let form = &mut flow.form;
    assert!(form.key(KeyCode::Char('j')).is_err());
    form.github_enabled = true;
    assert!(form
        .set(Field::Repository, "https://dengel.dev/studio/fieldnotes")
        .is_err());
    form.dengel_enabled = true;
    assert!(form.choices().starts_with("j Dengel Git"));
    form.set(Field::Repository, "https://dengel.dev/studio/fieldnotes")?;
    let request = json!({"repository":"https://git.dengel.dev/studio/fieldnotes.git","provider":"dengel","builder":"auto"});
    assert_eq!(form.request()?, request);
    assert!(form.key(KeyCode::Char('r')).is_err());
    assert!(form.set(Field::Branch, "pending").is_err());
    assert!(form.guided(false).contains("Published changes only"));
    form.set(Field::Dengel, "studio/fieldnotes")?;
    assert_eq!(form.request()?, request);
    form.set(Field::Provision, "db=16.7")?;
    form.set(
        Field::Dengel,
        "https://git.dengel.dev/studio/fieldnotes.git",
    )?;
    assert!(form.guided(true).contains("db=16.7"));
    form.set(Field::Dengel, "https://github.com/studio/fieldnotes")?;
    assert_eq!(
        form.request()?,
        json!({"repository":"https://github.com/studio/fieldnotes.git","provider":"github","builder":"auto"})
    );
    assert!(form.key(KeyCode::Char('r'))?.is_some());
    form.github_enabled = false;
    assert!(form.request().is_err());
    assert!(form
        .set(Field::Dengel, "https://github.com/studio/fieldnotes")
        .is_err());
    for invalid in [
        "https://dengel.dev@example.org/studio/fieldnotes",
        "https://git.dengel.dev/studio/fieldnotes.git?token=private",
        "https://dengel.dev/studio/fieldnotes/proposals/1",
    ] {
        assert!(form.set(Field::Dengel, invalid).is_err());
    }
    Ok(())
}

#[test]
fn prior_source_restores_only_if_still_available() -> Result<()> {
    let mut flow = fixture();
    let f = &mut flow.form;
    let mut source = json!({"source":null, "git":{"repository":"https://github.com/studio/fieldnotes.git","branch":"preview","subdirectory":"site","auto_deploy":false}});
    assert!(f.restore(&source, "demo").is_err());
    f.github_enabled = true;
    f.restore(&source, "demo")?;
    assert_eq!(
        f.request()?,
        json!({"name":"demo","provider":"github","repository":"https://github.com/studio/fieldnotes.git","branch":"preview","subdirectory":"site","builder":"auto"})
    );
    source["source"] = json!("missing");
    assert!(f.restore(&source, "demo").is_err());
    let git = json!({"repository":"https://git.dengel.dev/studio/fieldnotes.git","branch":"main","subdirectory":".","auto_deploy":false,"pinned":true});
    f.sources.push(serde_json::from_value(
        json!({"name":"demo-alias","has_inputs":true,"has_score":true,"git":git}),
    )?);
    source = json!({"source":"demo-alias","git":git});
    f.restore(&source, "demo")?;
    assert_eq!(
        f.request()?,
        json!({"name":"demo","source":"demo-alias","builder":"auto"})
    );
    assert!(!f.guided(false).contains("Published changes only"));
    source["git"]["branch"] = json!("changed");
    assert!(f.restore(&source, "demo").is_err());
    Ok(())
}

#[test]
fn reject_cross_origin_plan_and_wrong_result_revision() -> Result<()> {
    let mut flow = fixture();
    flow.form.dengel_enabled = true;
    flow.form.set(Field::Dengel, "studio/fieldnotes")?;
    flow.form.set(Field::Port, "7890")?;
    let mut git = json!({"repository":"https://github.com/studio/fieldnotes.git","branch":"main","subdirectory":".","commit":"a".repeat(40),"tree":"b".repeat(40),"auto_deploy":false});
    let mut plan = json!({"git":git,"name":"demo","domain":"demo.test","port":7890,"health_path":"/ready","expires_in":300,"missing_services":[],"missing_env":[],"plan_id":"private-plan","approvals":{"db":"16.7"},"inputs":{"KEY":"private"}});
    assert!(flow.receive(&Request::Plan, plan.clone()).is_err());
    git["repository"] = json!("https://git.dengel.dev/studio/fieldnotes.git");
    plan["git"] = git.clone();
    flow.receive(&Request::Plan, plan)?;
    for rendered in [&flow.text, &flow.guided] {
        assert!(
            rendered.contains("7890")
                && rendered.contains("db=16.7")
                && rendered.contains("demo.test")
                && rendered.contains("Cost")
        );
        assert!(!rendered.contains("private"));
    }
    assert!(flow.guided.contains("Your settings"));
    let id = Uuid::new_v4();
    git["commit"] = json!("c".repeat(40));
    let body = json!({"status":"success","job_id":id,"result":{"git":git,"app_id":Uuid::new_v4(),"deployment_id":Uuid::new_v4(),"image_digest":format!("sha256:{}","1".repeat(64)),"verified":true,"url":"https://demo.test"}});
    flow.receive(&Request::Status(id), body)?;
    assert!(flow.app().is_none());
    assert!(flow.destination(KeyCode::Char('b')).is_none());
    Ok(())
}

#[test]
fn recoverable_failure_keeps_diagnostics_private() -> Result<()> {
    let mut flow = fixture();
    let (id, app, op) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    flow.receive(&Request::Status(id),json!({"status":"failed","error":"Health check failed: private","app_id":app,"deployment_id":op,"job_id":id}))?;
    assert_eq!(flow.destination(KeyCode::Char('2')), Some(app));
    assert!(flow.destination(KeyCode::Char('b')).is_none());
    for rendered in [&flow.text, &flow.guided, &flow.error] {
        assert!(rendered.contains("health path"));
        assert!(!rendered.contains("private"));
    }
    let log = json!({"app_id":app,"id":op,"log":"Starting new containers...\nprivate\nHealth check failed: private"});
    assert!(flow.receive(&Request::Log(app, id), log.clone()).is_err());
    flow.receive(&Request::Log(app, op), log)?;
    let display = flow.log.as_deref().unwrap();
    assert!(display.contains("Starting new containers") && display.contains("Health check failed"));
    assert!(!display.contains("failed: private") && !display.contains("\nprivate"));
    Ok(())
}

#[test]
fn pinned_publication_refresh_preserves_draft_and_rejects_unrelated_status() -> Result<()> {
    let mut flow = fixture();
    let mut git = json!({"repository":"https://git.dengel.dev/demo/site.git","branch":"main","subdirectory":"site","auto_deploy":true,"pinned":true});
    let mut source = json!({"name":"garden","has_inputs":true,"has_score":false,"git":git,
        "publication":{"state":"awaiting_approval","debug":"hidden"}});
    flow.form
        .sources
        .push(serde_json::from_value(source.clone())?);
    flow.form.set(Field::Source, "garden")?;
    flow.form.set(Field::Bind, "db")?;
    let request = json!({"source":"garden","builder":"auto","bind":["db"]});
    assert_eq!(flow.form.request()?, request);
    for key in ['i', 'o', 'n', 'r', 'u'] {
        assert!(flow.form.key(KeyCode::Char(key)).is_err());
    }
    for text in [flow.form.guided(true), flow.form.summary(false)] {
        assert!(text.contains("Awaiting approval") && text.contains("Refresh publication"));
        assert!(!text.contains("push") && !text.contains("hidden"));
    }
    let job = Uuid::new_v4();
    let receipt = Uuid::new_v4();
    source["publication"] = json!({"state":"deploying","commit":"a".repeat(40),"job_id":job,
        "serving_commit":"b".repeat(40),"receipt_id":receipt});
    flow.receive(&Request::Publication, json!({"sources":[source]}))?;
    assert!(flow.form.guided(true).contains("Deploying published main"));
    assert!(flow.form.guided(true).contains("Serving  bbbbbbbbbbbb"));
    assert!(flow.form.guided(true).contains("Candidate  aaaaaaaaaaaa"));
    assert!(flow.form.summary(true).contains(&receipt.to_string()));
    assert!(flow.form.summary(true).contains(&job.to_string()));
    assert!(flow.form.summary(true).contains(&"a".repeat(40)));
    source["git"]["subdirectory"] = json!("different");
    flow.receive(&Request::Publication, json!({"sources":[source]}))?;
    assert!(flow.form.guided(false).contains("unavailable"));
    assert_eq!(flow.form.request()?, request);
    git["commit"] = json!("a".repeat(40));
    git["tree"] = json!("b".repeat(40));
    flow.receive(
        &Request::Plan,
        json!({"git":git,"plan_id":"private-plan","expires_in":300,
        "missing_services":[],"missing_env":[],"approvals":{"db":null}}),
    )?;
    for text in [&flow.guided, &flow.text] {
        assert!(
            text.contains("published main")
                && text.contains("60 seconds")
                && text.contains("Rollback")
        );
        assert!(text.contains("Bind db") && !text.contains("push"));
    }
    assert_eq!(flow.approved(), Some("private-plan"));
    Ok(())
}

#[test]
fn direct_urls_are_manual_and_github_aliases_require_authenticated_pushes() -> Result<()> {
    let mut flow = fixture();
    let f = &mut flow.form;
    f.dengel_enabled = true;
    f.github_enabled = true;
    for field in [Field::Dengel, Field::Repository] {
        f.set(field, "demo/site")?;
        assert!(f.guided(false).contains("Manual deployment"));
        assert!(f.summary(true).contains("saved source"));
    }
    f.sources.push(serde_json::from_value(json!({"name":"garden","has_inputs":false,"has_score":false,
        "git":{"repository":"https://github.com/demo/site.git","branch":"main","subdirectory":"site",
        "auto_deploy":true,"pinned":true},"publication":{"state":"watching"}}))?);
    f.set(Field::Source, "garden")?;
    for text in [f.guided(false), f.summary(true)] {
        assert!(text.contains("authenticated pushes"));
        assert!(!text.contains("published main"));
    }
    f.sources.push(serde_json::from_value(json!({"name":"windowed","has_inputs":false,"has_score":false,
        "git":{"repository":"https://github.com/demo/site.git","branch":"main","subdirectory":"site",
        "auto_deploy":true,"pinned":true,"deployment_windows":[{"days":[1],"start":"09:00","end":"17:00"}]},
        "publication":{"state":"deferred","provider":"github","pending_count":2}}))?);
    f.set(Field::Source, "windowed")?;
    for text in [f.guided(false), f.summary(true)] {
        assert!(
            text.contains("authenticated pushes")
                && text.contains("Pending authenticated candidates  2")
        );
        assert!(text.contains("UTC deployment windows"));
        assert!(!text.contains("published main"));
    }
    Ok(())
}
