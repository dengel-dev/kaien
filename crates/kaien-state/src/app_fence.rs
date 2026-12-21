use crate::receipts::{self, ReceiptSigner};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppFenceRequest {
    pub server_id: Uuid,
    pub app_id: Uuid,
    pub nonce: Uuid,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppRuntime {
    pub container_id: String,
    pub image_digest: String,
    pub host_port: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppFenceObservation {
    pub server_id: Uuid,
    pub app_id: Uuid,
    pub nonce: Uuid,
    pub container_count: u32,
    pub runtime: Option<AppRuntime>,
}

impl AppFenceObservation {
    fn validate(&self) -> Result<()> {
        if let Some(runtime) = &self.runtime {
            ensure!(
                self.container_count == 1
                    && !runtime.container_id.trim().is_empty()
                    && crate::fleet::is_digest(&runtime.image_digest)
                    && runtime.host_port > 0,
                "invalid app runtime"
            );
        }
        Ok(())
    }

    pub(crate) fn signing_bytes(&self) -> Result<Vec<u8>> {
        let mut bytes = b"kaien-app-fence-v1\0".to_vec();
        bytes.extend(serde_json::to_vec(self)?);
        Ok(bytes)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedAppFence {
    pub observation: AppFenceObservation,
    pub key_id: String,
    pub signature: String,
}

impl SignedAppFence {
    pub fn sign(
        request: &AppFenceRequest,
        container_count: u32,
        signer: &ReceiptSigner,
    ) -> Result<Self> {
        Self::sign_with_runtime(request, container_count, None, signer)
    }

    pub fn sign_with_runtime(
        request: &AppFenceRequest,
        container_count: u32,
        runtime: Option<AppRuntime>,
        signer: &ReceiptSigner,
    ) -> Result<Self> {
        let observation = AppFenceObservation {
            server_id: request.server_id,
            app_id: request.app_id,
            nonce: request.nonce,
            container_count,
            runtime,
        };
        observation.validate()?;
        let signature = signer.sign_app_fence(&observation)?;
        Ok(Self {
            observation,
            key_id: signer.key_id(),
            signature,
        })
    }

    pub fn verify(&self, request: &AppFenceRequest, pin: &str) -> Result<()> {
        ensure!(
            self.observation.server_id == request.server_id
                && self.observation.app_id == request.app_id
                && self.observation.nonce == request.nonce
                && self.key_id == pin,
            "app fence identity mismatch"
        );
        self.observation.validate()?;
        ensure!(
            receipts::verify_signature(pin, &self.observation.signing_bytes()?, &self.signature),
            "invalid app fence signature"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_requires_single_container_and_valid_fields() {
        let dir = tempfile::tempdir().unwrap();
        let signer = ReceiptSigner::load_or_create(&dir.path().join("key")).unwrap();
        let req = AppFenceRequest {
            server_id: Uuid::new_v4(),
            app_id: Uuid::new_v4(),
            nonce: Uuid::new_v4(),
        };
        let runtime = AppRuntime {
            container_id: "container".into(),
            image_digest: format!("sha256:{}", "a".repeat(64)),
            host_port: 1234,
        };
        let mut signed =
            SignedAppFence::sign_with_runtime(&req, 1, Some(runtime.clone()), &signer).unwrap();
        signed.verify(&req, &signer.key_id()).unwrap();
        signed.observation.runtime.as_mut().unwrap().host_port = 1235;
        assert!(signed.verify(&req, &signer.key_id()).is_err());
        assert!(
            SignedAppFence::sign_with_runtime(&req, 2, Some(runtime.clone()), &signer).is_err()
        );
        for invalid in [
            AppRuntime {
                container_id: " ".into(),
                ..runtime.clone()
            },
            AppRuntime {
                image_digest: "bad".into(),
                ..runtime.clone()
            },
            AppRuntime {
                host_port: 0,
                ..runtime
            },
        ] {
            assert!(SignedAppFence::sign_with_runtime(&req, 1, Some(invalid), &signer).is_err());
        }
    }

    #[test]
    fn verifies_exact_challenge_and_rejects_tampering() {
        let dir = tempfile::tempdir().unwrap();
        let signer = ReceiptSigner::load_or_create(&dir.path().join("key")).unwrap();
        let req = AppFenceRequest {
            server_id: Uuid::new_v4(),
            app_id: Uuid::new_v4(),
            nonce: Uuid::new_v4(),
        };
        let signed = SignedAppFence::sign(&req, 0, &signer).unwrap();
        let pin = signer.key_id();
        signed.verify(&req, &pin).unwrap();
        for changed in [
            AppFenceRequest {
                server_id: Uuid::new_v4(),
                ..req.clone()
            },
            AppFenceRequest {
                app_id: Uuid::new_v4(),
                ..req.clone()
            },
            AppFenceRequest {
                nonce: Uuid::new_v4(),
                ..req.clone()
            },
        ] {
            assert!(signed.verify(&changed, &pin).is_err());
        }
        let mut modified = signed.clone();
        modified.observation.container_count = 1;
        assert!(modified.verify(&req, &pin).is_err());
        assert!(signed.verify(&req, "wrong").is_err());
    }
}
