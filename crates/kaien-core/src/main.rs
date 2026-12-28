mod auth_cli;
mod brand;
mod config;
mod connect;
mod doctor;
#[cfg(target_os = "linux")]
mod fd_table;
mod fleet_monitor;
mod init;
mod jobs;
mod mcp_tls;
mod migration;
mod operator;
mod preview;
mod project;
mod tui;
mod view;
use view::View;

use anyhow::{Context, Result};
use bollard::Docker;
use clap::{Parser, Subcommand};
use kaien_api::AppState;
use kaien_orchestrator::ensure_network;
use kaien_proxy::ProxyHandle;
use kaien_state::StateStore;
use kaien_tls::AcmeManager;
use operator::{next_log, Operator};
use reqwest::Method;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "kaien",
    version = env!("CARGO_PKG_VERSION"),
    about = "Kaien by Dengel - deploy containers on your own servers",
    long_about = None,
    styles = brand::styles(),
    help_template = brand::help_template()
)]
struct Cli {
    /// Override the interactive view for this command. Piped output stays unchanged.
    #[arg(long, global = true, value_enum)]
    view: Option<View>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Migration {
    /// Inspect a Vercel project locally without running scripts or contacting a provider
    Vercel {
        #[arg(default_value = ".")]
        directory: PathBuf,
        /// Report compatibility only
        #[arg(long, required_unless_present = "preview", conflicts_with = "preview")]
        analyze: bool,
        /// Plan and create a private preview on the controller
        #[arg(long, required_unless_present = "analyze", conflicts_with = "analyze")]
        preview: bool,
        #[arg(long, requires = "preview")]
        source: Option<String>,
        #[arg(long, requires = "preview")]
        commit: Option<String>,
        #[arg(long, requires = "preview")]
        yes: bool,
        #[arg(long, requires = "preview")]
        config: Option<PathBuf>,
        /// Emit the versioned report as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum Commands {
    /// Check a project before migrating to Kaien
    #[command(subcommand)]
    Migrate(Migration),
    /// Inspect a local checkout offline, with optional per-app sizing assumptions
    Analyze {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long, requires_all=["host_mcpu","app_mib","app_mcpu"])]
        host_mib: Option<u32>,
        #[arg(long, requires = "host_mib")]
        host_mcpu: Option<u32>,
        #[arg(long, requires = "host_mib")]
        app_mib: Option<u32>,
        #[arg(long, requires = "host_mib")]
        app_mcpu: Option<u32>,
        #[arg(long, requires = "host_mib")]
        monthly_cents: Option<u32>,
        #[arg(long, requires = "host_mib")]
        count: Option<u32>,
    },
    /// Choose a local preference for CLI and TUI, or print it when piped
    View {
        #[arg(value_enum)]
        mode: Option<View>,
    },
    /// Inspect a controller project job without resubmitting it
    ProjectStatus {
        id: uuid::Uuid,
        #[arg(long, default_value = "/etc/kaien/kaien.toml")]
        config: PathBuf,
    },
    /// Inspect, pause or resume deployment of published Dengel Git revisions (JSON)
    Publication(project::Publication),
    /// Review or deploy from Dengel Git, GitHub, a configured source, Score or a directory
    Deploy(project::Deploy),
    /// Create, verify, promote and recover private previews
    Preview(preview::Options),
    /// Review and run operator-approved one-shot agent jobs
    Jobs(jobs::Options),
    /// Manage the outbound connection to Dengel
    #[command(subcommand)]
    Connect(connect::Connect),
    /// Set up Kaien and create kaien.toml
    Init,

    /// Check controller or builder readiness
    Doctor {
        /// Check only a local build toolchain and its configured BuildKit worker
        #[arg(long, value_parser=["dockerfile","railpack"], conflicts_with_all=["check_backup_config","config"])]
        builder: Option<String>,
        /// Check this configuration instead of searching the cwd and /etc/kaien
        #[arg(long)]
        config: Option<PathBuf>,
        /// Only parse a restored config and validate its encryption key
        #[arg(long, requires = "config")]
        check_backup_config: bool,
    },

    /// Start the kaien server
    Start,

    /// Install as a systemd service
    InstallService,

    // ── App commands ──────────────────────────────────────────────────────
    /// Manage apps, deployments and signed receipts
    #[command(subcommand)]
    Apps(AppsCommand),

    // ── Env commands ──────────────────────────────────────────────────────
    /// Manage application environment variables
    #[command(subcommand)]
    Env(EnvCommand),

    // ── Service commands ──────────────────────────────────────────────────
    /// Manage databases, backups and app bindings
    #[command(subcommand)]
    Services(ServicesCommand),

    // ── Server commands ──────────────────────────────────────────────────
    /// Manage remote servers and agent trust
    #[command(subcommand)]
    Server(ServerCommand),

    // ── Credential commands ───────────────────────────────────────────────
    /// Manage credentials and agent access
    #[command(subcommand)]
    Auth(AuthCommand),

    // ── Route commands ────────────────────────────────────────────────────
    /// Inspect or reload routing rules
    #[command(subcommand)]
    Routes(RoutesCommand),

    /// Inspect local containers, networks, metrics and alerts
    Architecture,

    /// Open the interactive operator dashboard
    Tui,

    /// Show kaien server status
    Status,
}

#[derive(Subcommand)]
enum AuthCommand {
    /// Change the admin password, leaving every other setting untouched
    ///
    /// Use this rather than re-running `init`, which regenerates the
    /// encryption key and would make stored app environment variables
    /// undecryptable.
    SetPassword,

    /// Issue a new CLI token, invalidating the current one
    RotateCliToken,

    /// Register an agent that may operate this instance over MCP
    AddAgent {
        /// Name for the agent, used in receipts and when revoking
        name: String,
        /// Comma-separated capabilities: read, create_app, deploy, rollback,
        /// set_env, lifecycle. There is deliberately no delete.
        #[arg(long = "can", default_value = "read")]
        can: Vec<String>,
    },

    /// List registered agents
    ListAgents,

    /// Revoke an agent by name
    RevokeAgent { name: String },
}

#[derive(Subcommand)]
enum AppsCommand {
    /// List all apps
    List,
    /// Create an app from a JSON registration manifest
    Create { file: PathBuf },
    /// Show app configuration and status
    Status { name: String },
    /// Compare the live runtime against the current signed deployment
    Drift { name: Option<String> },
    /// List deployments and their outcomes
    Deployments { name: String },
    /// List signed deployment receipts
    Receipts { name: String },
    /// Verify a receipt against this instance's signing key
    VerifyReceipt {
        name: String,
        receipt_id: uuid::Uuid,
    },
    /// Redeploy an app's configured source
    Restart { name: String },
    /// Remove an app registration
    Delete {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Deploy an app
    Deploy {
        name: Option<String>,
        #[arg(long)]
        server: Option<String>,
    },
    /// Stop an app
    Stop { name: Option<String> },
    /// Stream logs from an app
    Logs {
        name: Option<String>,
        #[arg(short, long)]
        follow: bool,
    },
    /// Validate kaien.yaml in current directory
    Validate,
    /// Reconcile routes, port, health check and auto-deploy from a manifest
    SyncRouting {
        #[arg(long, default_value = "kaien.yaml")]
        file: PathBuf,
    },
    /// Export an app configuration to kaien.yaml
    Export { name: String },
    /// Rollback an app to the previous successful deployment
    Rollback { name: Option<String> },
    /// Prepare a reviewed recovery to a different enrolled host
    RecoverPlan { name: String, target: String },
    /// Rebind a fenced source application without starting it
    RecoverApply {
        name: String,
        plan_id: uuid::Uuid,
        #[arg(long)]
        fence_evidence: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum RoutesCommand {
    /// Show the live routing table (domain → upstream)
    List,
    /// Show aggregate proxy counters and upstream header latency as JSON
    Metrics,
    /// Re-register routes from the state store without restarting
    ///
    /// Picks up routing rows written outside the API and containers that
    /// came back under a new address. Adds and overwrites only — it never
    /// removes a route. Equivalent to `systemctl reload kaien`.
    Reload,
}

#[derive(Subcommand)]
enum EnvCommand {
    /// Set an environment variable
    Set { app: String, kv: String },
    /// List environment variable keys
    List { app: String },
    /// Delete an environment variable
    #[command(alias = "unset")]
    Delete { app: String, key: String },
}

#[derive(Subcommand)]
enum ServerCommand {
    /// Pin the receipt key displayed locally by kaien-agent --public-key
    Trust { name: String, public_key: String },
    /// Immediately distrust this agent's receipts and disallow new deployments
    RevokeTrust { name: String },
    /// List all servers
    List,
    /// Observe local and enrolled host identities, capacity and workload counts
    Fleet,
    /// Enable or disable new deployments to an enrolled host during maintenance
    Maintenance {
        name: String,
        #[arg(long, action = clap::ArgAction::Set)]
        enabled: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Add a new server
    Add { name: String, url: String },
    /// Remove a server
    Remove { name: String },
    /// Show server status
    Status { name: String },
    /// Fetch metrics history
    Metrics { name: String },
    /// Ping a server
    Ping { name: String },
}

#[derive(Subcommand)]
enum ServicesCommand {
    /// List all services
    List,
    /// Register a template (postgres:16.x or valkey:8.x.y for provisioning)
    Create {
        #[arg(long, requires = "name", conflicts_with = "registration")]
        template: Option<String>,
        #[arg(long, requires = "template", conflicts_with = "registration")]
        name: Option<String>,
        #[arg(num_args=2,required_unless_present="template",value_names=["TEMPLATE","NAME"])]
        registration: Vec<String>,
    },
    /// Inspect service status, app bindings and available backups
    Runtime { name: String },
    /// Start a registered service on a persistent volume
    Provision { name: String },
    /// Check the running database
    Health { name: String },
    /// Bind an application. Redeploy it to read the new connection string.
    Attach { name: String, app: String },
    /// Remove the binding. Redeploy the application afterwards.
    Detach { name: String, app: String },
    /// Back up the database
    Backup { name: String },
    /// Restore a backup to a separate service
    Restore { name: String, backup_id: uuid::Uuid },
    /// Rotate credentials of a detached service
    Rotate {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Upgrade into a separate service
    Upgrade { name: String, version: String },
    /// Stop a detached service, retaining its data
    Deprovision {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Delete a service registration
    Delete {
        name: String,
        #[arg(long)]
        yes: bool,
    },
}

#[test]
fn control_worker_budget_preserves_explicit_and_single_cpu_limits() {
    assert_eq!(control_workers(64, false), Some(2));
    assert_eq!(control_workers(1, false), Some(1));
    assert_eq!(control_workers(64, true), None);
}

fn control_workers(available: usize, explicit: bool) -> Option<usize> {
    (!explicit).then_some(available.min(2))
}

fn main() -> Result<()> {
    // Initialise tracing
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(brand::interactive() && std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .compact()
        .init();

    // The systemd invocation has no options. Keep the CLI command tree and
    // help renderer cold on this path. All other invocations go through Clap.
    let cli = if std::env::args_os().skip(1).eq(["start"]) {
        Cli {
            view: None,
            command: Commands::Start,
        }
    } else {
        Cli::parse()
    };

    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    if cfg!(target_os = "linux") && matches!(cli.command, Commands::Start) {
        #[cfg(target_os = "linux")]
        fd_table::reserve();

        // Pingora owns its ingress workers. The admin API and background
        // tasks need a separate multi-thread runtime for block_in_place,
        // but do not need a second full set of workers on large machines.
        if let Some(n) = control_workers(
            std::thread::available_parallelism().map_or(1, usize::from),
            std::env::var_os("TOKIO_WORKER_THREADS").is_some(),
        ) {
            runtime.worker_threads(n);
        }
    }
    runtime.enable_all().build()?.block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Commands::Migrate(Migration::Vercel {
            directory,
            json,
            preview,
            source,
            commit,
            yes,
            config,
            ..
        }) => {
            if preview {
                migration::run(source.as_deref(), commit.as_deref(), yes, config.as_deref())
                    .await?;
                return Ok(());
            }
            use kaien_build::source::analysis::vercel;
            let report = vercel::analyze(&directory)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print!("{}", report);
            }
        }
        Commands::Analyze {
            directory,
            host_mib,
            host_mcpu,
            app_mib,
            app_mcpu,
            monthly_cents,
            count,
        } => {
            use kaien_build::source::analysis::{analyze, estimate};
            let mut result = analyze(&directory)?;
            if let (Some(host_mib), Some(host_mcpu), Some(app_mib), Some(app_mcpu)) =
                (host_mib, host_mcpu, app_mib, app_mcpu)
            {
                let n = count
                    .unwrap_or_else(|| result["apps"].as_array().map_or(0, |v| v.len() as u32));
                result["capacity"] = estimate(
                    &kaien_state::models::Capacity {
                        host_mib,
                        host_mcpu,
                        app_mib,
                        app_mcpu,
                        monthly_cents,
                    },
                    n,
                )?;
            }
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Commands::View { mode } => View::command(mode)?,
        Commands::ProjectStatus { id, config } => project::status(id, &config, cli.view).await?,
        Commands::Publication(opts) => project::publication(opts).await?,
        Commands::Deploy(opts) => project::run(opts, cli.view).await?,
        Commands::Preview(opts) => preview::run(opts, cli.view).await?,
        Commands::Jobs(opts) => jobs::run(opts).await?,
        Commands::Connect(connect::Connect::Status) => {
            let status: serde_json::Value = operator::Operator::connect()?
                .get("/projects/connection")
                .await?;
            println!("{}", serde_json::to_string_pretty(&status)?);
        }
        Commands::Connect(action) => connect::configure(action).await?,
        Commands::Init => {
            init::run_init().await?;
        }

        Commands::Doctor {
            builder,
            config,
            check_backup_config,
        } => match builder {
            Some(kind) => {
                kaien_build::source::check_builder(&kind).await?;
                println!("PASS  {kind} and the dedicated BuildKit worker are available");
            }
            None => doctor::run(config, check_backup_config).await?,
        },

        Commands::Start => {
            // Release startup-only state, including the route restoration
            // report, before waiting for shutdown.
            start().await?;
            tokio::signal::ctrl_c().await?;
            info!("Shutting down.");
        }

        Commands::InstallService => {
            install_systemd_service()?;
        }

        Commands::Apps(sub) => {
            handle_apps(sub, cli.view).await?;
        }

        Commands::Env(sub) => {
            handle_env(sub).await?;
        }

        Commands::Services(sub) => {
            handle_services(sub).await?;
        }

        Commands::Server(sub) => {
            handle_server(sub).await?;
        }

        Commands::Routes(sub) => {
            handle_routes(sub).await?;
        }

        Commands::Auth(cmd) => match cmd {
            AuthCommand::SetPassword => auth_cli::set_password().await?,
            AuthCommand::RotateCliToken => auth_cli::rotate_cli_token().await?,
            AuthCommand::AddAgent { name, can } => auth_cli::add_agent(name, can).await?,
            AuthCommand::ListAgents => auth_cli::list_agents().await?,
            AuthCommand::RevokeAgent { name } => auth_cli::revoke_agent(name).await?,
        },

        Commands::Architecture => print_json(Operator::connect()?.get("/architecture").await?)?,
        Commands::Tui => {
            let config = config::load_config()?;
            tui::run(
                Operator::with_config(&config)?,
                View::select(cli.view, config.guided_by_default),
            )
            .await?
        }

        Commands::Status => {
            let config = config::load_config()?;
            let admin_url = format!("http://localhost:{}/api/system/health", config.admin_port);
            match reqwest::get(&admin_url).await {
                Ok(r) if r.status().is_success() => {
                    println!("kaien is running");
                    println!("Admin: https://{}", config.domain);
                }
                _ => anyhow::bail!("kaien is not responding"),
            }
        }
    }

    Ok(())
}

async fn start() -> Result<()> {
    // The path matters: a kaien.toml in the working directory shadows
    // /etc/kaien/kaien.toml, so writing the migrated token to a hardcoded path
    // could persist it to a file the daemon never reads.
    let (mut config, config_path) = config::load_config_with_path()?;

    info!("Starting kaien v{}", env!("CARGO_PKG_VERSION"));

    // Configs written before the CLI had its own credential carry no token.
    // Generate one and persist it, so upgrading does not silently break the CLI.
    let mut config_changed = false;
    if config.cli_token.is_empty() {
        config.cli_token = format!("kaien_cli_{}", uuid::Uuid::new_v4().simple());
        config_changed = true;
        info!("Generated a CLI token");
    }

    if config_changed {
        match config::save_config(&config, &config_path) {
            Ok(()) => info!("Saved the generated CLI token to the config"),
            Err(e) => tracing::warn!(
                "Generated a CLI token in memory but could not persist it ({e:#}); \
                 a new token will be generated after the next restart"
            ),
        }
    }
    let config = config;

    // Ensure data directory exists. 0700: it holds the state database, TLS
    // private keys and ACME account credentials.
    tokio::fs::create_dir_all(&config.data_dir).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) =
            tokio::fs::set_permissions(&config.data_dir, std::fs::Permissions::from_mode(0o700))
                .await
        {
            tracing::warn!("Could not tighten permissions on the data directory: {e}");
        }
    }
    tokio::fs::create_dir_all(config.data_dir.join("certs")).await?;
    tokio::fs::create_dir_all(config.data_dir.join("repos")).await?;
    #[cfg(unix)]
    for private_dir in [config.data_dir.join("certs"), config.data_dir.join("repos")] {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(private_dir, std::fs::Permissions::from_mode(0o700)).await?;
    }

    // Pingora needs a fallback keypair before ACME can issue domain certificates.
    #[cfg(target_os = "linux")]
    init::ensure_fallback(&config.data_dir.join("certs"))?;

    // Open state store
    let db_path = config.data_dir.join("kaien.db");
    let db = StateStore::open(&db_path)?;
    info!("State store opened at {}", db_path.display());

    // Upgrade legacy plaintext fleet credentials in place. Readers retain a
    // plaintext fallback for rolling upgrades, but a successful startup should
    // not leave replayable agent tokens at rest.
    let encryption_key = kaien_state::crypto::decode_encryption_key(&config.encryption_key)?;
    for server in db.list_servers()? {
        if !kaien_state::crypto::is_encrypted_secret(&server.agent_token) {
            let encrypted =
                kaien_state::crypto::encrypt_secret(&server.agent_token, &encryption_key)?;
            db.update_server_token(server.id, &encrypted)?;
            info!("Encrypted legacy agent credential for {}", server.name);
        }
    }

    // Connect to Docker
    let docker = Docker::connect_with_socket_defaults()?
        .negotiate_version()
        .await?;
    info!("Connected to Docker daemon");

    // Ensure kaien Docker network exists (created once on boot)
    ensure_network(&docker).await?;

    // Inventory once before accepting new deployments. A diagnostic failure
    // must not prevent recovery of a previously serving route.
    match db.list_apps() {
        Ok(apps) => {
            if let Err(err) =
                kaien_orchestrator::containers::report_orphaned_containers(&docker, &apps).await
            {
                tracing::warn!("Could not check for unclaimed app containers: {err}");
            }
        }
        Err(err) => tracing::warn!("Could not read app inventory for startup checks: {err}"),
    }

    // Set up proxy handle
    let proxy = ProxyHandle::new();

    // Restore routes for running apps. The same walk runs again on SIGHUP
    // and on `kaien routes reload`, so a routing row can be picked up
    // without a restart.
    let restored =
        kaien_orchestrator::reload_routes_with_config(&db, &docker, &proxy, &config).await?;
    info!(
        "Routes restored: {} registered, {} unresolved",
        restored.registered.len(),
        restored.unresolved.len()
    );

    // Add admin routes: the configured domain, plus any operator-declared aliases.
    let admin_addr_for_routes: SocketAddr = format!("127.0.0.1:{}", config.admin_port).parse()?;
    for domain in std::iter::once(&config.domain).chain(config.admin_aliases.iter()) {
        proxy.add_route(domain.clone(), admin_addr_for_routes).await;
        info!(
            "Admin route added for {} → {}",
            domain, admin_addr_for_routes
        );
    }

    // Set up ACME manager
    let notifier = kaien_state::notify::Notifier::new(config.alert_webhook_url.clone());
    let cert_dir = config.data_dir.join("certs");
    let acme = AcmeManager::new(
        config.acme_email.clone(),
        config.acme_staging,
        cert_dir.clone(),
        config.cloudflare_api_token.clone(),
        notifier.clone(),
    );

    // Register the admin domain and its aliases with ACME. App domains are
    // deliberately not registered here — the renewal loop derives them fresh
    // from the store on every sweep instead, so a domain whose app has since
    // stopped drops out automatically rather than being retried forever.
    acme.add_domain(config.domain.clone()).await;
    for alias in &config.admin_aliases {
        acme.add_domain(alias.clone()).await;
    }

    // Build AppState
    let state = AppState::new(db, docker, proxy, acme, config);
    let config = &state.config;

    kaien_orchestrator::sleep::install(config, &state.db, &state.docker, &state.proxy)?;
    kaien_api::auth::init_auth_sweeper();
    kaien_api::handlers::previews::recover_routes(&state)?;
    if let Some(web) = &config.preview_web {
        let router = kaien_api::handlers::previews::web::router(state.clone())?;
        let tls = axum_server::tls_rustls::RustlsConfig::from_pem_file(&web.certificate, &web.key)
            .await
            .context("Loading dedicated browser preview certificate")?;
        let listener = std::net::TcpListener::bind(web.bind)?;
        listener.set_nonblocking(true)?;
        let server = axum_server::from_tcp_rustls(listener, tls)?;
        tokio::spawn(async move {
            if let Err(e) = server.serve(router.into_make_service()).await {
                tracing::error!("Browser preview listener stopped: {e}");
            }
        });
    }
    tokio::spawn(kaien_api::handlers::previews::watch(state.clone()));
    if let Ok(key) = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key) {
        if kaien_orchestrator::jobs::reconcile(&state.db, &state.docker, true, &key)
            .await
            .is_err()
        {
            tracing::warn!("Agent job startup reconciliation incomplete; will retry");
        }
    } else {
        tracing::warn!("Agent jobs encryption key unavailable");
    }
    tokio::spawn(kaien_api::handlers::jobs::watch(state.clone()));
    tokio::spawn(kaien_api::handlers::job_management::supervise(
        state.clone(),
    ));

    // ── Port 80 — Public HTTP (ACME challenges + redirect) ────────────────
    let http_addr: SocketAddr = format!("0.0.0.0:{}", config.http_port).parse()?;
    let public_router = kaien_api::public_http_router(config.trusted_proxies());
    let http_listener = tokio::net::TcpListener::bind(http_addr).await?;
    info!("Public HTTP listening on {}", http_addr);
    tokio::spawn(async move {
        axum::serve(
            http_listener,
            public_router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    // ── Port 3900 — Admin API + embedded UI ───────────────────────────────
    let admin_bind =
        std::env::var("KAIEN_ADMIN_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1".to_string());
    let admin_addr: SocketAddr = format!("{}:{}", admin_bind, config.admin_port).parse()?;
    let admin_router = kaien_api::admin_router(state.clone());
    let admin_listener = tokio::net::TcpListener::bind(admin_addr).await?;
    info!(
        "Admin UI listening on http://localhost:{}",
        config.admin_port
    );
    tokio::spawn(async move {
        axum::serve(
            admin_listener,
            admin_router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    // ── Proxy (port 443 on Linux / macOS stub on different port) ──────────
    #[cfg(target_os = "macos")]
    {
        let proxy_addr: SocketAddr = "0.0.0.0:8080".parse()?;
        let macos_proxy = kaien_proxy::MacOsProxy::new(state.proxy.clone(), proxy_addr);
        tokio::spawn(async move {
            if let Err(e) = macos_proxy.run().await {
                tracing::error!("macOS proxy error: {}", e);
            }
        });
        info!("macOS proxy stub listening on :8080 (no TLS in dev mode)");
    }

    #[cfg(not(target_os = "macos"))]
    {
        let https_addr: SocketAddr = format!("0.0.0.0:{}", config.https_port).parse()?;
        // Internal only — Pingora serves the public listeners on :80 and :443.
        // Previously bound to 0.0.0.0, which exposed it on every interface.
        let http_proxy_addr: SocketAddr = "127.0.0.1:8080".parse()?;
        let trusted_proxies = config.trusted_proxies();
        if !trusted_proxies.is_empty() {
            info!("Trusting X-Forwarded-Proto from {:?}", trusted_proxies);
        }
        kaien_proxy::linux::run_pingora_proxy(
            state.proxy.clone(),
            http_proxy_addr,
            https_addr,
            cert_dir.clone(),
            trusted_proxies,
        )
        .await?;
    }

    // ── ACME renewal loop ─────────────────────────────────────────────────
    let acme_for_renewal = state.acme.clone();
    let db_for_renewal = state.db.clone();
    tokio::spawn(async move {
        acme_for_renewal.renewal_loop(db_for_renewal).await;
    });

    // ── Port 7800 — MCP Server with TLS ───────────────────────────────────
    // Loopback by default. The MCP surface exposes deploy, rollback and env-set;
    // publishing it on every interface should be a deliberate act. Rebinding
    // and cross-origin requests are refused regardless (see kaien-mcp::guard).
    let mcp_bind = std::env::var("KAIEN_MCP_BIND_ADDR").unwrap_or_else(|_| "127.0.0.1".to_string());
    let mcp_addr: SocketAddr = format!("{mcp_bind}:7800").parse()?;
    let mcp_router = kaien_mcp::McpServer::build_router(state.clone());

    let cert_file = cert_dir.join("default.crt");
    let key_file = cert_dir.join("default.key");

    // Requiring client certificates is opt-in: set KAIEN_MCP_CLIENT_CA to a PEM
    // file of trusted client CAs. Without it, MCP keeps today's behaviour —
    // TLS proves the server's identity, the bearer token proves the client's.
    // With it, a stolen agent token alone can no longer complete a handshake.
    let mcp_client_ca = std::env::var("KAIEN_MCP_CLIENT_CA")
        .ok()
        .map(std::path::PathBuf::from);

    if cert_file.exists() && key_file.exists() {
        let tls_config = mcp_tls::server_config(&cert_file, &key_file, mcp_client_ca.as_deref())
            .await
            .context("building MCP TLS configuration")?;
        if mcp_client_ca.is_some() {
            info!(
                "MCP Server listening on https://{} (mTLS required)",
                mcp_addr
            );
        } else {
            info!("MCP Server listening on https://{}", mcp_addr);
        }
        tokio::spawn(async move {
            axum_server::bind_rustls(mcp_addr, tls_config)
                .serve(mcp_router.into_make_service())
                .await
                .unwrap();
        });
    } else {
        tracing::warn!("TLS certificates not found for MCP server. MCP will not start until certs are generated. Restart kaien later.");
    }

    // ── Health & Metrics monitor loops ────────────────────────────────────
    tokio::spawn(kaien_api::handlers::projects::queue::publication::watch(
        state.clone(),
    ));
    tokio::spawn(kaien_api::handlers::drift::watch(state.clone()));
    tokio::spawn(connect::run(state.clone()));
    let state_for_monitor = state.clone();
    let notifier_for_monitor = notifier.clone();
    tokio::spawn(async move {
        fleet_monitor::agent_health_loop(state_for_monitor, notifier_for_monitor).await;
    });

    let state_for_local_metrics = state.clone();
    tokio::spawn(async move {
        fleet_monitor::local_metrics_loop(state_for_local_metrics).await;
    });

    info!(
        "kaien started — admin at https://{} (or http://localhost:{})",
        config.domain, config.admin_port
    );

    // SIGHUP re-registers routes from the store while serving continues —
    // this is what `systemctl reload kaien` sends (see install_systemd_service).
    #[cfg(unix)]
    {
        let state_for_reload = state.clone();
        tokio::spawn(async move {
            let mut hangup =
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!(
                            "SIGHUP handler not installed ({e}); reload via the CLI instead"
                        );
                        return;
                    }
                };
            while hangup.recv().await.is_some() {
                info!("SIGHUP received — reloading routes");
                match kaien_orchestrator::reload_routes_with_config(
                    &state_for_reload.db,
                    &state_for_reload.docker,
                    &state_for_reload.proxy,
                    &state_for_reload.config,
                )
                .await
                {
                    Ok(report) => info!(
                        "Routes reloaded: {} registered, {} unresolved",
                        report.registered.len(),
                        report.unresolved.len()
                    ),
                    Err(e) => tracing::error!("Route reload failed: {e:#}"),
                }
            }
        });
    }

    Ok(())
}

fn install_systemd_service() -> Result<()> {
    let binary = std::env::current_exe()?;
    let unit = format!(
        r#"[Unit]
Description=kaien — Deploy containers. Not complexity.
After=docker.service network.target
Requires=docker.service

[Service]
Type=simple
ExecStart={} start
ExecReload=/bin/kill -HUP $MAINPID
Restart=on-failure
RestartSec=5s
WorkingDirectory=/etc/kaien

[Install]
WantedBy=multi-user.target
"#,
        binary.display()
    );

    std::fs::create_dir_all("/etc/kaien")?;
    std::fs::write("/etc/systemd/system/kaien.service", unit)?;
    println!("Systemd service installed.");
    println!("Run: sudo systemctl daemon-reload && sudo systemctl enable --now kaien");
    Ok(())
}

// ── CLI command handlers (call admin API) ─────────────────────────────────────

fn get_app_name_or_config(explicit: Option<String>) -> Result<String> {
    match explicit {
        Some(name) => Ok(name),
        None => Ok(kaien_config::KaienYaml::from_file("kaien.yaml")?.name),
    }
}

async fn handle_apps(cmd: AppsCommand, preference: Option<View>) -> Result<()> {
    if matches!(cmd, AppsCommand::Validate) {
        kaien_config::KaienYaml::from_file("kaien.yaml")?;
        println!("kaien.yaml is valid");
        return Ok(());
    }

    let config = config::load_config()?;
    let api = Operator::with_config(&config)?;
    let guided = view::interactive() && View::select(preference, config.guided_by_default).guided();
    match cmd {
        AppsCommand::List => print_json(api.get("/apps").await?)?,
        AppsCommand::Create { file } => {
            let manifest = serde_json::from_slice(&std::fs::read(file)?)?;
            print_json(api.post("/apps", manifest).await?.json().await?)?;
        }
        AppsCommand::Status { name } => print_json(api.get(&app_path(&api, &name).await?).await?)?,
        AppsCommand::Drift { name } => {
            let path = match name {
                Some(name) => format!("{}/drift", app_path(&api, &name).await?),
                None => "/drift".into(),
            };
            print_json(api.get(&path).await?)?;
        }
        AppsCommand::Deployments { name } => {
            let path = app_path(&api, &name).await?;
            print_json(api.get(&format!("{path}/deployments")).await?)?;
        }
        AppsCommand::Receipts { name } => {
            let path = app_path(&api, &name).await?;
            print_json(api.get(&format!("{path}/receipts")).await?)?;
        }
        AppsCommand::VerifyReceipt { name, receipt_id } => {
            let path = app_path(&api, &name).await?;
            let result: Value = api
                .get(&format!("{path}/receipts/{receipt_id}/verify"))
                .await?;
            print_json(result.clone())?;
            anyhow::ensure!(
                result["verified"].as_bool() == Some(true),
                "Receipt verification failed"
            );
        }
        AppsCommand::Deploy { name, server } => {
            anyhow::ensure!(
                server.is_none(),
                "Deploy uses the app's registered server. Set server_id when creating the app."
            );
            let name = get_app_name_or_config(name)?;
            request_deployment(&api, &name, "deploy").await?;
        }
        AppsCommand::Rollback { name } => {
            let name = get_app_name_or_config(name)?;
            if view::interactive() {
                let action = if guided {
                    "Restore the previous release of"
                } else {
                    "Roll back the active deployment of"
                };
                view::approve(&format!("{action} {name}? Stored data will stay as it is. Automatic Git project updates need a new review."))?;
            }
            request_deployment(&api, &name, "rollback").await?;
        }
        AppsCommand::Restart { name } => request_deployment(&api, &name, "restart").await?,
        AppsCommand::Stop { name } => {
            let name = get_app_name_or_config(name)?;
            let path = app_path(&api, &name).await?;
            api.post(&format!("{path}/stop"), json!({})).await?;
            println!("Stopped {name}");
        }
        AppsCommand::Delete { name, yes } => {
            anyhow::ensure!(yes, "Pass --yes to remove the app registration");
            let path = app_path(&api, &name).await?;
            Operator::send(api.request(Method::DELETE, &path)).await?;
            println!("Removed {name}");
        }
        AppsCommand::Logs { name, follow: _ } => {
            let name = get_app_name_or_config(name)?;
            let path = app_path(&api, &name).await?;
            let mut response =
                Operator::send(api.request(Method::GET, &format!("{path}/logs"))).await?;
            let mut pending = Vec::new();
            while let Some(line) = next_log(&mut response, &mut pending).await? {
                println!("{line}");
            }
        }
        AppsCommand::SyncRouting { file } => {
            let name = api.sync_routing(&file).await?;
            println!("Synced routing for {name}");
        }
        AppsCommand::Export { name } => {
            let path = app_path(&api, &name).await?;
            let response =
                Operator::send(api.request(Method::GET, &format!("{path}/config?redact_env=true")))
                    .await?;
            print!("{}", response.text().await?);
        }
        AppsCommand::RecoverPlan { name, target } => {
            let path = app_path(&api, &name).await?;
            let target_id = api.find("/servers", &target).await?;
            print_json(
                api.post(
                    &format!("{path}/recovery/prepare"),
                    serde_json::json!({"target_id": target_id}),
                )
                .await?
                .json()
                .await?,
            )?;
        }
        AppsCommand::RecoverApply {
            name,
            plan_id,
            fence_evidence,
            yes,
        } => {
            anyhow::ensure!(
                yes,
                "Pass --yes after reviewing the plan and externally fencing the former app or host"
            );
            let path = app_path(&api, &name).await?;
            print_json(
                api.post(
                    &format!("{path}/recovery/{plan_id}/apply"),
                    serde_json::json!({"confirm": true, "fence_evidence": fence_evidence}),
                )
                .await?
                .json()
                .await?,
            )?;
        }
        AppsCommand::Validate => unreachable!(),
    }
    Ok(())
}

async fn app_path(api: &Operator, name: &str) -> Result<String> {
    Ok(format!("/apps/{}", api.find("/apps", name).await?))
}

async fn request_deployment(api: &Operator, name: &str, action: &str) -> Result<()> {
    let path = app_path(api, name).await?;
    print_json(
        api.post(&format!("{path}/{action}"), json!({}))
            .await?
            .json()
            .await?,
    )
}

fn print_json(value: Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}

async fn handle_routes(cmd: RoutesCommand) -> Result<()> {
    let config = config::load_config()?;
    let base = format!("http://localhost:{}", config.admin_port);
    let mut headers = reqwest::header::HeaderMap::new();
    if let Ok(val) = reqwest::header::HeaderValue::from_str(&config.cli_token) {
        headers.insert("X-Kaien-CLI-Token", val);
    }
    let client = reqwest::Client::builder()
        .default_headers(headers)
        .build()?;

    match cmd {
        RoutesCommand::List | RoutesCommand::Metrics => {
            let response = client
                .get(format!("{}/api/system/routes", base))
                .send()
                .await?;
            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await?;
                anyhow::bail!("Listing routes failed ({status}): {body}");
            }
            let routes: serde_json::Value = response.json().await?;
            if matches!(cmd, RoutesCommand::Metrics) {
                anyhow::ensure!(routes["proxy"].is_object(), "Proxy metrics unavailable");
                return print_json(routes["proxy"].clone());
            }
            let mut rows: Vec<(&str, &str)> = routes["routes"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(d, a)| (d.as_str(), a.as_str().unwrap_or("")))
                        .collect()
                })
                .unwrap_or_default();
            rows.sort();
            for (domain, upstream) in rows {
                println!("{domain} → {upstream}");
            }
        }
        RoutesCommand::Reload => {
            let response = client
                .post(format!("{}/api/system/routes/reload", base))
                .send()
                .await?;
            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await?;
                anyhow::bail!("Route reload failed ({status}): {body}");
            }
            let report: serde_json::Value = response.json().await?;
            let registered = report["registered"].as_array().cloned().unwrap_or_default();
            let unresolved = report["unresolved"].as_array().cloned().unwrap_or_default();
            for r in &registered {
                println!(
                    "registered  {} → {}  ({})",
                    r["domain"].as_str().unwrap_or(""),
                    r["upstream"].as_str().unwrap_or(""),
                    r["app"].as_str().unwrap_or("")
                );
            }
            for u in &unresolved {
                println!(
                    "unresolved  {}: {}",
                    u["app"].as_str().unwrap_or(""),
                    u["error"].as_str().unwrap_or("")
                );
            }
            println!(
                "{} registered, {} unresolved",
                registered.len(),
                unresolved.len()
            );
            if !unresolved.is_empty() {
                std::process::exit(1);
            }
        }
    }
    Ok(())
}

async fn handle_env(cmd: EnvCommand) -> Result<()> {
    let api = Operator::connect()?;
    match cmd {
        EnvCommand::Set { app, kv } => {
            let path = app_path(&api, &app).await?;
            let (key, value) = match kv.split_once('=') {
                Some((key, value)) => (key.to_owned(), value.to_owned()),
                None => (kv, rpassword::prompt_password("Value: ")?),
            };
            api.post(
                &format!("{path}/env"),
                json!({ "key": key, "value": value }),
            )
            .await?;
            println!("Set {key} for {app}");
        }
        EnvCommand::List { app } => {
            let path = app_path(&api, &app).await?;
            let result: Value = api.get(&format!("{path}/env")).await?;
            for key in serde_json::from_value::<Vec<String>>(result["keys"].clone())? {
                println!("{key}");
            }
        }
        EnvCommand::Delete { app, key } => {
            let path = app_path(&api, &app).await?;
            api.delete_env(&path, &key).await?;
            println!("Deleted {key} from {app}");
        }
    }
    Ok(())
}

async fn handle_services(cmd: ServicesCommand) -> Result<()> {
    let api = Operator::connect()?;
    match cmd {
        ServicesCommand::List => print_json(api.get("/services").await?),
        ServicesCommand::Create {
            template,
            name,
            registration,
        } => {
            let (template, name) = match (
                template.as_deref(),
                name.as_deref(),
                registration.as_slice(),
            ) {
                (Some(t), Some(n), []) => (t, n),
                (None, None, [t, n]) => (t.as_str(), n.as_str()),
                _ => anyhow::bail!("Supply TEMPLATE NAME or --template TEMPLATE --name NAME"),
            };
            let service = operator::service_request(name, template)?;
            print_json(api.post("/services", service).await?.json().await?)
        }
        ServicesCommand::Runtime { name } => print_json(api.service(&name, "runtime", None).await?),
        ServicesCommand::Provision { name } => {
            print_json(api.service(&name, "provision", None).await?)
        }
        ServicesCommand::Health { name } => print_json(api.service(&name, "health", None).await?),
        ServicesCommand::Attach { name, app } => {
            print_json(api.service(&name, "attach", Some(&app)).await?)
        }
        ServicesCommand::Detach { name, app } => {
            print_json(api.service(&name, "detach", Some(&app)).await?)
        }
        ServicesCommand::Backup { name } => print_json(api.service(&name, "backup", None).await?),
        ServicesCommand::Restore { name, backup_id } => print_json(
            api.service(&name, "restore", Some(&backup_id.to_string()))
                .await?,
        ),
        ServicesCommand::Upgrade { name, version } => {
            print_json(api.service(&name, "upgrade", Some(&version)).await?)
        }
        ServicesCommand::Rotate { name, yes } => {
            anyhow::ensure!(yes, "Pass --yes to rotate credentials");
            print_json(api.service(&name, "rotate", None).await?)
        }
        ServicesCommand::Deprovision { name, yes } => {
            anyhow::ensure!(yes, "Pass --yes to stop the service");
            print_json(api.service(&name, "deprovision", None).await?)
        }
        ServicesCommand::Delete { name, yes } => {
            anyhow::ensure!(yes, "Pass --yes to remove the registration");
            api.remove("/services", &name).await
        }
    }
}

async fn handle_server(cmd: ServerCommand) -> Result<()> {
    let api = Operator::connect()?;
    match cmd {
        ServerCommand::Trust { name, public_key } => {
            let id = api.find("/servers", &name).await?;
            let db = StateStore::open(config::load_config()?.data_dir.join("kaien.db"))?;
            db.pin_agent_key(id, Some(&public_key))
        }
        ServerCommand::RevokeTrust { name } => {
            let id = api.find("/servers", &name).await?;
            let db = StateStore::open(config::load_config()?.data_dir.join("kaien.db"))?;
            db.pin_agent_key(id, None)
        }
        ServerCommand::List => print_json(api.get("/servers").await?),
        ServerCommand::Fleet => print_json(api.get("/fleet").await?),
        ServerCommand::Maintenance { name, enabled, yes } => {
            anyhow::ensure!(yes, "Pass --yes to confirm the maintenance change");
            let id = api.find("/servers", &name).await?;
            print_json(
                api.post(
                    &format!("/servers/{id}/maintenance"),
                    serde_json::json!({"enabled": enabled, "confirm": true}),
                )
                .await?
                .json()
                .await?,
            )
        }

        ServerCommand::Add { name, url } => {
            let token = rpassword::prompt_password("Agent token: ")?;
            print_json(api.add_server(&name, &url, &token).await?)
        }
        ServerCommand::Remove { name } => api.remove("/servers", &name).await,
        ServerCommand::Status { name } => print_json(api.server(&name, "").await?),
        ServerCommand::Metrics { name } => print_json(api.server(&name, "/metrics/history").await?),
        ServerCommand::Ping { name } => print_json(api.ping(&name).await?),
    }
}

// ── Background Tasks ──────────────────────────────────────────────────────────

#[test]
fn routes_metrics_is_a_distinct_read_command() {
    let args = Cli::try_parse_from(["kaien", "routes", "metrics"]).unwrap();
    assert!(matches!(
        args.command,
        Commands::Routes(RoutesCommand::Metrics)
    ));
}
