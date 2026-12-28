//! Per-domain TLS certificate store, keyed by SNI hostname.
//!
//! ACME writes `<domain>.pem` (leaf followed by intermediates) and `<domain>.key`
//! into the certificate directory. This store loads those pairs so the HTTPS
//! listener can present the right certificate for each domain at handshake time,
//! rather than serving one static certificate to every host.

use anyhow::{Context, Result};
use pingora_core::tls::{
    pkey::{PKey, Private},
    x509::X509,
};
use std::sync::RwLock;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tracing::{info, warn};

/// A parsed certificate chain and its private key, ready to install on a handshake.
pub struct CertPair {
    pub leaf: X509,
    pub intermediates: Vec<X509>,
    pub key: PKey<Private>,
}

/// Domain to certificate, refreshed from disk as ACME provisions new material.
pub struct CertStore {
    cert_dir: PathBuf,
    certs: RwLock<HashMap<String, Arc<CertPair>>>,
}

impl CertStore {
    pub fn new(cert_dir: PathBuf) -> Self {
        Self {
            cert_dir,
            certs: RwLock::new(HashMap::new()),
        }
    }

    /// Look up a certificate by SNI hostname.
    ///
    /// SNI is case-insensitive and may carry a trailing dot, so normalize both
    /// before matching — a lookup miss here silently downgrades the connection to
    /// the fallback certificate, which is exactly the failure this module exists
    /// to remove.
    ///
    /// Deliberately synchronous: this runs inside the TLS handshake callback,
    /// where the alternative is holding the connection's `SslRef` across an await.
    /// The work is a hashmap lookup behind an uncontended read lock.
    pub fn get(&self, sni: &str) -> Option<Arc<CertPair>> {
        let key = sni.trim_end_matches('.').to_ascii_lowercase();
        let certs = self.certs.read().unwrap_or_else(|e| e.into_inner());
        certs.get(&key).cloned()
    }

    /// Re-scan the certificate directory and swap in the result.
    ///
    /// Called on startup and periodically thereafter, so certificates ACME
    /// provisions while the proxy is running are picked up without a restart.
    pub async fn reload(&self) -> Result<usize> {
        let loaded = Self::scan(&self.cert_dir).await?;
        let count = loaded.len();
        // A poisoned lock here would mean a panic while swapping a map; the data
        // is still coherent, so recover rather than take down every handshake.
        *self.certs.write().unwrap_or_else(|e| e.into_inner()) = loaded;
        Ok(count)
    }

    async fn scan(cert_dir: &Path) -> Result<HashMap<String, Arc<CertPair>>> {
        let mut out: HashMap<String, Arc<CertPair>> = HashMap::new();
        let mut entries = tokio::fs::read_dir(cert_dir)
            .await
            .with_context(|| format!("reading cert dir {}", cert_dir.display()))?;

        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();

            // ACME material is `<domain>.pem`. `default.crt` is the fallback
            // certificate, not a domain, and is deliberately not picked up here.
            if path.extension().and_then(|e| e.to_str()) != Some("pem") {
                continue;
            }
            let Some(domain) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };

            let key_path = cert_dir.join(format!("{domain}.key"));
            if !key_path.exists() {
                warn!(
                    "Certificate {} has no matching key file; skipping",
                    path.display()
                );
                continue;
            }

            // One unreadable certificate must not take down every other domain's
            // TLS, so log and skip rather than failing the whole reload.
            match Self::load_pair(&path, &key_path).await {
                Ok(pair) => {
                    out.insert(domain.to_ascii_lowercase(), Arc::new(pair));
                }
                Err(e) => warn!("Skipping certificate for {}: {:#}", domain, e),
            }
        }

        Ok(out)
    }

    /// Keep the fallback separate from named certificates so clients cannot
    /// select it by signature algorithm when a host matches.
    pub(crate) async fn load_default(dir: &Path) -> Result<CertPair> {
        let pair = Self::load_pair(&dir.join("default.crt"), &dir.join("default.key")).await?;
        if !pair.leaf.public_key()?.public_eq(&pair.key) {
            anyhow::bail!("default.crt and default.key do not match");
        }
        Ok(pair)
    }

    async fn load_pair(cert_path: &Path, key_path: &Path) -> Result<CertPair> {
        let cert_pem = tokio::fs::read(cert_path).await?;
        let key_pem = tokio::fs::read(key_path).await?;

        let mut chain = X509::stack_from_pem(&cert_pem)
            .with_context(|| format!("parsing certificate chain {}", cert_path.display()))?;
        if chain.is_empty() {
            anyhow::bail!("no certificates found in {}", cert_path.display());
        }

        // The leaf is first; everything after it is the intermediate chain that
        // has to be sent alongside it or clients cannot build a path to the root.
        let leaf = chain.remove(0);
        let key = PKey::private_key_from_pem(&key_pem)
            .with_context(|| format!("parsing private key {}", key_path.display()))?;

        Ok(CertPair {
            leaf,
            intermediates: chain,
            key,
        })
    }
}

/// Complete the first scan before accepting connections so an enrolled
/// domain cannot see the fallback while the initial reload is pending.
pub async fn spawn_with_refresh(
    cert_dir: PathBuf,
    refresh: std::time::Duration,
) -> Result<Arc<CertStore>> {
    let store = Arc::new(CertStore::new(cert_dir));
    let count = store.reload().await?;
    info!("Loaded {} per-domain TLS certificate(s)", count);

    let bg = store.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(refresh).await;
            match bg.reload().await {
                Ok(count) => info!("Loaded {} per-domain TLS certificate(s)", count),
                Err(e) => warn!("Certificate reload failed: {:#}", e),
            }
        }
    });

    Ok(store)
}
