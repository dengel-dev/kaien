use ipnet::IpNet;
use std::{
    borrow::Cow,
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, LazyLock, Weak},
};

/// Cloudflare's published edge ranges (api.cloudflare.com/client/v4/ips, 2026-11-05).
// shortcut: compiled in, so a new range needs a rebuild. Until then clients on that
// edge are rate-limited by the edge's address; nothing goes down.
const CLOUDFLARE_RANGES: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

static CLOUDFLARE_NETS: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
    CLOUDFLARE_RANGES
        .iter()
        .map(|range| range.parse().expect("CLOUDFLARE_RANGES holds valid CIDRs"))
        .collect()
});

/// Whether a connection's peer is a Cloudflare edge, the only party whose
/// `CF-Connecting-IP` and `X-Real-IP` can be believed.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn is_cloudflare_peer(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    CLOUDFLARE_NETS.iter().any(|net| net.contains(&ip))
}

/// Cache one *transport* peer per thread. Repeated requests from a keepalive
/// socket can reuse the formatted header and CIDR decision. Never consult
/// client-provided headers for this key, and never cache by socket descriptor.
#[cfg(any(test, not(target_os = "macos")))]
pub(crate) fn forwarding_peer(ip: IpAddr) -> (axum::http::HeaderValue, bool) {
    use axum::http::HeaderValue;
    use std::cell::RefCell;

    thread_local! {
        static LAST: RefCell<Option<(IpAddr, HeaderValue, bool)>> = const { RefCell::new(None) };
    }
    LAST.with_borrow_mut(|last| {
        if let Some((peer, header, cloudflare)) = last {
            if *peer == ip {
                return (header.clone(), *cloudflare);
            }
        }
        let header = HeaderValue::try_from(ip.to_string()).expect("IP address is valid ASCII");
        let cloudflare = is_cloudflare_peer(ip);
        *last = Some((ip, header.clone(), cloudflare));
        (header, cloudflare)
    })
}

/// Normalise a request's host for routing.
///
/// SNI and `Host` are case-insensitive, may carry a port, and may carry a
/// trailing dot for the DNS root. All three have to be stripped before matching.
pub(crate) fn normalize_host(raw: &str) -> Cow<'_, str> {
    let h = raw.trim();
    // IPv6 literals are bracketed (`[::1]:443`), so splitting on ':' first
    // would truncate the address itself.
    let h = if let Some(rest) = h.strip_prefix('[') {
        rest.split_once(']').map(|(inner, _)| inner).unwrap_or(rest)
    } else {
        h.split(':').next().unwrap_or("")
    };
    let h = h.trim_end_matches('.');
    if h.as_bytes().iter().any(u8::is_ascii_uppercase) {
        Cow::Owned(h.to_ascii_lowercase())
    } else {
        Cow::Borrowed(h)
    }
}

/// Keep the API's canonical flat map and the proxy's per-host lookup in the
/// same publication as the generation used by cache keys.
#[derive(Default)]
pub(crate) struct RouteSnapshot {
    pub(crate) entries: Arc<HashMap<String, SocketAddr>>,
    pub(crate) generation: u64,
    // A snapshot pins every endpoint it can select. Unrelated route edits
    // retain the same token so older readers cannot disappear from a drain.
    pub(crate) leases: HashMap<SocketAddr, Arc<()>>,
    hosts: HashMap<String, HostRoutes>,
    last_group: u64,
}

// Cache the shared drain token with the resolved address. The request
// path only needs one host lookup, even for upgraded connections.
struct Endpoint {
    addr: SocketAddr,
    lease: Arc<()>,
}

struct HostRoutes {
    fallback: Option<Endpoint>,
    paths: HashMap<String, Endpoint>,
    // Pingora's plaintext peers still need distinct connection reuse groups
    // for distinct hosts, including when both point at the same socket.
    pool_group: u64,
}

impl RouteSnapshot {
    #[cfg(test)]
    fn updated(&self, entries: HashMap<String, SocketAddr>) -> Self {
        self.with_registry(entries, &mut HashMap::new())
    }

    pub(crate) fn with_registry(
        &self,
        entries: HashMap<String, SocketAddr>,
        registry: &mut HashMap<SocketAddr, Weak<()>>,
    ) -> Self {
        let mut leases = HashMap::new();
        let mut last_group = self.last_group;
        let mut hosts = HashMap::new();
        for (key, &addr) in &entries {
            let (host, path) = key.split_at(key.find('/').unwrap_or(key.len()));
            let target = hosts.entry(host.to_owned()).or_insert_with(|| {
                // Preserve unaffected keepalive pools across deployments. A
                // removed host's ID is never reassigned during this proxy run.
                let pool_group = self.hosts.get(host).map_or_else(
                    || {
                        last_group += 1;
                        last_group
                    },
                    |old| old.pool_group,
                );
                HostRoutes {
                    fallback: None,
                    paths: HashMap::new(),
                    pool_group,
                }
            });
            let lease = leases.entry(addr).or_insert_with(|| {
                if let Some(active) = registry.get(&addr).and_then(Weak::upgrade) {
                    return active;
                }
                let token = Arc::new(());
                registry.insert(addr, Arc::downgrade(&token));
                token
            });
            let endpoint = Endpoint {
                addr,
                lease: Arc::clone(lease),
            };
            if path.is_empty() {
                target.fallback = Some(endpoint);
            } else {
                target.paths.insert(path.to_owned(), endpoint);
            }
        }
        Self {
            leases,
            entries: Arc::new(entries),
            generation: self.generation.wrapping_add(1),
            hosts,
            last_group,
        }
    }

    /// The common host-only case is a single borrowed lookup. Path
    /// prefixes are indexed separately within that exact host.
    pub(crate) fn has_path_route(&self, host: &str, path: &str) -> bool {
        self.hosts.get(host).is_some_and(|routes| {
            !routes.paths.is_empty() && match_path(&routes.paths, path).is_some()
        })
    }

    fn endpoint(&self, host: &str, path: &str) -> Option<(&Endpoint, u64)> {
        if host.is_empty() {
            return None;
        }
        let target = self.hosts.get(host)?;
        let addr = if target.paths.is_empty() {
            target.fallback.as_ref()
        } else {
            match_path(&target.paths, path).or(target.fallback.as_ref())
        }?;
        Some((addr, target.pool_group))
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn upstream(&self, host: &str, path: &str) -> Option<(SocketAddr, u64)> {
        self.endpoint(host, path)
            .map(|(endpoint, group)| (endpoint.addr, group))
    }

    pub(crate) fn acquire(&self, host: &str, path: &str) -> Option<((SocketAddr, u64), Arc<()>)> {
        let (endpoint, group) = self.endpoint(host, path)?;
        Some(((endpoint.addr, group), Arc::clone(&endpoint.lease)))
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn resolve(&self, host: &str, path: &str) -> Option<SocketAddr> {
        self.upstream(host, path).map(|(addr, _)| addr)
    }
}

fn match_path<'a>(prefixes: &'a HashMap<String, Endpoint>, path: &str) -> Option<&'a Endpoint> {
    if !path.starts_with('/') {
        return None;
    }
    // Avoid quadratic re-hashing of an untrusted, deeply nested path.
    if path.len() <= 4096 {
        let mut prefix = path;
        for _ in 0..16 {
            if let Some(addr) = prefixes.get(prefix) {
                return Some(addr);
            }
            let cut = prefix.rfind('/')?;
            if cut == 0 {
                return None;
            }
            prefix = &prefix[..cut];
        }
    }

    prefixes
        .iter()
        .filter(|(prefix, _)| {
            path == prefix.as_str()
                || path
                    .strip_prefix(prefix.as_str())
                    .is_some_and(|s| s.starts_with('/'))
        })
        .max_by_key(|(prefix, _)| prefix.len())
        .map(|(_, addr)| addr)
}

#[cfg(test)]
#[path = "route_tests.rs"]
mod route_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve_route(
        routes: &HashMap<String, SocketAddr>,
        host: &str,
        path: &str,
    ) -> Option<SocketAddr> {
        RouteSnapshot::default()
            .updated(routes.clone())
            .resolve(host, path)
    }

    #[test]
    fn canonical_request_host_is_borrowed_and_invalid_authorities_cannot_claim_paths() {
        assert!(matches!(
            normalize_host("app.test.:443"),
            Cow::Borrowed("app.test")
        ));
        assert!(matches!(normalize_host("[::1]:443"), Cow::Borrowed("::1")));
        let routes = RouteSnapshot::default().updated(HashMap::from([(
            "app.test/api".into(),
            "127.0.0.1:8000".parse().unwrap(),
        )]));
        assert_eq!(routes.resolve("app.test/api", "/"), None);
    }

    #[test]
    fn interleaved_peers_never_inherit_headers_or_cloudflare_trust() {
        for (address, trusted) in [
            ("104.21.42.100", true),
            ("104.21.42.100", true),
            ("2001:db8::1", false),
            ("127.0.0.1", false),
            ("::ffff:104.21.42.100", true),
            ("10.0.0.3", false),
        ] {
            let (value, edge) = forwarding_peer(address.parse().unwrap());
            assert_eq!(value.to_str().unwrap(), address);
            assert_eq!(edge, trusted);
        }
    }

    #[test]
    fn only_cloudflare_edges_count_as_cloudflare_peers() {
        for edge in [
            "173.245.48.1",
            "104.21.42.100",
            "172.67.204.245",
            "188.114.96.4",
            "131.0.75.255",
            "2606:4700::1",
            "::ffff:104.21.42.100",
        ] {
            assert!(is_cloudflare_peer(edge.parse().unwrap()), "{edge}");
        }
        for other in [
            "135.125.120.27",
            "79.199.245.225",
            "127.0.0.1",
            "10.0.3.50",
            "173.245.64.0",
            "2001:db8::1",
        ] {
            assert!(!is_cloudflare_peer(other.parse().unwrap()), "{other}");
        }
    }

    #[test]
    fn a_suffixed_host_cannot_claim_another_hosts_route() {
        let mut routes = HashMap::new();
        let admin: SocketAddr = "127.0.0.1:3900".parse().unwrap();
        routes.insert("admin.example.com".to_string(), admin);

        assert_eq!(
            resolve_route(&routes, "admin.example.com", "/"),
            Some(admin)
        );
        for hostile in [
            "admin.example.com.evil.test",
            "admin.example.community",
            "admin.example.com.attacker.net",
        ] {
            assert_eq!(resolve_route(&routes, hostile, "/"), None);
        }
    }

    #[test]
    fn host_matching_is_normalised() {
        let mut routes = HashMap::new();
        let up: SocketAddr = "127.0.0.1:8000".parse().unwrap();
        routes.insert("app.example.com".to_string(), up);

        for raw in ["APP.example.com", "app.example.com:443", "app.example.com."] {
            assert_eq!(resolve_route(&routes, &normalize_host(raw), "/"), Some(up));
        }
        assert_eq!(normalize_host("[::1]:443"), "::1");
    }

    #[test]
    fn path_route_overrides_host_fallback_at_segment_boundaries() {
        let mut routes = HashMap::new();
        let api: SocketAddr = "127.0.0.1:9001".parse().unwrap();
        let root: SocketAddr = "127.0.0.1:9002".parse().unwrap();
        routes.insert("example.com/api".to_string(), api);
        routes.insert("example.com".to_string(), root);

        assert_eq!(resolve_route(&routes, "example.com", "/api"), Some(api));
        assert_eq!(
            resolve_route(&routes, "example.com", "/api/users"),
            Some(api)
        );
        assert_eq!(resolve_route(&routes, "example.com", "/apifoo"), Some(root));
        assert_eq!(resolve_route(&routes, "example.com", "/other"), Some(root));
        assert_eq!(resolve_route(&routes, "example.com.evil", "/api"), None);
    }

    #[test]
    fn longest_matching_path_prefix_wins() {
        let mut routes = HashMap::new();
        let short: SocketAddr = "127.0.0.1:9001".parse().unwrap();
        let long: SocketAddr = "127.0.0.1:9002".parse().unwrap();
        routes.insert("example.com/api".to_string(), short);
        routes.insert("example.com/api/admin".to_string(), long);

        assert_eq!(
            resolve_route(&routes, "example.com", "/api/users"),
            Some(short)
        );
        assert_eq!(
            resolve_route(&routes, "example.com", "/api/admin"),
            Some(long)
        );
        assert_eq!(
            resolve_route(&routes, "example.com", "/api/admin/settings"),
            Some(long)
        );
    }

    #[test]
    fn host_and_path_routes_are_anchored() {
        let root: SocketAddr = "127.0.0.1:9001".parse().unwrap();
        let api: SocketAddr = "127.0.0.1:9002".parse().unwrap();
        let routes = std::collections::HashMap::from([
            ("example.com".to_string(), root),
            ("api.example.com/v1".to_string(), api),
        ]);

        assert_eq!(
            resolve_route(&routes, "example.com", "/anything"),
            Some(root)
        );
        assert_eq!(resolve_route(&routes, "example.com.evil", "/"), None);
        assert_eq!(
            resolve_route(&routes, "api.example.com", "/v1/users"),
            Some(api)
        );
        assert_eq!(resolve_route(&routes, "api.example.com", "/v10"), None);
        assert_eq!(normalize_host("EXAMPLE.com.:443"), "example.com");
    }
}
