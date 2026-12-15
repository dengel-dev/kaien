//! Request guards for the MCP surface.
//!
//! The MCP server is kaien's control plane: agents provision, deploy and set
//! environment variables through it. Three things protect it — a per-agent
//! token (see `kaien_state::agents`), the capability that token carries, and
//! the request checks here.
//!
//! # DNS rebinding
//!
//! An attacker's page resolves their own domain to this server's address, so the
//! victim's browser — already inside the network perimeter — issues requests the
//! attacker's JavaScript composes. Same-origin policy does not help, because as
//! far as the browser is concerned the requests go to the attacker's own origin.
//! The bearer key does not help either, if the browser is inside a network where
//! the server is reachable.
//!
//! What defeats it is refusing requests whose `Host` is not a name this server
//! answers to, and refusing cross-origin requests outright. An attacker cannot
//! forge `Host` from a browser: it is a forbidden header.
//!
//! Kaien uses `rmcp` 3.13. These checks
//! remain defence in depth for the custom Axum routes below: a dependency-level
//! fix does not replace an application-specific Host and Origin allowlist.

/// Normalise a Host header for comparison: lowercase, no port.
fn normalize_host(raw: &str) -> String {
    let host = raw.trim();
    let host = if let Some(rest) = host.strip_prefix('[') {
        // IPv6 literal: [::1]:7800
        rest.split_once(']').map(|(inner, _)| inner).unwrap_or(rest)
    } else {
        host.split(':').next().unwrap_or("")
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Whether a Host header names something this server legitimately answers to.
///
/// Loopback names are always allowed: the MCP server is commonly reached over
/// an SSH tunnel or from a local agent, and those are not rebinding vectors —
/// an attacker's domain cannot resolve to the victim's own loopback and still
/// satisfy this check, because the *name* is what is compared, not the address.
pub fn is_allowed_host(host_header: Option<&str>, allowed: &[String]) -> bool {
    let Some(raw) = host_header else {
        // HTTP/1.1 requires Host. Absent means malformed or hand-crafted.
        return false;
    };
    let host = normalize_host(raw);
    if host.is_empty() {
        return false;
    }

    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1") {
        return true;
    }

    // A private address is a legitimate way to reach this server: kaien is
    // operated over MCP from a private network, and a client connecting by IP
    // sends that IP as Host. Rejecting it would mean the intended deployment —
    // bound to a mesh address, unreachable from the internet — could not talk
    // to itself.
    //
    // This does not reopen DNS rebinding. The attack needs the *victim's
    // browser* to send a Host the attacker controls, which is a name, not an
    // address; an attacker cannot make a public name resolve such that the
    // browser sends a private literal in the Host header.
    if is_private_address(&host) {
        return true;
    }

    allowed
        .iter()
        .any(|candidate| normalize_host(candidate) == host)
}

/// Whether a host is a literal address in a private range.
fn is_private_address(host: &str) -> bool {
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        Ok(std::net::IpAddr::V6(v6)) => {
            // Unique-local (fc00::/7) and link-local (fe80::/10).
            let seg = v6.segments()[0];
            v6.is_loopback() || (seg & 0xfe00) == 0xfc00 || (seg & 0xffc0) == 0xfe80
        }
        // Not an address at all: it is a name, and must be in the allowlist.
        Err(_) => false,
    }
}

/// Whether an Origin header is acceptable.
///
/// Browsers set `Origin` on cross-origin requests. The MCP surface is for
/// programmatic clients, which do not send it, so anything present that is not
/// a name we answer to is a cross-site request and refused.
pub fn is_allowed_origin(origin_header: Option<&str>, allowed: &[String]) -> bool {
    let Some(origin) = origin_header else {
        return true; // Absent: not a browser cross-origin request.
    };

    // Strip the scheme, then reuse host matching.
    let without_scheme = origin
        .trim()
        .strip_prefix("https://")
        .or_else(|| origin.trim().strip_prefix("http://"))
        .unwrap_or(origin.trim());

    if without_scheme == "null" {
        return false;
    }

    is_allowed_host(Some(without_scheme), allowed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed() -> Vec<String> {
        vec!["kaien.example.com".into(), "mcp.example.com".into()]
    }

    /// The attack the advisory describes: a page on an attacker domain that
    /// resolves to this server, driving the victim's browser.
    #[test]
    fn a_foreign_host_header_is_refused() {
        for hostile in [
            "attacker.test",
            "kaien.example.com.attacker.test",
            "evil.example.com",
        ] {
            assert!(
                !is_allowed_host(Some(hostile), &allowed()),
                "{hostile} must be refused"
            );
        }
    }

    #[test]
    fn our_own_names_are_accepted() {
        for ok in [
            "kaien.example.com",
            "KAIEN.example.com",
            "kaien.example.com:7800",
            "kaien.example.com.",
            "mcp.example.com",
        ] {
            assert!(
                is_allowed_host(Some(ok), &allowed()),
                "{ok} must be allowed"
            );
        }
    }

    #[test]
    fn loopback_is_accepted_for_tunnelled_access() {
        for ok in ["localhost", "127.0.0.1", "localhost:7800", "[::1]:7800"] {
            assert!(
                is_allowed_host(Some(ok), &allowed()),
                "{ok} must be allowed"
            );
        }
    }

    /// kaien is operated over MCP from a private network, so a client
    /// connecting to the mesh address by IP must not be refused.
    #[test]
    fn private_addresses_are_reachable() {
        for ok in [
            "10.20.30.40",
            "10.20.30.40:7800",
            "192.168.1.10",
            "172.16.0.5",
            "[fd00::1]:7800",
        ] {
            assert!(
                is_allowed_host(Some(ok), &allowed()),
                "{ok} must be allowed"
            );
        }
    }

    /// A public address is not automatically trusted just because the private
    /// ones are — only names in the allowlist, and private literals.
    #[test]
    fn public_addresses_still_require_the_allowlist() {
        for hostile in ["8.8.8.8", "203.0.113.9", "1.1.1.1:7800"] {
            assert!(
                !is_allowed_host(Some(hostile), &allowed()),
                "{hostile} must be refused"
            );
        }
    }

    #[test]
    fn a_missing_or_empty_host_is_refused() {
        assert!(!is_allowed_host(None, &allowed()));
        assert!(!is_allowed_host(Some(""), &allowed()));
        assert!(!is_allowed_host(Some("   "), &allowed()));
    }

    #[test]
    fn cross_origin_requests_are_refused() {
        assert!(!is_allowed_origin(
            Some("https://attacker.test"),
            &allowed()
        ));
        assert!(!is_allowed_origin(Some("http://attacker.test"), &allowed()));
        // A sandboxed iframe sends a null origin.
        assert!(!is_allowed_origin(Some("null"), &allowed()));
    }

    #[test]
    fn absent_or_own_origin_is_accepted() {
        // Programmatic clients send no Origin at all.
        assert!(is_allowed_origin(None, &allowed()));
        assert!(is_allowed_origin(
            Some("https://kaien.example.com"),
            &allowed()
        ));
        assert!(is_allowed_origin(Some("http://localhost:7800"), &allowed()));
    }
}
