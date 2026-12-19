use serde_json::Value;

pub(crate) fn field(item: &Value, key: &str) -> String {
    item[key]
        .as_str()
        .unwrap_or("unknown")
        .escape_debug()
        .collect()
}

fn listing(value: &Value) -> String {
    let mut out = String::from("Private previews\n");
    for item in value["previews"].as_array().into_iter().flatten() {
        out += &format!(
            "\n{}  {}  {}\n",
            field(item, "source"),
            field(item, "status"),
            field(item, "id")
        );
    }
    if value["previews"] == serde_json::json!([]) {
        out += "\nNo previews yet.\n";
    }
    out += "\nConfigured sources\n";
    for source in value["sources"].as_array().into_iter().flatten() {
        let policy = if source["preview_first"] == true {
            "  Preview first"
        } else {
            ""
        };
        out += &format!(
            "{}  {}  {}{policy}\n",
            field(source, "name"),
            field(source, "repository"),
            field(source, "branch")
        );
    }
    if value["sources"] == serde_json::json!([]) {
        out += "Ask the operator to configure a preview source.\n";
    }
    out
}

fn next_step(item: &Value) -> &'static str {
    match item["status"].as_str() {
        Some("building") => "The controller is building the image. Inspect again shortly.",
        Some("staged") => "Open the private response, then verify the route, worker and runtime.",
        Some("ready") if item["web"]==true => "Open this web preview in the signed-in panel. It cannot be promoted.",
        Some("blocked") if item["web"]==true => "Check the selected commit and app port. Discard the preview before retrying.",
        Some("ready") => "Review the checks before requesting promotion.",
        Some("blocked") if matches!(item["migration"].as_str(),Some("unknown"|"incompatible")) =>
            "Migration safety needs review. Stage a compatible candidate before promotion.",
        Some("blocked") => "Review the checks below. Resolve the cause and verify again.",
        Some("requested") => "A reviewer can approve this exact request. Verifying again invalidates it.",
        Some("approved") => "An authorized operator can promote the approved image. Verifying again invalidates approval.",
        Some("live") => "This release serves staging. Check recovery eligibility before rollback.",
        Some("superseded") => "A newer release serves staging. This image may be retained for recovery.",
        Some("rolled_back") => "Check the restored staging release. Inspect its live ID for the recovery receipt.",
        Some("expired"|"destroyed") => "The private preview has ended.",
        _ => "Inspect the current release and evidence before continuing.",
    }
}

fn checks(item: &Value) -> String {
    let checks = &item["checks"];
    if item["web"] == true {
        format!(
            "\nWeb route  {}    Runtime  {}\n",
            field(checks, "route"),
            field(checks, "runtime")
        )
    } else if checks.is_object() {
        format!(
            "\nRoute  {}    Worker  {}    Runtime  {}\n",
            field(checks, "route"),
            field(checks, "worker"),
            field(checks, "runtime")
        )
    } else {
        "\nVerification results unavailable.\n".into()
    }
}

pub(crate) fn describe(item: &Value, guided: bool) -> String {
    if !guided {
        // Only the authenticated controller's public projection is returned.
        // Never reconstruct a receipt or remove fields a verifier might need.
        return format!("{item:#}");
    }
    if item["previews"].is_array() {
        return listing(item);
    }
    let mut out = format!(
        "{}  /  {}  /  {}\n{}\n",
        field(item, "source"),
        field(item, "environment"),
        field(item, "status"),
        next_step(item)
    );
    if item["response"]["revision"].is_string() {
        out += &format!(
            "\nPrivate response   {}\n",
            field(&item["response"], "revision")
        );
    }
    if item["status"] == "rolled_back" {
        let restored = &item["recovery"];
        if restored.is_object() {
            out += &format!(
                "\nRestored release  {}\nRestored commit   {}\nRestored image    {}\n",
                field(restored, "id"),
                field(restored, "commit"),
                field(restored, "image_digest")
            );
            out += &checks(restored);
            if restored["receipt"].is_object() {
                out += "Recovery receipt available in Developer view.\n";
            }
        }
        out += "\nPrevious candidate\n";
    }
    out += &checks(item);
    for (key, label) in [
        ("id", "Preview"),
        ("commit", "Candidate"),
        ("live_commit", "Serving"),
        ("live_id", "Live release"),
        ("migration", "Migration"),
        ("expires_at", "Expires"),
        ("approval_id", "Approval ID"),
        ("rollback_id", "Recovery target"),
        ("rollback_reason", "Recovery"),
        ("url", "Private path"),
        ("live_url", "Staging path"),
        ("repository", "Repository"),
        ("image_digest", "Image"),
        ("config_hash", "Configuration"),
        ("log_ref", "Diagnostics"),
    ] {
        if (key == "live_url" && item["live_id"].is_null())
            || (key == "url" && matches!(item["status"].as_str(), Some("destroyed" | "expired")))
        {
            continue;
        }
        if item[key].is_string() {
            out += &format!("{label:17}{}\n", field(item, key));
        }
    }
    if item["receipt"].is_object() {
        let payload = &item["receipt"]["payload"];
        for (key, label) in [
            ("requester", "Requested by"),
            ("reviewer", "Approved by"),
            ("previous_live_id", "Reviewed live ID"),
        ] {
            if payload[key].is_string() {
                out += &format!("{label:17}{}\n", field(payload, key));
            }
        }
        out += "Receipt available in Developer view.\n";
    }
    if let Some(events) = item["events"].as_array() {
        if let Some(event) = events.last() {
            out += &format!(
                "Last activity     {} by {} at {}\n",
                field(event, "action"),
                field(event, "actor"),
                field(event, "at")
            );
        }
    }
    out
}
