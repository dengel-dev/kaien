//! Bounded-memory authenticated database backups. The service and backup
//! identities and chunk ordinal are covered by every record. An authenticated
//! end marker rejects truncation, including at a record boundary.
use super::engine::Engine;
use aes_gcm::{
    aead::{Aead, OsRng, Payload},
    AeadCore, Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{anyhow, ensure, Context, Result};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};
use uuid::Uuid;

const CHUNK: usize = 64 * 1024;
const MAGIC: &[u8] = b"KAISVC01";
const LIMIT: Duration = Duration::from_secs(30 * 60);

fn aad(service: Uuid, backup: Uuid, index: u64) -> [u8; 48] {
    let mut out = [0; 48];
    out[..8].copy_from_slice(MAGIC);
    out[8..24].copy_from_slice(service.as_bytes());
    out[24..40].copy_from_slice(backup.as_bytes());
    out[40..].copy_from_slice(&index.to_be_bytes());
    out
}

async fn seal(
    mut source: impl AsyncRead + Unpin,
    mut destination: impl AsyncWrite + Unpin,
    service: Uuid,
    backup: Uuid,
    key: &[u8; 32],
) -> Result<()> {
    let cipher = Aes256Gcm::new(key.into());
    let mut buf = vec![0; CHUNK];
    destination.write_all(MAGIC).await?;
    for index in 0u64.. {
        let n = source.read(&mut buf).await?;
        ensure!(index != 0 || n != 0, "empty service backup");
        let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
        let chunk = cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: &buf[..n],
                    aad: &aad(service, backup, index),
                },
            )
            .map_err(|_| anyhow!("could not seal service archive"))?;
        destination.write_u32(chunk.len() as u32).await?;
        destination.write_all(&nonce).await?;
        destination.write_all(&chunk).await?;
        if n == 0 {
            break;
        }
    }
    destination.flush().await?;
    Ok(())
}

async fn unseal(
    mut source: impl AsyncRead + Unpin,
    mut destination: impl AsyncWrite + Unpin,
    service: Uuid,
    backup: Uuid,
    key: &[u8; 32],
) -> Result<()> {
    let cipher = Aes256Gcm::new(key.into());
    let mut header = [0; 8];
    source.read_exact(&mut header).await?;
    ensure!(header == MAGIC, "unknown service archive format");
    let mut buf = vec![0; CHUNK + 16];
    for index in 0u64.. {
        let n = source.read_u32().await? as usize;
        ensure!(
            (16..=buf.len()).contains(&n),
            "invalid service archive record"
        );
        let mut nonce = [0u8; 12];
        source.read_exact(&mut nonce).await?;
        source.read_exact(&mut buf[..n]).await?;
        let data = cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &buf[..n],
                    aad: &aad(service, backup, index),
                },
            )
            .map_err(|_| anyhow!("service archive authentication failed"))?;
        if data.is_empty() {
            ensure!(
                index != 0 && source.read(&mut buf[..1]).await? == 0,
                "invalid service archive trailer"
            );
            break;
        }
        destination.write_all(&data).await?;
    }
    destination.flush().await?;
    Ok(())
}

pub(super) async fn write(dir: &Path, engine: &Engine, backup: Uuid, key: &[u8; 32]) -> Result<()> {
    fs::create_dir_all(dir).await?;
    let tmp = dir.join(format!("{backup}.part"));
    let path = dir.join(format!("{backup}.kaien"));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&tmp).await?;
    let result = timeout(LIMIT, async {
        let mut dump = engine.dump().await?.spawn()?;
        let stdout = dump
            .stdout
            .take()
            .context("missing service backup output")?;
        seal(stdout, &mut file, engine.id, backup, key).await?;
        ensure!(dump.wait().await?.success(), "database backup failed");
        file.sync_all().await?;
        fs::rename(&tmp, path).await?;
        Ok(())
    })
    .await
    .unwrap_or_else(|_| Err(anyhow!("service backup timed out")));
    if result.is_err() {
        let _ = fs::remove_file(tmp).await;
    }
    result
}

pub(super) async fn open(dir: &Path, service: Uuid, backup: Uuid, key: &[u8; 32]) -> Result<File> {
    let mut file = File::open(dir.join(format!("{backup}.kaien")))
        .await
        .context("service backup not found")?;
    unseal(&mut file, tokio::io::sink(), service, backup, key)
        .await
        .context("invalid service backup")?;
    file.rewind().await?;
    Ok(file)
}

pub(super) async fn load(
    file: &mut File,
    service: Uuid,
    backup: Uuid,
    engine: &Engine,
    key: &[u8; 32],
) -> Result<()> {
    timeout(LIMIT, async {
        let mut process = engine
            .load()
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()?;
        let stdin = process
            .stdin
            .take()
            .context("missing service restore input")?;
        unseal(file, stdin, service, backup, key).await?;
        ensure!(process.wait().await?.success(), "database restore failed");
        Ok(())
    })
    .await
    .context("service restore timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn archive_is_bounded_and_authenticated_to_source_and_order() {
        let service = Uuid::new_v4();
        let backup = Uuid::new_v4();
        let key = [42; 32];
        let plain = vec![77; CHUNK * 2 + 5];
        let mut blob = Vec::new();
        seal(&plain[..], &mut blob, service, backup, &key)
            .await
            .unwrap();
        assert!(!blob.windows(20).any(|w| w == [77; 20]));
        let mut out = Vec::new();
        unseal(&blob[..], &mut out, service, backup, &key)
            .await
            .unwrap();
        assert_eq!(out, plain);
        for (s, b, k) in [
            (Uuid::new_v4(), backup, key),
            (service, Uuid::new_v4(), key),
            (service, backup, [43; 32]),
        ] {
            assert!(unseal(&blob[..], tokio::io::sink(), s, b, &k)
                .await
                .is_err());
        }
        assert!(unseal(
            &blob[..blob.len() - 32],
            tokio::io::sink(),
            service,
            backup,
            &key
        )
        .await
        .is_err());
        blob.push(0);
        assert!(unseal(&blob[..], tokio::io::sink(), service, backup, &key)
            .await
            .is_err());
        blob.pop();
        blob[60] ^= 1;
        assert!(unseal(&blob[..], tokio::io::sink(), service, backup, &key)
            .await
            .is_err());
        assert!(seal(&[][..], tokio::io::sink(), service, backup, &key)
            .await
            .is_err());
    }
}
