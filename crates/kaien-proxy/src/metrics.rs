//! Controller-wide counters only. No path, authority, peer address or credential labels.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

// Pingora supports up to 64 workers here. Assign each thread a stable slot
// on its first event. Reuse after wraparound is safe because every field is
// atomic. Counters stay with this proxy even when a worker exits.
const SHARDS: usize = 64;

#[derive(Default)]
pub(crate) struct Metrics {
    pub workers: AtomicU64,
    pub work_stealing: AtomicBool,
    pub listener_tasks_per_fd: AtomicU64,
    pub pool: AtomicU64,
    pub fast_pool: AtomicU64,
    pub coalesce: AtomicBool,
    pub idle: AtomicU64,
    pub assets: AtomicU64,
    shards: Shards,
}

struct Shards([Counters; SHARDS]);

impl Default for Shards {
    fn default() -> Self {
        Self(std::array::from_fn(|_| Counters::default()))
    }
}

#[repr(align(128))]
#[derive(Default)]
pub(crate) struct Counters {
    pub requests: AtomicU64,
    pub fast_requests: AtomicU64,
    pub connected: AtomicU64,
    pub reused: AtomicU64,
    pub errors: AtomicU64,
    pub server_errors: AtomicU64,
    pub hits: AtomicU64,
    pub misses: AtomicU64,
    pub upstream_headers: AtomicU64,
    pub header_us: AtomicU64,
}

impl Metrics {
    #[cfg(any(test, not(target_os = "macos")))]
    pub(crate) fn local(&self) -> &Counters {
        use std::sync::atomic::AtomicUsize;
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        thread_local! {
            static INDEX: usize = NEXT.fetch_add(1, Relaxed) % SHARDS;
        }
        INDEX.with(|&index| &self.shards.0[index])
    }

    pub fn snapshot(&self) -> serde_json::Value {
        let sum = |field: fn(&Counters) -> &AtomicU64| {
            self.shards.0.iter().fold(0u64, |total, counters| {
                total.wrapping_add(field(counters).load(Relaxed))
            })
        };
        let n = sum(|s| &s.upstream_headers);
        let workers = self.workers.load(Relaxed);
        let idle = self.idle.load(Relaxed);
        serde_json::json!({
            "available": workers!=0,
            "workers":workers,
            "work_stealing": (workers != 0).then(|| self.work_stealing.load(Relaxed)),
            "listener_tasks_per_fd": self.listener_tasks_per_fd.load(Relaxed),
            // Cumulative number of counter shards used by request handlers.
            // This measures actual distribution, subject to shard collisions.
            "active_request_shards": self.shards.0.iter().filter(|s| s.requests.load(Relaxed) != 0).count(),
            "fast_http1": self.fast_pool.load(Relaxed) != 0,
            "coalesce": self.coalesce.load(Relaxed),
            "fast_http1_pool": self.fast_pool.load(Relaxed),
            "fast_http1_requests": sum(|s| &s.fast_requests),
            "keepalive_pool":self.pool.load(Relaxed),
            "idle_timeout_seconds": (idle!=0).then_some(idle),
            "cache_assets":self.assets.load(Relaxed),
            "requests": sum(|s| &s.requests),
            "upstream_connections": sum(|s| &s.connected),
            "upstream_reused": sum(|s| &s.reused),
            "proxy_errors": sum(|s| &s.errors),
            "responses_5xx": sum(|s| &s.server_errors),
            "cache_hits": sum(|s| &s.hits),
            "cache_misses": sum(|s| &s.misses),
            "upstream_responses":n,
            "mean_upstream_header_ms": sum(|s| &s.header_us).checked_div(n).map(|us|us as f64/1000.0),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_survive_thread_exit_and_are_isolated_by_proxy() {
        let metrics = Metrics::default();
        let other = Metrics::default();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..1000 {
                        let counters = metrics.local();
                        counters.requests.fetch_add(1, Relaxed);
                        counters.upstream_headers.fetch_add(1, Relaxed);
                        counters.header_us.fetch_add(1250, Relaxed);
                    }
                    other.local().hits.fetch_add(1, Relaxed);
                });
            }
        });
        let result = metrics.snapshot();
        assert_eq!(result["requests"], 8000);
        assert_eq!(result["active_request_shards"], 8);
        assert_eq!(other.snapshot()["active_request_shards"], 0);
        assert_eq!(result["upstream_responses"], 8000);
        assert_eq!(result["mean_upstream_header_ms"], 1.25);
        assert_eq!(result["cache_hits"], 0);
        assert_eq!(other.snapshot()["cache_hits"], 8);
        assert_eq!(other.snapshot()["requests"], 0);
        assert!(other.snapshot()["mean_upstream_header_ms"].is_null());
    }
}
