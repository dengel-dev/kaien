pub mod challenge;
pub mod cloudflare;

use anyhow::{Context, Result};
use instant_acme::{
    Account, ChallengeType, Identifier, LetsEncrypt, NewAccount, NewOrder, OrderStatus,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};

pub use challenge::CHALLENGE_STORE;

pub struct AcmeManager {
    pub email: String,
    pub staging: bool,
    pub cert_dir: PathBuf,
    pub domains: Arc<RwLock<HashSet<String>>>,
    /// When set, DNS-01 challenge is used via Cloudflare API.
    /// When None, falls back to HTTP-01 (requires domain to be grey-clouded).
    pub cloudflare_api_token: Option<String>,
    notifier: kaien_state::notify::Notifier,
}

/// Write PEM material readable only by its owner.
///
/// Private keys and ACME account credentials were previously written with
/// `tokio::fs::write`, i.e. at whatever the umask allowed. The mode is set at
/// creation so the key is never briefly world-readable.
async fn write_secret(path: &Path, contents: &[u8]) -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }

    let mut file = options
        .open(path)
        .await
        .with_context(|| format!("opening {}", path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .await
            .with_context(|| format!("tightening permissions on {}", path.display()))?;
    }

    file.write_all(contents)
        .await
        .with_context(|| format!("writing {}", path.display()))?;
    // Tokio may still have the final write queued when write_all returns.
    file.flush()
        .await
        .with_context(|| format!("flushing {}", path.display()))?;
    Ok(())
}

/// The `CHALLENGE_STORE` key under which an HTTP-01 key authorization must be filed.
///
/// Let's Encrypt validates HTTP-01 by fetching
/// `/.well-known/acme-challenge/<challenge.token>`, so the token — and nothing
/// else — is the correct key. In particular it is *not* the trailing segment of
/// the authorization URL, which is an unrelated identifier; keying by that made
/// every HTTP-01 validation 404 deterministically.
fn challenge_store_key(challenge: &instant_acme::Challenge) -> &str {
    &challenge.token
}

impl AcmeManager {
    pub fn new(
        email: String,
        staging: bool,
        cert_dir: PathBuf,
        cloudflare_api_token: Option<String>,
        notifier: kaien_state::notify::Notifier,
    ) -> Self {
        Self {
            email,
            staging,
            cert_dir,
            domains: Arc::new(RwLock::new(HashSet::new())),
            cloudflare_api_token,
            notifier,
        }
    }

    pub async fn add_domain(&self, domain: String) {
        let mut domains = self.domains.write().await;
        for d in domain
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let domain_name = d.split('/').next().unwrap_or(d);
            domains.insert(domain_name.to_string());
        }
    }

    /// Provision or renew a TLS certificate for the given domain via ACME.
    /// Uses DNS-01 (Cloudflare) when `cloudflare_api_token` is set,
    /// otherwise falls back to HTTP-01.
    pub async fn provision(&self, domain: &str) -> Result<(PathBuf, PathBuf)> {
        let domain = domain.split('/').next().unwrap_or(domain);
        let cert_path = self.cert_dir.join(format!("{}.pem", domain));
        let key_path = self.cert_dir.join(format!("{}.key", domain));

        // Skip if cert was provisioned recently (within renewal window)
        if cert_valid_for_days(&cert_path, 30).await? {
            info!("TLS cert for {} is valid, skipping renewal", domain);
            return Ok((cert_path, key_path));
        }

        tokio::fs::create_dir_all(&self.cert_dir).await?;

        if is_non_public_domain(domain) {
            info!(
                "Skipping TLS provisioning for non-public domain: {}",
                domain
            );
            anyhow::bail!("Cannot provision ACME cert for non-public domain");
        }

        let directory_url = if self.staging {
            LetsEncrypt::Staging.url().to_string()
        } else {
            LetsEncrypt::Production.url().to_string()
        };

        info!(
            "Provisioning TLS cert for {} via {} (staging={})",
            domain,
            if self.cloudflare_api_token.is_some() {
                "DNS-01"
            } else {
                "HTTP-01"
            },
            self.staging
        );

        let contact = format!("mailto:{}", self.email);
        let new_account = NewAccount {
            contact: &[&contact],
            terms_of_service_agreed: true,
            only_return_existing: false,
        };

        let account_path = self.cert_dir.join("acme_account.json");
        let account = if account_path.exists() {
            let data = tokio::fs::read_to_string(&account_path).await?;
            let creds: instant_acme::AccountCredentials = serde_json::from_str(&data)?;
            Account::builder()?.from_credentials(creds).await?
        } else {
            info!("Creating new ACME account for {}", domain);
            let (account, creds) = Account::builder()?
                .create(&new_account, directory_url, None)
                .await
                .context("ACME account creation failed")?;
            let data = serde_json::to_string(&creds)?;
            write_secret(&account_path, data.as_bytes()).await?;
            account
        };

        let identifiers = vec![Identifier::Dns(domain.to_string())];
        let new_order = NewOrder::new(&identifiers);
        let mut order = account
            .new_order(&new_order)
            .await
            .context("ACME new order failed")?;

        // Choose challenge type based on whether Cloudflare token is available
        if let Some(ref api_token) = self.cloudflare_api_token {
            self.complete_dns01_challenge(&mut order, domain, api_token)
                .await?;
        } else {
            self.complete_http01_challenge(&mut order).await?;
        }

        // Poll until order is Ready
        let mut attempts = 0u32;
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let state = order.refresh().await?;

            match state.status {
                OrderStatus::Ready => break,
                OrderStatus::Invalid => anyhow::bail!("ACME order invalid for {}", domain),
                _ => {}
            }

            attempts += 1;
            if attempts > 20 {
                anyhow::bail!("ACME order timed out for {}", domain);
            }
        }

        // Finalize — instant-acme generates the CSR and returns the private key PEM
        let private_key_pem = order.finalize().await.context("ACME finalize failed")?;

        // Wait for certificate download
        let cert_chain_pem = {
            let mut attempts = 0u32;
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if let Some(cert) = order.certificate().await? {
                    break cert;
                }
                attempts += 1;
                if attempts > 10 {
                    anyhow::bail!("Timed out waiting for certificate download");
                }
            }
        };

        write_secret(&key_path, private_key_pem.as_bytes()).await?;
        // The certificate chain is public material; only the key is restricted.
        tokio::fs::write(&cert_path, cert_chain_pem.as_bytes()).await?;

        info!("TLS certificate provisioned for {}", domain);
        Ok((cert_path, key_path))
    }

    /// DNS-01 challenge flow via Cloudflare API.
    async fn complete_dns01_challenge(
        &self,
        order: &mut instant_acme::Order,
        domain: &str,
        api_token: &str,
    ) -> Result<()> {
        // Discover zone ID for this domain's apex
        let apex = cloudflare::apex_domain(domain);
        let zone_id = cloudflare::get_zone_id(api_token, apex)
            .await
            .with_context(|| format!("Could not find Cloudflare zone for {}", apex))?;

        let record_name = format!("_acme-challenge.{}", domain);
        let mut cleanup_ids: Vec<String> = Vec::new();

        let mut authorizations = order.authorizations();
        while let Some(auth_result) = authorizations.next().await {
            let mut auth = auth_result.context("failed to get authorization")?;

            let mut challenge = auth
                .challenge(ChallengeType::Dns01)
                .context("no DNS-01 challenge found")?;

            let key_auth = challenge.key_authorization();
            let txt_value = key_auth.dns_value();

            // Create TXT record in Cloudflare
            match cloudflare::create_txt_record(api_token, &zone_id, &record_name, &txt_value).await
            {
                Ok(record_id) => cleanup_ids.push(record_id),
                Err(e) => {
                    error!("Failed to create CF TXT record for {}: {}", domain, e);
                    return Err(e);
                }
            }

            // Wait for DNS propagation across Cloudflare's edge before signalling ready.
            // Cloudflare typically propagates TXT records within 5 seconds globally,
            // but Let's Encrypt may query from multiple PoPs so we wait 15s to be safe.
            info!("Waiting 15s for DNS-01 TXT propagation for {}", domain);
            tokio::time::sleep(Duration::from_secs(15)).await;

            challenge
                .set_ready()
                .await
                .context("failed to set DNS-01 challenge ready")?;
        }

        // Schedule cleanup — run after ACME polling completes (caller's responsibility
        // to call provision() which does its own polling loop). We clean up here
        // after signalling ready so the record exists long enough for LE to validate.
        // We do a brief extra sleep to let LE finish its DNS lookup before we delete.
        tokio::time::sleep(Duration::from_secs(5)).await;

        for record_id in &cleanup_ids {
            if let Err(e) = cloudflare::delete_txt_record(api_token, &zone_id, record_id).await {
                warn!("Failed to delete CF TXT record {}: {}", record_id, e);
            }
        }

        Ok(())
    }

    /// HTTP-01 challenge flow (requires domain to NOT be Cloudflare-proxied,
    /// or for Cloudflare's "Always HTTPS" redirect to be disabled for /.well-known/).
    async fn complete_http01_challenge(&self, order: &mut instant_acme::Order) -> Result<()> {
        let mut authorizations = order.authorizations();
        while let Some(auth_result) = authorizations.next().await {
            let mut auth = auth_result.context("failed to get authorization")?;

            let mut challenge = auth
                .challenge(ChallengeType::Http01)
                .context("no HTTP-01 challenge found")?;

            let token = challenge_store_key(&challenge).to_string();
            let key_auth = challenge.key_authorization();
            CHALLENGE_STORE.insert(token, key_auth.as_str().to_string());

            challenge
                .set_ready()
                .await
                .context("failed to set HTTP-01 challenge ready")?;
        }
        Ok(())
    }

    /// Background task: check and renew certs expiring within 30 days.
    ///
    /// `store` is queried fresh on every sweep rather than trusting a set
    /// registered once at startup, so a domain whose app has since stopped
    /// drops out immediately instead of being retried forever. Before this,
    /// a domain belonging to a permanently `Stopped` app — one that no
    /// longer even resolved to this host — was retried on every restart and
    /// every daily sweep indefinitely: certificate issuance can never
    /// succeed for a domain nothing here is serving, so that was pure noise
    /// (failed orders, spent ACME rate-limit budget, and now a daily false
    /// alert).
    pub async fn renewal_loop(&self, store: kaien_state::StateStore) {
        let mut interval = tokio::time::interval(Duration::from_secs(86_400));
        loop {
            interval.tick().await;
            let domains = self.domains_due_for_renewal(&store).await;
            for domain in domains {
                // Skip before calling provision(), not after: provision()
                // reports a non-public domain by returning Err, and logging
                // that as "Cert renewal failed" every day marks a permanent,
                // deliberate decision as a recurring failure. An error that
                // can never be acted on is the kind operators learn to ignore.
                if is_non_public_domain(&domain) {
                    debug!("Skipping renewal for non-public domain: {}", domain);
                    continue;
                }
                if let Err(e) = self.provision(&domain).await {
                    error!("Cert renewal failed for {}: {}", domain, e);
                    self.notifier
                        .fire(kaien_state::notify::Alert::CertRenewalFailed {
                            domain: domain.clone(),
                            error: e.to_string(),
                        });
                }
            }
        }
    }

    /// The domains to attempt on one sweep: the admin domain and its
    /// aliases (registered via `add_domain`, not tied to any app) plus every
    /// app domain whose app is not `Stopped`. A stopped app is a deliberate
    /// "nothing should be listening here" state, and provisioning a cert for
    /// it serves no purpose while it stays that way.
    async fn domains_due_for_renewal(&self, store: &kaien_state::StateStore) -> HashSet<String> {
        let mut domains: HashSet<String> = self
            .domains
            .read()
            .await
            .iter()
            .filter(|d| !is_local_only(d))
            .cloned()
            .collect();

        match store.list_apps() {
            Ok(apps) => {
                for app in apps {
                    if matches!(app.status, kaien_state::AppStatus::Stopped { .. }) {
                        continue;
                    }
                    for d in app
                        .domain
                        .split(',')
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                    {
                        let d = d.split('/').next().unwrap_or(d);
                        // A `.localhost` domain can never get a real certificate —
                        // `provision()` refuses it outright — so it can never be
                        // anything but a guaranteed-fail attempt and, once alerting
                        // is configured, a guaranteed-fail alert on every sweep.
                        if is_local_only(d) {
                            continue;
                        }
                        domains.insert(d.to_string());
                    }
                }
            }
            Err(e) => {
                warn!(
                    "Could not list apps for cert renewal; renewing only the admin domain and aliases this sweep: {e}"
                );
            }
        }

        domains
    }
}

/// Whether a domain is local-only and therefore can never be issued a real
/// certificate — mirrors the check `provision()` already enforces, so this
/// exclusion and that refusal can never drift apart.
fn is_local_only(domain: &str) -> bool {
    domain.ends_with(".localhost") || domain == "localhost"
}

/// Returns true if a PEM cert file exists and is still within its valid window.
async fn cert_valid_for_days(cert_path: &Path, min_days: i64) -> Result<bool> {
    if !cert_path.exists() {
        return Ok(false);
    }
    let metadata = tokio::fs::metadata(cert_path).await?;
    if let Ok(modified) = metadata.modified() {
        let age_secs = std::time::SystemTime::now()
            .duration_since(modified)
            .unwrap_or_default()
            .as_secs();
        // LE certs are valid 90 days; renew when age > (90 - min_days) days
        let renew_threshold = (90 - min_days) as u64 * 86_400;
        return Ok(age_secs < renew_threshold);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn private_writes_cover_new_and_preexisting_keys_and_account_files() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        for name in ["dashboard.example.test.key", "acme_account.json"] {
            let path = dir.path().join(name);
            write_secret(&path, b"initial").await.unwrap();
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            write_secret(&path, b"new").await.unwrap();
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::read(path).unwrap(), b"new");
        }
    }

    use kaien_state::models::{App, AppSource, AppStatus, BuildConfig, HealthStatus};
    use kaien_state::StateStore;
    use uuid::Uuid;

    fn manager() -> AcmeManager {
        AcmeManager::new(
            "test@kaien.test".into(),
            true,
            std::path::PathBuf::from("/tmp/kaien-tls-test-certs"),
            None,
            kaien_state::notify::Notifier::disabled(),
        )
    }

    fn store() -> (StateStore, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("kaien.db")).unwrap();
        (store, dir)
    }

    fn app(domain: &str, status: AppStatus) -> App {
        App {
            id: Uuid::new_v4(),
            server_id: None,
            name: domain.replace('.', "-"),
            domain: domain.into(),
            source: AppSource::Image {
                registry: None,
                image: "nginx".into(),
                tag: "latest".into(),
            },
            build: BuildConfig::default(),
            port: 3000,
            replicas: 1,
            health_check: None,
            auto_deploy: false,
            volumes: vec![],
            memory_limit_mb: None,
            deploy_token: "tok".into(),
            status,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            last_deployed_at: None,
        }
    }

    /// The bug this closes: a domain belonging to a Stopped app used to be
    /// retried by every renewal sweep forever, even once the app was
    /// deliberately taken down (or its domain moved elsewhere entirely) —
    /// producing a guaranteed-to-fail ACME order and a false alert on every
    /// sweep. It must be excluded.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_apps_domain_is_excluded() {
        let acme = manager();
        let (store, _dir) = store();
        store
            .create_app(&app(
                "stopped.example.com",
                AppStatus::Stopped {
                    at: chrono::Utc::now(),
                },
            ))
            .unwrap();

        let domains = acme.domains_due_for_renewal(&store).await;
        assert!(!domains.contains("stopped.example.com"));
    }

    /// A running app's domain must still be renewed — this must not
    /// over-correct into renewing nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_running_apps_domain_is_included() {
        let acme = manager();
        let (store, _dir) = store();
        store
            .create_app(&app(
                "running.example.com",
                AppStatus::Running {
                    container_ids: vec!["c1".into()],
                    since: chrono::Utc::now(),
                    health: HealthStatus::Healthy,
                },
            ))
            .unwrap();

        let domains = acme.domains_due_for_renewal(&store).await;
        assert!(domains.contains("running.example.com"));
    }

    /// A `.localhost` domain can never be issued a real certificate —
    /// `provision()` refuses it outright — so attempting it every sweep is a
    /// guaranteed failure and, once alerting is configured, a guaranteed
    /// false alert. Must be excluded even though the app itself is running.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_localhost_domain_is_excluded_even_when_running() {
        let acme = manager();
        let (store, _dir) = store();
        store
            .create_app(&app(
                "db-cluster.localhost",
                AppStatus::Running {
                    container_ids: vec!["c1".into()],
                    since: chrono::Utc::now(),
                    health: HealthStatus::Healthy,
                },
            ))
            .unwrap();

        let domains = acme.domains_due_for_renewal(&store).await;
        assert!(!domains.contains("db-cluster.localhost"));
    }

    /// Comma-separated multi-domain apps: every domain is checked
    /// individually against the app's status, not just the first.
    #[tokio::test(flavor = "multi_thread")]
    async fn every_domain_in_a_comma_separated_list_is_considered() {
        let acme = manager();
        let (store, _dir) = store();
        store
            .create_app(&app(
                "a.example.com,b.example.com",
                AppStatus::Running {
                    container_ids: vec!["c1".into()],
                    since: chrono::Utc::now(),
                    health: HealthStatus::Healthy,
                },
            ))
            .unwrap();

        let domains = acme.domains_due_for_renewal(&store).await;
        assert!(domains.contains("a.example.com"));
        assert!(domains.contains("b.example.com"));
    }

    /// Admin/config domains, registered via `add_domain` and unrelated to
    /// any app, are always included regardless of what's in the store.
    #[tokio::test(flavor = "multi_thread")]
    async fn admin_domains_are_always_included_alongside_app_domains() {
        let acme = manager();
        acme.add_domain("admin.example.com".into()).await;
        let (store, _dir) = store();
        store
            .create_app(&app(
                "running.example.com",
                AppStatus::Running {
                    container_ids: vec![],
                    since: chrono::Utc::now(),
                    health: HealthStatus::Healthy,
                },
            ))
            .unwrap();

        let domains = acme.domains_due_for_renewal(&store).await;
        assert!(domains.contains("admin.example.com"));
        assert!(domains.contains("running.example.com"));
    }

    /// Regression test for the HTTP-01 provisioning failure.
    ///
    /// Let's Encrypt validates HTTP-01 by fetching
    /// `/.well-known/acme-challenge/<challenge.token>`. The key authorization must
    /// therefore be stored under the *challenge* token. An earlier implementation
    /// keyed it by the trailing segment of the *authorization* URL — a different
    /// value — so every lookup missed and every validation 404'd deterministically.
    #[test]
    fn http01_store_is_keyed_by_challenge_token_not_authz_url() {
        // Shapes taken from a real Let's Encrypt authorization response: the authz
        // URL's trailing segment and the challenge token are unrelated values.
        let authz_url = "https://acme-v02.api.letsencrypt.org/acme/authz-v3/14592410163";
        let challenge: instant_acme::Challenge = serde_json::from_value(serde_json::json!({
            "type": "http-01",
            "url": "https://acme-v02.api.letsencrypt.org/acme/chall-v3/14592410163/Ov5vSQ",
            "token": "test".repeat(8),
            "status": "pending",
        }))
        .expect("challenge payload should deserialize");

        let authz_segment = authz_url.rsplit('/').next().unwrap();
        assert_ne!(
            challenge.token, authz_segment,
            "test is meaningless unless the two candidate keys differ"
        );

        // The exact keying decision used by complete_http01_challenge.
        let key = challenge_store_key(&challenge).to_string();
        assert_eq!(
            key, challenge.token,
            "key authorizations must be filed under the challenge token"
        );

        CHALLENGE_STORE.insert(key.clone(), "key-auth-value".to_string());

        assert_eq!(
            CHALLENGE_STORE.get(&challenge.token).map(|v| v.clone()),
            Some("key-auth-value".to_string()),
            "the ACME challenge route looks up by challenge token and must hit"
        );
        assert!(
            CHALLENGE_STORE.get(authz_segment).is_none(),
            "storing under the authorization URL segment is the bug being guarded against"
        );

        CHALLENGE_STORE.remove(&key);
    }
}

/// Domains that can never obtain a publicly-trusted ACME certificate,
/// because no CA can validate them: a public CA will not issue for a name
/// that does not resolve on the public internet.
///
/// Previously this check covered only `localhost`/`.localhost`, so an app on
/// a `.internal` domain drove `renewal_loop` into a daily ACME order that
/// could only ever fail - observed in production as
/// `Cert renewal failed for api.example.internal: ACME new order failed`,
/// repeating forever with no action an operator could take.
///
/// The suffixes are the reserved ones, not a guess:
/// - `.internal` - ICANN-designated for private use (2024)
/// - `.local` - mDNS, RFC 6762
/// - `.home.arpa` - RFC 8375
/// - `.test`, `.invalid`, `.example` and `.localhost` - RFC 2606
///
/// Matching is case-insensitive because DNS names are, and a config written
/// as `Dengel-API.Internal` is the same name to everything except a naive
/// `ends_with`.
pub fn is_non_public_domain(domain: &str) -> bool {
    // A trailing dot is a legal fully-qualified form ("host.internal.") and
    // must not defeat the suffix match.
    let d = domain.trim_end_matches('.').to_ascii_lowercase();

    const RESERVED: [&str; 7] = [
        "internal",
        "local",
        "home.arpa",
        "test",
        "invalid",
        "example",
        "localhost",
    ];

    RESERVED
        .iter()
        .any(|suffix| d == *suffix || d.ends_with(&format!(".{suffix}")))
}

#[cfg(test)]
mod non_public_domain_tests {
    use super::is_non_public_domain;

    #[test]
    fn rejects_reserved_suffixes() {
        // The case that was actually failing in production every day.
        assert!(is_non_public_domain("api.example.internal"));
        assert!(is_non_public_domain("box.local"));
        assert!(is_non_public_domain("thing.home.arpa"));
        assert!(is_non_public_domain("a.test"));
        assert!(is_non_public_domain("a.invalid"));
        assert!(is_non_public_domain("a.example"));
        assert!(is_non_public_domain("app.localhost"));
    }

    #[test]
    fn rejects_the_bare_reserved_labels() {
        assert!(is_non_public_domain("localhost"));
        assert!(is_non_public_domain("internal"));
        assert!(is_non_public_domain("home.arpa"));
    }

    #[test]
    fn allows_real_public_domains() {
        assert!(!is_non_public_domain("dengel.example.com"));
        assert!(!is_non_public_domain("kaien-dengel.example.com"));
        assert!(!is_non_public_domain("example.com"));
    }

    #[test]
    fn is_case_insensitive_and_tolerates_a_trailing_dot() {
        assert!(is_non_public_domain("API.Example.Internal"));
        assert!(is_non_public_domain("host.internal."));
    }

    #[test]
    fn does_not_match_a_public_domain_that_merely_contains_a_reserved_word() {
        // "internal" as a substring, not as a suffix label - these are real
        // public names and must still get certs.
        assert!(!is_non_public_domain("internal.example.com"));
        assert!(!is_non_public_domain("myinternal.com"));
        assert!(!is_non_public_domain("notlocal.dev"));
    }
}
