//! One schema per permitted operation. The controller owns authentication,
//! visibility, approval separation and the atomic release transition.
use super::{Server, Tool};
use kaien_api::handlers::{previews, projects::queue::Actor};
use serde_json::{json, Map, Value};

const OPERATIONS: [(&str, &str, &[&str]); 13] = [
    ("list", "List configured private preview sources and previews visible to this identity. Requires preview_inspect.", &[]),
    ("create", "Build or reuse a private expiring preview from a configured source alias. Web sources require expected_commit and are read-only. No public traffic changes. Requires preview_create.", &["source"]),
    ("migration_plan","Review the exact Vercel source and its redacted migration plan. Requires preview_inspect.",&["source","expected_commit"]),
    ("migration_create","Build the reviewed Vercel migration preview after explicit confirmation. Requires preview_inspect, preview_create and set_env.",&["source","expected_commit","plan_hash","confirm"]),
    ("prepare", "Build or reuse a private preview of the exact reviewed Git commit. Verify route, worker and runtime, then request independent review. Inspect status and checks. A replay may return an existing request or approval. Never approves, promotes or changes traffic. Requires preview_inspect, preview_create, preview_verify and promotion_request.", &["source", "expected_commit"]),
    ("inspect", "Read a preview, its evidence, current staging release and recovery limits without rechecking. Requires preview_inspect.", &["id"]),
    ("open", "Read an authenticated sample response from the private preview. Do not share access credentials. Requires preview_inspect.", &["id"]),
    ("verify", "Run route, worker and runtime checks. Rechecking invalidates any pending request or approval. Requires preview_verify.", &["id"]),
    ("request", "Request staging promotion of the tested image. Give a separate reviewer the exact returned approval_id and evidence. Requires promotion_request.", &["id"]),
    ("approve", "Approve the exact request after independently reviewing its image, checks, staging target and migration assessment. Never approve your own preview or request. Requires promotion_approve.", &["id", "approval_id", "confirm"]),
    ("promote", "After explicit authorization, promote the approved immutable image to staging and check the result. Inspect the returned live_id and checks before reporting success. Requires promotion_execute.", &["id", "approval_id", "confirm"]),
    ("rollback", "After explicit confirmation, recover the retained compatible image for the current staging release. Inspect rollback_id and rollback_reason first. Compare recovery.id and recovery.commit with live_id and live_commit, then read recovery.checks and the recovery receipt. Data, queues and migrations are not rewound. Requires promotion_execute and rollback.", &["id", "expected_live", "confirm"]),
    ("destroy", "After explicit confirmation, discard a private preview. Live and recovery targets are protected. Requires preview_destroy.", &["id", "confirm"]),
];

pub(super) fn tools() -> Vec<Tool> {
    OPERATIONS
        .iter()
        .map(|&(action, description, required)| {
            let mut fields = Map::new();
            let web_commit=(action=="create").then_some("expected_commit");
            for key in required.iter().chain(web_commit.iter()) {
                let schema = match *key {
                    "source" => json!({"type":"string","minLength":1,"description":"Configured alias from kaien_preview_list"}),
                    "expected_commit" => json!({"type":"string","minLength":40,"maxLength":40,"pattern":"^[0-9a-f]{40}$","description":"Full lowercase Git commit reviewed for this alias. Never substitute a branch or use a short hash."}),
                    "plan_hash" => json!({"type":"string","pattern":"^sha256:[a-f0-9]{64}$"}),
                    "approval_id" => json!({"type":"string","pattern":"^sha256:[a-f0-9]{64}$","description":"Exact approval_id for this request. Never recompute or replace it."}),
                    "expected_live" => json!({"type":"string","format":"uuid","description":"Current staging live_id from kaien_preview_inspect"}),
                    "confirm" => json!({"type":"boolean","const":true}),
                    "id" => json!({"type":"string","format":"uuid","description":"Preview ID"}),
                    _ => unreachable!(),
                };
                fields.insert((*key).to_owned(), schema);
            }
            let schema = json!({"type":"object","properties":fields,"required":required,"additionalProperties":false});
            Tool::new(format!("kaien_preview_{action}"), description, schema.as_object().unwrap().clone())
        })
        .collect()
}

fn command(action: &str, mut arguments: Map<String, Value>) -> Result<Value, String> {
    let Some((_, _, keys)) = OPERATIONS.iter().find(|(name, _, _)| *name == action) else {
        return Err("Unknown preview operation".into());
    };
    let pinned_create = action == "create" && arguments.contains_key("expected_commit");
    if keys.len() + usize::from(pinned_create) != arguments.len()
        || !keys.iter().all(|key| arguments.contains_key(*key))
        || (keys.contains(&"confirm") && arguments["confirm"] != true)
    {
        return Err("Expected exactly the documented preview arguments and confirmations".into());
    }
    if (matches!(action, "prepare" | "migration_plan" | "migration_create") || pinned_create)
        && !arguments["expected_commit"].as_str().is_some_and(|sha| {
            sha.len() == 40
                && sha
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return Err("Expected the full 40-character lowercase Git commit".into());
    }
    arguments.insert("action".into(), json!(action));
    Ok(Value::Object(arguments))
}

impl Server {
    pub(super) async fn preview_tool(
        &self,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<String, String> {
        let action = name
            .strip_prefix("kaien_preview_")
            .ok_or("Unknown preview operation")?;
        previews::execute(
            &self.api_state,
            &Actor::Agent(self.agent.clone()),
            command(action, arguments)?,
        )
        .await
        .map(|result| result.to_string())
        .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_cannot_supply_a_different_operation_identity_or_confirmation() {
        let map = |data: Value| data.as_object().unwrap().clone();
        assert!(command("list", map(json!({"action":"approve"}))).is_err());
        assert!(command(
            "approve",
            map(json!({"id":"example","approval_id":"a","confirm":true,"actor":"reviewer"}))
        )
        .is_err());
        assert!(command("promote", map(json!({"id":"example","confirm":true}))).is_err());
        assert!(command("rollback", map(json!({"id":"example","confirm":true}))).is_err());
        assert!(command("destroy", map(json!({"id":"example","confirm":false}))).is_err());
        assert!(command("reset", Map::new()).is_err());
        assert_eq!(
            command("inspect", map(json!({"id":"example"}))).unwrap(),
            json!({"action":"inspect","id":"example"})
        );
    }

    #[test]
    fn prepare_forwards_only_a_reviewed_source_and_exact_commit() {
        let hash = "a012345678".repeat(4);
        let args = json!({"source":"demo","expected_commit":hash});
        let create = |v: Value| command("create", v.as_object().unwrap().clone());
        assert_eq!(create(args.clone()).unwrap()["expected_commit"], hash);
        assert!(create(json!({"source":"demo","expected_commit":"main"})).is_err());
        assert!(create(json!({"source":"demo","actor":"guest"})).is_err());
        let prepare = |v: Value| command("prepare", v.as_object().unwrap().clone());
        assert_eq!(
            prepare(args.clone()).unwrap(),
            json!({"action":"prepare","source":"demo","expected_commit":hash})
        );
        assert!(prepare(json!({"source":"demo"})).is_err());
        assert!(prepare(json!({"expected_commit":hash})).is_err());
        for invalid in [
            json!("main"),
            json!("a".repeat(39)),
            json!("A".repeat(40)),
            json!("g".repeat(40)),
            json!("1".repeat(41)),
            json!(null),
            json!(42),
        ] {
            let error = prepare(json!({"source":"demo","expected_commit":invalid})).unwrap_err();
            assert!(error.contains("lowercase Git commit"));
        }
        for field in [
            "actor",
            "action",
            "approval_id",
            "confirm",
            "repository",
            "token",
        ] {
            let mut injected = args.clone();
            injected[field] = json!("forbidden");
            assert!(prepare(injected).is_err());
        }
    }

    #[tokio::test]
    async fn prepare_requires_each_grant_and_no_approval_authority() {
        use kaien_state::agents::{AgentKey, Capability::*};
        let harness = kaien_api::test_support::TestHarness::new();
        let grants = vec![
            PreviewInspect,
            PreviewCreate,
            PreviewVerify,
            PromotionRequest,
        ];
        let mut server = Server {
            api_state: harness.state.clone(),
            agent: AgentKey {
                id: "preparer".into(),
                name: "preparer".into(),
                token_hash: String::new(),
                capabilities: grants.clone(),
                created_at: "2026-12-14T00:00:00Z".into(),
            },
        };
        let args = json!({"source":"unknown","expected_commit":"a".repeat(40)});
        let call = || args.as_object().unwrap().clone();
        for grant in &grants {
            server.agent.capabilities = grants.iter().copied().filter(|c| c != grant).collect();
            let error = server
                .preview_tool("kaien_preview_prepare", call())
                .await
                .unwrap_err();
            assert!(
                error.contains(grant.as_str()),
                "missing {grant:?} returned {error}"
            );
        }
        server.agent.capabilities = grants;
        let error = server
            .preview_tool("kaien_preview_prepare", call())
            .await
            .unwrap_err();
        assert!(error.contains("Unknown preview source"), "{error}");
    }

    #[tokio::test]
    async fn dispatch_preserves_the_calling_identity_and_separate_grants() {
        use kaien_state::agents::{AgentKey, Capability};
        let harness = kaien_api::test_support::TestHarness::new();
        let mut server = Server {
            api_state: harness.state.clone(),
            agent: AgentKey {
                id: "narrow".into(),
                name: "narrow".into(),
                token_hash: String::new(),
                capabilities: vec![Capability::Read, Capability::Deploy, Capability::Rollback],
                created_at: "2026-12-13T00:00:00Z".into(),
            },
        };
        let id = uuid::Uuid::nil();
        let approval = format!("sha256:{}", "a".repeat(64));
        for (action, args, grant) in [
            ("list", json!({}), "preview_inspect"),
            ("create", json!({"source":"demo"}), "preview_create"),
            ("open", json!({"id":id}), "preview_inspect"),
            ("inspect", json!({"id":id}), "preview_inspect"),
            ("verify", json!({"id":id}), "preview_verify"),
            ("request", json!({"id":id}), "promotion_request"),
            (
                "approve",
                json!({"id":id,"approval_id":approval,"confirm":true}),
                "promotion_approve",
            ),
            (
                "promote",
                json!({"id":id,"approval_id":approval,"confirm":true}),
                "promotion_execute",
            ),
            (
                "rollback",
                json!({"id":id,"expected_live":id,"confirm":true}),
                "promotion_execute",
            ),
            (
                "destroy",
                json!({"id":id,"confirm":true}),
                "preview_destroy",
            ),
        ] {
            let error = server
                .preview_tool(
                    &format!("kaien_preview_{action}"),
                    args.as_object().unwrap().clone(),
                )
                .await
                .unwrap_err();
            assert!(error.contains(grant), "missing {grant} for {action}");
        }
        server.agent.capabilities = vec![Capability::PreviewInspect, Capability::PromotionExecute];
        let result = server
            .preview_tool("kaien_preview_list", Map::new())
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&result).unwrap()["previews"],
            json!([])
        );
        let rollback = json!({"id":id,"expected_live":id,"confirm":true});
        let error = server
            .preview_tool(
                "kaien_preview_rollback",
                rollback.as_object().unwrap().clone(),
            )
            .await
            .unwrap_err();
        assert!(error.contains("rollback"));
    }

    #[test]
    fn actions_carry_no_implicit_authority() {
        for tool in tools() {
            let props = &tool.input_schema["properties"];
            assert!(props.get("actor").is_none());
            assert!(props.get("action").is_none());
            let action = tool.name.strip_prefix("kaien_preview_").unwrap();
            let confirmed = matches!(
                action,
                "approve" | "promote" | "rollback" | "destroy" | "migration_create"
            );
            assert_eq!(props["confirm"]["const"] == true, confirmed);
            assert_eq!(
                props.get("approval_id").is_some(),
                matches!(action, "approve" | "promote")
            );
            assert_eq!(
                props.get("expected_commit").is_some(),
                matches!(
                    action,
                    "create" | "prepare" | "migration_plan" | "migration_create"
                )
            );
            assert_eq!(
                tool.input_schema["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|key| key == "expected_commit"),
                matches!(action, "prepare" | "migration_plan" | "migration_create")
            );
            assert_eq!(props.get("expected_live").is_some(), action == "rollback");
        }
    }
}
