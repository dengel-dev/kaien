use crate::{
    models::{
        App, AppStatus, DeploymentLog, DeploymentReceipt, EncryptedEnvVar, HealthCheck, Server,
        ServerStatus, Service, VolumeMount,
    },
    schema::run_migrations,
};
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDateTime, Utc};
use rusqlite::params;
use std::path::Path;
use tracing::warn;
use uuid::Uuid;

/// Parse a timestamp string stored by SQLite, accepting either:
/// - RFC 3339 / ISO 8601 with offset:  `2026-05-13T09:51:10Z`
/// - SQLite's default datetime format:  `2026-05-13 09:51:10`
fn parse_dt(s: &str) -> Option<DateTime<Utc>> {
    // Try RFC 3339 first (the canonical format we write).
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    // Fall back to SQLite's space-separated format (no timezone = treat as UTC).
    // This format handles optional fractional seconds up to 9 digits.
    if let Ok(ndt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(ndt.and_utc());
    }
    // If %.f fails for some reason (older rust chrono maybe?), try the exact one
    if let Ok(ndt) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(ndt.and_utc());
    }
    None
}

use r2d2_sqlite::SqliteConnectionManager;

fn canonical_agent_url(url: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(url).context("invalid agent URL")?;
    anyhow::ensure!(
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none(),
        "invalid agent URL"
    );
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

/// Thread-safe SQLite state store.
#[derive(Clone)]
pub struct StateStore {
    pub(crate) pool: r2d2::Pool<SqliteConnectionManager>,
}

// SQLite otherwise chooses its default mode and can run migrations before we
// get a chance to tighten an old database. Never chmod a symlink target.
#[cfg(unix)]
fn prepare_database(path: &Path) -> Result<()> {
    use rustix::fs::{open, Mode, OFlags};
    use std::os::unix::fs::PermissionsExt;

    let fd = open(
        path,
        OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::RUSR | Mode::WUSR,
    )?;
    let file = std::fs::File::from(fd);
    anyhow::ensure!(file.metadata()?.is_file(), "expected a regular database");
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

impl StateStore {
    /// Open or create the SQLite database at the given path.
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let db_path = db_path.as_ref();
        #[cfg(unix)]
        prepare_database(db_path)
            .with_context(|| format!("preparing private database {}", db_path.display()))?;
        let manager = SqliteConnectionManager::file(db_path)
            .with_init(|conn| conn.busy_timeout(std::time::Duration::from_secs(5)));
        let pool = r2d2::Pool::new(manager).context("failed to create SQLite connection pool")?;

        let conn = pool.get()?;
        run_migrations(&conn)?;

        Ok(Self { pool })
    }

    pub fn publication_digest(&self, path: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        tokio::task::block_in_place(|| {
            Ok(self
                .pool
                .get()?
                .query_row(
                    "SELECT digest FROM publication_files WHERE relative_path=?1",
                    [path],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Adopt a file from before migration 012 only if no writer got there first.
    pub fn index_legacy_publication(&self, path: &str, digest: &str) -> Result<()> {
        tokio::task::block_in_place(|| {
            let inserted = self.pool.get()?.execute(
                "INSERT OR IGNORE INTO publication_files(relative_path,digest) VALUES(?1,?2)",
                params![path, digest],
            )?;
            anyhow::ensure!(
                inserted == 1,
                "Publication changed during upgrade. Refresh status"
            );
            Ok(())
        })
    }

    /// Serialize the unbound check with app registration. A failed commit
    /// after file replacement leaves a digest mismatch and blocks publication.
    pub fn write_publication_record(
        &self,
        path: &str,
        digest: &str,
        unbound: Option<&str>,
        replace: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        tokio::task::block_in_place(|| {
            let mut conn = self.pool.get()?;
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if let Some(alias) = unbound {
                let bound: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM apps WHERE name=?1)",
                    [alias],
                    |r| r.get(0),
                )?;
                anyhow::ensure!(!bound, "Alias is now bound");
            }
            tx.execute(
                "INSERT INTO publication_files(relative_path,digest) VALUES(?1,?2)
                 ON CONFLICT(relative_path) DO UPDATE SET digest=excluded.digest",
                params![path, digest],
            )?;
            replace()?;
            tx.commit()?;
            Ok(())
        })
    }

    // ── Apps ──────────────────────────────────────────────────────────────────

    pub fn create_app(&self, app: &App) -> Result<()> {
        self.register_project(app, None)
    }

    pub fn register_project(
        &self,
        app: &App,
        revision: Option<&crate::project::ProjectRevision>,
    ) -> Result<()> {
        tokio::task::block_in_place(|| {
            let mut connection = self.pool.get()?;
            let conn =
                connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if let Some(server_id) = app.server_id {
                let eligible: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM servers WHERE id=?1) AND NOT EXISTS(SELECT 1 FROM server_maintenance WHERE server_id=?1)",
                    [server_id.to_string()], |r| r.get(0)
                )?;
                anyhow::ensure!(eligible, "server missing or in maintenance");
            }
            conn.execute(
            "INSERT INTO apps (id, server_id, name, domain, source, build, port, replicas, auto_deploy, health_check, status, deploy_token, volumes, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                app.id.to_string(),
                app.server_id.map(|id| id.to_string()),
                app.name,
                app.domain,
                serde_json::to_string(&app.source)?,
                serde_json::to_string(&app.build)?,
                app.port,
                app.replicas,
                app.auto_deploy as i32,
                app.health_check.as_ref().map(|h| serde_json::to_string(h).ok()),
                serde_json::to_string(&app.status)?,
                app.deploy_token,
                serde_json::to_string(&app.volumes)?,
                app.created_at.to_rfc3339(),
                app.updated_at.to_rfc3339(),
            ],
        )?;
            if let Some(revision) = revision {
                Self::reserve_project(&conn, app, revision)?;
            }
            conn.commit()?;
            Ok(())
        })
    }

    pub fn list_apps(&self) -> Result<Vec<App>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, server_id, name, domain, source, build, port, replicas, auto_deploy, health_check, status, deploy_token, volumes, created_at, updated_at, last_deployed_at, memory_limit_mb FROM apps ORDER BY created_at DESC"
        )?;
            let apps = stmt
                .query_map([], Self::row_to_app)?
                .filter_map(|r| match r {
                    Ok(app) => Some(app),
                    Err(e) => {
                        warn!("Skipping malformed app row: {}", e);
                        None
                    }
                })
                .collect();
            Ok(apps)
        })
    }

    fn row_to_app(row: &rusqlite::Row) -> rusqlite::Result<App> {
        let id: String = row.get(0)?;
        let server_id: Option<String> = row.get(1)?;
        let name: String = row.get(2)?;
        let domain: String = row.get(3)?;
        let source: String = row.get(4)?;
        let build: String = row.get(5)?;
        let port: u16 = row.get(6)?;
        let replicas: u8 = row.get(7)?;
        let auto_deploy: i32 = row.get(8)?;
        let health_check: Option<String> = row.get(9)?;
        let status: String = row.get(10)?;
        let deploy_token: String = row.get(11)?;
        let volumes: String = row.get(12)?;
        let created_at: String = row.get(13)?;
        let updated_at: String = row.get(14)?;
        let last_deployed_at: Option<String> = row.get(15)?;
        let memory_limit_mb: Option<u32> = row.get(16)?;

        let app = App {
            id: Uuid::parse_str(&id).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            server_id: server_id.and_then(|s| Uuid::parse_str(&s).ok()),
            name,
            domain,
            source: serde_json::from_str(&source).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            build: serde_json::from_str(&build).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            port,
            replicas,
            health_check: health_check.and_then(|h| serde_json::from_str(&h).ok()),
            auto_deploy: auto_deploy != 0,
            deploy_token,
            memory_limit_mb,
            // `volumes` defaults to '[]' at the schema level (migration 007),
            // so any row written before volume support existed reads back
            // here as an empty list rather than failing to parse.
            volumes: serde_json::from_str(&volumes).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    12,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            status: serde_json::from_str(&status).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            created_at: parse_dt(&created_at).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    13,
                    rusqlite::types::Type::Text,
                    format!("unparseable created_at: {created_at}").into(),
                )
            })?,
            updated_at: parse_dt(&updated_at).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    14,
                    rusqlite::types::Type::Text,
                    format!("unparseable updated_at: {updated_at}").into(),
                )
            })?,
            last_deployed_at: last_deployed_at.and_then(|d| parse_dt(&d)),
        };
        Ok(app)
    }

    pub fn get_app(&self, id: Uuid) -> Result<Option<App>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id, server_id, name, domain, source, build, port, replicas, auto_deploy, health_check, status, deploy_token, volumes, created_at, updated_at, last_deployed_at, memory_limit_mb FROM apps WHERE id = ?1"
            )?;
            let mut rows = stmt.query(params![id.to_string()])?;
            if let Some(row) = rows.next()? {
                Ok(Some(Self::row_to_app(row)?))
            } else {
                Ok(None)
            }
        })
    }

    pub fn get_app_by_name(&self, name: &str) -> Result<Option<App>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id, server_id, name, domain, source, build, port, replicas, auto_deploy, health_check, status, deploy_token, volumes, created_at, updated_at, last_deployed_at, memory_limit_mb FROM apps WHERE name = ?1"
            )?;
            let mut rows = stmt.query(params![name])?;
            if let Some(row) = rows.next()? {
                Ok(Some(Self::row_to_app(row)?))
            } else {
                Ok(None)
            }
        })
    }

    pub fn update_app_status(&self, id: Uuid, status: AppStatus) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute(
                "UPDATE apps SET status = ?1, updated_at = ?2 WHERE id = ?3",
                params![
                    serde_json::to_string(&status)?,
                    Utc::now().to_rfc3339(),
                    id.to_string(),
                ],
            )?;
            Ok(())
        })
    }

    pub fn update_app_last_deployed(&self, id: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "UPDATE apps SET last_deployed_at = ?1, updated_at = ?1 WHERE id = ?2",
                params![now, id.to_string()],
            )?;
            Ok(())
        })
    }

    /// Reconcile repository-owned routing metadata without touching source,
    /// encrypted env, deploy token, status, or deployment history.
    pub fn update_app_routing(
        &self,
        id: Uuid,
        domain: &str,
        port: u16,
        auto_deploy: bool,
        health_check: Option<&HealthCheck>,
    ) -> Result<bool> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let changed = conn.execute(
                "UPDATE apps
                 SET domain = ?1, port = ?2, auto_deploy = ?3, health_check = ?4, updated_at = ?5
                 WHERE id = ?6",
                params![
                    domain,
                    port,
                    auto_deploy as i32,
                    health_check.map(serde_json::to_string).transpose()?,
                    Utc::now().to_rfc3339(),
                    id.to_string(),
                ],
            )?;
            Ok(changed == 1)
        })
    }

    /// Reconcile repository-owned volumes onto an existing app, replacing
    /// the stored list wholesale with exactly what is passed here.
    ///
    /// This is a set, not a merge: callers that want "leave volumes alone"
    /// semantics (an absent `volumes` key in a manifest) must not call this
    /// at all, rather than calling it with the app's current list. Every
    /// entry must already be validated
    /// (`VolumeMount::validate_against_allowed_roots`) before it
    /// reaches here — this method writes whatever it is given.
    pub fn update_app_volumes(&self, id: Uuid, volumes: &[VolumeMount]) -> Result<bool> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let changed = conn.execute(
                "UPDATE apps SET volumes = ?1, updated_at = ?2 WHERE id = ?3",
                params![
                    serde_json::to_string(volumes)?,
                    Utc::now().to_rfc3339(),
                    id.to_string(),
                ],
            )?;
            Ok(changed == 1)
        })
    }

    pub fn delete_app(&self, id: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute("DELETE FROM apps WHERE id = ?1", params![id.to_string()])?;
            Ok(())
        })
    }

    pub fn find_apps_by_git_source(&self, repo_url: &str, branch: &str) -> Result<Vec<App>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id, server_id, name, domain, source, build, port, replicas, auto_deploy, health_check, status, deploy_token, volumes, created_at, updated_at, last_deployed_at, memory_limit_mb 
                 FROM apps 
                 WHERE json_extract(source, '$.branch') = ?2 
                 AND (json_extract(source, '$.url') = ?1 OR json_extract(source, '$.git_url') = ?1)"
            )?;
            let apps = stmt
                .query_map(params![repo_url, branch], Self::row_to_app)?
                .filter_map(|r| match r {
                    Ok(v) => Some(v),
                    Err(e) => {
                        tracing::warn!("Skipping malformed row: {}", e);
                        None
                    }
                })
                .collect();
            Ok(apps)
        })
    }

    // ── Env Vars ──────────────────────────────────────────────────────────────

    pub fn set_env_var(&self, var: &EncryptedEnvVar) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let app_id = var.app_id.map(|id| id.to_string());
            conn.execute(
                "INSERT INTO env_vars (id, app_id, key, value, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(app_id, key) DO UPDATE SET value = ?4",
                params![
                    var.id.to_string(),
                    app_id,
                    var.key,
                    var.value,
                    var.created_at.to_rfc3339(),
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_env_vars(&self, app_id: Uuid) -> Result<Vec<EncryptedEnvVar>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id, app_id, key, value, created_at FROM env_vars WHERE app_id = ?1",
            )?;
            let vars = stmt
                .query_map(params![app_id.to_string()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })?
                .filter_map(|r| match r {
                    Ok(v) => Some(v),
                    Err(e) => {
                        tracing::warn!("Skipping malformed row: {}", e);
                        None
                    }
                })
                .filter_map(|(id, app_id, key, value, created_at)| {
                    Some(EncryptedEnvVar {
                        id: Uuid::parse_str(&id).ok()?,
                        app_id: app_id.and_then(|s| Uuid::parse_str(&s).ok()),
                        service_id: None,
                        key,
                        value,
                        created_at: parse_dt(&created_at)?,
                    })
                })
                .collect();
            Ok(vars)
        })
    }

    pub fn delete_env_var(&self, app_id: Uuid, key: &str) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute(
                "DELETE FROM env_vars WHERE app_id = ?1 AND key = ?2",
                params![app_id.to_string(), key],
            )?;
            Ok(())
        })
    }

    // ── Deployments ───────────────────────────────────────────────────────────

    pub fn save_deployment_log(&self, log: &DeploymentLog) -> Result<()> {
        tokio::task::block_in_place(|| {
            let is_success = matches!(log.status, crate::models::DeployStatus::Success);

            let mut conn = self.pool.get()?;
            let tx = conn.transaction()?;
            tx.execute(
            "INSERT INTO deployments (id, app_id, trigger, status, image, old_containers, new_containers, log, started_at, finished_at, is_current)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 0)
             ON CONFLICT(id) DO UPDATE SET status = ?4, image = ?5,
                old_containers = ?6, new_containers = ?7, log = ?8, finished_at = ?10",
            params![
                log.id.to_string(),
                log.app_id.to_string(),
                serde_json::to_string(&log.trigger)?,
                serde_json::to_string(&log.status)?,
                log.image,
                serde_json::to_string(&log.old_containers)?,
                serde_json::to_string(&log.new_containers)?,
                log.log,
                log.started_at.to_rfc3339(),
                log.finished_at.map(|d| d.to_rfc3339()),
            ],
        )?;

            if is_success {
                // A project rollback selects the retained image by ID. Do not
                // revive the superseded source on the next manual restart.
                if matches!(log.trigger, crate::models::DeployTrigger::Rollback { .. })
                    && crate::fleet::is_digest(&log.image)
                {
                    let source = crate::models::AppSource::Image {
                        registry: None,
                        image: log.image.clone(),
                        tag: String::new(),
                    };
                    tx.execute(
                        "UPDATE apps SET source = ?1 WHERE id = ?2 AND server_id IS NULL
                         AND EXISTS (SELECT 1 FROM projects WHERE app_id = ?2)",
                        params![serde_json::to_string(&source)?, log.app_id.to_string()],
                    )?;
                }
                // A manual restart after a successful connected release must
                // use that exact artifact, not the pre-enrollment image tag.
                if let crate::models::DeployTrigger::Dengel { image, .. } = &log.trigger {
                    let source = crate::models::AppSource::Image {
                        registry: None,
                        image: image.clone(),
                        tag: String::new(),
                    };
                    tx.execute(
                        "UPDATE apps SET source = ?1 WHERE id = ?2 AND server_id IS NULL",
                        params![serde_json::to_string(&source)?, log.app_id.to_string()],
                    )?;
                }
                tx.execute(
                    "UPDATE deployments SET is_current = 0 WHERE app_id = ?1 AND id != ?2",
                    params![log.app_id.to_string(), log.id.to_string()],
                )?;
                tx.execute(
                    "UPDATE deployments SET is_current = 1 WHERE id = ?1",
                    params![log.id.to_string()],
                )?;
                self.complete_fleet_recovery(&tx, log)?;
            }

            tx.commit()?;
            Ok(())
        })
    }

    pub fn list_deployments(&self, app_id: Uuid) -> Result<Vec<DeploymentLog>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, app_id, trigger, status, image, old_containers, new_containers, log, started_at, finished_at
             FROM deployments WHERE app_id = ?1 ORDER BY started_at DESC LIMIT 50"
        )?;
            let logs = stmt
                .query_map(params![app_id.to_string()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                    ))
                })?
                .filter_map(|r| match r {
                    Ok(v) => Some(v),
                    Err(e) => {
                        tracing::warn!("Skipping malformed row: {}", e);
                        None
                    }
                })
                .filter_map(
                    |(id, app_id, trigger, status, image, old_c, new_c, log, started, finished)| {
                        Some(DeploymentLog {
                            id: Uuid::parse_str(&id).ok()?,
                            app_id: Uuid::parse_str(&app_id).ok()?,
                            trigger: serde_json::from_str(&trigger).ok()?,
                            status: serde_json::from_str(&status).ok()?,
                            image,
                            commit: None,
                            old_containers: serde_json::from_str(&old_c).unwrap_or_default(),
                            new_containers: serde_json::from_str(&new_c).unwrap_or_default(),
                            log,
                            started_at: parse_dt(&started)?,
                            finished_at: finished.and_then(|d| parse_dt(&d)),
                        })
                    },
                )
                .collect();
            Ok(logs)
        })
    }

    pub fn list_deployments_summary(&self, app_id: Uuid) -> Result<Vec<DeploymentLog>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, app_id, trigger, status, image, old_containers, new_containers, started_at, finished_at
             FROM deployments WHERE app_id = ?1 ORDER BY started_at DESC LIMIT 20"
        )?;
            let logs: Vec<DeploymentLog> = stmt
                .query_map(params![app_id.to_string()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, Option<String>>(8)?,
                    ))
                })?
                .filter_map(|r| match r {
                    Ok(v) => Some(v),
                    Err(e) => {
                        tracing::warn!("Skipping malformed row: {}", e);
                        None
                    }
                })
                .filter_map(
                    |(id, app_id, trigger, status, image, old_c, new_c, started, finished)| {
                        Some(DeploymentLog {
                            id: Uuid::parse_str(&id).ok()?,
                            app_id: Uuid::parse_str(&app_id).ok()?,
                            trigger: serde_json::from_str(&trigger)
                                .unwrap_or(crate::models::DeployTrigger::Api),
                            status: serde_json::from_str(&status)
                                .unwrap_or(crate::models::DeployStatus::Running),
                            image,
                            commit: None,
                            old_containers: serde_json::from_str(&old_c).unwrap_or_default(),
                            new_containers: serde_json::from_str(&new_c).unwrap_or_default(),
                            log: String::new(),
                            started_at: parse_dt(&started)?,
                            finished_at: finished.and_then(|d| parse_dt(&d)),
                        })
                    },
                )
                .collect();
            Ok(logs)
        })
    }

    pub fn get_deployment(&self, deploy_id: Uuid) -> Result<Option<DeploymentLog>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, app_id, trigger, status, image, old_containers, new_containers, log, started_at, finished_at
             FROM deployments WHERE id = ?1"
        )?;
            let mut rows = stmt.query(params![deploy_id.to_string()])?;

            if let Some(row) = rows.next()? {
                let id_str: String = row.get(0)?;
                let app_id_str: String = row.get(1)?;
                let trigger: String = row.get(2)?;
                let status: String = row.get(3)?;
                let image: String = row.get(4)?;
                let old_c: String = row.get(5)?;
                let new_c: String = row.get(6)?;
                let log: String = row.get(7)?;
                let started: String = row.get(8)?;
                let finished: Option<String> = row.get(9)?;

                let started_at = parse_dt(&started).unwrap_or_default();
                let finished_at = finished.and_then(|f| {
                    chrono::DateTime::parse_from_rfc3339(&f)
                        .ok()
                        .map(|d| d.with_timezone(&Utc))
                });

                return Ok(Some(DeploymentLog {
                    id: Uuid::parse_str(&id_str)?,
                    app_id: Uuid::parse_str(&app_id_str)?,
                    trigger: serde_json::from_str(&trigger)
                        .unwrap_or(crate::models::DeployTrigger::Api),
                    status: serde_json::from_str(&status)
                        .unwrap_or(crate::models::DeployStatus::Running),
                    image,
                    commit: None,
                    old_containers: serde_json::from_str(&old_c).unwrap_or_default(),
                    new_containers: serde_json::from_str(&new_c).unwrap_or_default(),
                    log,
                    started_at,
                    finished_at,
                }));
            }

            Ok(None)
        })
    }

    pub fn get_current_deployment(&self, app_id: Uuid) -> Result<Option<DeploymentLog>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, app_id, trigger, status, image, old_containers, new_containers, log, started_at, finished_at
             FROM deployments WHERE app_id = ?1 AND is_current = 1 LIMIT 1"
        )?;
            let mut rows = stmt.query(params![app_id.to_string()])?;

            if let Some(row) = rows.next()? {
                let id_str: String = row.get(0)?;
                let app_id_str: String = row.get(1)?;
                let trigger: String = row.get(2)?;
                let status: String = row.get(3)?;
                let image: String = row.get(4)?;
                let old_c: String = row.get(5)?;
                let new_c: String = row.get(6)?;
                let log: String = row.get(7)?;
                let started: String = row.get(8)?;
                let finished: Option<String> = row.get(9)?;

                let started_at = parse_dt(&started).unwrap_or_default();
                let finished_at = finished.and_then(|f| {
                    chrono::DateTime::parse_from_rfc3339(&f)
                        .ok()
                        .map(|d| d.with_timezone(&Utc))
                });

                return Ok(Some(DeploymentLog {
                    id: Uuid::parse_str(&id_str)?,
                    app_id: Uuid::parse_str(&app_id_str)?,
                    trigger: serde_json::from_str(&trigger)
                        .unwrap_or(crate::models::DeployTrigger::Api),
                    status: serde_json::from_str(&status)
                        .unwrap_or(crate::models::DeployStatus::Running),
                    image,
                    commit: None,
                    old_containers: serde_json::from_str(&old_c).unwrap_or_default(),
                    new_containers: serde_json::from_str(&new_c).unwrap_or_default(),
                    log,
                    started_at,
                    finished_at,
                }));
            }

            Ok(None)
        })
    }

    pub fn get_rollback_deployment(&self, app_id: Uuid) -> Result<Option<DeploymentLog>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, app_id, trigger, status, image, old_containers, new_containers, log, started_at, finished_at
             FROM deployments WHERE app_id = ?1 AND is_current = 0 AND status = '\"Success\"' ORDER BY started_at DESC LIMIT 1"
        )?;
            let mut rows = stmt.query(params![app_id.to_string()])?;

            if let Some(row) = rows.next()? {
                let id_str: String = row.get(0)?;
                let app_id_str: String = row.get(1)?;
                let trigger: String = row.get(2)?;
                let status: String = row.get(3)?;
                let image: String = row.get(4)?;
                let old_c: String = row.get(5)?;
                let new_c: String = row.get(6)?;
                let log: String = row.get(7)?;
                let started: String = row.get(8)?;
                let finished: Option<String> = row.get(9)?;

                let started_at = parse_dt(&started).unwrap_or_default();
                let finished_at = finished.and_then(|f| {
                    chrono::DateTime::parse_from_rfc3339(&f)
                        .ok()
                        .map(|d| d.with_timezone(&Utc))
                });

                return Ok(Some(DeploymentLog {
                    id: Uuid::parse_str(&id_str)?,
                    app_id: Uuid::parse_str(&app_id_str)?,
                    trigger: serde_json::from_str(&trigger)
                        .unwrap_or(crate::models::DeployTrigger::Api),
                    status: serde_json::from_str(&status)
                        .unwrap_or(crate::models::DeployStatus::Running),
                    image,
                    commit: None,
                    old_containers: serde_json::from_str(&old_c).unwrap_or_default(),
                    new_containers: serde_json::from_str(&new_c).unwrap_or_default(),
                    log,
                    started_at,
                    finished_at,
                }));
            }

            Ok(None)
        })
    }

    // ── Services ──────────────────────────────────────────────────────────────

    pub fn create_service(&self, service: &Service) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute(
                "INSERT INTO services (id, name, template, status, volume_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    service.id.to_string(),
                    service.name,
                    serde_json::to_string(&service.template)?,
                    serde_json::to_string(&service.status)?,
                    service.volume,
                    service.created_at.to_rfc3339(),
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_services(&self) -> Result<Vec<Service>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, name, template, status, volume_path, created_at FROM services ORDER BY created_at DESC"
        )?;
            let services = stmt
                .query_map([], Self::row_to_service)?
                .filter_map(|r| match r {
                    Ok(v) => Some(v),
                    Err(e) => {
                        tracing::warn!("Skipping malformed row: {}", e);
                        None
                    }
                })
                .collect();
            Ok(services)
        })
    }

    fn row_to_service(row: &rusqlite::Row) -> rusqlite::Result<Service> {
        let id: String = row.get(0)?;
        let name: String = row.get(1)?;
        let template: String = row.get(2)?;
        let status: String = row.get(3)?;
        let volume: Option<String> = row.get(4)?;
        let created_at: String = row.get(5)?;

        let service = Service {
            id: Uuid::parse_str(&id).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            name,
            template: serde_json::from_str(&template).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            volume,
            status: serde_json::from_str(&status).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            created_at: parse_dt(&created_at).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    format!("unparseable datetime: {}", created_at).into(),
                )
            })?,
        };
        Ok(service)
    }

    pub fn get_service(&self, id: Uuid) -> Result<Option<Service>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id, name, template, status, volume_path, created_at FROM services WHERE id = ?1",
            )?;
            let mut rows = stmt.query(params![id.to_string()])?;
            if let Some(row) = rows.next()? {
                Ok(Some(Self::row_to_service(row)?))
            } else {
                Ok(None)
            }
        })
    }

    pub fn delete_service(&self, id: Uuid) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute(
                "DELETE FROM services WHERE id = ?1",
                params![id.to_string()],
            )?;
            Ok(())
        })
    }

    pub fn update_service_status(&self, id: Uuid, status: AppStatus) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute(
                "UPDATE services SET status = ?1 WHERE id = ?2",
                params![serde_json::to_string(&status)?, id.to_string()],
            )?;
            Ok(())
        })
    }

    // ── TLS Certs ─────────────────────────────────────────────────────────────

    pub fn save_tls_cert(
        &self,
        domain: &str,
        cert_path: &str,
        key_path: &str,
        expires_at: &str,
    ) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute(
            "INSERT INTO tls_certs (domain, cert_path, key_path, expires_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(domain) DO UPDATE SET cert_path=?2, key_path=?3, expires_at=?4, updated_at=?5",
            params![domain, cert_path, key_path, expires_at, Utc::now().to_rfc3339()],
        )?;
            Ok(())
        })
    }

    pub fn list_tls_domains(&self) -> Result<Vec<String>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare("SELECT domain FROM tls_certs")?;
            let domains = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .filter_map(|r| match r {
                    Ok(v) => Some(v),
                    Err(e) => {
                        tracing::warn!("Skipping malformed row: {}", e);
                        None
                    }
                })
                .collect();
            Ok(domains)
        })
    }

    // ── Servers ───────────────────────────────────────────────────────────────

    pub fn add_server(&self, server: &Server) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let canonical = canonical_agent_url(&server.agent_url)?;
        {
            let mut stmt = tx.prepare("SELECT agent_url FROM servers")?;
            let urls = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for url in urls {
                let url = url?;
                if canonical_agent_url(&url).ok().as_ref() == Some(&canonical) {
                    anyhow::bail!("duplicate agent URL");
                }
            }
        }
        tx.execute(
            "INSERT INTO servers (id, name, hostname, agent_url, agent_token, status, last_seen, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                server.id.to_string(),
                server.name,
                server.hostname,
                canonical,
                server.agent_token,
                serde_json::to_string(&server.status)?,
                server.last_seen.map(|d| d.to_rfc3339()),
                server.created_at.to_rfc3339(),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_servers(&self) -> Result<Vec<Server>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, name, hostname, agent_url, agent_token, status, last_seen, created_at FROM servers ORDER BY created_at DESC"
        )?;
            let servers = stmt
                .query_map([], Self::row_to_server)?
                .filter_map(|r| match r {
                    Ok(v) => Some(v),
                    Err(e) => {
                        tracing::warn!("Skipping malformed row: {}", e);
                        None
                    }
                })
                .collect();
            Ok(servers)
        })
    }

    fn row_to_server(row: &rusqlite::Row) -> rusqlite::Result<Server> {
        let id: String = row.get(0)?;
        let name: String = row.get(1)?;
        let hostname: String = row.get(2)?;
        let agent_url: String = row.get(3)?;
        let agent_token: String = row.get(4)?;
        let status: String = row.get(5)?;
        let last_seen: Option<String> = row.get(6)?;
        let created_at: String = row.get(7)?;

        let server = Server {
            id: Uuid::parse_str(&id).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            name,
            hostname,
            agent_url,
            agent_token,
            status: serde_json::from_str(&status).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?,
            last_seen: last_seen.and_then(|d| parse_dt(&d)),
            created_at: parse_dt(&created_at).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    7,
                    rusqlite::types::Type::Text,
                    format!("unparseable datetime: {}", created_at).into(),
                )
            })?,
        };
        Ok(server)
    }

    pub fn get_server(&self, id: Uuid) -> Result<Option<Server>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
                "SELECT id, name, hostname, agent_url, agent_token, status, last_seen, created_at FROM servers WHERE id = ?1"
            )?;
            let mut rows = stmt.query(params![id.to_string()])?;
            if let Some(row) = rows.next()? {
                Ok(Some(Self::row_to_server(row)?))
            } else {
                Ok(None)
            }
        })
    }

    pub fn delete_server(&self, id: Uuid) -> Result<bool> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let bound: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM apps WHERE server_id=?1)",
            [id.to_string()],
            |r| r.get(0),
        )?;
        if bound {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM fleet_recoveries WHERE applied=0 AND (source_id=?1 OR target_id=?1)",
            [id.to_string()],
        )?;
        let deleted = tx.execute("DELETE FROM servers WHERE id=?1", [id.to_string()])?;
        tx.execute(
            "DELETE FROM fleet_status WHERE server_id=?1",
            [id.to_string()],
        )?;
        tx.commit()?;
        Ok(deleted != 0)
    }

    pub fn update_server_status(&self, id: Uuid, status: ServerStatus) -> Result<()> {
        let mut conn = self.pool.get()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        use rusqlite::OptionalExtension;
        let old: Option<String> = tx
            .query_row(
                "SELECT status FROM servers WHERE id=?1",
                [id.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        let status = match (
            status,
            old.and_then(|s| serde_json::from_str::<ServerStatus>(&s).ok()),
        ) {
            (ServerStatus::Offline { .. }, Some(ServerStatus::Offline { since })) => {
                ServerStatus::Offline { since }
            }
            (status, _) => status,
        };
        tx.execute(
            "UPDATE servers SET status=?1, last_seen=CASE WHEN ?2 THEN ?3 ELSE last_seen END WHERE id=?4",
            params![serde_json::to_string(&status)?, matches!(status, ServerStatus::Online { .. }), Utc::now().to_rfc3339(), id.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_server_token(&self, id: Uuid, encrypted_token: &str) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            conn.execute(
                "UPDATE servers SET agent_token = ?1 WHERE id = ?2",
                params![encrypted_token, id.to_string()],
            )?;
            Ok(())
        })
    }

    // ── Server Metrics ────────────────────────────────────────────────────────

    pub fn insert_server_metrics(
        &self,
        server_id: &str,
        record: &crate::models::ServerMetricsRecord,
    ) -> Result<()> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();

            conn.execute(
            "INSERT INTO server_metrics_history (server_id, cpu_percent, memory_used_mb, memory_total_mb, disk_used_gb, disk_total_gb, container_count, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                server_id,
                record.cpu_percent,
                record.memory_used_mb,
                record.memory_total_mb,
                record.disk_used_gb,
                record.disk_total_gb,
                record.container_count,
                record.recorded_at.to_rfc3339()
            ],
        )?;

            // Prune records older than 24h
            conn.execute(
            "DELETE FROM server_metrics_history WHERE server_id = ?1 AND recorded_at < datetime('now', '-1 day')",
            params![server_id],
        )?;

            Ok(())
        })
    }

    pub fn get_metrics_history(
        &self,
        server_id: &str,
    ) -> Result<Vec<crate::models::ServerMetricsRecord>> {
        tokio::task::block_in_place(|| {
            let conn = self.pool.get().unwrap();
            let mut stmt = conn.prepare(
            "SELECT id, cpu_percent, memory_used_mb, memory_total_mb, disk_used_gb, disk_total_gb, container_count, recorded_at
             FROM server_metrics_history WHERE server_id = ?1
             AND cpu_percent BETWEEN 0 AND 100
             AND memory_total_mb > 0 AND memory_used_mb BETWEEN 0 AND memory_total_mb
             AND disk_total_gb > 0 AND disk_total_gb <= 3.4028235e38 AND disk_used_gb BETWEEN 0 AND disk_total_gb
             AND container_count BETWEEN 0 AND 4294967295
             ORDER BY recorded_at DESC LIMIT 60"
        )?;

            let logs = stmt
                .query_map(params![server_id], |row| {
                    let recorded_str: String = row.get(7)?;
                    let recorded_at = parse_dt(&recorded_str).unwrap_or_default();

                    Ok(crate::models::ServerMetricsRecord {
                        id: row.get(0)?,
                        server_id: server_id.to_string(),
                        cpu_percent: row.get(1)?,
                        memory_used_mb: row.get(2)?,
                        memory_total_mb: row.get(3)?,
                        disk_used_gb: row.get(4)?,
                        disk_total_gb: row.get(5)?,
                        container_count: row.get(6)?,
                        recorded_at,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;

            // We fetched DESC so the latest is first, but charts usually want ascending order (oldest -> newest).
            // Let's reverse it.
            let mut logs = logs;
            logs.reverse();

            Ok(logs)
        })
    }
}

// ── Deployment receipts ──────────────────────────────────────────────────────

impl StateStore {
    /// Persist a receipt. Append-only: receipts are never updated in place.
    ///
    /// `INSERT OR IGNORE` rather than `OR REPLACE` deliberately — a receipt that
    /// could be overwritten is not evidence of anything.
    pub fn save_receipt(&self, receipt: &DeploymentReceipt) -> Result<()> {
        let conn = self.pool.get()?;
        conn.execute(
            "INSERT OR IGNORE INTO deployment_receipts
             (id, app_id, app_name, domain, commit_sha, source, image_digest, image_ref,
              trigger, previous_image_digest, deployed_at, signature, signing_key_id, remote, compose)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                receipt.id.to_string(),
                receipt.app_id.to_string(),
                receipt.app_name,
                receipt.domain,
                receipt.commit,
                receipt.source,
                receipt.image_digest,
                receipt.image_ref,
                serde_json::to_string(&receipt.trigger)?,
                receipt.previous_image_digest,
                receipt.deployed_at.to_rfc3339(),
                receipt.signature,
                receipt.signing_key_id,
                receipt
                    .remote
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                receipt.compose.as_ref().map(serde_json::to_string).transpose()?,
            ],
        )?;
        Ok(())
    }

    /// Receipts for one app, newest first.
    pub fn list_receipts(&self, app_id: Uuid, limit: u32) -> Result<Vec<DeploymentReceipt>> {
        self.query_receipts(app_id, None, limit)
    }

    pub fn get_receipt(&self, app_id: Uuid, receipt_id: Uuid) -> Result<Option<DeploymentReceipt>> {
        Ok(self
            .query_receipts(app_id, Some(receipt_id), 1)?
            .into_iter()
            .next())
    }

    fn query_receipts(
        &self,
        app_id: Uuid,
        receipt_id: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<DeploymentReceipt>> {
        let conn = self.pool.get()?;
        let mut stmt = conn.prepare(
            "SELECT id, app_id, app_name, domain, commit_sha, source, image_digest, image_ref,
                    trigger, previous_image_digest, deployed_at, signature, signing_key_id, remote, compose
             FROM deployment_receipts WHERE app_id = ?1 AND (?3 IS NULL OR id = ?3)
             ORDER BY deployed_at DESC LIMIT ?2",
        )?;

        let rows = stmt.query_map(
            params![
                app_id.to_string(),
                limit,
                receipt_id.map(|id| id.to_string())
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, Option<String>>(13)?,
                    row.get::<_, Option<String>>(14)?,
                ))
            },
        )?;

        let mut out = Vec::new();
        for row in rows {
            let r = match row {
                Ok(r) => r,
                Err(e) => {
                    warn!("Skipping malformed receipt row: {e}");
                    continue;
                }
            };
            let Ok(id) = Uuid::parse_str(&r.0) else {
                continue;
            };
            let Ok(app_id) = Uuid::parse_str(&r.1) else {
                continue;
            };
            let Ok(trigger) = serde_json::from_str(&r.8) else {
                continue;
            };
            let Some(deployed_at) = parse_dt(&r.10) else {
                continue;
            };

            out.push(DeploymentReceipt {
                id,
                app_id,
                app_name: r.2,
                domain: r.3,
                commit: r.4,
                source: r.5,
                image_digest: r.6,
                image_ref: r.7,
                trigger,
                previous_image_digest: r.9,
                deployed_at,
                signature: r.11,
                signing_key_id: r.12,
                remote: r.13.as_deref().map(serde_json::from_str).transpose()?,
                compose: r.14.as_deref().map(serde_json::from_str).transpose()?,
            });
        }
        Ok(out)
    }

    /// The digest currently recorded as deployed for an app, if any.
    ///
    /// Used to chain each receipt to the one it replaced, so the sequence of
    /// what ran can be walked backwards.
    pub fn latest_receipt_digest(&self, app_id: Uuid) -> Result<Option<String>> {
        Ok(self
            .list_receipts(app_id, 1)?
            .into_iter()
            .next()
            .and_then(|r| r.image_digest))
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_dt, StateStore};
    use crate::models::{App, AppSource, AppStatus, BuildConfig, VolumeMount};
    use crate::schema::MIGRATIONS;
    use chrono::Utc;
    use uuid::Uuid;

    #[cfg(unix)]
    #[test]
    fn database_is_private_before_migrations_and_preserves_existing_bytes() {
        use std::{
            fs,
            os::unix::fs::{symlink, PermissionsExt},
        };

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("kaien.db");
        let mode = || db.metadata().unwrap().permissions().mode() & 0o777;
        super::prepare_database(&db).unwrap();
        assert_eq!(mode(), 0o600);
        assert_eq!(db.metadata().unwrap().len(), 0);
        let store = StateStore::open(&db).unwrap();
        store
            .pool
            .get()
            .unwrap()
            .execute_batch("CREATE TABLE probe (x TEXT); INSERT INTO probe VALUES ('kept');")
            .unwrap();
        drop(store);
        fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
        let store = StateStore::open(&db).unwrap();
        assert_eq!(mode(), 0o600);
        let value: String = store
            .pool
            .get()
            .unwrap()
            .query_row("SELECT x FROM probe", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "kept");

        let link = dir.path().join("linked.db");
        symlink(&db, &link).unwrap();
        assert!(StateStore::open(&link).is_err());
    }

    fn sample_app() -> App {
        App {
            id: Uuid::new_v4(),
            server_id: None,
            name: "vol-test".into(),
            domain: "vol-test.example.test".into(),
            source: AppSource::Image {
                registry: None,
                image: "nginx".into(),
                tag: "latest".into(),
            },
            build: BuildConfig::default(),
            port: 8080,
            replicas: 1,
            health_check: None,
            auto_deploy: true,
            volumes: vec![],
            memory_limit_mb: None,
            deploy_token: "test-token".into(),
            status: AppStatus::Idle,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_deployed_at: None,
        }
    }

    #[test]
    fn project_snapshots_survive_promotion_and_cascade_on_delete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.db");
        let store = StateStore::open(&path).unwrap();
        let mut app = sample_app();
        app.health_check = Some(crate::HealthCheck {
            path: "/ready".into(),
            interval_secs: 5,
            timeout_secs: 2,
            retries: 3,
        });
        let mut revision = crate::project::ProjectRevision {
            previous: None,
            provenance: "first".into(),
            commit: None,
            encrypted: [("TOKEN".into(), "ciphertext-one".into())].into(),
            bindings: Default::default(),
        };
        store.register_project(&app, Some(&revision)).unwrap();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        store.promote_project(&app, &revision, first).unwrap();
        app.port = 9000;
        app.health_check = None;
        revision.provenance = "second".into();
        revision
            .encrypted
            .insert("TOKEN".into(), "ciphertext-two".into());
        store.promote_project(&app, &revision, second).unwrap();
        drop(store);
        let store = StateStore::open(&path).unwrap();
        let snapshot = store.project_snapshot(app.id, first).unwrap().unwrap();
        assert_eq!(snapshot.encrypted["TOKEN"], "ciphertext-one");
        assert_eq!(snapshot.port, 8080);
        assert_eq!(snapshot.health_check.unwrap().path, "/ready");
        assert_eq!(snapshot.provenance, "first");
        let snapshot = store.project_snapshot(app.id, second).unwrap().unwrap();
        assert_eq!(snapshot.encrypted["TOKEN"], "ciphertext-two");
        assert_eq!(snapshot.port, 9000);
        assert!(snapshot.health_check.is_none());
        assert!(store.project_source(app.id, first).unwrap().is_none());
        assert_eq!(
            store.project_source(app.id, second).unwrap().as_deref(),
            Some("second")
        );
        store
            .pool
            .get()
            .unwrap()
            .execute("DELETE FROM apps WHERE id=?1", [app.id.to_string()])
            .unwrap();
        assert!(store.project_snapshot(app.id, first).unwrap().is_none());
        assert!(store.project_snapshot(app.id, second).unwrap().is_none());
    }

    #[test]
    fn project_promotion_waits_for_an_unrelated_writer() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("kaien.db")).unwrap();
        let app = sample_app();
        let revision = crate::project::ProjectRevision {
            previous: None,
            provenance: "project:test".into(),
            commit: None,
            encrypted: Default::default(),
            bindings: Default::default(),
        };
        store.register_project(&app, Some(&revision)).unwrap();
        let operation = Uuid::new_v4();
        let mut other = store.pool.get().unwrap();
        let writer = other
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        std::thread::scope(|scope| {
            let pending = scope.spawn(|| store.promote_project(&app, &revision, operation));
            std::thread::sleep(std::time::Duration::from_millis(100));
            writer.commit().unwrap();
            pending.join().unwrap().unwrap();
        });
        assert_eq!(
            store.project_source(app.id, operation).unwrap().as_deref(),
            Some("project:test")
        );
    }

    /// Volumes must write and read back exactly as given, including which
    /// entries are read-only and which are not.
    #[test]
    fn volumes_round_trip_through_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("kaien.db")).unwrap();

        let mut app = sample_app();
        app.volumes = vec![
            VolumeMount::new("/srv/kaien/artifacts/current", "/app/bin", true).unwrap(),
            VolumeMount::new("/srv/kaien/scratch", "/scratch", false).unwrap(),
        ];

        store.create_app(&app).unwrap();
        let read_back = store.get_app(app.id).unwrap().expect("app must exist");

        assert_eq!(read_back.volumes, app.volumes);
    }

    /// The cap is set by a plain SQL UPDATE (there is no API for it), so
    /// that is the path under test: a new app reads back uncapped, and the
    /// value an operator writes by hand is what the store returns.
    #[test]
    fn memory_limit_defaults_to_none_and_reads_back_an_sql_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.db");
        let store = StateStore::open(&path).unwrap();

        let app = sample_app();
        store.create_app(&app).unwrap();
        assert_eq!(
            store.get_app(app.id).unwrap().unwrap().memory_limit_mb,
            None
        );

        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE apps SET memory_limit_mb = 4096 WHERE name = ?1",
                [&app.name],
            )
            .unwrap();
        assert_eq!(
            store.get_app(app.id).unwrap().unwrap().memory_limit_mb,
            Some(4096)
        );
    }

    /// `update_app_volumes` on an app created with no volumes must apply the
    /// given list, and must not touch any other field (routing, status,
    /// deploy token, ...).
    #[test]
    fn update_app_volumes_applies_volumes_to_an_existing_app() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("kaien.db")).unwrap();

        let app = sample_app();
        store.create_app(&app).unwrap();

        let volumes = vec![
            VolumeMount::new("/srv/kaien/artifacts/current", "/app/bin", true).unwrap(),
            VolumeMount::new("/srv/kaien/scratch", "/scratch", false).unwrap(),
        ];
        let changed = store.update_app_volumes(app.id, &volumes).unwrap();
        assert!(changed);

        let read_back = store.get_app(app.id).unwrap().expect("app must exist");
        assert_eq!(read_back.volumes, volumes);
        assert_eq!(read_back.domain, app.domain);
        assert_eq!(read_back.port, app.port);
        assert_eq!(read_back.deploy_token, app.deploy_token);
        assert_eq!(read_back.status, app.status);
    }

    /// Calling `update_app_volumes` with an explicit empty slice must clear
    /// an app's existing volumes -- this is what distinguishes "the caller
    /// said clear them" from "the caller said nothing", which is decided
    /// one layer up (whether to call this at all), not inside this method.
    #[test]
    fn update_app_volumes_with_empty_slice_clears_existing_volumes() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("kaien.db")).unwrap();

        let mut app = sample_app();
        app.volumes = vec![VolumeMount::new("/srv/kaien/scratch", "/scratch", false).unwrap()];
        store.create_app(&app).unwrap();

        let changed = store.update_app_volumes(app.id, &[]).unwrap();
        assert!(changed);

        let read_back = store.get_app(app.id).unwrap().expect("app must exist");
        assert!(read_back.volumes.is_empty());
    }

    /// `update_app_volumes` against a nonexistent app id must report no row
    /// changed rather than erroring or silently succeeding.
    #[test]
    fn update_app_volumes_on_missing_app_reports_no_change() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("kaien.db")).unwrap();

        let changed = store.update_app_volumes(Uuid::new_v4(), &[]).unwrap();
        assert!(!changed);
    }

    /// An app created with no volumes must read back with an empty list, not
    /// `null` or a deserialization error.
    #[test]
    fn an_app_with_no_volumes_round_trips_to_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::open(dir.path().join("kaien.db")).unwrap();

        let app = sample_app();
        store.create_app(&app).unwrap();
        let read_back = store.get_app(app.id).unwrap().expect("app must exist");

        assert!(read_back.volumes.is_empty());
    }

    /// Property 1: a database holding a real app row written before volume
    /// support existed must migrate cleanly, and that row must read back
    /// with an empty volume list and every other field exactly as it was
    /// written -- nothing about deploying that app changes just because the
    /// column now exists.
    #[test]
    fn an_app_from_before_volume_support_reads_back_unchanged_with_empty_volumes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.db");
        let app_id = Uuid::new_v4();

        {
            // Build the database at exactly the pre-migration-007 schema:
            // apply migrations 1..=6 and record them as already applied --
            // the state a real, already-running kaien install is in.
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[..6].join("\n").as_str())
                .unwrap();
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS schema_migrations (
                    version    INTEGER PRIMARY KEY,
                    applied_at TEXT NOT NULL
                );",
            )
            .unwrap();
            for v in 1..=6i64 {
                conn.execute(
                    "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
                    [v],
                )
                .unwrap();
            }

            // Insert a row using exactly the pre-007 column set -- the
            // `volumes` column does not exist yet at this point.
            conn.execute(
                "INSERT INTO apps (id, server_id, name, domain, source, build, port, replicas, auto_deploy, health_check, status, deploy_token, created_at, updated_at)
                 VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, ?9, ?10, ?11, ?11)",
                rusqlite::params![
                    app_id.to_string(),
                    "legacy-app",
                    "legacy.example.test",
                    r#"{"type":"Image","registry":null,"image":"nginx","tag":"latest"}"#,
                    r#"{"dockerfile":null,"build_args":[],"build_target":null}"#,
                    8080i64,
                    1i64,
                    1i64,
                    r#"{"state":"Idle"}"#,
                    "legacy-token",
                    "2026-01-01T00:00:00Z",
                ],
            )
            .unwrap();
        }

        // Reopening runs every pending migration, including 007.
        let store = StateStore::open(&path).unwrap();
        let app = store
            .get_app(app_id)
            .unwrap()
            .expect("legacy app must still be readable");

        assert!(
            app.volumes.is_empty(),
            "a pre-migration row must read back with no volumes"
        );
        assert_eq!(app.name, "legacy-app");
        assert_eq!(app.domain, "legacy.example.test");
        assert_eq!(app.port, 8080);
        assert_eq!(app.deploy_token, "legacy-token");
        assert_eq!(app.status, AppStatus::Idle);
    }

    /// Property 2: re-running migrations against an already-migrated
    /// database must be a no-op, not an error -- `run_migrations` runs on
    /// every startup, so this is the ordinary case, not an edge case.
    #[test]
    fn running_migrations_twice_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.db");

        let store = StateStore::open(&path).unwrap();
        let app = sample_app();
        store.create_app(&app).unwrap();

        // Reopening re-runs `run_migrations` against an already-migrated
        // database. If migration 007's guard failed to skip it, this would
        // panic on "duplicate column name: volumes" instead of succeeding.
        let store2 = StateStore::open(&path).unwrap();
        let read_back = store2
            .get_app(app.id)
            .unwrap()
            .expect("app must survive a second open");

        assert_eq!(read_back.name, app.name);
        assert_eq!(read_back.volumes, app.volumes);
    }

    /// RFC 3339 with Z suffix — the format Kaien writes.
    #[test]
    fn parse_dt_accepts_rfc3339_z() {
        let dt = parse_dt("2026-05-13T09:51:10Z");
        assert!(dt.is_some(), "should parse RFC 3339 with Z suffix");
        assert_eq!(dt.unwrap().to_rfc3339(), "2026-05-13T09:51:10+00:00");
    }

    /// RFC 3339 with explicit +00:00 offset.
    #[test]
    fn parse_dt_accepts_rfc3339_offset() {
        let dt = parse_dt("2026-05-12T08:00:00+00:00");
        assert!(dt.is_some(), "should parse RFC 3339 with +00:00 offset");
    }

    /// SQLite's default `datetime()` format — the root cause of the bug.
    #[test]
    fn parse_dt_accepts_sqlite_native_format() {
        let dt = parse_dt("2026-05-13 09:51:10");
        assert!(
            dt.is_some(),
            "must accept SQLite native format or routes will be silently dropped on startup"
        );
        assert_eq!(dt.unwrap().to_rfc3339(), "2026-05-13T09:51:10+00:00");
    }

    /// Garbage input must return None, not panic.
    #[test]
    fn parse_dt_rejects_garbage() {
        assert!(parse_dt("not-a-date").is_none());
        assert!(parse_dt("").is_none());
        assert!(parse_dt("13/05/2026").is_none());
    }
}
