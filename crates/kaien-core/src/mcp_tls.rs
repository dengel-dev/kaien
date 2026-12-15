//! TLS setup for the MCP listener.
//!
//! Mirrors `kaien-agent`'s TLS module. Not shared as a library: pulling rustls
//! into `kaien-config`, which both binaries otherwise depend on, would make a
//! types-only crate carry a TLS stack neither the CLI nor most of the
//! orchestrator needs. ~60 lines of duplication is cheaper than that coupling.

use anyhow::{bail, Context, Result};
use axum_server::tls_rustls::RustlsConfig;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use std::path::Path;
use std::sync::Arc;

/// Build a rustls config, optionally requiring client certificates.
///
/// Without `client_ca`, this is server-only TLS: it proves the listener's
/// identity, and the per-agent bearer token proves the caller's. With it set,
/// a handshake only completes for a client presenting a certificate signed by
/// that CA — a stolen bearer token alone is no longer sufficient to reach the
/// MCP surface.
pub async fn server_config(
    cert_path: &Path,
    key_path: &Path,
    client_ca: Option<&Path>,
) -> Result<RustlsConfig> {
    let Some(ca_path) = client_ca else {
        return RustlsConfig::from_pem_file(cert_path, key_path)
            .await
            .context("loading MCP certificate and key");
    };

    let certs = load_certs(cert_path)?;
    let key = load_key(key_path)?;
    let mut roots = rustls::RootCertStore::empty();
    for ca in load_certs(ca_path)? {
        roots
            .add(ca)
            .context("adding client CA certificate to the trust store")?;
    }

    let verifier = rustls::server::WebPkiClientVerifier::builder(Arc::new(roots))
        .build()
        .context("building the client certificate verifier")?;

    let config = rustls::ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(certs, key)
        .context("building the MCP TLS configuration")?;

    Ok(RustlsConfig::from_config(Arc::new(config)))
}

fn load_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let certs: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(&data).collect();
    let certs = certs.with_context(|| format!("parsing certificates in {}", path.display()))?;
    if certs.is_empty() {
        bail!("no certificates found in {}", path.display());
    }
    Ok(certs)
}

fn load_key(path: &Path) -> Result<PrivateKeyDer<'static>> {
    let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    PrivateKeyDer::pem_slice_iter(&data)
        .next()
        .transpose()
        .with_context(|| format!("parsing private key in {}", path.display()))?
        .with_context(|| format!("no private key found in {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real cert and key material, so a missing CA is the *only* thing wrong —
    /// the function loads the server pair before the CA, so fake cert bytes
    /// would fail there instead and this test would not exercise what it says.
    fn write_self_signed_pair(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let generated = rcgen::generate_simple_self_signed(vec!["kaien.test".into()]).unwrap();
        let cert = dir.join("default.crt");
        let key = dir.join("default.key");
        std::fs::write(&cert, generated.cert.pem()).unwrap();
        std::fs::write(&key, generated.signing_key.serialize_pem()).unwrap();
        (cert, key)
    }

    #[test]
    fn pem_bundle_preserves_chain_and_selects_first_key() {
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = write_self_signed_pair(dir.path());
        let chain = std::fs::read_to_string(&cert).unwrap();
        let private = std::fs::read_to_string(&key).unwrap();
        let bundle = dir.path().join("bundle.pem");
        std::fs::write(&bundle, format!("{chain}\n{private}\n{chain}")).unwrap();
        let expected = load_certs(&cert).unwrap();
        assert_eq!(
            load_certs(&bundle).unwrap(),
            [expected.clone(), expected].concat()
        );
        assert_eq!(load_key(&bundle).unwrap(), load_key(&key).unwrap());
        assert!(load_key(&cert)
            .unwrap_err()
            .to_string()
            .contains("no private key"));
        std::fs::write(
            &bundle,
            "-----BEGIN PRIVATE KEY-----\n!\n-----END PRIVATE KEY-----\n",
        )
        .unwrap();
        assert!(load_key(&bundle)
            .unwrap_err()
            .to_string()
            .contains("parsing private key"));
    }

    #[tokio::test]
    async fn a_missing_client_ca_file_is_reported_clearly() {
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = write_self_signed_pair(dir.path());
        let missing_ca = dir.path().join("client-ca.pem");

        let err = server_config(&cert, &key, Some(&missing_ca))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("client-ca.pem"), "{err:#}");
    }

    #[tokio::test]
    async fn an_empty_ca_file_yields_no_certificates_found() {
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = write_self_signed_pair(dir.path());
        let ca = dir.path().join("client-ca.pem");
        std::fs::write(&ca, b"").unwrap();

        let err = server_config(&cert, &key, Some(&ca)).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("no certificates found")
                && format!("{err:#}").contains("client-ca.pem"),
            "{err:#}"
        );
    }

    /// The success path: a real cert/key pair plus a CA file builds a config
    /// without error. This is what "mTLS is on" looks like when it works.
    #[tokio::test]
    async fn a_valid_cert_key_and_ca_builds_successfully() {
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = write_self_signed_pair(dir.path());
        // Using the server's own cert as the trusted client CA is not
        // meaningful PKI, but it is a valid PEM certificate, which is all this
        // path requires to exercise WebPkiClientVerifier construction.
        let ca = dir.path().join("client-ca.pem");
        std::fs::copy(&cert, &ca).unwrap();

        server_config(&cert, &key, Some(&ca)).await.unwrap();
    }

    /// No client_ca argument must take the plain server-TLS path, not attempt
    /// to read a CA file that was never asked for.
    #[tokio::test]
    async fn without_a_client_ca_only_the_server_pair_is_required() {
        let dir = tempfile::tempdir().unwrap();
        let cert = dir.path().join("default.crt");
        let key = dir.path().join("default.key");
        // Deliberately invalid PEM: this must fail on *loading the server
        // pair*, proving no attempt was made to read a (nonexistent) CA path.
        std::fs::write(&cert, b"not a real cert").unwrap();
        std::fs::write(&key, b"not a real key").unwrap();

        let err = server_config(&cert, &key, None).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("MCP certificate and key"),
            "{err:#}"
        );
    }
}
