//! Cloudflare DNS API helpers for DNS-01 ACME challenge.
//!
//! Requires a Cloudflare API token with `Zone:DNS:Edit` permission
//! scoped to the relevant zones.

use anyhow::{Context, Result};
use serde::Deserialize;
use tracing::info;

const CF_API: &str = "https://api.cloudflare.com/client/v4";

// ── Cloudflare API response types ─────────────────────────────────────────────

#[derive(Deserialize)]
struct CfResponse<T> {
    result: Option<T>,
    success: bool,
    errors: Vec<CfError>,
}

#[derive(Deserialize)]
struct CfError {
    message: String,
}

#[derive(Deserialize)]
struct CfZone {
    id: String,
}

#[derive(Deserialize)]
struct CfDnsRecord {
    id: String,
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Discover the Cloudflare zone ID for a given apex domain (e.g. `example.com`).
pub async fn get_zone_id(api_token: &str, apex: &str) -> Result<String> {
    let client = reqwest::Client::new();
    let url = format!("{}/zones?name={}&status=active", CF_API, apex);

    let resp: CfResponse<Vec<CfZone>> = client
        .get(&url)
        .bearer_auth(api_token)
        .send()
        .await
        .context("Cloudflare zone lookup request failed")?
        .json()
        .await
        .context("Cloudflare zone lookup parse failed")?;

    if !resp.success {
        let msgs: Vec<_> = resp.errors.iter().map(|e| e.message.as_str()).collect();
        anyhow::bail!("Cloudflare zone lookup failed: {}", msgs.join(", "));
    }

    resp.result
        .and_then(|v| v.into_iter().next())
        .map(|z| z.id)
        .context(format!(
            "No active Cloudflare zone found for apex: {}",
            apex
        ))
}

/// Create a DNS TXT record and return its record ID (for later cleanup).
pub async fn create_txt_record(
    api_token: &str,
    zone_id: &str,
    name: &str,
    content: &str,
) -> Result<String> {
    let client = reqwest::Client::new();
    let url = format!("{}/zones/{}/dns_records", CF_API, zone_id);

    let body = serde_json::json!({
        "type": "TXT",
        "name": name,
        "content": content,
        "ttl": 60
    });

    info!("Creating CF TXT record: {} = {}", name, content);

    let resp: CfResponse<CfDnsRecord> = client
        .post(&url)
        .bearer_auth(api_token)
        .json(&body)
        .send()
        .await
        .context("Cloudflare create TXT request failed")?
        .json()
        .await
        .context("Cloudflare create TXT parse failed")?;

    if !resp.success {
        let msgs: Vec<_> = resp.errors.iter().map(|e| e.message.as_str()).collect();
        anyhow::bail!("Cloudflare create TXT failed: {}", msgs.join(", "));
    }

    resp.result
        .map(|r| r.id)
        .context("Cloudflare create TXT: no record ID returned")
}

/// Delete a DNS TXT record by ID (cleanup after ACME challenge).
pub async fn delete_txt_record(api_token: &str, zone_id: &str, record_id: &str) -> Result<()> {
    let client = reqwest::Client::new();
    let url = format!("{}/zones/{}/dns_records/{}", CF_API, zone_id, record_id);

    info!("Deleting CF TXT record: {}", record_id);

    let resp: serde_json::Value = client
        .delete(&url)
        .bearer_auth(api_token)
        .send()
        .await
        .context("Cloudflare delete TXT request failed")?
        .json()
        .await
        .context("Cloudflare delete TXT parse failed")?;

    if resp["success"].as_bool() != Some(true) {
        // Log but don't fail — stale TXT records are harmless
        tracing::warn!("Cloudflare delete TXT returned non-success: {}", resp);
    }

    Ok(())
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Extract the apex (registrable) domain from a FQDN.
/// `kaien.example.com`    → `example.com`
/// `admin.example.org`  → `example.org`
/// `example.org`        → `example.org`
pub fn apex_domain(domain: &str) -> &str {
    let parts: Vec<&str> = domain.splitn(10, '.').collect();
    if parts.len() >= 2 {
        let n = parts.len();
        // Return last two labels as the apex
        let start = domain.len() - parts[n - 1].len() - parts[n - 2].len() - 1;
        &domain[start..]
    } else {
        domain
    }
}

#[cfg(test)]
mod tests {
    use super::apex_domain;

    #[test]
    fn test_apex() {
        assert_eq!(apex_domain("kaien.example.com"), "example.com");
        assert_eq!(apex_domain("admin.example.org"), "example.org");
        assert_eq!(apex_domain("example.org"), "example.org");
        assert_eq!(apex_domain("a.b.c.example.org"), "example.org");
    }
}
