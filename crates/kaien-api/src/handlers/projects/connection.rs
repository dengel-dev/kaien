//! Read-only projection of the outbound connector. Never return enrollment
//! credentials, endpoint URLs or local paths to a dashboard or agent.
use super::*;
use chrono::{DateTime, Utc};
use std::sync::Mutex;

#[derive(Default)]
pub struct Link(Mutex<Option<Observation>>);

struct Observation {
    node: Uuid,
    status: &'static str,
    last_seen: Option<DateTime<Utc>>,
}

impl Link {
    pub fn record(&self, node: Uuid, status: &'static str) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let last_seen = if status == "online" {
            Some(Utc::now())
        } else {
            guard
                .as_ref()
                .filter(|o| o.node == node)
                .and_then(|o| o.last_seen)
        };
        *guard = Some(Observation {
            node,
            status,
            last_seen,
        });
    }
}

#[derive(Deserialize)]
struct Identity {
    node_id: Uuid,
    app_id: Uuid,
}

pub fn summary(state: &AppState) -> Result<Value> {
    let file = state.config.data_dir.join("dengel-node.json");
    if !file.try_exists()? {
        return Ok(json!({"state":"disconnected"}));
    }
    let Identity { node_id, app_id } = serde_json::from_slice(&std::fs::read(file)?)?;
    let (status, last_seen) = {
        let observation = state.connection.0.lock().unwrap_or_else(|e| e.into_inner());
        observation
            .as_ref()
            .filter(|o| o.node == node_id)
            .map(|o| (o.status, o.last_seen))
            .unwrap_or(("enrolled", None))
    };
    let mut result =
        json!({"state":status,"app_id":app_id,"node_id":node_id,"last_seen":last_seen});
    if let Some(log) = state.db.get_current_deployment(app_id)? {
        if matches!(log.trigger,DeployTrigger::Dengel{node_id:node,..} if node==node_id) {
            let receipt = state.db.get_receipt(app_id, log.id)?;
            result["operation_id"] = json!(log.id);
            result["verified"] = json!(false);
            if let Some(receipt) = receipt {
                let artifact = receipt
                    .source
                    .as_deref()
                    .and_then(|s| s.strip_prefix("dengel:"))
                    .filter(|d| is_digest(d));
                if apps::verify_app_receipt(state, app_id, log.id)?
                    .is_some_and(|v| v["verified"] == true)
                {
                    result["verified"] = json!(true);
                    result["commit"] = json!(receipt.commit);
                    result["artifact_digest"] = json!(artifact);
                    result["image_digest"] = json!(receipt.image_digest);
                }
            }
        }
    }
    Ok(result)
}

pub async fn show(State(state): State<AppState>) -> Response {
    match summary(&state) {
        Ok(value) => Json(value).into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot inspect node status",
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(flavor = "multi_thread")]
    async fn only_expose_identity_and_matching_node_state() {
        let h = crate::test_support::TestHarness::new();
        let state = &h.state;
        assert_eq!(summary(state).unwrap()["state"], "disconnected");
        let node = Uuid::new_v4();
        let file = state.config.data_dir.join("dengel-node.json");
        std::fs::write(&file,json!({"node_id":node,"app_id":Uuid::new_v4(),"endpoint":"sensitive.test","artifact_key":"fixture"}).to_string()).unwrap();
        state.connection.record(Uuid::new_v4(), "online");
        assert_eq!(summary(state).unwrap()["state"], "enrolled");
        state.connection.record(node, "online");
        let first = summary(state).unwrap();
        assert!(first["last_seen"].is_string());
        assert_eq!(first["state"], "online");
        assert!(!first.to_string().contains("sensitive") && first.get("artifact_key").is_none());
        state.connection.record(node, "denied");
        assert_eq!(summary(state).unwrap()["last_seen"], first["last_seen"]);
        std::fs::remove_file(file).unwrap();
        assert_eq!(summary(state).unwrap(), json!({"state":"disconnected"}));
    }
}
