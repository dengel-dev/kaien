use kaien_api::test_support::TestHarness;
use kaien_mcp::McpServer;
use kaien_state::agents::{hash_token, AgentKey, Capability};
use serde_json::{json, Value};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn sse_session_checks_identity_discovery_and_tool_dispatch() {
    let harness = TestHarness::with_config(|config| {
        for name in ["reader", "other"] {
            config.agents.push(AgentKey {
                id: name.into(),
                name: name.into(),
                token_hash: hash_token(name),
                capabilities: vec![Capability::Read],
                created_at: "2026-12-12T00:00:00Z".into(),
            });
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = McpServer::build_router(harness.state.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let mut stream = client
        .get(format!("{base}/mcp/sse"))
        .bearer_auth("reader")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mut pending = Vec::new();
    let endpoint = event(&mut stream, &mut pending).await;
    assert!(endpoint.starts_with("/mcp/message?sessionId="));
    let post = |token: &str, body: Value| {
        client
            .post(format!("{base}{endpoint}"))
            .bearer_auth(token)
            .json(&body)
            .send()
    };
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion":"2025-06-18", "capabilities":{}, "clientInfo":{"name":"fixture","version":"1"}}
    });
    assert_eq!(post("other", init.clone()).await.unwrap().status(), 404);
    assert_eq!(post("reader", init).await.unwrap().status(), 202);
    let response: Value = serde_json::from_str(&event(&mut stream, &mut pending).await).unwrap();
    assert_eq!(response["result"]["serverInfo"]["name"], "Kaien by Dengel");
    assert!(response["result"]["capabilities"]["resources"].is_object());
    assert!(response["result"]["serverInfo"]["icons"][0]["src"]
        .as_str()
        .unwrap()
        .starts_with("data:image/svg+xml;base64,"));
    assert_eq!(
        post(
            "reader",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .await
        .unwrap()
        .status(),
        202
    );
    let workload = include_str!("../../../examples/score-env.yaml")
        .replace("${metadata.name}", "SENSITIVE_TEST_VALUE");
    assert!(workload.contains("SENSITIVE_TEST_VALUE"));
    let uri = "ui://kaien/result-v1.html";
    for (id, method, params) in [
        (
            10,
            "tools/call",
            json!({"name":"kaien_project_sources","arguments":{}}),
        ),
        (
            11,
            "tools/call",
            json!({"name":"kaien_project_plan","arguments":{"source":"SENSITIVE_TEST_VALUE"}}),
        ),
        (
            12,
            "tools/call",
            json!({"name":"kaien_connection_status","arguments":{}}),
        ),
        (
            13,
            "tools/call",
            json!({"name":"kaien_preview_list","arguments":{}}),
        ),
        (
            14,
            "tools/call",
            json!({"name":"kaien_preview_create","arguments":{"source":"SENSITIVE_TEST_VALUE"}}),
        ),
        (
            15,
            "tools/call",
            json!({"name":"kaien_preview_approve","arguments":{"id":"SENSITIVE_TEST_VALUE","confirm":true,"actor":"operator"}}),
        ),
        (
            16,
            "tools/call",
            json!({"name":"kaien_preview_prepare","arguments":{"source":"demo","expected_commit":"SENSITIVE_TEST_VALUE"}}),
        ),
        (7, "resources/list", json!({})),
        (8, "resources/read", json!({"uri":uri})),
        (9, "resources/read", json!({"uri":"ui://kaien/unknown"})),
        (2, "tools/list", json!({})),
        (
            3,
            "tools/call",
            json!({"name":"kaien_list_services","arguments":{}}),
        ),
        (
            4,
            "tools/call",
            json!({"name":"kaien_stop","arguments":{"app_name":"test"}}),
        ),
        (
            5,
            "tools/call",
            json!({"name":"kaien_score_preview","arguments":{"yaml":workload}}),
        ),
        (
            6,
            "tools/call",
            json!({"name":"kaien_score_preview","arguments":{"yaml":"bad: SENSITIVE_TEST_VALUE"}}),
        ),
    ] {
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        assert_eq!(post("reader", request).await.unwrap().status(), 202);
        let response: Value =
            serde_json::from_str(&event(&mut stream, &mut pending).await).unwrap();
        assert_eq!(response["id"], id);
        assert!(!response.to_string().contains("SENSITIVE_TEST_VALUE"));
        let result = &response["result"];
        match id {
            12 => assert!(result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("disconnected")),
            16 => {
                assert_eq!(result["isError"], true);
                assert_eq!(result["_meta"]["dengel.dev/tool"], "kaien_preview_prepare");
                assert!(result["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("lowercase Git commit"));
            }
            13..=15 => {
                assert_eq!(result["isError"], true);
                let message = result["content"][0]["text"].as_str().unwrap();
                assert!(message.contains(match id {
                    13 => "preview_inspect",
                    14 => "preview_create",
                    _ => "preview arguments",
                }));
            }
            10 | 11 => {
                assert_eq!(result["isError"], true);
                assert!(result["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("deploy_project"));
            }
            7 => {
                let resources = result["resources"].as_array().unwrap();
                assert_eq!(resources.len(), 1);
                assert_eq!(resources[0]["uri"], uri);
                assert_eq!(resources[0]["mimeType"], "text/html;profile=mcp-app");
            }
            8 => {
                let content = &result["contents"][0];
                assert_eq!(content["uri"], uri);
                assert_eq!(content["mimeType"], "text/html;profile=mcp-app");
                assert_eq!(content["_meta"]["ui"]["csp"]["connectDomains"], json!([]));
                let html = content["text"].as_str().unwrap();
                assert!(html.contains(include_str!("../../../ui/static/favicon.svg")));
                assert!(html.contains("ui/notifications/tool-result"));
                for view in ["guided", "developer"] {
                    assert!(html.contains(&format!("data-view=\"{view}\"")));
                }
                assert!(html.contains("Dengel Git"));
                assert!(html.contains("Direct GitHub"));
                assert!(html.contains("Publication status"));
                assert!(html.contains("Serving commit"));
                assert!(html.contains("Private preview"));
                assert!(html.contains("kaien_preview_prepare"));
                assert!(html.contains("This operation does not switch traffic."));
                assert!(html.contains("Recovery limit"));
                assert!(html.contains("Candidate commit"));
                assert!(!html.contains("innerHTML"));
                assert!(!html.contains("{{VERSION}}"));
            }
            9 => assert_eq!(response["error"]["code"], -32002),
            2 => {
                let tools = result["tools"].as_array().unwrap();
                assert_eq!(tools.len(), 48);
                let drift = tools
                    .iter()
                    .find(|t| t["name"] == "kaien_app_drift")
                    .unwrap();
                assert_eq!(drift["inputSchema"]["required"], json!(["app_name"]));
                assert_eq!(
                    drift["inputSchema"]["properties"]["app_name"]["type"],
                    "string"
                );
                let prepare = tools
                    .iter()
                    .find(|t| t["name"] == "kaien_preview_prepare")
                    .unwrap();
                assert_eq!(
                    prepare["inputSchema"]["required"],
                    json!(["source", "expected_commit"])
                );
                assert_eq!(
                    prepare["inputSchema"]["properties"]["expected_commit"]["pattern"],
                    "^[0-9a-f]{40}$"
                );
                for tool in tools {
                    assert_eq!(tool["_meta"]["ui"]["resourceUri"], uri);
                    assert_eq!(tool["icons"][0]["mimeType"], "image/svg+xml");
                }
            }
            5 => {
                assert_eq!(result["_meta"]["dengel.dev/tool"], "kaien_score_preview");
                let preview: Value =
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                assert_eq!(preview["name"], "orders");
                assert_eq!(
                    preview["variable_keys"],
                    json!(["API_TOKEN", "PORT", "RELEASE_NAME"])
                );
                assert_eq!(preview["required_env"], json!(["API_TOKEN", "STAGE"]));
                assert!(preview.get("variables").is_none());
            }
            6 => assert_eq!(result["isError"], true),
            3 => assert_eq!(result["content"][0]["text"], "[]"),
            _ => {
                assert_eq!(result["isError"], true);
                assert!(result["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("lifecycle"));
            }
        }
    }
    server.abort();
}

async fn event(stream: &mut reqwest::Response, pending: &mut Vec<u8>) -> String {
    loop {
        if let Some(end) = pending.windows(2).position(|p| p == b"\n\n") {
            let frame = String::from_utf8(pending.drain(..end + 2).collect()).unwrap();
            return frame
                .lines()
                .find_map(|s| s.strip_prefix("data: "))
                .unwrap()
                .to_owned();
        }
        pending.extend_from_slice(&stream.chunk().await.unwrap().unwrap());
    }
}
