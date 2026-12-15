//! One schema per permitted operation. The controller owns authentication,
//! visibility, approval separation and the atomic release transition.
use super::{Server, Tool};
use kaien_api::handlers::{previews, projects::queue::Actor};
use serde_json::{json, Map, Value};

const OPERATIONS: [(&str, &str, &[&str]); 10] = [
    ("list", "List configured private preview sources and previews visible to this identity. Requires preview_inspect.", &[]),
    ("create", "Build or reuse a private expiring preview from a configured source alias. No public traffic changes. Requires preview_create.", &["source"]),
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
            for key in required {
                let schema = match *key {
                    "source" => json!({"type":"string","minLength":1,"description":"Configured alias from kaien_preview_list"}),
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
    if keys.len() != arguments.len()
        || !keys.iter().all(|key| arguments.contains_key(*key))
        || (keys.contains(&"confirm") && arguments["confirm"] != true)
    {
        return Err("Expected exactly the documented preview arguments and confirmations".into());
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
            let confirmed = matches!(action, "approve" | "promote" | "rollback" | "destroy");
            assert_eq!(props["confirm"]["const"] == true, confirmed);
            assert_eq!(
                props.get("approval_id").is_some(),
                matches!(action, "approve" | "promote")
            );
            assert_eq!(props.get("expected_live").is_some(), action == "rollback");
        }
    }
}
