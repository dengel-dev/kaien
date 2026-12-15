//! Per-agent credentials for the MCP control plane.
//!
//! kaien is operated by agents over MCP rather than by editing files on the
//! box. That makes the credential model the security model, so it is built
//! around three properties:
//!
//! **One key per agent.** A shared key makes "agent X deployed this" unfalsifiable
//! and therefore worthless in a receipt. Separate keys make revocation
//! per-agent, and attribution mean something.
//!
//! **Keys are stored hashed.** The config holds a SHA-256 of each token, not
//! the token. Reading `kaien.toml` therefore does not hand anyone a working
//! credential — the lesson from the admin password hash having been accepted as
//! a bearer credential in its own right. The presented token is hashed and
//! compared; the stored hash authenticates nothing.
//!
//! **Deletion is not expressible.** There is no `Capability::DeleteApp`. Every
//! other operation is recoverable — a bad deploy rolls back, a wrong env var is
//! reset — and deletion is not. Rather than defaulting it off, it is left out of
//! the vocabulary, so no configuration file can grant it and no future edit can
//! quietly turn it on.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// What an agent key may do.
///
/// Note the absence of any delete variant. That is deliberate and load-bearing;
/// adding one is a decision to be argued for, not a convenience.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// Read apps, status, servers and receipts. Implied by every key.
    Read,
    /// Register a new app.
    CreateApp,
    /// Trigger a deployment of an existing app.
    Deploy,
    /// Allow controller-side planning and deployment of trusted projects.
    DeployProject,
    /// Allow direct public GitHub repository selection beyond preconfigured aliases.
    DeployRepository,
    /// Allow direct access to published Dengel Git snapshots only.
    DeployDengelRepository,
    /// Roll an app back to a previous deployment.
    Rollback,
    /// Set or remove an application environment variable.
    SetEnv,
    /// Stop or restart an app's containers.
    Lifecycle,
    /// Manage database services. Attaching or detaching also requires SetEnv.
    ManageServices,
    PromotionExecute,
    PromotionApprove,
    PromotionRequest,
    PreviewDestroy,
    PreviewVerify,
    PreviewCreate,
    PreviewInspect,
}

impl Capability {
    /// Parse a capability from the CLI's comma-separated form.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "read" => Some(Self::Read),
            "create_app" | "create" => Some(Self::CreateApp),
            "deploy" => Some(Self::Deploy),
            "deploy_dengel_repository" => Some(Self::DeployDengelRepository),
            "deploy_repository" => Some(Self::DeployRepository),
            "deploy_project" => Some(Self::DeployProject),
            "rollback" => Some(Self::Rollback),
            "set_env" | "env" => Some(Self::SetEnv),
            "lifecycle" | "restart" | "stop" => Some(Self::Lifecycle),
            "preview_inspect" => Some(Self::PreviewInspect),
            "preview_create" => Some(Self::PreviewCreate),
            "preview_verify" => Some(Self::PreviewVerify),
            "preview_destroy" => Some(Self::PreviewDestroy),
            "promotion_request" => Some(Self::PromotionRequest),
            "promotion_approve" => Some(Self::PromotionApprove),
            "promotion_execute" => Some(Self::PromotionExecute),
            "manage_services" => Some(Self::ManageServices),
            // Deliberately unmatched: "delete", "delete_app", "*", "all".
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::CreateApp => "create_app",
            Self::Deploy => "deploy",
            Self::DeployDengelRepository => "deploy_dengel_repository",
            Self::DeployRepository => "deploy_repository",
            Self::DeployProject => "deploy_project",
            Self::Rollback => "rollback",
            Self::SetEnv => "set_env",
            Self::Lifecycle => "lifecycle",
            Self::PreviewInspect => "preview_inspect",
            Self::PreviewCreate => "preview_create",
            Self::PreviewVerify => "preview_verify",
            Self::PreviewDestroy => "preview_destroy",
            Self::PromotionRequest => "promotion_request",
            Self::PromotionApprove => "promotion_approve",
            Self::PromotionExecute => "promotion_execute",
            Self::ManageServices => "manage_services",
        }
    }
}

/// A named agent and what it is allowed to do.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentKey {
    /// Stable identifier, recorded in receipts as the actor.
    pub id: String,
    /// Human-facing name, so a revocation decision can be made from the list.
    pub name: String,
    /// SHA-256 of the token, hex. Never the token itself.
    pub token_hash: String,
    pub capabilities: Vec<Capability>,
    pub created_at: String,
}

impl AgentKey {
    pub fn can(&self, capability: Capability) -> bool {
        // Read is implied: a key that can deploy can obviously see what it
        // deployed, and requiring it to be listed only invites mistakes.
        capability == Capability::Read || self.capabilities.contains(&capability)
    }
}

/// Hash a token for storage and comparison.
///
/// SHA-256 rather than Argon2 on purpose: these are 256-bit random tokens, not
/// human-chosen passwords, so there is no dictionary to slow down and a KDF
/// would only add latency to every request.
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Constant-time comparison of two hex digests.
fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Find the agent a presented token belongs to.
///
/// Every candidate is compared even after a match, so the time taken does not
/// reveal which agent matched or how far down the list it sat.
pub fn authenticate<'a>(token: &str, agents: &'a [AgentKey]) -> Option<&'a AgentKey> {
    if token.is_empty() {
        return None;
    }
    let presented = hash_token(token);

    let mut found = None;
    for agent in agents {
        if constant_time_eq(&presented, &agent.token_hash) {
            found = Some(agent);
        }
    }
    found
}

/// Generate a new agent token. Shown once, then only its hash is kept.
pub fn generate_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("kaien_agent_{hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, token: &str, caps: Vec<Capability>) -> AgentKey {
        AgentKey {
            id: format!("agt_{name}"),
            name: name.into(),
            token_hash: hash_token(token),
            capabilities: caps,
            created_at: "2026-08-22T00:00:00Z".into(),
        }
    }

    /// The property that makes attribution meaningful: the config does not
    /// contain anything that can be replayed as a credential.
    #[test]
    fn the_stored_hash_is_not_itself_a_credential() {
        let token = generate_token();
        let a = agent("ci", &token, vec![Capability::Deploy]);

        assert!(authenticate(&token, std::slice::from_ref(&a)).is_some());
        assert!(
            authenticate(&a.token_hash, std::slice::from_ref(&a)).is_none(),
            "presenting the stored hash must not authenticate"
        );
    }

    #[test]
    fn tokens_identify_their_own_agent() {
        let (t1, t2) = (generate_token(), generate_token());
        let agents = vec![
            agent("ci", &t1, vec![Capability::Deploy]),
            agent("ops", &t2, vec![Capability::Rollback]),
        ];

        assert_eq!(authenticate(&t1, &agents).unwrap().name, "ci");
        assert_eq!(authenticate(&t2, &agents).unwrap().name, "ops");
        assert!(authenticate("kaien_agent_wrong", &agents).is_none());
        assert!(authenticate("", &agents).is_none());
    }

    #[test]
    fn capabilities_are_enforced_per_agent() {
        let token = generate_token();
        let deployer = agent("ci", &token, vec![Capability::Deploy]);

        assert!(deployer.can(Capability::Deploy));
        assert!(deployer.can(Capability::Read), "read is implied");

        assert!(!deployer.can(Capability::SetEnv));
        assert!(!deployer.can(Capability::Rollback));
        assert!(!deployer.can(Capability::CreateApp));
        assert!(!deployer.can(Capability::Lifecycle));
    }

    /// Deletion must not be grantable, including by hand-editing the config.
    #[test]
    fn deletion_cannot_be_expressed() {
        for attempt in ["delete", "delete_app", "destroy", "*", "all", "admin"] {
            assert!(
                Capability::parse(attempt).is_none(),
                "{attempt:?} must not parse into a capability"
            );
        }

        // And it does not round-trip through serde either, so a config naming it
        // fails to load rather than being silently reinterpreted.
        assert!(serde_json::from_str::<Capability>("\"delete_app\"").is_err());
        assert!(serde_json::from_str::<Capability>("\"deploy\"").is_ok());
    }

    #[test]
    fn generated_tokens_are_distinct_and_prefixed() {
        let a = generate_token();
        let b = generate_token();
        assert_ne!(a, b);
        assert!(a.starts_with("kaien_agent_"), "{a}");
        // 32 bytes hex plus the prefix.
        assert_eq!(a.len(), "kaien_agent_".len() + 64);
    }

    #[test]
    fn an_empty_agent_list_authenticates_nobody() {
        assert!(authenticate("kaien_agent_anything", &[]).is_none());
        assert!(authenticate("", &[]).is_none());
    }

    #[test]
    fn capability_names_round_trip() {
        for c in [
            Capability::Read,
            Capability::CreateApp,
            Capability::Deploy,
            Capability::Rollback,
            Capability::SetEnv,
            Capability::Lifecycle,
            Capability::ManageServices,
        ] {
            assert_eq!(Capability::parse(c.as_str()), Some(c));
        }
    }
}
