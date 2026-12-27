use anyhow::Result;
use rusqlite::Connection;

pub const MIGRATIONS: &[&str] = &[
    // Migration 001
    r#"
CREATE TABLE IF NOT EXISTS apps (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    domain          TEXT NOT NULL UNIQUE,
    source          TEXT NOT NULL,
    build           TEXT NOT NULL,
    port            INTEGER NOT NULL DEFAULT 3000,
    replicas        INTEGER NOT NULL DEFAULT 1,
    auto_deploy     INTEGER NOT NULL DEFAULT 0,
    health_check    TEXT,
    status          TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    last_deployed_at TEXT
);

CREATE TABLE IF NOT EXISTS env_vars (
    id          TEXT PRIMARY KEY,
    app_id      TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
    key         TEXT NOT NULL,
    value       TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    UNIQUE(app_id, key)
);

CREATE TABLE IF NOT EXISTS deployments (
    id              TEXT PRIMARY KEY,
    app_id          TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
    trigger         TEXT NOT NULL,
    status          TEXT NOT NULL,
    image           TEXT NOT NULL,
    old_containers  TEXT NOT NULL DEFAULT '[]',
    new_containers  TEXT NOT NULL DEFAULT '[]',
    log             TEXT NOT NULL DEFAULT '',
    started_at      TEXT NOT NULL,
    finished_at     TEXT
);

CREATE TABLE IF NOT EXISTS services (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    template    TEXT NOT NULL,
    status      TEXT NOT NULL,
    volume_path TEXT,
    created_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS service_env_vars (
    id          TEXT PRIMARY KEY,
    service_id  TEXT NOT NULL REFERENCES services(id) ON DELETE CASCADE,
    key         TEXT NOT NULL,
    value       TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    UNIQUE(service_id, key)
);

CREATE TABLE IF NOT EXISTS tls_certs (
    domain      TEXT PRIMARY KEY,
    cert_path   TEXT NOT NULL,
    key_path    TEXT NOT NULL,
    expires_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS schema_migrations (
    version     INTEGER PRIMARY KEY,
    applied_at  TEXT NOT NULL
);
    "#,
    // Migration 002 — add deploy_token for existing databases
    r#"
    ALTER TABLE apps ADD COLUMN deploy_token TEXT NOT NULL DEFAULT '';
    "#,
    // Migration 003 — multi-server support
    r#"
    CREATE TABLE IF NOT EXISTS servers (
        id          TEXT PRIMARY KEY,
        name        TEXT NOT NULL UNIQUE,
        hostname    TEXT NOT NULL,
        agent_url   TEXT NOT NULL,
        agent_token TEXT NOT NULL,
        status      TEXT NOT NULL DEFAULT 'unknown',
        last_seen   TEXT,
        created_at  TEXT NOT NULL
    );

    ALTER TABLE apps ADD COLUMN server_id TEXT REFERENCES servers(id);
    "#,
    // Migration 004 — server metrics and deployment rollback state
    r#"
    CREATE TABLE IF NOT EXISTS server_metrics_history (
        id              INTEGER PRIMARY KEY AUTOINCREMENT,
        server_id       TEXT NOT NULL,
        cpu_percent     REAL NOT NULL,
        memory_used_mb  REAL NOT NULL,
        memory_total_mb REAL NOT NULL,
        disk_used_gb    REAL NOT NULL,
        disk_total_gb   REAL NOT NULL,
        container_count INTEGER NOT NULL,
        recorded_at     TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_server_metrics_recorded_at ON server_metrics_history(recorded_at);
    CREATE INDEX IF NOT EXISTS idx_server_metrics_server_time ON server_metrics_history(server_id, recorded_at);

    ALTER TABLE deployments ADD COLUMN is_current INTEGER NOT NULL DEFAULT 0;
    "#,
    // Migration 005 — deployment receipts
    //
    // Note the resolved commit is deliberately *not* added to `deployments`.
    // That table is a mutable operational log; the durable home for provenance
    // is the receipt, which is immutable and signed. Keeping one authoritative
    // location avoids the two drifting.
    r#"
    -- Signed, immutable statements about what was deployed. Separate from
    -- `deployments`, which is a mutable operational log; a receipt must not
    -- change after issue, because its value is that a third party can check it.
    CREATE TABLE IF NOT EXISTS deployment_receipts (
        id                    TEXT PRIMARY KEY,
        app_id                TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        app_name              TEXT NOT NULL,
        domain                TEXT NOT NULL,
        commit_sha            TEXT,
        source                TEXT,
        image_digest          TEXT,
        image_ref             TEXT NOT NULL,
        trigger               TEXT NOT NULL,
        previous_image_digest TEXT,
        deployed_at           TEXT NOT NULL,
        signature             TEXT,
        signing_key_id        TEXT
    );
    CREATE INDEX IF NOT EXISTS idx_receipts_app_time
        ON deployment_receipts(app_id, deployed_at DESC);
    "#,
    // Migration 006 — repair apps.status rows written under the old Stopped shape
    //
    // AppStatus::Stopped used to carry the same fields as Running
    // (container_ids/since/health); it was simplified to `{ at }`. Rows
    // written under the old shape fail to deserialize with "missing field
    // `at`" and are silently dropped from `list_apps()` — the app becomes
    // invisible everywhere in kaien, not just in one log line. `since` is the
    // best record of when the app actually stopped, so it becomes `at`;
    // `container_ids`/`health` are dropped because a stopped app's containers
    // are already gone and the fields have nowhere to go in the new shape.
    r#"
    UPDATE apps
    SET status = json_object(
        'state', 'Stopped',
        'at', COALESCE(json_extract(status, '$.since'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
    )
    WHERE json_extract(status, '$.state') = 'Stopped'
      AND json_extract(status, '$.at') IS NULL;
    "#,
    // Migration 007 — add volumes for bind-mount support
    //
    // Additive only, default '[]'. A row written before this column existed
    // has no opinion about volumes, and '[]' is exactly that: no mounts,
    // same container as always. Nothing here touches existing rows' data,
    // so there is nothing to backfill and nothing that can change what an
    // existing app deploys as.
    r#"
    ALTER TABLE apps ADD COLUMN volumes TEXT NOT NULL DEFAULT '[]';
    "#,
    // Migration 008 — per-app container memory cap
    //
    // Additive, NULL = no cap, which is exactly what every existing app
    // runs with today, so no row's container changes until someone sets it.
    // Set with a plain `UPDATE apps SET memory_limit_mb = N WHERE name = ..`
    // (the value is plaintext, unlike env_vars) and takes effect on the
    // app's next deploy.
    r#"
    ALTER TABLE apps ADD COLUMN memory_limit_mb INTEGER;
    "#,
    // Migration 009 - registration alone never creates a runtime or a binding.
    r#"
    CREATE TABLE IF NOT EXISTS managed_services (
        service_id TEXT PRIMARY KEY REFERENCES services(id) ON DELETE RESTRICT,
        credential TEXT NOT NULL,
        initialized INTEGER NOT NULL DEFAULT 0,
        restoring INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE IF NOT EXISTS service_bindings (
        service_id TEXT NOT NULL REFERENCES managed_services(service_id) ON DELETE RESTRICT,
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE RESTRICT,
        key TEXT NOT NULL,
        PRIMARY KEY(service_id, app_id),
        UNIQUE(app_id, key)
    );
    CREATE TABLE IF NOT EXISTS service_backups (
        id TEXT PRIMARY KEY,
        service_id TEXT NOT NULL REFERENCES managed_services(service_id) ON DELETE RESTRICT,
        created_at TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS service_backup_time ON service_backups(service_id, created_at);
    CREATE TRIGGER IF NOT EXISTS protect_service_registration BEFORE DELETE ON services
    WHEN EXISTS(SELECT 1 FROM managed_services WHERE service_id=OLD.id)
    BEGIN SELECT RAISE(ABORT, 'managed service has retained data'); END;
    CREATE TRIGGER IF NOT EXISTS protect_bound_app BEFORE DELETE ON apps
    WHEN EXISTS(SELECT 1 FROM service_bindings WHERE app_id=OLD.id)
    BEGIN SELECT RAISE(ABORT, 'detach managed services first'); END;
    CREATE TRIGGER IF NOT EXISTS protect_binding_key BEFORE INSERT ON env_vars
    WHEN EXISTS(SELECT 1 FROM service_bindings WHERE app_id=NEW.app_id AND key=NEW.key)
    BEGIN SELECT RAISE(ABORT, 'environment key belongs to a managed service'); END;
    CREATE TRIGGER IF NOT EXISTS protect_custom_key BEFORE INSERT ON service_bindings
    WHEN EXISTS(SELECT 1 FROM env_vars WHERE app_id=NEW.app_id AND key=NEW.key)
    BEGIN SELECT RAISE(ABORT, 'environment key already configured'); END;
    "#,
    // Migration 010 - agent public keys are operator pins, never self-asserted.
    r#"
    ALTER TABLE deployment_receipts ADD COLUMN remote TEXT;
    ALTER TABLE servers ADD COLUMN signing_key_id TEXT;
    "#,
    // Migration 011 - only explicit project registrations can be reconciled.
    r#"
    CREATE TABLE projects (
        app_id TEXT PRIMARY KEY REFERENCES apps(id) ON DELETE CASCADE,
        env_keys TEXT NOT NULL,
        deployment TEXT,
        provenance TEXT
    );
    "#,
    // Migration 012 - publication files outlive apps. Never cascade their
    // integrity records on deletion. A backup can seed this on older databases.
    r#"
    CREATE TABLE IF NOT EXISTS publication_files (
        relative_path TEXT PRIMARY KEY NOT NULL,
        digest TEXT NOT NULL
    );
    "#,
    // Migration 013 - immutable job specifications and observed run state.
    r#"
    CREATE TABLE IF NOT EXISTS job_runs (
        id TEXT PRIMARY KEY,
        spec TEXT NOT NULL,
        status TEXT NOT NULL,
        created_at TEXT NOT NULL,
        started_at TEXT,
        finished_at TEXT,
        container_id TEXT,
        exit_code INTEGER,
        message TEXT,
        logs TEXT NOT NULL DEFAULT ''
    );
    CREATE INDEX IF NOT EXISTS job_runs_created ON job_runs(created_at DESC, id DESC);
    CREATE INDEX IF NOT EXISTS job_runs_active ON job_runs(status, created_at);
    "#,
    // Migration 014 - per-job encrypted secrets and immutable run snapshots.
    include_str!("job_permissions.sql"),
    // Migration 015 - durable schedule occurrences and retries.
    include_str!("job_schedules.sql"),
    // Migration 016 - persistent worker desired state and attempt identities.
    include_str!("job_workers.sql"),
    "CREATE TABLE IF NOT EXISTS fleet_status (server_id TEXT PRIMARY KEY, status TEXT NOT NULL);",
    r#"
    CREATE TABLE IF NOT EXISTS server_maintenance (
        server_id TEXT PRIMARY KEY REFERENCES servers(id) ON DELETE CASCADE
    );
    CREATE TABLE IF NOT EXISTS fleet_recoveries (
        id TEXT PRIMARY KEY,
        app_id TEXT NOT NULL,
        source_id TEXT NOT NULL,
        target_id TEXT NOT NULL,
        plan TEXT NOT NULL,
        snapshot TEXT NOT NULL,
        applied INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS idx_fleet_recoveries_app ON fleet_recoveries(app_id, applied);
    "#,
    // Migration 019 - signed full-service Compose observations.
    "ALTER TABLE deployment_receipts ADD COLUMN compose TEXT;",
    // Migration 020 - encrypted settings for each promoted project revision.
    r#"
    CREATE TABLE IF NOT EXISTS project_snapshots (
        app_id TEXT NOT NULL REFERENCES apps(id) ON DELETE CASCADE,
        deployment TEXT NOT NULL,
        encrypted TEXT NOT NULL,
        port INTEGER NOT NULL,
        health_check TEXT,
        provenance TEXT NOT NULL,
        PRIMARY KEY(app_id, deployment)
    );
    "#,
    // Last independently verified remote job observation, in controller time.
    r#"
    ALTER TABLE job_runs ADD COLUMN last_observed_at TEXT;
    CREATE TABLE agent_job_bindings (
        run_id TEXT PRIMARY KEY REFERENCES job_runs(id),
        server_id TEXT NOT NULL,
        worker_id TEXT,
        generation INTEGER,
        attempt INTEGER,
        UNIQUE(worker_id,generation,attempt)
    );
    "#,
    // Preserve the most recent signed reply for independent operator inspection.
    "ALTER TABLE job_runs ADD COLUMN last_observation TEXT;",
];

/// Run all pending migrations. Idempotent — safe to call on every startup.
pub fn run_migrations(conn: &Connection) -> Result<()> {
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;

    // Create migration tracking table first
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version    INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )?;

    for (i, migration) in MIGRATIONS.iter().enumerate() {
        let version = (i + 1) as i64;
        let already_applied: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM schema_migrations WHERE version = ?1",
            [version],
            |row| row.get(0),
        )?;

        if !already_applied {
            conn.execute_batch(migration)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
                [version],
            )?;
            tracing::info!("Applied migration {}", version);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AppStatus;

    fn insert_app(conn: &Connection, id: &str, status: &str) {
        conn.execute(
            "INSERT INTO apps (id, name, domain, source, build, status, created_at, updated_at)
             VALUES (?1, ?1, ?1, '{}', '{}', ?2, datetime('now'), datetime('now'))",
            rusqlite::params![id, status],
        )
        .unwrap();
    }

    fn status_of(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT status FROM apps WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .unwrap()
    }

    /// The exact shape found in production: a `Stopped` row written before
    /// that variant was simplified to `{ at }`, still carrying the fields
    /// `Running` uses. Before migration 006 this failed to deserialize with
    /// "missing field `at`" and the app vanished from `list_apps()` silently.
    #[test]
    fn an_old_shape_stopped_row_is_repaired_and_becomes_deserializable() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[..5].join("\n").as_str())
            .unwrap();
        insert_app(
            &conn,
            "legacy",
            r#"{"state":"Stopped","container_ids":["c1"],"since":"2026-08-17T09:41:35Z","health":"Healthy"}"#,
        );

        conn.execute_batch(MIGRATIONS[5]).unwrap();

        let status = status_of(&conn, "legacy");
        let parsed: AppStatus = serde_json::from_str(&status)
            .unwrap_or_else(|e| panic!("still fails to deserialize: {e}\nstatus was: {status}"));
        match parsed {
            AppStatus::Stopped { at } => {
                assert_eq!(at.to_rfc3339(), "2026-08-17T09:41:35+00:00");
            }
            other => panic!("expected Stopped, got {other:?}"),
        }
    }

    /// A `Stopped` row with no `since` to fall back on still ends up
    /// deserializable — a timestamp of "now" is a better outcome than an app
    /// permanently missing from every list.
    #[test]
    fn a_stopped_row_with_no_since_falls_back_to_now_rather_than_staying_broken() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[..5].join("\n").as_str())
            .unwrap();
        insert_app(&conn, "no-since", r#"{"state":"Stopped"}"#);

        conn.execute_batch(MIGRATIONS[5]).unwrap();

        let status = status_of(&conn, "no-since");
        serde_json::from_str::<AppStatus>(&status)
            .unwrap_or_else(|e| panic!("still fails to deserialize: {e}\nstatus was: {status}"));
    }

    /// Rows that already match the current shape, or aren't Stopped at all,
    /// must be left exactly as they are.
    #[test]
    fn already_valid_rows_are_untouched() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[..5].join("\n").as_str())
            .unwrap();
        insert_app(&conn, "idle", r#"{"state":"Idle"}"#);
        insert_app(
            &conn,
            "already-fixed",
            r#"{"state":"Stopped","at":"2026-01-01T00:00:00Z"}"#,
        );
        insert_app(
            &conn,
            "running",
            r#"{"state":"Running","container_ids":["c1"],"since":"2026-01-01T00:00:00Z","health":"Healthy"}"#,
        );

        conn.execute_batch(MIGRATIONS[5]).unwrap();

        assert_eq!(status_of(&conn, "idle"), r#"{"state":"Idle"}"#);
        assert_eq!(
            status_of(&conn, "already-fixed"),
            r#"{"state":"Stopped","at":"2026-01-01T00:00:00Z"}"#
        );
        assert!(status_of(&conn, "running").contains("container_ids"));
    }

    /// The migration must actually run as part of the normal startup path,
    /// end to end, not just when invoked directly in a test.
    #[test]
    fn the_repair_runs_as_part_of_run_migrations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MIGRATIONS[..5].join("\n").as_str())
            .unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version    INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .unwrap();
        for v in 1..=5i64 {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
                [v],
            )
            .unwrap();
        }
        insert_app(
            &conn,
            "legacy",
            r#"{"state":"Stopped","since":"2026-08-17T09:41:35Z"}"#,
        );

        run_migrations(&conn).unwrap();

        serde_json::from_str::<AppStatus>(&status_of(&conn, "legacy")).unwrap();
    }
}
