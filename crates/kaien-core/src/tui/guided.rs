use super::{Tab, Value};

pub(super) fn overview(tab: Tab, data: &Value) -> Option<String> {
    let get = |v: &Value, key: &str| {
        v[key]
            .as_str()
            .unwrap_or("Unknown")
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect::<String>()
    };
    match tab {
        Tab::Details => {
            let name = get(data, "name");
            let domain = get(data, "domain");
            let status = get(&data["status"], "state");
            let port = data["port"]
                .as_u64()
                .map_or_else(|| "Unknown".into(), |v| v.to_string());
            let check = if data["health_check"]["path"].is_string() {
                get(&data["health_check"], "path")
            } else {
                "Port check".to_owned()
            };
            Some(format!("{name}    {status}\n\nWebsite    {domain}\nPort       {port}\nHealth     {check}\n\nD  Review a project or update\n2  Deployment history\n3  Signed receipts\n5  Live logs\ng  Check deployment drift\n\nb  Review rollback"))
        }
        Tab::Drift => {
            let status = match data["status"].as_str() {
                Some("in_sync") => "In sync",
                Some("drift") => "Drift detected",
                Some("inactive") => "Inactive",
                Some("sleeping") => "Sleeping",
                Some("transitioning") => "Transitioning",
                _ => "Observation unavailable",
            };
            let mut text = format!(
                "{}    {status}\nChecked: {}\n\n",
                get(data, "app_name"),
                get(data, "checked_at")
            );
            if let Some(findings) = data["findings"].as_array() {
                for finding in findings.iter().filter_map(Value::as_str) {
                    let safe: String = finding
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(200)
                        .collect();
                    text += &format!("{safe}\n");
                }
            }
            Some(text)
        }
        Tab::Deployments | Tab::Receipts => {
            let receipts = tab == Tab::Receipts;
            let entries = data.as_array()?;
            if entries.is_empty() {
                return Some(
                    if receipts {
                        "No signed receipts yet."
                    } else {
                        "No deployments yet."
                    }
                    .to_owned(),
                );
            }
            let mut text = if receipts {
                "Use v with a receipt ID to check its signature.\n\n"
            } else {
                "Use r to refresh. See Developer for details.\n\n"
            }
            .to_owned();
            for entry in entries {
                if receipts {
                    text += &format!(
                        "{}   {}\n",
                        get(entry, "app_name"),
                        get(entry, "deployed_at")
                    );
                } else {
                    let trigger = &entry["trigger"];
                    let action = match trigger["type"].as_str() {
                        Some("Rollback") => "Rollback",
                        Some("DengelPublication") => "Dengel Git publication",
                        Some("Webhook") if trigger["provider"] == "GitHub" => "GitHub push",
                        _ => "Deployment",
                    };
                    text += &format!(
                        "{action}   {}\n{}\n",
                        get(entry, "status"),
                        get(entry, "started_at")
                    );
                }
                let source = if receipts { entry } else { &entry["trigger"] };
                if let Some(commit) = source["commit"].as_str().filter(|s| {
                    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
                }) {
                    text += &format!("Revision  {}\n", &commit[..12]);
                }
                text += &format!("{}\n\n", get(entry, "id"));
            }
            Some(text)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn history_marks_publications_separately_from_pushes_and_rollback() {
        let entries = json!([
            {"trigger":{"type":"DengelPublication","commit":"a".repeat(40),"extra":"hidden"}},
            {"trigger":{"type":"Webhook","provider":"GitHub","commit":"hidden"}},
            {"trigger":{"type":"Rollback"}}
        ]);
        let text = overview(Tab::Deployments, &entries).unwrap();
        for word in [
            "Dengel Git publication",
            "GitHub push",
            "Rollback",
            "Revision  aaaaaaaaaaaa",
        ] {
            assert!(text.contains(word));
        }
        assert!(!text.contains("hidden"));
    }
}
