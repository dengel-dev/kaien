use dashmap::DashMap;
use std::sync::Arc;

/// Global store for ACME HTTP-01 challenge tokens.
/// Key: token, Value: key authorization string.
/// The axum challenge route reads from this store.
pub static CHALLENGE_STORE: once_cell::sync::Lazy<Arc<DashMap<String, String>>> =
    once_cell::sync::Lazy::new(|| Arc::new(DashMap::new()));
