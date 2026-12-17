use crate::routing::RouteSnapshot;
use arc_swap::{ArcSwap, Guard};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// A weak reference never keeps an old origin alive. Readers of a snapshot
/// loaded before the swap keep it alive until they acquire their own lease.
pub struct Drain {
    previous: Option<SocketAddr>,
    leases: Vec<Weak<()>>,
    unknown: bool,
}

impl Drain {
    pub fn previous(&self) -> Option<SocketAddr> {
        self.previous
    }

    pub async fn wait(&self, timeout: Duration) -> bool {
        if self.unknown {
            tokio::time::sleep(Duration::from_secs(5).min(timeout)).await;
        }
        let deadline = tokio::time::Instant::now() + timeout;
        while self.leases.iter().any(|lease| lease.strong_count() > 0) {
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        true
    }
}
use tokio::sync::Mutex;

/// Readers see either the entire previous route set or the entire new one.
/// Only writers need to serialize their read-modify-publish cycles.
#[derive(Default)]
pub struct RouteTable {
    pub sleepers: std::sync::OnceLock<HashMap<String, Arc<crate::idle::Gate>>>,
    current: ArcSwap<RouteSnapshot>,
    writer: Mutex<HashMap<SocketAddr, Weak<()>>>,
}

impl RouteTable {
    /// Preserve the read-only, flat map used by the API and MCP.
    pub async fn read(&self) -> Arc<HashMap<String, SocketAddr>> {
        self.load().entries.clone()
    }

    pub(crate) fn load(&self) -> Guard<Arc<RouteSnapshot>> {
        self.current.load()
    }

    // Sleep is configured on the host fallback only. A more specific
    // path belongs to another application even when the fallback is down.
    pub(crate) fn fallback_gate(&self, host: &str, path: &str) -> Option<&Arc<crate::idle::Gate>> {
        let gate = self.sleepers.get()?.get(host)?;
        (!self.load().has_path_route(host, path)).then_some(gate)
    }

    async fn update<T>(
        &self,
        edit: impl FnOnce(&RouteSnapshot, &mut HashMap<String, SocketAddr>) -> T,
    ) -> T {
        let mut registry = self.writer.lock().await;
        let previous = self.current.load_full();
        let mut entries = (*previous.entries).clone();
        let result = edit(&previous, &mut entries);
        // An immediate rollback (A -> B -> A) can restore an origin with
        // live streams from its first generation. Preserve those leases,
        // without keeping any retired endpoint alive from the writer.
        registry.retain(|_, token| token.strong_count() > 0);
        let next = previous.with_registry(entries, &mut registry);
        self.current.store(Arc::new(next));
        result
    }
}

/// Platform-independent proxy handle.
/// The orchestrator and API crates always use this type — they never
/// know whether the underlying engine is Pingora (Linux) or the axum
/// forwarding stub (macOS).
#[derive(Clone)]
pub struct ProxyHandle {
    pub(crate) metrics: Arc<crate::metrics::Metrics>,
    pub routes: Arc<RouteTable>,
}

impl ProxyHandle {
    pub fn new() -> Self {
        Self {
            metrics: Arc::default(),
            routes: Arc::default(),
        }
    }

    pub fn proxy_metrics(&self) -> serde_json::Value {
        self.metrics.snapshot()
    }

    /// Add a route: domain → upstream SocketAddr.
    pub async fn add_route(&self, domain: String, addr: SocketAddr) {
        self.swap_upstream(&domain, addr).await;
    }

    /// Atomically swap the upstream for a domain and return the first old
    /// upstream for draining.
    pub async fn swap_upstream(&self, domain: &str, addr: SocketAddr) -> Option<SocketAddr> {
        self.swap_and_drain(domain, addr).await.previous()
    }

    pub async fn swap_and_drain(&self, domain: &str, addr: SocketAddr) -> Drain {
        self.routes
            .update(|snapshot, routes| {
                let mut previous = None;
                let mut leases = Vec::new();
                for key in normalized_keys(domain) {
                    if let Some(&old) = snapshot.entries.get(&key) {
                        previous.get_or_insert(old);
                        leases.push(Arc::downgrade(&snapshot.leases[&old]));
                    }
                    routes.insert(key, addr);
                }
                Drain {
                    previous,
                    unknown: leases.is_empty(),
                    leases,
                }
            })
            .await
    }

    pub async fn remove_upstream(&self, domain: &str) {
        self.routes
            .update(|_, routes| {
                for key in normalized_keys(domain) {
                    routes.remove(&key);
                }
            })
            .await;
    }

    /// Replace all routes for an app in one publication, with no missing-route window.
    pub async fn replace_routes(&self, old_domain: &str, new_domain: &str, addr: SocketAddr) {
        self.routes
            .update(|_, routes| {
                for key in normalized_keys(old_domain) {
                    routes.remove(&key);
                }
                for key in normalized_keys(new_domain) {
                    routes.insert(key, addr);
                }
            })
            .await;
    }

    /// Look up the upstream for an exact route key.
    pub async fn resolve(&self, domain: &str) -> Option<SocketAddr> {
        self.routes
            .load()
            .entries
            .get(&normalize_route_key(domain))
            .copied()
    }
}

fn normalized_keys(input: &str) -> impl Iterator<Item = String> + '_ {
    input
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(normalize_route_key)
}

/// Normalize the hostname portion while retaining an optional path route.
fn normalize_route_key(value: &str) -> String {
    let value = value.trim();
    match value.split_once('/') {
        Some((host, path)) => format!(
            "{}/{}",
            host.trim_end_matches('.').to_ascii_lowercase(),
            path.trim_matches('/')
        ),
        None => value.trim_end_matches('.').to_ascii_lowercase(),
    }
}

impl Default for ProxyHandle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sleeping_fallback_never_intercepts_an_independent_path() {
        let handle = ProxyHandle::new();
        let routes = &handle.routes;
        let (gate, _) = crate::idle::Gate::new(true);
        assert!(routes
            .sleepers
            .set(HashMap::from([("app.test".into(), gate)]))
            .is_ok());
        let addr = "127.0.0.1:8080".parse().unwrap();
        handle.add_route("app.test/api".into(), addr).await;
        for path in ["/api", "/api/v1"] {
            assert!(routes.fallback_gate("app.test", path).is_none());
            assert_eq!(routes.load().acquire("app.test", path).unwrap().0 .0, addr);
        }
        for path in ["/", "/apiary"] {
            assert!(routes.fallback_gate("app.test", path).is_some());
        }
        handle.remove_upstream("app.test/api").await;
        assert!(routes.fallback_gate("app.test", "/api").is_some());
    }

    #[tokio::test]
    async fn drain_tracks_old_streams_across_unrelated_publications() {
        let handle = ProxyHandle::new();
        let a = "127.0.0.1:8000".parse().unwrap();
        let b = "127.0.0.1:8001".parse().unwrap();
        handle.add_route("app.test,api.test/p".into(), a).await;
        let old = handle.routes.load();
        handle.add_route("other.test".into(), b).await;
        let drain = handle.swap_and_drain("app.test,api.test/p", b).await;
        assert_eq!(drain.previous(), Some(a));
        assert!(!drain.wait(Duration::ZERO).await);
        let (_, stream) = old.acquire("api.test", "/p/get").unwrap();
        drop(old);
        assert!(!drain.wait(Duration::ZERO).await);
        let (key, _new) = handle.routes.load().acquire("app.test", "/").unwrap();
        assert_eq!(key.0, b);
        drop(stream);
        assert!(drain.wait(Duration::ZERO).await);
    }

    #[tokio::test]
    async fn rollback_preserves_pre_switch_requests() {
        let handle = ProxyHandle::new();
        let a = "127.0.0.1:8000".parse().unwrap();
        let b = "127.0.0.1:8001".parse().unwrap();
        handle.add_route("app.test".into(), a).await;
        let (_, stream) = handle.routes.load().acquire("app.test", "/").unwrap();
        handle.swap_upstream("app.test", b).await;
        handle.swap_upstream("app.test", a).await;
        let drain = handle.swap_and_drain("app.test", b).await;
        assert!(!drain.wait(Duration::ZERO).await);
        drop(stream);
        assert!(drain.wait(Duration::ZERO).await);
    }

    #[tokio::test]
    async fn drain_does_not_retire_an_origin_with_a_live_alias() {
        let handle = ProxyHandle::new();
        let a = "127.0.0.1:8000".parse().unwrap();
        let b = "127.0.0.1:8001".parse().unwrap();
        handle.add_route("a.test,b.test".into(), a).await;
        let drain = handle.swap_and_drain("a.test", b).await;
        assert!(!drain.wait(Duration::ZERO).await);
        handle.remove_upstream("b.test").await;
        assert!(drain.wait(Duration::ZERO).await);
    }

    #[tokio::test]
    async fn replace_routes_removes_stale_paths_and_adds_declared_paths() {
        let proxy = ProxyHandle::new();
        let addr = "127.0.0.1:3000".parse().unwrap();
        proxy
            .add_route("app.test/dashboard,app.test/api".into(), addr)
            .await;

        proxy
            .replace_routes(
                "app.test/dashboard,app.test/api",
                "app.test/dashboard,app.test/intake",
                addr,
            )
            .await;

        assert_eq!(proxy.resolve("app.test/dashboard").await, Some(addr));
        assert_eq!(proxy.resolve("app.test/intake").await, Some(addr));
        assert_eq!(proxy.resolve("app.test/api").await, None);
    }

    #[tokio::test]
    async fn route_keys_are_case_and_trailing_dot_insensitive() {
        let handle = ProxyHandle::new();
        let addr = "127.0.0.1:8080".parse().unwrap();
        handle.add_route("Example.COM.".into(), addr).await;
        assert_eq!(handle.resolve("example.com").await, Some(addr));
        assert_eq!(handle.resolve("EXAMPLE.COM.").await, Some(addr));
    }

    /// `replace_routes` must key routes the same way `add_route` and
    /// `resolve` do. Otherwise a mixed-case declared route is registered
    /// but never found, and its stale predecessor is never removed.
    #[tokio::test]
    async fn replace_routes_normalises_keys_like_every_other_writer() {
        let proxy = ProxyHandle::new();
        let addr = "127.0.0.1:3000".parse().unwrap();
        proxy.add_route("App.Test/api/".into(), addr).await;

        proxy
            .replace_routes("App.Test/api/", "APP.test./intake", addr)
            .await;

        assert_eq!(proxy.resolve("app.test/intake").await, Some(addr));
        assert_eq!(proxy.resolve("app.test/api").await, None);
        assert_eq!(proxy.routes.read().await.len(), 1);
    }

    #[tokio::test]
    async fn published_generation_and_index_are_atomic_and_retired_snapshots_stay_stable() {
        let proxy = ProxyHandle::new();
        let a = "127.0.0.1:8000".parse().unwrap();
        let b = "127.0.0.1:8001".parse().unwrap();
        proxy.add_route("app.test,app.test/api".into(), a).await;
        let first = proxy.routes.read().await;
        let old = proxy.routes.load();
        proxy
            .replace_routes("app.test,app.test/api", "app.test/new", b)
            .await;
        let new = proxy.routes.load();
        assert_eq!(old.generation + 1, new.generation);
        assert_eq!(first.len(), 2);
        assert_eq!(old.resolve("app.test", "/api/run"), Some(a));
        assert_eq!(new.resolve("app.test", "/api/run"), None);
        assert_eq!(new.resolve("app.test", "/new/run"), Some(b));
        // Identical addresses can represent deployments of different revisions.
        assert_eq!(proxy.swap_upstream("app.test/new", b).await, Some(b));
        assert_eq!(proxy.routes.load().generation, new.generation + 1);
        proxy.remove_upstream("app.test/new").await;
        assert_eq!(proxy.routes.load().generation, new.generation + 2);
        assert!(proxy.routes.read().await.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn independent_writers_do_not_lose_edits() {
        let proxy = ProxyHandle::new();
        let mut tasks = tokio::task::JoinSet::new();
        for n in 1..=64 {
            let handle = proxy.clone();
            tasks.spawn(async move {
                handle
                    .add_route(
                        format!("app-{n}.test,app-{n}.test/api"),
                        SocketAddr::from(([127, 0, 0, 1], n)),
                    )
                    .await;
            });
        }
        while let Some(result) = tasks.join_next().await {
            result.unwrap();
            let routes = proxy.routes.load();
            assert_eq!(routes.generation * 2, routes.entries.len() as u64);
        }
        assert_eq!(proxy.routes.read().await.len(), 128);
    }

    #[tokio::test]
    async fn pool_groups_are_stable_for_active_hosts_and_never_aliased() {
        let proxy = ProxyHandle::new();
        let addr = "127.0.0.1:8000".parse().unwrap();
        proxy
            .add_route("A.test.,a.test/api,b.test".into(), addr)
            .await;
        let group = |host, path| proxy.routes.load().upstream(host, path).unwrap().1;
        let a = group("a.test", "/");
        let b = group("b.test", "/");
        assert_ne!(a, b);
        assert_eq!(a, group("a.test", "/api/today"));
        proxy.remove_upstream("a.test,a.test/api").await;
        proxy.add_route("a.test,c.test".into(), addr).await;
        assert_eq!(b, group("b.test", "/"));
        assert_ne!(a, group("a.test", "/"));
        assert_ne!(a, group("c.test", "/"));
    }
}
