//! Outbound alerting: one webhook, fired on the failures that matter.
//!
//! Nobody was watching kaien fail silently. The incident this closes — 31
//! expired certificates serving production traffic — was found by going
//! looking, not by anything telling anyone. This is deliberately narrow: one
//! POST per failure event, no retry queue, no delivery guarantee. A dropped
//! alert about a broken instance is a real risk, but building a reliable
//! delivery pipeline before anyone has used the unreliable one is solving a
//! problem that does not exist yet.

use serde::Serialize;
use std::time::Duration;

/// A failure worth telling someone about.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Alert {
    DeployFailed {
        app: String,
        domain: String,
        error: String,
    },
    CertRenewalFailed {
        domain: String,
        error: String,
    },
    ServerOffline {
        server: String,
    },
    /// Sent once, on the transition back to reachable — not on every
    /// subsequent successful poll. A recovery notice loses its meaning if it
    /// arrives every minute forever.
    ServerRecovered {
        server: String,
    },
}

#[derive(Serialize)]
struct Payload<'a> {
    at: chrono::DateTime<chrono::Utc>,
    #[serde(flatten)]
    alert: &'a Alert,
}

/// Delivers alerts to a single configured webhook, if one is configured.
#[derive(Clone, Debug)]
pub struct Notifier {
    webhook_url: Option<String>,
}

impl Notifier {
    pub fn new(webhook_url: Option<String>) -> Self {
        Self { webhook_url }
    }

    pub fn disabled() -> Self {
        Self { webhook_url: None }
    }

    /// Fire-and-forget: delivery runs on its own task, so a slow or dead
    /// webhook cannot add latency to the deploy, renewal, or health loop that
    /// is reporting the failure. A failure to *deliver* an alert is logged,
    /// not propagated — the caller's own failure is the one that matters.
    pub fn fire(&self, alert: Alert) {
        let Some(url) = self.webhook_url.clone() else {
            return;
        };
        tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap_or_default();
            let payload = Payload {
                at: chrono::Utc::now(),
                alert: &alert,
            };
            match client.post(&url).json(&payload).send().await {
                Ok(resp) if !resp.status().is_success() => {
                    tracing::warn!("Alert webhook returned {}: {:?}", resp.status(), alert);
                }
                Err(e) => {
                    tracing::warn!("Failed to deliver alert {:?}: {}", alert, e);
                }
                Ok(_) => {}
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_webhook_configured_is_a_silent_no_op() {
        // Nothing to assert on the network side — this exists to document
        // that `fire` is safe to call unconditionally, including in tests and
        // in installs that never set alert_webhook_url.
        let notifier = Notifier::disabled();
        notifier.fire(Alert::ServerOffline {
            server: "test".into(),
        });
    }

    #[test]
    fn the_payload_flattens_the_event_tag_alongside_the_timestamp() {
        let alert = Alert::DeployFailed {
            app: "api".into(),
            domain: "api.example.com".into(),
            error: "health check failed".into(),
        };
        let payload = Payload {
            at: chrono::Utc::now(),
            alert: &alert,
        };
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["event"], "deploy_failed");
        assert_eq!(json["app"], "api");
        assert!(json["at"].is_string());
    }

    #[test]
    fn each_alert_variant_serializes_with_its_own_event_tag() {
        let cases = [
            (
                Alert::CertRenewalFailed {
                    domain: "d".into(),
                    error: "e".into(),
                },
                "cert_renewal_failed",
            ),
            (
                Alert::ServerOffline { server: "s".into() },
                "server_offline",
            ),
            (
                Alert::ServerRecovered { server: "s".into() },
                "server_recovered",
            ),
        ];
        for (alert, expected_tag) in cases {
            let json = serde_json::to_value(&alert).unwrap();
            assert_eq!(json["event"], expected_tag);
        }
    }
}
