//! Authentication and authorization for the agent.

use bollard::query_parameters::InspectContainerOptionsBuilder;
use bollard::Docker;

/// Label kaien puts on every container it creates.
pub const MANAGED_LABEL: &str = "kaien.managed";

/// Compare two secrets without leaking their contents through timing.
///
/// Length is not hidden, which is acceptable for a fixed-length token.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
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

/// Extract a bearer token from an `Authorization` header value.
///
/// Returns `None` for anything that is not exactly `Bearer <token>`, so a
/// malformed header cannot be coaxed into matching by prefix.
pub fn bearer_token(header: &str) -> Option<&str> {
    let rest = header.strip_prefix("Bearer ")?;
    if rest.is_empty() {
        return None;
    }
    Some(rest)
}

/// Whether a presented Authorization header authenticates against the expected token.
pub fn is_authenticated(header: Option<&str>, expected: &str) -> bool {
    if expected.is_empty() {
        // No token configured is not an invitation.
        return false;
    }
    match header.and_then(bearer_token) {
        Some(presented) => constant_time_eq(presented, expected),
        None => false,
    }
}

#[derive(Debug, PartialEq)]
pub enum ContainerAccess {
    Allowed,
    NotManaged,
    Unknown,
}

/// Decide whether the agent may operate on a container.
///
/// Without this, a stolen or leaked token reached every container on the host,
/// including ones kaien never created — databases, other tenants, the operator's
/// own workloads. Scoping to the `kaien.managed` label bounds the damage to what
/// kaien is responsible for.
pub async fn check_container_access(
    docker: &Docker,
    container_id: &str,
    restrict_to_managed: bool,
) -> ContainerAccess {
    if !restrict_to_managed {
        return ContainerAccess::Allowed;
    }

    let opts = InspectContainerOptionsBuilder::default()
        .size(false)
        .build();
    let info = match docker.inspect_container(container_id, Some(opts)).await {
        Ok(info) => info,
        // Cannot prove it is ours, so refuse. Reporting "unknown" rather than
        // "not managed" keeps a missing container distinguishable from a
        // deliberate refusal in the logs.
        Err(_) => return ContainerAccess::Unknown,
    };

    let managed = info
        .config
        .and_then(|c| c.labels)
        .map(|labels| {
            labels
                .get(MANAGED_LABEL)
                .map(|v| v == "true")
                .unwrap_or(false)
        })
        .unwrap_or(false);

    if managed {
        ContainerAccess::Allowed
    } else {
        ContainerAccess::NotManaged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_matches_only_identical_secrets() {
        let token = "a".repeat(40);
        assert!(constant_time_eq(&token, &token));
        assert!(!constant_time_eq(&token, &"a".repeat(39)));
        assert!(!constant_time_eq(&token, &format!("{}b", "a".repeat(39))));
        // Differing in the first byte must not return sooner than the last.
        assert!(!constant_time_eq(&format!("b{}", "a".repeat(39)), &token));
    }

    #[test]
    fn bearer_parsing_is_exact() {
        assert_eq!(bearer_token("Bearer secret"), Some("secret"));

        // A prefix match on the whole header would have accepted these.
        assert_eq!(bearer_token("Bearer"), None);
        assert_eq!(bearer_token("Bearer "), None);
        assert_eq!(bearer_token("bearer secret"), None);
        assert_eq!(bearer_token("Basic secret"), None);
        assert_eq!(bearer_token("secret"), None);
        assert_eq!(bearer_token(""), None);
    }

    #[test]
    fn authentication_requires_an_exact_bearer_token() {
        let expected = "t".repeat(40);

        assert!(is_authenticated(
            Some(&format!("Bearer {expected}")),
            &expected
        ));

        assert!(!is_authenticated(None, &expected));
        assert!(!is_authenticated(Some(""), &expected));
        assert!(!is_authenticated(Some("Bearer wrong"), &expected));
        assert!(
            !is_authenticated(Some(&expected), &expected),
            "raw token without the scheme"
        );
        assert!(
            !is_authenticated(Some(&format!("Bearer {expected}extra")), &expected),
            "a longer token sharing a prefix must not authenticate"
        );
    }

    #[test]
    fn an_unset_token_authenticates_nobody() {
        // A misconfigured agent must fail closed, not open.
        assert!(!is_authenticated(Some("Bearer "), ""));
        assert!(!is_authenticated(Some("Bearer anything"), ""));
        assert!(!is_authenticated(None, ""));
    }
}
