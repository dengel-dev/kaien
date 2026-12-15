pub mod auth;
pub mod handlers;
pub mod routes;
pub mod state;
pub mod webhooks;
pub mod workload;

pub use routes::{admin_router, public_http_router};

/// Test-only harness for driving the real router in-process.
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub use state::AppState;
