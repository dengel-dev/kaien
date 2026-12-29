use bollard::Docker;
use kaien_proxy::ProxyHandle;
use kaien_state::{models::KaienConfig, StateStore};
use kaien_tls::AcmeManager;
use std::sync::Arc;

/// Shared application state passed to all axum handlers.
#[derive(Clone)]
pub struct AppState {
    pub(crate) placements: Arc<crate::handlers::placement::Reviews>,
    pub(crate) preview_sessions: Arc<crate::handlers::previews::web::Sessions>,
    pub(crate) preview_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) cloudflare_preview_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) drift_samples: Arc<dashmap::DashMap<uuid::Uuid, crate::handlers::drift::Report>>,
    pub(crate) projects: Arc<crate::handlers::projects::queue::Registry>,
    pub connection: Arc<crate::handlers::projects::connection::Link>,
    pub db: StateStore,
    pub docker: Docker,
    pub proxy: ProxyHandle,
    pub acme: Arc<AcmeManager>,
    pub config: Arc<KaienConfig>,
}

impl AppState {
    pub fn new(
        db: StateStore,
        docker: Docker,
        proxy: ProxyHandle,
        acme: AcmeManager,
        config: KaienConfig,
    ) -> Self {
        Self {
            connection: Default::default(),
            projects: Default::default(),
            drift_samples: Default::default(),
            placements: Default::default(),
            preview_sessions: Default::default(),
            preview_lock: Default::default(),
            cloudflare_preview_lock: Default::default(),
            db,
            docker,
            proxy,
            acme: Arc::new(acme),
            config: Arc::new(config),
        }
    }
}
