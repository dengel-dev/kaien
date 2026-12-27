//! Signing and verification for deployment receipts.
//!
//! # What a receipt proves, and what it does not
//!
//! A receipt is signed by the kaien instance that performed the deployment,
//! using a key held on that host. So it proves *this instance asserts it
//! deployed this image, from this commit, at this time*, and that the assertion
//! has not been altered since.
//!
//! It does **not** prove kaien was honest. Anyone who can read the key can
//! forge a receipt, and the host that produces receipts also stores the key.
//! That makes receipts useful for answering "which revision served this
//! request" from your own records, and insufficient as evidence against an
//! adversary who controls the host.
//!
//! Say which of those you are claiming. A compliance story that overclaims here
//! is worse than one that does not exist, because it invites a question it
//! cannot survive.
//!
//! Making them adversarially useful means moving the key off the host — an
//! external signer or a transparency log — which is a deliberate later step,
//! not an accident of this design.

use anyhow::{Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use std::path::Path;

use crate::models::DeploymentReceipt;

/// An instance's signing identity.
pub struct ReceiptSigner {
    key: SigningKey,
}

impl ReceiptSigner {
    /// Read an existing key without changing the signing identity.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading signing key {}", path.display()))?;
        let bytes: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .context("signing key must be 32 bytes")?;
        Ok(Self {
            key: SigningKey::from_bytes(&bytes),
        })
    }

    /// Load the key from disk, generating it on first use.
    ///
    /// Written `0600` at creation, like every other secret kaien holds — the
    /// mode is applied when the file is made rather than chmod'd after, so the
    /// key is never briefly world-readable.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if path.exists() {
            return Self::load(path);
        }

        use rand::RngCore;
        let mut seed = [0; 32];
        rand::rngs::OsRng
            .try_fill_bytes(&mut seed)
            .context("generating receipt signing seed")?;
        let key = SigningKey::from_bytes(&seed);
        write_key(path, key.as_bytes())?;
        tracing::info!("Generated a receipt signing key at {}", path.display());
        Ok(Self { key })
    }

    /// Public key, hex encoded. Published so receipts can be checked.
    pub fn key_id(&self) -> String {
        hex_encode(self.key.verifying_key().as_bytes())
    }

    /// Sign only typed poll or result payloads, never externally supplied bytes.
    pub fn sign_node_message(&self, message: &str) -> Result<String> {
        let v: serde_json::Value = serde_json::from_str(message)?;
        anyhow::ensure!(
            matches!(
                v["type"].as_str(),
                Some("kaien-poll-v1" | "kaien-result-v2")
            ),
            "unexpected node message"
        );
        Ok(hex_encode(&self.key.sign(message.as_bytes()).to_bytes()))
    }

    /// Domain-separated staging evidence cannot be replayed as a deployment receipt.
    pub fn sign_preview(&self, payload: &serde_json::Value) -> Result<String> {
        anyhow::ensure!(
            payload["type"] == "kaien-preview-v1",
            "unexpected preview payload"
        );
        Ok(hex_encode(
            &self.key.sign(&serde_json::to_vec(payload)?).to_bytes(),
        ))
    }

    pub(crate) fn sign_job_observation(
        &self,
        observation: &crate::remote_jobs::JobObservation,
    ) -> Result<String> {
        Ok(hex_encode(
            &self.key.sign(&observation.signing_bytes()?).to_bytes(),
        ))
    }

    pub(crate) fn sign_app_fence(
        &self,
        observation: &crate::app_fence::AppFenceObservation,
    ) -> Result<String> {
        Ok(hex_encode(
            &self.key.sign(&observation.signing_bytes()?).to_bytes(),
        ))
    }

    pub(crate) fn sign_fleet_observation(
        &self,
        observation: &crate::fleet::FleetObservation,
    ) -> Result<String> {
        Ok(hex_encode(
            &self.key.sign(&observation.signing_bytes()?).to_bytes(),
        ))
    }

    /// Sign a receipt in place.
    pub fn sign(&self, receipt: &mut DeploymentReceipt) {
        let payload = receipt.signing_payload();
        let signature = self.key.sign(payload.as_bytes());
        receipt.signature = Some(hex_encode(&signature.to_bytes()));
        receipt.signing_key_id = Some(self.key_id());
    }
}

/// Check a receipt against a public key.
///
/// Returns `false` rather than an error for anything malformed: to a verifier,
/// "this signature is not valid" and "this signature is nonsense" are the same
/// answer, and distinguishing them only helps someone probing the format.
pub fn verify(receipt: &DeploymentReceipt, public_key_hex: &str) -> bool {
    let (Some(sig_hex), Some(key_id)) = (&receipt.signature, &receipt.signing_key_id) else {
        return false;
    };

    // A receipt signed by a different key than the one being checked against is
    // not a verification failure to report loudly — but it is not valid either.
    if key_id != public_key_hex {
        return false;
    }

    verify_signature(
        public_key_hex,
        receipt.signing_payload().as_bytes(),
        sig_hex,
    )
}

pub fn validate_public_key(key: &str) -> bool {
    hex_decode(key)
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
        .and_then(|bytes| VerifyingKey::from_bytes(&bytes).ok())
        .is_some_and(|key| !key.is_weak())
}

pub fn verify_signature(public_key_hex: &str, message: &[u8], sig_hex: &str) -> bool {
    if public_key_hex.len() != 64 || sig_hex.len() != 128 {
        return false;
    }
    let (Some(key_bytes), Some(sig_bytes)) = (hex_decode(public_key_hex), hex_decode(sig_hex))
    else {
        return false;
    };

    let Ok(key_array): Result<[u8; 32], _> = key_bytes.as_slice().try_into() else {
        return false;
    };
    let Ok(sig_array): Result<[u8; 64], _> = sig_bytes.as_slice().try_into() else {
        return false;
    };
    let Ok(verifying) = VerifyingKey::from_bytes(&key_array) else {
        return false;
    };

    verifying
        .verify_strict(message, &Signature::from_bytes(&sig_array))
        .is_ok()
}

fn write_key(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .with_context(|| format!("creating signing key {}", path.display()))?;
    file.write_all(bytes)
        .with_context(|| format!("writing signing key {}", path.display()))?;
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2)
        || !s
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{DeployTrigger, DeploymentReceipt};
    use chrono::Utc;
    use uuid::Uuid;

    fn receipt() -> DeploymentReceipt {
        DeploymentReceipt {
            id: Uuid::new_v4(),
            app_id: Uuid::new_v4(),
            app_name: "api".into(),
            domain: "api.example.com".into(),
            commit: Some("a".repeat(40)),
            source: Some("https://github.com/example/api".into()),
            image_digest: Some("sha256:".to_string() + &"b".repeat(64)),
            image_ref: "kaien-api:build-1".into(),
            trigger: DeployTrigger::Api,
            previous_image_digest: None,
            deployed_at: Utc::now(),
            signature: None,
            signing_key_id: None,
            compose: None,
            remote: None,
        }
    }

    fn new_signer() -> (ReceiptSigner, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let s = ReceiptSigner::load_or_create(&dir.path().join("receipt.key")).unwrap();
        (s, dir)
    }

    #[test]
    fn signs_current_node_results_and_rejects_downgrades() {
        let (signer, _dir) = new_signer();
        for kind in ["kaien-poll-v1", "kaien-result-v2"] {
            let msg = serde_json::json!({"type":kind}).to_string();
            let sig = signer.sign_node_message(&msg).unwrap();
            assert!(verify_signature(&signer.key_id(), msg.as_bytes(), &sig));
        }
        for kind in ["kaien-result-v1", "kaien-command-v2"] {
            let msg = serde_json::json!({"type":kind}).to_string();
            assert!(signer.sign_node_message(&msg).is_err());
        }
    }

    #[test]
    fn verifies_a_pre_upgrade_receipt() {
        // Signed with ed25519-dalek 2 against the v1 payload before the upgrade.
        let receipt: DeploymentReceipt = serde_json::from_str(r#"{
  "app_id": "7e0f54de-e588-401f-907a-6a3bd8e5fe25",
  "app_name": "test",
  "commit": null,
  "deployed_at": "2026-12-12T17:40:15.969822Z",
  "domain": "test.example",
  "id": "23aef7f5-ed19-409a-ba78-7b4c1adee9ba",
  "image_digest": null,
  "image_ref": "test:release",
  "previous_image_digest": null,
  "signature": "6a1402dbbdb1c57596814e47621ca6ffd4bbaf86bbca6466e0b983d7c688c2b1054fbd092449c1bdca4a3da9e6ba92e4241d535a0ce93d84e8d27aeae54e1204",
  "signing_key_id": "8094665c348f64600add3178ca650c5f8865c170afd0fa60c27bdc9cbd5f705b",
  "source": null,
  "trigger": {
    "type": "Api"
  }
}"#).unwrap();
        assert!(verify(&receipt, receipt.signing_key_id.as_deref().unwrap()));
    }

    #[test]
    fn a_signed_receipt_verifies() {
        let (signer, _dir) = new_signer();
        let mut r = receipt();
        signer.sign(&mut r);

        assert!(r.signature.is_some());
        assert!(verify(&r, &signer.key_id()));
    }

    /// The whole point: a receipt whose contents changed must stop verifying.
    #[test]
    fn tampering_invalidates_the_signature() {
        let (signer, _dir) = new_signer();
        let mut r = receipt();
        signer.sign(&mut r);

        for mutate in [
            (|r: &mut DeploymentReceipt| r.commit = Some("c".repeat(40))) as fn(&mut _),
            |r: &mut DeploymentReceipt| r.image_digest = Some("sha256:deadbeef".into()),
            |r: &mut DeploymentReceipt| r.domain = "evil.example.com".into(),
            |r: &mut DeploymentReceipt| r.app_name = "other".into(),
            |r: &mut DeploymentReceipt| r.deployed_at = Utc::now() + chrono::Duration::days(1),
        ] {
            let mut tampered = r.clone();
            mutate(&mut tampered);
            assert!(
                !verify(&tampered, &signer.key_id()),
                "a modified receipt must not verify"
            );
        }
    }

    #[test]
    fn another_key_does_not_verify() {
        let (signer, _dir) = new_signer();
        let (other, _other_dir) = new_signer();
        let mut r = receipt();
        signer.sign(&mut r);

        assert!(
            !verify(&r, &other.key_id()),
            "a foreign key must not verify"
        );
    }

    #[test]
    fn an_unsigned_or_malformed_receipt_does_not_verify() {
        let (signer, _dir) = new_signer();
        let r = receipt();
        assert!(!verify(&r, &signer.key_id()), "unsigned must not verify");

        let mut bad = receipt();
        signer.sign(&mut bad);
        bad.signature = Some("not-hex".into());
        assert!(!verify(&bad, &signer.key_id()));

        let mut short = receipt();
        signer.sign(&mut short);
        short.signature = Some("abcd".into());
        assert!(!verify(&short, &signer.key_id()));
    }

    #[test]
    fn the_key_persists_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipt.key");

        let first = ReceiptSigner::load_or_create(&path).unwrap();
        let id = first.key_id();

        // A new instance must keep signing with the same identity, or every
        // previously issued receipt becomes unverifiable.
        let second = ReceiptSigner::load_or_create(&path).unwrap();
        assert_eq!(id, second.key_id());
    }

    #[cfg(unix)]
    #[test]
    fn the_key_is_written_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipt.key");
        ReceiptSigner::load_or_create(&path).unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "got {mode:o}");
    }

    /// The payload is a wire format: changing it invalidates every receipt
    /// already issued. Pin its shape so that is a deliberate act.
    #[test]
    fn the_signing_payload_is_stable_and_excludes_the_signature() {
        let (signer, _dir) = new_signer();
        let mut r = receipt();
        let before = r.signing_payload();

        signer.sign(&mut r);
        assert_eq!(
            before,
            r.signing_payload(),
            "signing must not change what is signed"
        );
        assert!(before.starts_with("kaien-receipt-v1\n"));
        assert!(!before.contains("signature"));
    }
}
