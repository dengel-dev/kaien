use anyhow::Result;
use chrono::Utc;
use clap::Parser;
use kaien_state::crypto::{decode_encryption_key, encrypt};
use kaien_state::models::{
    App, AppSource, AppStatus, BuildConfig, EncryptedEnvVar, KaienConfig, Service, ServiceTemplate,
};
use kaien_state::store::StateStore;
use rand::Rng;
use std::path::PathBuf;
use std::str::FromStr;
use tokio_postgres::{NoTls, Row};
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(author, version, about = "Dokploy to Kaien config migrator")]
struct Args {
    /// Postgres URL to the Dokploy database
    #[arg(
        long,
        default_value = "postgres://postgres:password@localhost:5432/dokploy"
    )]
    db_url: String,

    /// Path to kaien config file
    #[arg(long, default_value = "kaien.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .compact()
        .init();

    let args = Args::parse();

    // Setup Kaien Store
    tracing::info!("Loading Kaien config from {:?}", args.config);
    let content = std::fs::read_to_string(&args.config).unwrap_or_default();
    let config: KaienConfig = match toml::from_str(&content) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("TOML Parse Error: {}", e);
            KaienConfig::default()
        }
    };

    let enc_key = decode_encryption_key(&config.encryption_key).unwrap_or([0u8; 32]);

    let store = StateStore::open(config.data_dir.join("kaien.db"))?;

    // Connect to PG
    tracing::info!(
        "Connecting to Dokploy Postgres database at {}...",
        args.db_url
    );
    let (client, connection) = tokio_postgres::connect(&args.db_url, NoTls).await?;

    tokio::spawn(async move {
        if let Err(e) = connection.await {
            tracing::error!("connection error: {}", e);
        }
    });

    tracing::info!("Connected! Beginning extraction...");

    // 1. Applications
    migrate_applications(&client, &store, &enc_key).await?;

    // 2. Compose Projects
    migrate_compose(&client, &store, &enc_key).await?;

    // 3. Services
    migrate_services(&client, &store).await?;

    tracing::info!("Migration completed successfully!");
    Ok(())
}

fn generate_token() -> String {
    let bytes: [u8; 16] = rand::thread_rng().gen();
    hex::encode(bytes)
}

fn try_get_str<'a>(row: &'a Row, col: &str) -> Option<&'a str> {
    // try to get, ignore if missing or null
    row.try_get::<&str, Option<&str>>(col).ok().flatten()
}

fn try_get_string(row: &Row, col: &str) -> Option<String> {
    try_get_str(row, col).map(|s| s.to_string())
}

async fn migrate_applications(
    client: &tokio_postgres::Client,
    store: &StateStore,
    enc_key: &[u8; 32],
) -> Result<()> {
    tracing::info!("Migrating applications...");

    let rows = match client.query("SELECT * FROM \"application\"", &[]).await {
        Ok(r) => r,
        Err(_) => client
            .query("SELECT * FROM applications", &[])
            .await
            .unwrap_or_else(|_| vec![]),
    };

    let mut count = 0;
    for row in rows {
        let app_id_str =
            try_get_string(&row, "applicationId").unwrap_or_else(|| Uuid::new_v4().to_string());
        let app_id = Uuid::from_str(&app_id_str).unwrap_or_else(|_| Uuid::new_v4());
        let name = try_get_string(&row, "name").unwrap_or_else(|| "unnamed-app".to_string());

        let source_type = try_get_string(&row, "sourceType").unwrap_or_default();
        let source = match source_type.as_str() {
            "github" | "gitlab" | "gitea" | "bitbucket" | "git" => AppSource::Git {
                url: try_get_string(&row, "repository")
                    .or_else(|| try_get_string(&row, "customGitUrl"))
                    .unwrap_or_default(),
                branch: try_get_string(&row, "branch")
                    .or_else(|| try_get_string(&row, "customGitBranch"))
                    .unwrap_or_else(|| "main".to_string()),
                commit: None,
            },
            "docker" => {
                AppSource::Image {
                    registry: try_get_string(&row, "registryUrl"),
                    image: try_get_string(&row, "dockerImage").unwrap_or_default(),
                    tag: "latest".to_string(), // dokploy dockerImage might contain tag
                }
            }
            _ => {
                tracing::warn!("App {} has unknown source type: {}", name, source_type);
                AppSource::Image {
                    registry: None,
                    image: "unknown".to_string(),
                    tag: "latest".to_string(),
                }
            }
        };

        let mut app_domain = format!("{}.localhost", name);
        if let Ok(domain_rows) = client
            .query(
                "SELECT host FROM \"domain\" WHERE \"applicationId\" = $1",
                &[&app_id_str],
            )
            .await
        {
            if let Some(drow) = domain_rows.first() {
                if let Ok(host) = drow.try_get::<_, String>(0) {
                    app_domain = host;
                }
            }
        }

        let app = App {
            id: app_id,
            server_id: None,
            name: name.clone(),
            domain: app_domain,
            source,
            build: BuildConfig {
                dockerfile: try_get_string(&row, "dockerfile"),
                build_args: vec![],
                build_target: None,
            },
            port: try_get_string(&row, "previewPort")
                .and_then(|s| s.parse().ok())
                .unwrap_or(3000),
            replicas: 1,
            health_check: None,
            auto_deploy: try_get_str(&row, "autoDeploy")
                .map(|s| s == "true")
                .unwrap_or(true),
            volumes: vec![],
            memory_limit_mb: None,
            deploy_token: generate_token(),
            status: AppStatus::Idle,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_deployed_at: None,
        };

        if let Err(e) = store.create_app(&app) {
            tracing::warn!("Could not insert app {}: {}", name, e);
        } else {
            count += 1;
        }

        // Migrate Environment Variables
        if let Some(env_str) = try_get_string(&row, "env") {
            for line in env_str.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    if let Ok(encrypted_val) = encrypt(v, enc_key) {
                        let env_var = EncryptedEnvVar {
                            id: Uuid::new_v4(),
                            app_id: Some(app_id),
                            service_id: None,
                            key: k.to_string(),
                            value: encrypted_val,
                            created_at: Utc::now(),
                        };
                        let _ = store.set_env_var(&env_var);
                    }
                }
            }
        }
    }
    tracing::info!("Migrated {} applications", count);
    Ok(())
}

async fn migrate_services(client: &tokio_postgres::Client, store: &StateStore) -> Result<()> {
    tracing::info!("Migrating services...");
    let mut count = 0;

    // Postgres
    if let Ok(pg_rows) = client.query("SELECT * FROM \"postgres\"", &[]).await {
        for row in pg_rows {
            let name =
                try_get_string(&row, "name").unwrap_or_else(|| "postgres-service".to_string());
            let version = try_get_string(&row, "dockerImage").unwrap_or_else(|| "15".to_string());
            let service = Service {
                id: Uuid::new_v4(),
                name: name.clone(),
                template: ServiceTemplate::Postgres { version },
                volume: None,
                status: AppStatus::Idle,
                created_at: Utc::now(),
            };
            if store.create_service(&service).is_ok() {
                count += 1;
            }
        }
    }

    // Redis
    if let Ok(redis_rows) = client.query("SELECT * FROM \"redis\"", &[]).await {
        for row in redis_rows {
            let name = try_get_string(&row, "name").unwrap_or_else(|| "redis-service".to_string());
            let version = try_get_string(&row, "dockerImage").unwrap_or_else(|| "7".to_string());
            let service = Service {
                id: Uuid::new_v4(),
                name: name.clone(),
                template: ServiceTemplate::Redis { version },
                volume: None,
                status: AppStatus::Idle,
                created_at: Utc::now(),
            };
            if store.create_service(&service).is_ok() {
                count += 1;
            }
        }
    }

    tracing::info!("Migrated {} services", count);
    Ok(())
}

async fn migrate_compose(
    client: &tokio_postgres::Client,
    store: &StateStore,
    enc_key: &[u8; 32],
) -> Result<()> {
    tracing::info!("Migrating compose projects...");

    let rows: Vec<tokio_postgres::Row> = client
        .query("SELECT * FROM \"compose\"", &[])
        .await
        .unwrap_or_default();

    let mut count = 0;
    for row in rows {
        let compose_id_str =
            try_get_string(&row, "composeId").unwrap_or_else(|| Uuid::new_v4().to_string());
        let app_id = Uuid::from_str(&compose_id_str).unwrap_or_else(|_| Uuid::new_v4());
        let name = try_get_string(&row, "name").unwrap_or_else(|| "unnamed-compose".to_string());

        let source = AppSource::Compose {
            git_url: try_get_string(&row, "repository")
                .or_else(|| try_get_string(&row, "customGitUrl"))
                .unwrap_or_default(),
            branch: try_get_string(&row, "branch")
                .or_else(|| try_get_string(&row, "customGitBranch"))
                .unwrap_or_else(|| "main".to_string()),
            compose_file: try_get_string(&row, "composePath")
                .unwrap_or_else(|| "docker-compose.yml".to_string()),
            service_name: None,
        };

        let mut app_domain = format!("{}.localhost", name);
        if let Ok(domain_rows) = client
            .query(
                "SELECT host FROM \"domain\" WHERE \"composeId\" = $1",
                &[&compose_id_str],
            )
            .await
        {
            if let Some(drow) = domain_rows.first() {
                if let Ok(host) = drow.try_get::<_, String>(0) {
                    app_domain = host;
                }
            }
        }

        let app = App {
            id: app_id,
            server_id: None,
            name: name.clone(),
            domain: app_domain,
            source,
            build: BuildConfig::default(),
            port: 80, // Compose handles its own ports usually
            replicas: 1,
            health_check: None,
            auto_deploy: row
                .try_get::<_, Option<bool>>("autoDeploy")
                .ok()
                .flatten()
                .unwrap_or(true),
            volumes: vec![],
            memory_limit_mb: None,
            deploy_token: generate_token(),
            status: AppStatus::Idle,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_deployed_at: None,
        };

        if let Err(e) = store.create_app(&app) {
            tracing::warn!("Could not insert compose app {}: {}", name, e);
        } else {
            count += 1;
        }

        // Migrate Environment Variables
        if let Some(env_str) = try_get_string(&row, "env") {
            for line in env_str.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    if let Ok(encrypted_val) = encrypt(v, enc_key) {
                        let env_var = EncryptedEnvVar {
                            id: Uuid::new_v4(),
                            app_id: Some(app_id),
                            service_id: None,
                            key: k.to_string(),
                            value: encrypted_val,
                            created_at: Utc::now(),
                        };
                        let _ = store.set_env_var(&env_var);
                    }
                }
            }
        }
    }
    tracing::info!("Migrated {} compose projects", count);
    Ok(())
}
