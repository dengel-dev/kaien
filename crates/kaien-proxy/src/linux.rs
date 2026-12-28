#[path = "coalesce.rs"]
mod coalesce;
/// Linux proxy backend — Pingora ProxyHttp implementation.
/// Uses the same ProxyHandle routes table as the macOS stub.
#[path = "fast_http1.rs"]
mod fast_http1;
use crate::certs::{CertPair, CertStore};
use crate::handle::ProxyHandle;
use crate::routing::{forwarding_peer, normalize_host};
use anyhow::Result;
use pingora_core::{
    listeners::{L4BufferSettings, ListenerConfig, TlsAccept, TlsAcceptCallbacks},
    protocols::tls::TlsRef,
    tls::{ext, ssl::NameType},
};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// How often the certificate store is re-read from disk, so certificates ACME
/// provisions while the proxy is running start being served without a restart.
const CERT_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

/// Resolves a certificate per connection from the SNI hostname.
///
/// Without this the listener serves whatever single certificate it was built
/// with to every domain it routes, so all but one host gets a name-mismatched
/// certificate.
struct SniCertResolver {
    store: Arc<CertStore>,
    fallback: CertPair,
}

impl SniCertResolver {
    /// Install the certificate matching this connection's SNI.
    ///
    /// Split out from the trait method so it can be driven directly by a real
    /// OpenSSL handshake in tests — pingora's own acceptor cannot be constructed
    /// outside that crate.
    fn install_cert(&self, ssl: &mut TlsRef) {
        // OpenSSL has separate certificate slots per key type. If the context
        // already held the EC fallback, installing an RSA leaf would leave both
        // eligible. Select exactly one chain before OpenSSL chooses a signature.
        let sni = ssl.servername(NameType::HOST_NAME).map(str::to_owned);
        let named = sni.as_deref().and_then(|name| self.store.get(name));
        let pair = named.as_deref().unwrap_or(&self.fallback);
        let sni = sni.as_deref().unwrap_or("<no SNI>");

        if let Err(e) = ext::ssl_use_certificate(ssl, &pair.leaf) {
            tracing::error!("Failed to install certificate for '{}': {}", sni, e);
            return;
        }
        if let Err(e) = ext::ssl_use_private_key(ssl, &pair.key) {
            tracing::error!("Failed to install private key for '{}': {}", sni, e);
            return;
        }

        // Without the intermediates clients cannot build a path to the root, so a
        // chain failure is worth surfacing even though the handshake continues.
        for intermediate in &pair.intermediates {
            if let Err(e) = ext::ssl_add_chain_cert(ssl, intermediate) {
                tracing::warn!("Failed to add intermediate for '{}': {}", sni, e);
            }
        }

        tracing::debug!("Served per-SNI certificate for '{}'", sni);
    }
}

#[async_trait::async_trait]
impl TlsAccept for SniCertResolver {
    async fn certificate_callback(&self, ssl: &mut TlsRef) {
        self.install_cert(ssl)
    }
}

use crate::assets::{Assets, Fill, Reservation};
use crate::metrics::Metrics;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

fn workers(value: &str, available: usize) -> Result<usize> {
    if value == "auto" {
        return Ok(available.clamp(1, 64));
    }
    bounded(value, 64)
}

fn server_conf(
    threads: usize,
    pool: usize,
    work_stealing: &str,
) -> Result<pingora::server::configuration::ServerConf> {
    let stealing = match work_stealing {
        "0" => false,
        "1" => true,
        _ => anyhow::bail!("expected KAIEN_PROXY_WORK_STEALING=0 or 1"),
    };
    Ok(pingora::server::configuration::ServerConf {
        threads,
        work_stealing: stealing,
        // Pingora 0.9.1 spawns each accepted connection via current_handle().
        // NoSteal selects a worker per connection. Multiple accept loops are
        // allowed to progress, without assuming one listener per physical CPU.
        listener_tasks_per_fd: if stealing { 1 } else { threads },
        upstream_keepalive_pool_size: pool,
        grace_period_seconds: Some(2),
        ..Default::default()
    })
}

// OpenSSL reads the TLS record header and payload separately. Keep enough
// read-ahead for a small request in one recv without reserving another 64 KiB
// per TLS socket. Larger reads still pass directly through the BufReader.
// With coalescing, OpenSSL does read-ahead and short responses are
// already grouped before encryption. Avoid copying both a second time.
fn tls_buffers(fast: bool, coalesce: bool) -> L4BufferSettings {
    let settings = L4BufferSettings::default();
    if coalesce {
        L4BufferSettings::unbuffered()
    } else if fast {
        settings.read(4096)
    } else {
        settings
    }
}

fn bounded(value: &str, max: usize) -> Result<usize> {
    let n: usize = value.parse()?;
    anyhow::ensure!(
        (1..=max).contains(&n),
        "expected a setting between 1 and {max}"
    );
    Ok(n)
}

fn setting(name: &str, default: &str) -> Result<String> {
    match std::env::var(name) {
        Ok(v) => Ok(v),
        Err(std::env::VarError::NotPresent) => Ok(default.to_string()),
        Err(_) => anyhow::bail!("invalid value for {name}"),
    }
}

fn host_for(r: &pingora_http::RequestHeader) -> &str {
    r.uri
        .authority()
        .map(|a| a.as_str())
        .or_else(|| r.headers.get("host").and_then(|v| v.to_str().ok()))
        .unwrap_or("")
}

#[derive(Default)]
struct Request {
    // Includes upgrades and streaming responses until Pingora drops the context.
    _origin: Option<Arc<()>>,
    _active: Option<crate::idle::Active>,
    started: Option<Instant>,
    // Only the elected cache-fill leader needs storage for a reservation,
    // a response head and an accumulating body. Ordinary requests, hits,
    // and requests waiting on another fill never allocate this state.
    cache: Option<Box<CacheFill>>,
}

struct CacheFill {
    reservation: Option<Reservation>,
    fill: Option<Fill>,
}

/// Spawn Pingora proxy in the background (Linux only).
pub async fn run_pingora_proxy(
    handle: ProxyHandle,
    http_addr: SocketAddr,
    https_addr: SocketAddr,
    cert_dir: std::path::PathBuf,
    trusted_proxies: Vec<std::net::IpAddr>,
) -> Result<()> {
    let threads = workers(
        &setting("KAIEN_PROXY_WORKERS", "4")?,
        std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1),
    )?;
    let pool = bounded(&setting("KAIEN_PROXY_KEEPALIVE_POOL", "128")?, 65536)?;
    let fast_pool = match setting("KAIEN_PROXY_FAST_HTTP1", "0")?.as_str() {
        "0" => 0,
        "1" if pool >= 2 => pool / 2,
        "1" => anyhow::bail!("KAIEN_PROXY_FAST_HTTP1 requires at least two idle pool slots"),
        _ => anyhow::bail!("expected KAIEN_PROXY_FAST_HTTP1=0 or 1"),
    };
    let coalesce = match setting("KAIEN_PROXY_COALESCE", "0")?.as_str() {
        "0" => false,
        "1" if fast_pool != 0 => true,
        "1" => anyhow::bail!("KAIEN_PROXY_COALESCE requires KAIEN_PROXY_FAST_HTTP1=1"),
        _ => anyhow::bail!("expected KAIEN_PROXY_COALESCE=0 or 1"),
    };
    let conf = server_conf(
        threads,
        pool - fast_pool,
        &setting("KAIEN_PROXY_WORK_STEALING", "1")?,
    )?;
    let idle = setting("KAIEN_PROXY_IDLE_SECS", "")?;
    let idle = if idle.is_empty() {
        None
    } else {
        Some(Duration::from_secs(bounded(&idle, 3600)? as u64))
    };
    let assets = Assets::new(&setting("KAIEN_PROXY_CACHE_ASSETS", "")?)?.configure(
        handle.clone(),
        setting("KAIEN_PROXY_CACHE_MANIFEST", "")?,
        &setting("KAIEN_PROXY_CACHE_WARM", "0")?,
    )?;
    let metrics = handle.metrics;
    metrics.workers.store(threads as u64, Relaxed);
    metrics.pool.store(pool as u64, Relaxed);
    metrics.fast_pool.store(fast_pool as u64, Relaxed);
    metrics.coalesce.store(coalesce, Relaxed);
    metrics
        .idle
        .store(idle.unwrap_or_default().as_secs(), Relaxed);
    metrics.assets.store(assets.len() as u64, Relaxed);
    metrics.work_stealing.store(conf.work_stealing, Relaxed);
    metrics
        .listener_tasks_per_fd
        .store(conf.listener_tasks_per_fd as u64, Relaxed);

    let mut server = pingora::server::Server::new_with_opt_and_conf(None, conf);
    server.bootstrap();

    let app = pingora_proxy::http_proxy(
        &server.configuration,
        KaienProxy {
            fast: (fast_pool != 0).then(|| fast_http1::Relay::new(threads, fast_pool, idle)),
            routes: handle.routes,
            metrics,
            assets,
            idle,
            trusted_proxies,
        },
    );

    let mut proxy = pingora_core::services::listening::Service::new(
        "Pingora HTTP Proxy Service".into(),
        coalesce::App::new(app, coalesce),
    );

    // HTTP listener
    proxy.add_tcp(&http_addr.to_string());

    // Keep the listener context certificate-free. The handshake callback
    // installs either the named chain or the fallback, never both.
    let fallback = CertStore::load_default(&cert_dir).await?;
    let store = crate::certs::spawn_with_refresh(cert_dir, CERT_REFRESH_INTERVAL).await?;
    let callbacks: TlsAcceptCallbacks = Box::new(SniCertResolver { store, fallback });

    let mut tls_settings = pingora::listeners::tls::TlsSettings::with_callbacks(callbacks)?;
    tls_settings.enable_h2();
    if coalesce {
        tls_settings.set_read_ahead(true);
    }
    proxy.add_listener(
        ListenerConfig::tcp(https_addr.to_string())
            .tls(tls_settings)
            .l4_buffer(tls_buffers(fast_pool != 0, coalesce)),
    );

    server.add_service(proxy);

    tokio::task::spawn_blocking(move || {
        server.run_forever();
    });

    tracing::info!(
        "Pingora proxy running — HTTP:{} HTTPS:{}",
        http_addr,
        https_addr
    );
    Ok(())
}

struct KaienProxy {
    fast: Option<fast_http1::Relay>,
    metrics: Arc<Metrics>,
    assets: Arc<Assets>,
    idle: Option<Duration>,
    routes: Arc<crate::handle::RouteTable>,
    /// Peers whose `X-Forwarded-Proto` is believed. Empty by default: the header
    /// is client-controlled, so trusting it unconditionally lets any client
    /// suppress the HTTPS redirect and be served over plaintext.
    trusted_proxies: Vec<std::net::IpAddr>,
}

/// Only for the existing plaintext upstream connection. Downstream TLS
/// still uses the client's SNI. Pingora hashes the socket and group_key for
/// connection reuse, so there is no need to allocate an SNI string per request.
fn plaintext_peer(
    addr: SocketAddr,
    group: u64,
    idle: Option<Duration>,
) -> Box<pingora_core::upstreams::peer::HttpPeer> {
    let mut peer = pingora_core::upstreams::peer::HttpPeer::new(addr, false, String::new());
    peer.group_key = group;
    peer.options.idle_timeout = idle;
    Box::new(peer)
}

#[async_trait::async_trait]
impl pingora_proxy::ProxyHttp for KaienProxy {
    type CTX = Request;

    // The default module constructs a disabled compression context and
    // runs its filters on every reply. Kaien passes origin encodings through.
    fn init_downstream_modules(&self, _modules: &mut pingora_core::modules::http::HttpModules) {}

    fn new_ctx(&self) -> Request {
        Request::default()
    }

    async fn connected_to_upstream(
        &self,
        _session: &mut pingora_proxy::Session,
        reused: bool,
        _peer: &pingora_core::upstreams::peer::HttpPeer,
        _fd: std::os::unix::io::RawFd,
        _digest: Option<&pingora_core::protocols::Digest>,
        ctx: &mut Request,
    ) -> pingora_core::Result<()> {
        let metrics = self.metrics.local();
        metrics.connected.fetch_add(1, Relaxed);
        if reused {
            metrics.reused.fetch_add(1, Relaxed);
        }
        ctx.started = Some(Instant::now());
        Ok(())
    }

    async fn upstream_response_filter(
        &self,
        _session: &mut pingora_proxy::Session,
        head: &mut pingora_http::ResponseHeader,
        ctx: &mut Request,
    ) -> pingora_core::Result<()> {
        self.observe_response(head, ctx);
        Ok(())
    }

    fn upstream_response_body_filter(
        &self,
        _session: &mut pingora_proxy::Session,
        body: &mut Option<axum::body::Bytes>,
        _eos: bool,
        ctx: &mut Request,
    ) -> pingora_core::Result<Option<Duration>> {
        if let (Some(cache), Some(chunk)) = (&mut ctx.cache, body) {
            if cache.fill.as_mut().is_some_and(|fill| !fill.append(chunk)) {
                ctx.cache = None;
            }
        }
        Ok(None)
    }

    async fn logging(
        &self,
        session: &mut pingora_proxy::Session,
        error: Option<&pingora_core::Error>,
        ctx: &mut Request,
    ) {
        let metrics = self.metrics.local();
        metrics.requests.fetch_add(1, Relaxed);
        if session
            .response_written()
            .is_some_and(|h| h.status.is_server_error())
        {
            metrics.server_errors.fetch_add(1, Relaxed);
        }
        if error.is_some() {
            metrics.errors.fetch_add(1, Relaxed);
        } else if let Some(cache) = ctx.cache.take() {
            if let Some(fill) = cache.fill {
                self.assets.finish(fill, self.routes.load().generation);
            }
        }
    }

    async fn upstream_peer(
        &self,
        session: &mut pingora_proxy::Session,
        ctx: &mut Request,
    ) -> pingora_core::Result<Box<pingora_core::upstreams::peer::HttpPeer>> {
        // Deliberately no per-request header logging here: it wrote Authorization,
        // Cookie and webhook credentials into the journal for every request.
        let host = normalize_host(host_for(session.req_header()));
        let path = session.req_header().uri.path();

        let resolved = self.routes.load().acquire(&host, path);

        match resolved {
            Some(((addr, group), lease)) => {
                ctx._origin = Some(lease);
                Ok(plaintext_peer(addr, group, self.idle))
            }
            None => {
                tracing::debug!("No route for host '{}'", host);
                Err(pingora_core::Error::new(
                    pingora_core::ErrorType::HTTPStatus(502),
                ))
            }
        }
    }

    /// Replace any client-supplied `X-Forwarded-For` with the real peer address,
    /// and drop `CF-Connecting-IP` and `X-Real-IP` unless the peer is Cloudflare.
    ///
    /// The admin API rate-limits logins by client IP, but sits behind this proxy
    /// on loopback, so without this every login looks like it came from
    /// 127.0.0.1 — one shared bucket that any client can exhaust to lock out
    /// every administrator. Stripping and re-setting the header here is what
    /// makes it trustworthy downstream.
    async fn upstream_request_filter(
        &self,
        session: &mut pingora_proxy::Session,
        upstream_request: &mut pingora_http::RequestHeader,
        _ctx: &mut Request,
    ) -> pingora_core::Result<()> {
        Self::set_forwarded_headers(session, upstream_request)
    }

    async fn request_filter(
        &self,
        session: &mut pingora_proxy::Session,
        ctx: &mut Request,
    ) -> pingora_core::Result<bool> {
        // HTTP → HTTPS redirect
        if session
            .as_downstream()
            .digest()
            .map(|d| d.ssl_digest.is_none())
            .unwrap_or(true)
        {
            return Box::pin(self.redirect(session)).await;
        }
        if self.routes.sleepers.get().is_some() {
            let host = normalize_host(host_for(session.req_header()));
            if let Some(gate) = self
                .routes
                .fallback_gate(&host, session.req_header().uri.path())
            {
                ctx._active = Some(Box::pin(gate.enter()).await.ok_or_else(|| {
                    pingora_core::Error::new(pingora_core::ErrorType::HTTPStatus(503))
                })?);
            }
        }
        if self.metrics.assets.load(Relaxed) != 0 && session.is_body_empty() {
            return Box::pin(self.serve_asset(session, ctx)).await;
        }
        if let Some(relay) = &self.fast {
            // async_trait already owns the outer future. The hot relay can
            // live in that allocation without an additional boxed future.
            return self.forward_get(relay, session, ctx).await;
        }
        Ok(false)
    }
}

// async_trait boxes the outer filter on every request. Allocate the larger
// redirect and cache futures only on paths that actually need them.
impl KaienProxy {
    // Both proxy paths share the exact same synchronous header policy. The
    // relay can call it directly without allocating two async-trait futures.
    fn observe_response(&self, head: &pingora_http::ResponseHeader, ctx: &mut Request) {
        if head.status.is_informational() {
            return;
        }
        if let Some(start) = ctx.started.take() {
            let metrics = self.metrics.local();
            metrics
                .header_us
                .fetch_add(start.elapsed().as_micros() as u64, Relaxed);
            metrics.upstream_headers.fetch_add(1, Relaxed);
        }
        if let Some(cache) = &mut ctx.cache {
            cache.fill = cache
                .reservation
                .take()
                .and_then(|k| self.assets.start(k, head));
        }
    }

    fn set_forwarded_headers(
        session: &pingora_proxy::Session,
        upstream_request: &mut pingora_http::RequestHeader,
    ) -> pingora_core::Result<()> {
        let peer_ip = session
            .as_downstream()
            .client_addr()
            .and_then(|addr| addr.as_inet())
            .map(|addr| addr.ip());

        // Pingora insert_header replaces all prior values in both maps.
        // Fail closed on insertion errors and strip the field if no IP exists.
        let cloudflare = if let Some(ip) = peer_ip {
            let (value, cloudflare) = forwarding_peer(ip);
            upstream_request.insert_header("x-forwarded-for", value)?;
            cloudflare
        } else {
            upstream_request.remove_header("x-forwarded-for");
            false
        };

        // Apps read these ahead of X-Forwarded-For. A client connecting straight
        // to the origin could otherwise pick its own rate-limit bucket per request.
        if !cloudflare {
            upstream_request.remove_header("cf-connecting-ip");
            upstream_request.remove_header("x-real-ip");
        }
        Ok(())
    }

    async fn redirect(&self, session: &mut pingora_proxy::Session) -> pingora_core::Result<bool> {
        // Only believe X-Forwarded-Proto from a configured upstream. Any client
        // can set the header, so trusting it unconditionally meant anyone could
        // opt out of the HTTPS redirect and be served plaintext.
        let from_trusted_proxy = session
            .as_downstream()
            .client_addr()
            .and_then(|addr| addr.as_inet())
            .map(|addr| self.trusted_proxies.contains(&addr.ip()))
            .unwrap_or(false);

        if from_trusted_proxy {
            if let Some(proto) = session.req_header().headers.get("x-forwarded-proto") {
                if proto == "https" {
                    return Ok(false); // TLS already terminated upstream
                }
            }
        }

        let host = session
            .req_header()
            .headers
            .get("host")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        let path = session
            .req_header()
            .uri
            .path_and_query()
            .map(|p| p.as_str())
            .unwrap_or("/");
        let redirect = format!("https://{}{}", host, path);

        let mut resp = pingora_http::ResponseHeader::build(301, None)?;
        resp.insert_header("location", redirect)?;
        session.write_response_header(Box::new(resp), true).await?;
        Ok(true)
    }

    async fn serve_asset(
        &self,
        session: &mut pingora_proxy::Session,
        ctx: &mut Request,
    ) -> pingora_core::Result<bool> {
        let r = session.req_header();
        let authority = host_for(r);
        // Reject ambiguous authority and body-bearing requests from the cache.
        let consistent = r
            .headers
            .get("host")
            .is_none_or(|v| v.as_bytes() == authority.as_bytes());
        if consistent {
            let (gen, key) = {
                let snapshot = self.routes.load();
                let gen = snapshot.generation;
                let key = self.assets.key(r, authority, gen).filter(|_| {
                    snapshot
                        .resolve(&normalize_host(authority), r.uri.path())
                        .is_some()
                });
                (gen, key)
            };
            if let Some(key) = key {
                let mut hit = self.assets.lookup(&key, r);
                if hit.is_none()
                    && !r.headers.contains_key("if-none-match")
                    && !r.headers.contains_key("if-modified-since")
                {
                    let reservation = self.assets.reserve(key.clone()).await;
                    // Another request may have finished, or the route may have
                    // changed, between the first lookup and election.
                    if self.routes.load().generation != gen {
                        return Ok(false);
                    }
                    hit = self.assets.lookup(&key, r);
                    if hit.is_none() {
                        ctx.cache = reservation.map(|reservation| {
                            Box::new(CacheFill {
                                reservation: Some(reservation),
                                fill: None,
                            })
                        });
                    }
                }
                if let Some((head, body)) = hit {
                    self.metrics.local().hits.fetch_add(1, Relaxed);
                    let empty = head.status == 304;
                    session.write_response_header(Box::new(head), empty).await?;
                    if !empty {
                        session.write_response_body(Some(body), true).await?;
                    }
                    return Ok(true);
                }
                self.metrics.local().misses.fetch_add(1, Relaxed);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pingora_core::tls::{
        nid::Nid,
        ssl::{SslAcceptor, SslConnector, SslMethod, SslVerifyMode},
    };
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;

    /// Write a self-signed cert/key pair for `domain` into the store's layout,
    /// with the domain as the subject CN so the client can identify which
    /// certificate it was served.
    fn write_cert(dir: &Path, domain: &str) {
        write_cert_with_key(dir, domain, rcgen::KeyPair::generate().unwrap());
    }

    fn write_cert_with_key(dir: &Path, domain: &str, key: rcgen::KeyPair) {
        use rcgen::{CertificateParams, DistinguishedName, DnType};

        let mut params = CertificateParams::new(vec![domain.to_string()]).unwrap();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, domain);
        params.distinguished_name = dn;

        let cert = params.self_signed(&key).unwrap();

        std::fs::File::create(dir.join(format!("{domain}.pem")))
            .unwrap()
            .write_all(cert.pem().as_bytes())
            .unwrap();
        std::fs::File::create(dir.join(format!("{domain}.key")))
            .unwrap()
            .write_all(key.serialize_pem().as_bytes())
            .unwrap();
    }

    /// Connect with the given SNI and report the subject CN actually served.
    fn served_cn(addr: std::net::SocketAddr, sni: &str) -> String {
        let mut builder = SslConnector::builder(SslMethod::tls()).unwrap();
        // These are self-signed fixtures; we are asserting on identity, not trust.
        builder.set_verify(SslVerifyMode::NONE);
        let connector = builder.build();

        let tcp = TcpStream::connect(addr).unwrap();
        let stream = connector.connect(sni, tcp).unwrap();

        let cert = stream
            .ssl()
            .peer_certificate()
            .expect("server must present a certificate");
        let cn = cert
            .subject_name()
            .entries_by_nid(Nid::COMMONNAME)
            .next()
            .expect("certificate must carry a CN")
            .data()
            .to_string()
            .unwrap();
        cn
    }

    /// Test two domains on one listener, each
    /// returning its own certificate under SNI, plus an unknown name falling back
    /// to the default. Before per-SNI resolution every one of these returned the
    /// same certificate.
    #[tokio::test]
    async fn each_domain_is_served_its_own_certificate_under_sni() {
        let dir = tempfile::tempdir().unwrap();

        // A second EC-only fixture would hide OpenSSL's independent RSA and EC slots.
        let rsa = openssl::rsa::Rsa::generate(2048).unwrap();
        let pem = openssl::pkey::PKey::from_rsa(rsa)
            .unwrap()
            .private_key_to_pem_pkcs8()
            .unwrap();
        let key = rcgen::KeyPair::from_pem(std::str::from_utf8(&pem).unwrap()).unwrap();
        write_cert_with_key(dir.path(), "alpha.example.com", key);
        write_cert(dir.path(), "beta.example.com");

        // The fallback for unknown SNI, under the names the proxy expects.
        write_cert(dir.path(), "fallback");
        std::fs::rename(
            dir.path().join("fallback.pem"),
            dir.path().join("default.crt"),
        )
        .unwrap();
        std::fs::rename(
            dir.path().join("fallback.key"),
            dir.path().join("default.key"),
        )
        .unwrap();

        let store = Arc::new(CertStore::new(dir.path().to_path_buf()));
        let loaded = store.reload().await.unwrap();
        assert_eq!(loaded, 2, "default.crt must not be loaded as a domain");

        let fallback = CertStore::load_default(dir.path()).await.unwrap();
        let resolver = Arc::new(SniCertResolver { store, fallback });

        let mut builder = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls()).unwrap();

        // Drive the real resolver from a genuine handshake. pingora installs
        // install_cert() via its own callback plumbing; OpenSSL's servername hook
        // gives the test the same `&mut SslRef` at the same point in the exchange.
        let cb = resolver.clone();
        builder.set_servername_callback(move |ssl, _alert| {
            cb.install_cert(ssl);
            Ok(())
        });
        let acceptor = builder.build();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            for _ in 0..5 {
                let (stream, _) = listener.accept().unwrap();
                // A rejected handshake fails the client side assertion below.
                let _ = acceptor.accept(stream);
            }
        });

        assert_eq!(
            served_cn(addr, "alpha.example.com"),
            "alpha.example.com",
            "alpha must be served its own certificate"
        );
        assert_eq!(
            served_cn(addr, "beta.example.com"),
            "beta.example.com",
            "beta must be served its own certificate, not alpha's"
        );
        assert_eq!(
            served_cn(addr, "unknown.example.com"),
            "fallback",
            "an unknown name must fall back to the default certificate"
        );

        // An IP address suppresses SNI in the connector.
        assert_eq!(served_cn(addr, "127.0.0.1"), "fallback");

        // A client that only accepts EC must not coax the EC fallback out
        // of a connection for the known RSA host.
        let mut client = SslConnector::builder(SslMethod::tls()).unwrap();
        client.set_verify(SslVerifyMode::NONE);
        client.set_sigalgs_list("ecdsa_secp256r1_sha256").unwrap();
        let tcp = TcpStream::connect(addr).unwrap();
        assert!(client.build().connect("alpha.example.com", tcp).is_err());

        server.join().unwrap();
    }

    /// Read until `end` appears, so a short read cannot pass for a whole message.
    fn read_until(stream: &mut TcpStream, end: &[u8]) -> Vec<u8> {
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        while !seen.windows(end.len()).any(|w| w == end) {
            let n = stream.read(&mut buf).unwrap();
            assert!(
                n > 0,
                "closed early after {:?}",
                String::from_utf8_lossy(&seen)
            );
            seen.extend_from_slice(&buf[..n]);
        }
        seen
    }

    /// Pingora 0.9 strips hop-by-hop headers from upstream requests by default.
    /// The apps behind this proxy still need websocket upgrades and streamed
    /// bodies to arrive, so drive both through a real server and a real socket.
    #[test]
    fn websocket_upgrades_and_chunked_bodies_reach_the_upstream() {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_addr = upstream.local_addr().unwrap();
        let proxy_addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();

        let handle = ProxyHandle::new();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(handle.add_route("app.test".to_string(), upstream_addr));
        let mut server = pingora::server::Server::new_with_opt_and_conf(
            None,
            pingora::server::configuration::ServerConf {
                threads: 1,
                ..Default::default()
            },
        );
        server.bootstrap();
        let mut proxy = pingora::proxy::http_proxy_service(
            &server.configuration,
            KaienProxy {
                fast: None,
                routes: handle.routes,
                metrics: Arc::default(),
                assets: Arc::new(Assets::new("").unwrap()),
                idle: None,
                // Trusted, so x-forwarded-proto skips the redirect without TLS.
                trusted_proxies: vec!["127.0.0.1".parse().unwrap()],
            },
        );
        proxy.add_tcp(&proxy_addr.to_string());
        server.add_service(proxy);
        std::thread::spawn(move || server.run_forever());

        let connect = || {
            for _ in 0..100 {
                if let Ok(stream) = TcpStream::connect(proxy_addr) {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(10)))
                        .unwrap();
                    return stream;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("proxy never started listening");
        };

        // Websocket: the handshake arrives intact, then bytes flow both ways.
        let mut client = connect();
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        // RFC 6455 section 1.3 example handshake.
        let nonce = STANDARD.encode(b"the sample nonce");
        let request = format!(
            "GET /socket HTTP/1.1\r\nHost: app.test\r\nx-forwarded-proto: https\r\n\
                  X-Forwarded-For: 192.0.2.1\r\nX-Forwarded-For: 192.0.2.2\r\n\
                  X-Real-IP: 192.0.2.3\r\nCF-Connecting-IP: 192.0.2.4\r\n\
                  Connection: keep-alive, Upgrade\r\nUpgrade: websocket\r\n\
                  Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {nonce}\r\n\r\n"
        );
        client.write_all(request.as_bytes()).unwrap();
        let (mut backend, _) = upstream.accept().unwrap();
        backend
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let request = String::from_utf8(read_until(&mut backend, b"\r\n\r\n"))
            .unwrap()
            .to_lowercase();
        assert!(request.contains("upgrade: websocket"), "{request}");
        assert!(request.contains("connection: upgrade"), "{request}");
        assert!(request.contains("sec-websocket-key:"), "{request}");
        // The loopback peer is trusted for the scheme only. Sanitization must
        // still discard every supplied identity before forwarding.
        assert_eq!(request.matches("x-forwarded-for:").count(), 1);
        assert!(request
            .lines()
            .any(|line| line == "x-forwarded-for: 127.0.0.1"));
        assert!(!request.contains("192.0.2."));
        assert!(!request.contains("cf-connecting-ip:"));
        assert!(!request.contains("x-real-ip:"));

        backend
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\
                  Upgrade: websocket\r\n\r\n",
            )
            .unwrap();
        read_until(&mut client, b"\r\n\r\n");
        client.write_all(b"ping").unwrap();
        read_until(&mut backend, b"ping");
        backend.write_all(b"pong").unwrap();
        read_until(&mut client, b"pong");

        // Chunked body: still framed once the client's Transfer-Encoding is stripped.
        let mut client = connect();
        client
            .write_all(
                b"POST /upload HTTP/1.1\r\nHost: app.test\r\nx-forwarded-proto: https\r\n\
                  Transfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
            )
            .unwrap();
        let (mut backend, _) = upstream.accept().unwrap();
        backend
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let request = String::from_utf8(read_until(&mut backend, b"0\r\n\r\n")).unwrap();
        assert!(request.contains("hello"), "{request}");
        backend
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .unwrap();
        let response = String::from_utf8(read_until(&mut client, b"ok")).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    }

    #[tokio::test]
    async fn sni_matching_is_case_insensitive_and_tolerates_a_trailing_dot() {
        let dir = tempfile::tempdir().unwrap();
        write_cert(dir.path(), "alpha.example.com");

        let store = CertStore::new(dir.path().to_path_buf());
        store.reload().await.unwrap();

        // A miss here would silently downgrade the connection to the default cert.
        assert!(store.get("alpha.example.com").is_some());
        assert!(store.get("ALPHA.example.com").is_some());
        assert!(store.get("alpha.example.com.").is_some());
        assert!(store.get("nope.example.com").is_none());
    }
}

#[test]
fn relay_bounds_tls_read_ahead_and_preserves_coalescing() {
    let normal = tls_buffers(false, false);
    let relay = tls_buffers(true, false);
    let joined = tls_buffers(true, true);
    assert_eq!(joined.read_capacity(), 0);
    assert_eq!(joined.write_capacity(), 0);
    assert_eq!(
        normal.read_capacity(),
        pingora_core::listeners::DEFAULT_L4_READ_BUFFER_SIZE
    );
    assert_eq!(relay.read_capacity(), 4096);
    assert_eq!(relay.write_capacity(), normal.write_capacity());
}

#[test]
fn tuning_bounds() {
    assert_eq!(workers("auto", 2).unwrap(), 2);
    assert_eq!(workers("auto", 512).unwrap(), 64);
    assert_eq!(workers("4", 2).unwrap(), 4);
    for value in ["0", "65", "-1", "unknown", ""] {
        assert!(workers(value, 16).is_err());
    }
    assert!(bounded("65537", 65536).is_err());
    assert!(bounded("0", 3600).is_err());
}

#[test]
fn no_steal_runtime_is_opt_in_and_expands_listener_tasks() {
    let normal = server_conf(4, 128, "1").unwrap();
    assert!(normal.work_stealing);
    assert_eq!(normal.listener_tasks_per_fd, 1);
    for workers in [1, 4, 64] {
        let cfg = server_conf(workers, 128, "0").unwrap();
        assert!(!cfg.work_stealing);
        assert_eq!(cfg.threads, workers);
        assert_eq!(cfg.listener_tasks_per_fd, workers);
        assert_eq!(cfg.upstream_keepalive_pool_size, 128);
    }
    for bad in ["", "false", "2", " 0", "auto"] {
        assert!(server_conf(4, 128, bad).is_err());
    }
}

#[test]
fn distinct_plaintext_authorities_do_not_share_upstream_pool() {
    use pingora_core::upstreams::peer::Peer;
    let addr = SocketAddr::from(([127, 0, 0, 1], 8080));
    let idle = Some(Duration::from_secs(30));
    let a = plaintext_peer(addr, 1, idle);
    assert!(!a.is_tls());
    assert!(a.sni.is_empty());
    assert_eq!(a.options.idle_timeout, idle);
    assert_eq!(a.reuse_hash(), plaintext_peer(addr, 1, idle).reuse_hash());
    assert_ne!(a.reuse_hash(), plaintext_peer(addr, 2, idle).reuse_hash());
    assert_ne!(
        a.reuse_hash(),
        plaintext_peer(SocketAddr::from(([127, 0, 0, 1], 8081)), 1, idle).reuse_hash()
    );
}

#[test]
fn ordinary_requests_do_not_embed_cache_entries() {
    // Idle tracking adds the owned wake guard. The cache must still cost
    // only one pointer per request, including requests that never use it.
    let budget = std::mem::size_of::<Option<Arc<()>>>()
        + std::mem::size_of::<Option<crate::idle::Active>>()
        + std::mem::size_of::<Option<Instant>>()
        + std::mem::size_of::<usize>();
    assert!(std::mem::size_of::<Request>() <= budget);
    assert!(Request::default().cache.is_none());
}
