//! Runtime state is separate from historical service registrations. Only an
//! explicit provisioning operation creates a managed volume and credential.
use crate::{AppStatus, StateStore};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct ServiceBinding {
    pub app_id: Uuid,
    pub key: String,
}

/// Safe to serialize for read-only clients. Never include a connection URL.
#[derive(Debug, Serialize)]
pub struct ServiceRuntime {
    pub service_id: Uuid,
    pub managed: bool,
    pub restoring: bool,
    pub status: AppStatus,
    pub bindings: Vec<ServiceBinding>,
    pub backups: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored_service_id: Option<Uuid>,
}

impl StateStore {
    pub fn service_runtime(&self, id: Uuid) -> Result<ServiceRuntime> {
        let service = self.get_service(id)?.context("service not found")?;
        tokio::task::block_in_place(|| {
            let conn = self.pool.get()?;
            let managed = conn
                .query_row(
                    "SELECT restoring FROM managed_services WHERE service_id=?1",
                    [id.to_string()],
                    |r| r.get::<_, bool>(0),
                )
                .optional()?;
            let mut query = conn.prepare(
                "SELECT app_id,key FROM service_bindings WHERE service_id=?1 ORDER BY app_id",
            )?;
            let bindings = query
                .query_map([id.to_string()], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .map(|r| {
                    let (app_id, key) = r?;
                    Ok(ServiceBinding {
                        app_id: app_id.parse()?,
                        key,
                    })
                })
                .collect::<Result<_>>()?;
            let mut query = conn.prepare(
                "SELECT id FROM service_backups WHERE service_id=?1 ORDER BY created_at DESC",
            )?;
            let backups = query
                .query_map([id.to_string()], |r| r.get::<_, String>(0))?
                .map(|r| Ok(r?.parse()?))
                .collect::<Result<_>>()?;
            Ok(ServiceRuntime {
                service_id: id,
                managed: managed.is_some(),
                restoring: managed.unwrap_or(false),
                status: service.status,
                bindings,
                backups,
                backup_id: None,
                restored_service_id: None,
            })
        })
    }

    /// The caller must pass ciphertext from encrypt_secret. A retry of an
    /// existing provision reads its durable key instead of issuing a new one.
    pub fn manage_service(
        &self,
        id: Uuid,
        ciphertext: &str,
        volume: &str,
        restoring: bool,
    ) -> Result<()> {
        ensure!(
            crate::crypto::is_encrypted_secret(ciphertext),
            "plaintext service credential"
        );
        tokio::task::block_in_place(|| {
            let mut conn = self.pool.get()?;
            let tx = conn.transaction()?;
            ensure!(
                tx.execute(
                    "UPDATE services SET volume_path=?2 WHERE id=?1",
                    params![id.to_string(), volume]
                )? == 1,
                "service not found"
            );
            tx.execute(
                "INSERT INTO managed_services(service_id,credential,restoring) VALUES (?1,?2,?3)",
                params![id.to_string(), ciphertext, restoring],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    pub fn service_credential(&self, id: Uuid) -> Result<String> {
        tokio::task::block_in_place(|| {
            let ciphertext: String = self.pool.get()?.query_row(
                "SELECT credential FROM managed_services WHERE service_id=?1",
                [id.to_string()],
                |r| r.get(0),
            )?;
            ensure!(
                crate::crypto::is_encrypted_secret(&ciphertext),
                "invalid service credential"
            );
            Ok(ciphertext)
        })
    }

    pub fn rotate_service_credential(&self, id: Uuid, ciphertext: &str) -> Result<()> {
        ensure!(
            crate::crypto::is_encrypted_secret(ciphertext),
            "plaintext service credential"
        );
        tokio::task::block_in_place(|| {
            ensure!(self.pool.get()?.execute("UPDATE managed_services SET credential=?2 WHERE service_id=?1 AND restoring=0 AND NOT EXISTS(SELECT 1 FROM service_bindings WHERE service_id=?1)",params![id.to_string(),ciphertext])? == 1, "cannot rotate a bound or incomplete service");
            Ok(())
        })
    }

    pub fn service_volume_initialized(&self, id: Uuid) -> Result<bool> {
        tokio::task::block_in_place(|| {
            Ok(self.pool.get()?.query_row(
                "SELECT initialized FROM managed_services WHERE service_id=?1",
                [id.to_string()],
                |r| r.get(0),
            )?)
        })
    }

    pub fn mark_volume_initialized(&self, id: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            ensure!(
                self.pool.get()?.execute(
                    "UPDATE managed_services SET initialized=1 WHERE service_id=?1",
                    [id.to_string()]
                )? == 1,
                "service disappeared"
            );
            Ok(())
        })
    }

    /// Retire the catalogue entry only after a newer backup is available.
    pub fn retire_service_backup(&self, id: Uuid, backup: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            ensure!(self.pool.get()?.execute("DELETE FROM service_backups WHERE service_id=?1 AND id=?2 AND id<>(SELECT id FROM service_backups WHERE service_id=?1 ORDER BY created_at DESC LIMIT 1)", params![id.to_string(),backup.to_string()])?==1, "cannot retire most recent backup");
            Ok(())
        })
    }

    pub fn finish_service_restore(&self, id: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            ensure!(
                self.pool.get()?.execute(
                    "UPDATE managed_services SET restoring=0 WHERE service_id=?1 AND restoring=1",
                    [id.to_string()]
                )? == 1,
                "service is not restoring"
            );
            Ok(())
        })
    }

    pub fn bind_service(&self, id: Uuid, app_id: Uuid, key: &str) -> Result<()> {
        tokio::task::block_in_place(|| {
            let changes = self.pool.get()?.execute(
                "INSERT INTO service_bindings(service_id,app_id,key)
                 SELECT m.service_id,a.id,?3 FROM managed_services m CROSS JOIN apps a
                 WHERE m.service_id=?1 AND m.restoring=0 AND a.id=?2 AND a.server_id IS NULL
                 ON CONFLICT(service_id,app_id) DO NOTHING",
                params![id.to_string(), app_id.to_string(), key],
            )?;
            if changes == 0 {
                ensure!(
                    self.bound_services(app_id)?
                        .iter()
                        .any(|(s, k)| *s == id && k == key),
                    "service not ready or app is not local"
                );
            }
            Ok(())
        })
    }

    pub fn unbind_service(&self, id: Uuid, app_id: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            self.pool.get()?.execute(
                "DELETE FROM service_bindings WHERE service_id=?1 AND app_id=?2",
                params![id.to_string(), app_id.to_string()],
            )?;
            Ok(())
        })
    }

    pub fn bound_services(&self, app_id: Uuid) -> Result<Vec<(Uuid, String)>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get()?;
            let mut query = conn.prepare(
                "SELECT service_id,key FROM service_bindings WHERE app_id=?1 ORDER BY key",
            )?;
            let rows = query.query_map([app_id.to_string()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            rows.map(|row| {
                let (id, key) = row?;
                Ok((id.parse()?, key))
            })
            .collect()
        })
    }

    pub fn record_service_backup(&self, id: Uuid, backup: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            self.pool.get()?.execute(
                "INSERT INTO service_backups(id,service_id,created_at) VALUES (?1,?2,?3)",
                params![backup.to_string(), id.to_string(), Utc::now().to_rfc3339()],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{crypto, Service, ServiceTemplate};

    #[tokio::test(flavor = "multi_thread")]
    async fn legacy_registrations_stay_idle_and_bindings_are_guarded() {
        let dir = tempfile::tempdir().unwrap();
        let db = StateStore::open(dir.path().join("kaien.db")).unwrap();
        let id = Uuid::new_v4();
        let app = Uuid::new_v4();
        db.create_service(&Service {
            id,
            name: "db".into(),
            template: ServiceTemplate::Postgres {
                version: "16.6".into(),
            },
            volume: Some("old-name".into()),
            status: AppStatus::Idle,
            created_at: Utc::now(),
        })
        .unwrap();
        assert_eq!(
            db.get_service(id).unwrap().unwrap().volume.as_deref(),
            Some("old-name")
        );
        assert!(!db.service_runtime(id).unwrap().managed);
        let conn = db.pool.get().unwrap();
        conn.execute("INSERT INTO apps (id,name,domain,source,build,status,created_at,updated_at) VALUES (?1,'api','api.test','{}','{}','{}','t','t')",[app.to_string()]).unwrap();
        let encrypted = crypto::encrypt_secret("private", &[9; 32]).unwrap();
        assert!(db.manage_service(id, "private", "new", false).is_err());
        db.manage_service(id, &encrypted, "new", true).unwrap();
        assert!(db.bind_service(id, app, "DATABASE_URL").is_err());
        db.finish_service_restore(id).unwrap();
        let insert = || {
            conn.execute(
                "INSERT INTO env_vars VALUES ('1',?1,'DATABASE_URL','sentinel','now')",
                [app.to_string()],
            )
        };
        insert().unwrap();
        assert!(db.bind_service(id, app, "DATABASE_URL").is_err());
        conn.execute("DELETE FROM env_vars WHERE id='1'", [])
            .unwrap();
        db.bind_service(id, app, "DATABASE_URL").unwrap();
        db.bind_service(id, app, "DATABASE_URL").unwrap();
        assert!(insert().is_err());
        assert!(db.delete_service(id).is_err());
        assert!(db.delete_app(app).is_err());
        assert!(db.rotate_service_credential(id, &encrypted).is_err());
        let backup = Uuid::new_v4();
        db.record_service_backup(id, backup).unwrap();
        let rt = db.service_runtime(id).unwrap();
        assert_eq!(rt.backups, vec![backup]);
        assert!(db.retire_service_backup(id, backup).is_err());
        assert!(!db.service_volume_initialized(id).unwrap());
        db.mark_volume_initialized(id).unwrap();
        assert!(db.service_volume_initialized(id).unwrap());
        assert_eq!(rt.bindings.len(), 1);
        assert!(!serde_json::to_string(&rt).unwrap().contains(&encrypted));
        db.unbind_service(id, app).unwrap();
        assert!(db.bound_services(app).unwrap().is_empty());
        assert_eq!(db.service_credential(id).unwrap(), encrypted);
        assert!(db.delete_service(id).is_err());
        db.delete_app(app).unwrap();
    }
}
