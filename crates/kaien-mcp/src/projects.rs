use super::{Server, Tool};
use kaien_api::handlers::projects::queue::{self, Actor};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) fn tools() -> Vec<Tool> {
    let strings = json!({"type":"array","items":{"type":"string"}});
    let schema = |fields: Value, required: &[&str]| {
        json!({
            "type":"object","properties":fields,"required":required,"additionalProperties":false
        })
        .as_object()
        .unwrap()
        .clone()
    };
    vec![
        Tool::new("kaien_connection_status","Read the controller's Dengel connection state and latest available revision and verification evidence. Requires read.",schema(json!({}),&[])),
        Tool::new("kaien_project_sources","List trusted aliases, pinned Git settings and direct provider access. Direct URLs are manual. Choose a configured auto_deploy alias for automatic updates. For Dengel Git refresh publication.state with this tool. A deploying or blocked publication.commit is only a candidate. Compare the intended published commit to publication.serving_commit and use kaien_verify_receipt(app_name=<alias>, receipt_id=<publication.receipt_id>) to verify the serving release before reporting success. Operator jobs are private. Requires deploy_project.",schema(json!({}),&[])),
        Tool::new("kaien_project_plan","Plan a configured source, published Dengel Git main, public GitHub repository or Score v1b1 image. Review the exact Git commit and tree, auto-deploy policy, missing inputs, bind and provision before approval. For git.pinned omit branch, subdirectory and score_yaml. Omit inputs with controller inputs or auto-deploy. Auto-deploy also pins the app name. Direct repositories deploy once. Use a configured alias for automatic updates. Review costs and ask about unknown prices. Prefer operator-configured inputs for secrets. Requires deploy_project and deploy. Direct reads also require deploy_dengel_repository for Dengel Git or deploy_repository for GitHub. Ask which provider for ambiguous input.",schema(json!({
            "source":{"type":"string","description":"Alias from kaien_project_sources"},
            "provider":{"type":"string","enum":["dengel","github"],"description":"For repository only. New owner/name input requires a provider. Legacy calls default to GitHub."},
            "repository":{"type":"string","description":"When enabled, use owner/repo with provider, https://dengel.dev/owner/repo, https://git.dengel.dev/owner/repo.git or https://github.com/owner/repo. Published main only for Dengel Git. Omit source."},
            "branch":{"type":"string","description":"Git branch, defaults to configured branch or main for direct repositories."},
            "subdirectory":{"type":"string","description":"Relative monorepo folder, defaults to configured directory or . for direct repositories."},
            "score_yaml":{"type":"string"},
            "builder":{"type":"string","enum":["auto","railpack","dockerfile"]},
            "name":{"type":"string"},"domain":{"type":"string"},"port":{"type":"integer","minimum":1,"maximum":65535},
            "health_path":{"type":"string"},
            "inputs":{"type":"object","additionalProperties":{"type":"string"}},
            "bind":strings,
            "provision":{"description":"Approved resource=version pairs","type":"array","items":{"type":"string"}}
        }),&[])),
        Tool::new("kaien_project_apply","Deploy the exact reviewed plan once. Only call after explicit approval of the revision, service changes and deployment policy. After a successful approved first release from an auto_deploy alias, Kaien checks published Dengel Git main about every 60 seconds (no webhook, no pending proposals) or follows authenticated GitHub pushes. Rollback stops automatic updates until the alias is reviewed and deployed again. Poll kaien_project_status for your own job.",schema(json!({
            "plan_id":{"type":"string","format":"uuid"},"confirm":{"type":"boolean","const":true}
        }),&["plan_id","confirm"])),
        Tool::new("kaien_project_status","Read this agent's deployment status, Git revision and verified receipt summary.",schema(json!({"job_id":{"type":"string","format":"uuid"}}),&["job_id"])),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Job {
    job_id: Uuid,
}

impl Server {
    pub(super) async fn project_tool(&self, name: &str, args: Value) -> Result<String, String> {
        let actor = Actor::Agent(self.agent.clone());
        let state = &self.api_state;
        let invalid = |_: serde_json::Error| "Invalid project arguments".to_string();
        let value = match name {
            "kaien_project_sources" if args == json!({}) => queue::sources(state, &actor),
            "kaien_project_plan" => {
                queue::plan(
                    state,
                    &actor,
                    serde_json::from_value(args).map_err(invalid)?,
                )
                .await
            }
            "kaien_project_apply" => queue::apply(
                state,
                &actor,
                serde_json::from_value(args).map_err(invalid)?,
            ),
            "kaien_project_status" => queue::status(
                state,
                &actor,
                serde_json::from_value::<Job>(args).map_err(invalid)?.job_id,
            ),
            _ => return Err("Invalid project request".into()),
        };
        value.map(|v| v.to_string()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_updates_require_an_approved_alias_with_provider_specific_triggers() {
        let tools = tools();
        let description = |name: &str| {
            tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap()
                .description
                .as_deref()
                .unwrap()
        };
        let sources = description("kaien_project_sources");
        assert!(sources.contains("Direct URLs are manual"));
        assert!(sources.contains("publication.state"));
        assert!(sources.contains("publication.serving_commit"));
        assert!(sources.contains("kaien_verify_receipt(app_name=<alias>"));
        assert!(sources.contains("publication.receipt_id"));
        assert!(!sources.contains("job_id"));
        let apply = description("kaien_project_apply");
        for phrase in [
            "explicit approval",
            "auto_deploy alias",
            "published Dengel Git main",
            "no pending proposals",
            "authenticated GitHub pushes",
            "Rollback stops automatic updates",
        ] {
            assert!(apply.contains(phrase));
        }
    }

    #[test]
    fn only_plan_takes_git_options_and_apply_requires_explicit_approval() {
        for tool in tools() {
            let properties = &tool.input_schema["properties"];
            for key in ["provider", "repository", "branch", "subdirectory"] {
                if tool.name == "kaien_project_plan" {
                    assert_eq!(properties[key]["type"], "string");
                    assert_eq!(properties["provider"]["enum"], json!(["dengel", "github"]));
                } else {
                    assert!(properties.get(key).is_none());
                }
            }
            if tool.name == "kaien_project_apply" {
                assert_eq!(properties["confirm"]["const"], true);
                assert_eq!(tool.input_schema["required"], json!(["plan_id", "confirm"]));
            }
        }
    }
}
