use super::*;
use clap::Parser;

fn cli(args: &[&str]) -> Result<Action> {
    let args = ["kaien", "--view", "developer", "preview"]
        .into_iter()
        .chain(args.iter().copied());
    let crate::Commands::Preview(options) = crate::Cli::try_parse_from(args)?.command else {
        bail!("Expected preview command");
    };
    Ok(options.action)
}

#[test]
fn commands_bind_the_controller_contract_without_presentation_state() -> Result<()> {
    let id = Uuid::new_v4().to_string();
    assert_eq!(cli(&["list"])?.payload(false)?, json!({"action":"list"}));
    assert_eq!(
        cli(&["create", "site", "--config", "sample.toml"])?.payload(false)?,
        json!({"action":"create","source":"site"})
    );
    for action in ["inspect", "open", "verify", "request"] {
        let op = cli(&[action, &id])?;
        assert_eq!(op.payload(false)?, json!({"action":action,"id":id}));
        assert_eq!(op.payload(true)?, op.payload(false)?);
        assert!(cli(&[action, &id, "--yes"]).is_err());
    }
    assert!(cli(&["create", "https://user:token@example.test/input"])?
        .payload(false)
        .is_err());
    assert!(cli(&["open", "../admin"]).is_err());
    Ok(())
}

#[test]
fn release_operations_require_consent_and_the_exact_identity() -> Result<()> {
    let id = Uuid::new_v4().to_string();
    let live = Uuid::new_v4().to_string();
    let approval = format!("sha256:{}", "a".repeat(64));
    let item = json!({"id":id,"approval_id":approval,"live_id":live});
    for action in ["approve", "promote"] {
        assert!(cli(&[action, &id, "--yes"]).is_err());
        let op = cli(&[action, &id, "--approval-id", &approval, "--yes"])?;
        op.check_review(&item)?;
        assert!(op.yes());
        assert!(op.payload(false).is_err());
        assert_eq!(
            op.payload(true)?,
            json!({"action":action,"id":id,"approval_id":approval,"confirm":true})
        );
        assert!(op
            .check_review(&json!({"id":id,"approval_id":"stale"}))
            .is_err());
        assert!(op
            .check_review(&json!({"id":live,"approval_id":approval}))
            .is_err());
        assert!(cli(&[action, &id, "--approval-id", "malformed"])?
            .payload(true)
            .is_err());
    }
    let op = cli(&["rollback", &live, "--expected-live", &live])?;
    assert!(!op.yes());
    assert!(op.payload(false).is_err());
    op.check_review(&json!({"id":live,"live_id":live}))?;
    assert!(op.check_review(&json!({"id":live,"live_id":id})).is_err());
    let wrong = cli(&["rollback", &id, "--expected-live", &live])?;
    assert!(wrong.check_review(&item).is_err());
    assert_eq!(
        op.payload(true)?,
        json!({"action":"rollback","id":live,"expected_live":live,"confirm":true})
    );
    let discard = cli(&["destroy", &id])?;
    assert!(discard.payload(false).is_err());
    assert_eq!(
        discard.payload(true)?,
        json!({"action":"destroy","id":id,"confirm":true})
    );
    let verify = cli(&["verify", &id])?;
    assert!(verify.question(&item).is_some());
    assert!(verify.question(&json!({"id":id})).is_none());
    Ok(())
}

#[test]
fn checks_are_distinct_and_machine_projection_round_trips() -> Result<()> {
    let item = json!({"source":"demo\u{1b}[3m","status":"blocked","environment":"staging",
        "checks":{"route":"passed","worker":"failed","runtime":"inconclusive"},
        "migration":"unknown","rollback_reason":"Recovery plan required",
        "response":{"revision":"test-revision"},
        "receipt":{"payload":{"requester":"operator","reviewer":"reviewer"}}});
    let guided = describe(&item, true);
    for expected in [
        "Route  passed",
        "Worker  failed",
        "Runtime  inconclusive",
        "Recovery plan required",
        "Migration safety needs review",
        "test-revision",
        "reviewer",
    ] {
        assert!(guided.contains(expected), "{expected}");
    }
    assert!(!guided.contains('\u{1b}'));
    assert_eq!(
        serde_json::from_str::<Value>(&describe(&item, false))?,
        item
    );
    Ok(())
}

#[tokio::test]
async fn operator_preview_commands_reach_authenticated_handlers_and_reject_an_invalid_token(
) -> Result<()> {
    use kaien_api::test_support::TestHarness;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let fixture = TestHarness::with_config(|config| {
        config.admin_port = port;
        config.preview_sources.insert(
            "site".into(),
            serde_json::from_value(json!({
                "repository":"/local/fixture","migration":"none","preview_first":true
            }))
            .unwrap(),
        );
    });
    let router = fixture.admin_router();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let api = Operator::with_config(&fixture.state.config)?;
    let listing = Action::List.execute(&api, false).await?;
    assert_eq!(listing["sources"][0]["name"], "site");
    assert_eq!(listing["sources"][0]["repository"], "local");
    assert_eq!(listing["previews"], json!([]));
    let denied = Operator::with_config(&KaienConfig {
        admin_port: port,
        cli_token: "invalid-fixture-token".into(),
        ..KaienConfig::default()
    })?;
    let id = Uuid::new_v4();
    let gate = Gate {
        id,
        approval_id: format!("sha256:{}", "a".repeat(64)),
        yes: true,
    };
    // Every wire shape should pass argument parsing but fail at resource
    // lookup. No checkout or deployment should ever run in this test.
    for action in [
        Action::List,
        Action::Create {
            source: "missing".into(),
        },
        Action::Inspect { id },
        Action::Open { id },
        Action::Verify { id },
        Action::Request { id },
        Action::Approve(gate.clone()),
        Action::Promote(gate),
        Action::Rollback {
            id,
            expected_live: id,
            yes: true,
        },
        Action::Destroy { id, yes: true },
    ] {
        let error = action.execute(&denied, true).await.unwrap_err().to_string();
        assert!(error.contains("Access denied") && !error.contains("invalid-fixture-token"));
        if !matches!(action, Action::List) {
            let err = action.execute(&api, true).await.unwrap_err().to_string();
            assert!(err.contains("Unknown"), "{}: {err}", action.name());
        }
    }
    server.abort();
    Ok(())
}
