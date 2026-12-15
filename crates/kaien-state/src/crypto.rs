use aes_gcm::{
    aead::{Aead, OsRng},
    AeadCore, Aes256Gcm, Key, KeyInit,
};
use anyhow::{anyhow, Context, Result};
use argon2::{
    password_hash::{
        rand_core::OsRng as Argon2OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString,
    },
    Argon2,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use rand::Rng;

/// Versioned marker for application secrets encrypted with the instance key.
///
/// A marker lets readers distinguish new ciphertext from legacy plaintext and
/// migrate without ever guessing based on whether a value happens to be valid
/// base64.
const ENCRYPTED_SECRET_PREFIX: &str = "kaien:enc:v1:";

pub fn is_encrypted_secret(value: &str) -> bool {
    value.starts_with(ENCRYPTED_SECRET_PREFIX)
}

/// Encrypt a plaintext string with AES-256-GCM.
/// Output format: base64(nonce || ciphertext)
pub fn encrypt(value: &str, key: &[u8; 32]) -> Result<String> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(&nonce, value.as_bytes())
        .map_err(|e| anyhow!("AES-256-GCM encryption failed: {}", e))?;

    let mut combined = nonce.to_vec();
    combined.extend_from_slice(&ciphertext);
    Ok(BASE64.encode(combined))
}

/// Decrypt a base64(nonce || ciphertext) string produced by `encrypt`.
pub fn decrypt(encoded: &str, key: &[u8; 32]) -> Result<String> {
    let combined = BASE64.decode(encoded).context("base64 decode failed")?;
    if combined.len() < 12 {
        anyhow::bail!("ciphertext too short");
    }
    let (nonce_bytes, ciphertext) = combined.split_at(12);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = aes_gcm::Nonce::from_slice(nonce_bytes);
    let plaintext = cipher
        .decrypt(nonce, ciphertext)
        .map_err(|e| anyhow!("AES-256-GCM decryption failed: {}", e))?;
    String::from_utf8(plaintext).context("decrypted bytes are not valid UTF-8")
}

/// Encrypt a credential for storage in the state database.
pub fn encrypt_secret(value: &str, key: &[u8; 32]) -> Result<String> {
    Ok(format!(
        "{}{}",
        ENCRYPTED_SECRET_PREFIX,
        encrypt(value, key)?
    ))
}

/// Decrypt a stored credential, accepting plaintext values written by older
/// Kaien versions so upgrades do not strand existing fleet agents.
pub fn decrypt_secret(value: &str, key: &[u8; 32]) -> Result<String> {
    match value.strip_prefix(ENCRYPTED_SECRET_PREFIX) {
        Some(ciphertext) => decrypt(ciphertext, key),
        None => Ok(value.to_string()),
    }
}

/// Hash a password with argon2id.
pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut Argon2OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow!("argon2 hashing failed: {}", e))?
        .to_string();
    Ok(hash)
}

/// Verify a password against an argon2 hash.
pub fn verify_password(password: &str, hash: &str) -> Result<bool> {
    let parsed = PasswordHash::new(hash).map_err(|e| anyhow!("invalid argon2 hash: {}", e))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

/// Generate a random 256-bit (32-byte) key, base64-encoded.
pub fn generate_encryption_key() -> String {
    let key: [u8; 32] = rand::thread_rng().gen();
    BASE64.encode(key)
}

/// Decode a base64-encoded 32-byte encryption key.
pub fn decode_encryption_key(encoded: &str) -> Result<[u8; 32]> {
    let bytes = BASE64
        .decode(encoded)
        .context("invalid base64 encryption key")?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| anyhow!("encryption key must be 32 bytes"))?;
    Ok(arr)
}

/// Generate a cryptographically random session token (base64-encoded 32 bytes).
pub fn generate_session_token() -> String {
    let bytes: [u8; 32] = rand::thread_rng().gen();
    BASE64.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encrypt_decrypt_roundtrip() {
        let key_b64 = generate_encryption_key();
        let key = decode_encryption_key(&key_b64).unwrap();
        let plaintext = "SECRET_VALUE_123";
        let encrypted = encrypt(plaintext, &key).unwrap();
        let decrypted = decrypt(&encrypted, &key).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_password_hash_verify() {
        let password = "hunter2";
        let hash = hash_password(password).unwrap();
        assert!(verify_password(password, &hash).unwrap());
        assert!(!verify_password("wrong", &hash).unwrap());
    }

    #[test]
    fn stored_secrets_are_versioned_and_legacy_plaintext_still_reads() {
        let key = decode_encryption_key(&generate_encryption_key()).unwrap();
        let encrypted = encrypt_secret("agent-token", &key).unwrap();

        assert!(encrypted.starts_with(ENCRYPTED_SECRET_PREFIX));
        assert!(!encrypted.contains("agent-token"));
        assert_eq!(decrypt_secret(&encrypted, &key).unwrap(), "agent-token");
        assert_eq!(
            decrypt_secret("legacy-token", &key).unwrap(),
            "legacy-token"
        );
    }
}
