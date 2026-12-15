//! Exercise the pre-service controller schema, including an intermediate
//! schema with service tables but no agent signing key column.
use kaien_state::schema::{run_migrations, MIGRATIONS};
use rusqlite::Connection;

#[test]
fn old_registrations_survive_without_provisioning_or_trusting_a_key() {
    for version in [8, 9] {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL)",
        )
        .unwrap();
        for (i, sql) in MIGRATIONS.iter().take(version).enumerate() {
            conn.execute_batch(sql).unwrap();
            conn.execute(
                "INSERT INTO schema_migrations VALUES(?,datetime('now'))",
                [i as i64 + 1],
            )
            .unwrap();
        }
        conn.execute_batch(r#"
            INSERT INTO services(id,name,template,status,volume_path,created_at)
            VALUES('old-cache','cache','{"type":"Redis","version":"7"}','{"state":"Idle"}','retained',datetime('now'));
            INSERT INTO servers(id,name,hostname,agent_url,agent_token,created_at)
            VALUES('old-node','example','node.test','https://node.test','fixture',datetime('now'));
        "#).unwrap();
        run_migrations(&conn).unwrap();
        run_migrations(&conn).unwrap();
        let counts:(i64,i64,i64)=conn.query_row(
            "SELECT (SELECT COUNT(*) FROM managed_services),
                    (SELECT COUNT(*) FROM servers WHERE id='old-node' AND signing_key_id IS NULL),
                    (SELECT COUNT(*) FROM services WHERE id='old-cache' AND volume_path='retained'
                         AND json_extract(template,'$.type')='Redis' AND json_extract(status,'$.state')='Idle')",
            [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))
        ).unwrap();
        assert_eq!(counts, (0, 1, 1));
    }
}
