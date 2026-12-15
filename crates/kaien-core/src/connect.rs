//! Customer-side Dengel connection. This runs inside the existing controller,
//! so signed commands use the same per-app locks, proxy and local secrets.
//! The connected host does not need a publicly reachable management endpoint.
use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, Utc};
use clap::{Args, Subcommand};
use kaien_api::AppState;
use kaien_orchestrator::deploy::{deploy_with_id, inspect_runtime, probe_release};
use kaien_state::{
    fleet::is_digest,
    receipts::{validate_public_key, verify, verify_signature, ReceiptSigner},
    AppSource, AppStatus, DeployStatus, DeployTrigger, StateStore,
};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

const CONNECTION_FILE: &str = "dengel-node.json";

#[derive(Subcommand)]
pub enum Connect {
    /// Enroll one local image app using a one-time token and two trusted public keys
    Dengel(Enrollment),
    /// Show the last node contact and signed release
    Status,
    /// Stop accepting Dengel commands locally. Revoke the node in Dengel as well.
    Disconnect,
}

#[derive(Args)]
pub struct Enrollment {
    /// Local application name
    #[arg(long)]
    app: String,
    /// HTTPS origin of the Dengel node service
    #[arg(long)]
    endpoint: String,
    /// Operator-confirmed Ed25519 command verification key, hex
    #[arg(long)]
    command_key: String,
    /// Independently trusted Ed25519 image verification key, hex
    #[arg(long)]
    artifact_key: String,
    /// Node UUID provided by Dengel, if already allocated
    #[arg(long)]
    node_id: Option<Uuid>,
    /// Read the one-time token from a protected file instead of the terminal
    #[arg(long)]
    token_file: Option<PathBuf>,
    /// Additional private CA in PEM format
    #[arg(long)]
    ca: Option<PathBuf>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
struct Connection {
    endpoint: String,
    node_id: Uuid,
    app_id: Uuid,
    command_key: String,
    artifact_key: String,
    public_key: String,
    ca: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Deploy,
    Rollback,
    Status,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    #[serde(rename = "type")]
    kind: String,
    node_id: Uuid,
    app_id: Uuid,
    operation_id: Uuid,
    nonce: Uuid,
    action: Action,
    #[serde(default)]
    image: String,
    #[serde(default)]
    commit: String,
    artifact_signature: Option<String>,
    artifact_statement: Option<String>,
    #[serde(skip)]
    artifact_digest: Option<String>,
    #[serde(skip)]
    expected_image_digest: Option<String>,
    expires_at: DateTime<Utc>,
}

/// The independently signed builder statement is checked before invoking Docker.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    #[serde(rename = "type")]
    kind: String,
    commit: String,
    tree: String,
    subdirectory: String,
    source_hash: String,
    plan_hash: String,
    builder: String,
    builder_version: String,
    platform: String,
    image: String,
    image_digest: String,
    sbom_digest: String,
}

fn platform() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "linux/arm64",
        "x86_64" => "linux/amd64",
        _ => "unsupported",
    }
}

impl Artifact {
    fn validate(&self, cmd: &Command) -> Result<()> {
        ensure!(
            self.kind == "dengel-kaien-artifact-v2"
                && self.commit == cmd.commit
                && self.image == cmd.image
                && self.tree.len() == cmd.commit.len()
                && self
                    .tree
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                && (self.subdirectory == "."
                    || self
                        .subdirectory
                        .split('/')
                        .all(|c| !matches!(c, "" | "." | "..")
                            && c.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))))
                && matches!(self.builder.as_str(), "railpack" | "dockerfile" | "image")
                && (1..=128).contains(&self.builder_version.len())
                && self
                    .builder_version
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
                && self.platform == platform()
                && platform() != "unsupported"
                && [
                    &self.source_hash,
                    &self.plan_hash,
                    &self.image_digest,
                    &self.sbom_digest
                ]
                .into_iter()
                .all(|v| is_digest(v)),
            "Builder statement does not match the requested release or node platform"
        );
        Ok(())
    }
}

impl Connection {
    fn client(&self) -> Result<Client> {
        let endpoint = Url::parse(&self.endpoint)?;
        ensure!(
            endpoint.scheme() == "https"
                && endpoint.host_str().is_some()
                && endpoint.path() == "/"
                && endpoint.query().is_none()
                && endpoint.fragment().is_none()
                && endpoint.username().is_empty()
                && endpoint.password().is_none(),
            "Use an HTTPS origin without a path, query or credentials"
        );
        ensure!(
            self.command_key != self.artifact_key
                && self.command_key != self.public_key
                && self.artifact_key != self.public_key
                && [&self.command_key, &self.artifact_key, &self.public_key]
                    .iter()
                    .all(|key| validate_public_key(key)),
            "Provide three distinct, valid lowercase Ed25519 public keys"
        );
        let mut builder = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(40))
            .connect_timeout(Duration::from_secs(8));
        if let Some(ca) = &self.ca {
            builder =
                builder.add_root_certificate(reqwest::Certificate::from_pem(&std::fs::read(ca)?)?);
        }
        Ok(builder.build()?)
    }

    fn url(&self, action: &str) -> String {
        format!("{}/v1/kaien/{action}", self.endpoint)
    }

    fn validate(&self, envelope: Envelope, nonce: Uuid) -> Result<Command> {
        ensure!(
            verify_signature(
                &self.command_key,
                envelope.payload.as_bytes(),
                &envelope.signature
            ),
            "Command signature does not match the pinned key"
        );
        let mut command: Command = serde_json::from_str(&envelope.payload)?;
        ensure!(
            command.kind == "kaien-command-v2"
                && command.node_id == self.node_id
                && command.app_id == self.app_id
                && command.nonce == nonce
                && !command.operation_id.is_nil(),
            "Wrong command version, target or poll nonce"
        );
        let now = Utc::now();
        ensure!(
            command.expires_at > now && command.expires_at <= now + chrono::Duration::minutes(10),
            "Command expired or outside the ten minute acceptance window"
        );
        if command.action != Action::Status {
            let (repo, digest) = command
                .image
                .split_once('@')
                .context("An image digest is required")?;
            ensure!(
                !repo.is_empty()
                    && repo.len() <= 255
                    && repo
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/.:_-".contains(&c))
                    && is_digest(digest),
                "Malformed digest-qualified image"
            );
            ensure!(
                matches!(command.commit.len(), 40 | 64)
                    && command
                        .commit
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "Expected a full lowercase commit hash"
            );
            let payload = command
                .artifact_statement
                .as_deref()
                .context("Missing signed builder statement")?;
            ensure!(
                verify_signature(
                    &self.artifact_key,
                    payload.as_bytes(),
                    command
                        .artifact_signature
                        .as_deref()
                        .context("Missing artifact signature")?
                ),
                "Invalid artifact signature"
            );
            let artifact: Artifact = serde_json::from_str(payload)?;
            artifact.validate(&command)?;
            command.artifact_digest =
                Some(format!("sha256:{:x}", Sha256::digest(payload.as_bytes())));
            command.expected_image_digest = Some(artifact.image_digest);
        } else {
            ensure!(
                command.artifact_statement.is_none() && command.artifact_signature.is_none(),
                "Unexpected artifact on a health probe"
            );
        }
        Ok(command)
    }
}

pub async fn configure(action: Connect) -> Result<()> {
    ensure!(
        !matches!(action, Connect::Status),
        "Use the controller to query enrollment"
    );
    let dir = crate::config::load_config()?.data_dir;
    let file = dir.join(CONNECTION_FILE);
    let Connect::Dengel(args) = action else {
        std::fs::remove_file(file)?;
        println!("Disconnected. Revoke the enrollment on Dengel as well.");
        return Ok(());
    };
    ensure!(
        !file.exists(),
        "Disconnect the existing Dengel node before enrollment"
    );
    let db = StateStore::open(dir.join("kaien.db"))?;
    let app = db
        .get_app_by_name(&args.app)?
        .context("Local app not found")?;
    ensure!(
        app.server_id.is_none() && matches!(app.source, AppSource::Image { .. }),
        "Enroll a local image application"
    );
    let signer = ReceiptSigner::load_or_create(&dir.join("receipt.key"))?;
    let connection = Connection {
        endpoint: args.endpoint.trim_end_matches('/').to_owned(),
        app_id: app.id,
        node_id: args.node_id.unwrap_or_else(Uuid::new_v4),
        command_key: args.command_key,
        artifact_key: args.artifact_key,
        public_key: signer.key_id(),
        ca: args.ca.map(std::fs::canonicalize).transpose()?,
    };
    let client = connection.client()?;
    ensure!(!connection.node_id.is_nil(), "Node ID must not be nil");
    let token = if let Some(path) = args.token_file {
        let file = std::fs::File::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                file.metadata()?.permissions().mode() & 0o077 == 0,
                "The enrollment token file must be owner-only"
            );
        }
        std::io::read_to_string(file)?
    } else {
        rpassword::prompt_password("One-time Dengel enrollment token: ")?
    };
    ensure!(!token.trim().is_empty(), "Empty enrollment token");
    let response = client.post(connection.url("enroll")).bearer_auth(token.trim())
        .json(&json!({"node_id":connection.node_id,"app_id":app.id,"public_key":connection.public_key}))
        .send().await?;
    ensure!(
        matches!(
            response.status(),
            StatusCode::OK | StatusCode::CREATED | StatusCode::ACCEPTED
        ),
        "Dengel enrollment returned {}",
        response.status()
    );
    // Link a complete file atomically, never overwrite another enrollment.
    let candidate = dir.join(format!("dengel-node-{}.tmp", Uuid::new_v4()));
    std::fs::write(&candidate, serde_json::to_vec(&connection)?)?;
    let result = std::fs::hard_link(&candidate, &file);
    std::fs::remove_file(candidate)?;
    result?;
    println!(
        "Confirm this enrollment on Dengel. Node {} app {} public key {}",
        connection.node_id, app.id, connection.public_key
    );
    Ok(())
}

fn signed(signer: &ReceiptSigner, value: Value) -> Result<Envelope> {
    let payload = serde_json::to_string(&value)?;
    let signature = signer.sign_node_message(&payload)?;
    Ok(Envelope { payload, signature })
}

fn load(path: &Path) -> Result<Connection> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

async fn execute(state: &AppState, command: &Command, key: &str) -> Result<Value> {
    let db = &state.db;
    let app = db
        .get_app(command.app_id)?
        .context("Enrolled application deleted")?;
    ensure!(
        app.server_id.is_none() && matches!(app.source, AppSource::Image { .. }),
        "Enrolled app no longer targets this node"
    );
    if command.action != Action::Status {
        let trigger = DeployTrigger::Dengel {
            node_id: command.node_id,
            image: command.image.clone(),
            commit: command.commit.clone(),
            rollback: command.action == Action::Rollback,
            artifact_digest: command.artifact_digest.clone(),
            expected_image_digest: command.expected_image_digest.clone(),
        };
        let attempt = deploy_with_id(
            &app,
            &state.docker,
            &state.proxy,
            db,
            trigger.clone(),
            &state.config,
            command.operation_id,
        )
        .await;
        // A failed attempt persists a terminal log too. Never relay raw
        // operational logs or local failure details to the remote control plane.
        let record = match attempt {
            Ok(log) => log,
            Err(_) => db
                .get_deployment(command.operation_id)?
                .context("No deployment record")?,
        };
        ensure!(
            record.app_id == app.id && record.trigger == trigger,
            "Conflicting operation identity"
        );
        if record.status == DeployStatus::Failed {
            return Ok(outcome(command, "failed", "unknown", None));
        }
        ensure!(
            record.status == DeployStatus::Success,
            "Deployment has no terminal evidence"
        );
    }
    let _guard = kaien_orchestrator::deploy::lock_app(app.id).await;
    let current = db
        .get_current_deployment(app.id)?
        .context("No current deployment")?;
    ensure!(
        command.action == Action::Status || current.id == command.operation_id,
        "Release is no longer current"
    );
    let current_app = db
        .get_app(app.id)?
        .context("Enrolled application deleted")?;
    let AppStatus::Running { container_ids, .. } = &current_app.status else {
        bail!("App is not running");
    };
    let receipt = db
        .get_receipt(app.id, current.id)?
        .context("Missing receipt")?;
    ensure!(
        verify(&receipt, key)
            && receipt.remote.is_none()
            && current.new_containers == *container_ids,
        "Unverified local receipt or container mismatch"
    );
    // Never return a receipt for a locally deployed source or a different
    // target on a status probe. This also keeps local repository URLs private.
    ensure!(
        matches!(&receipt.trigger, DeployTrigger::Dengel { node_id, .. } if *node_id == command.node_id)
            && matches!(&receipt.trigger,DeployTrigger::Dengel{artifact_digest:Some(hash),..}
                if receipt.source==Some(format!("dengel:{hash}")) && command.artifact_digest.as_ref().is_none_or(|v|v==hash))
            && receipt.image_ref == command.image
            && receipt.commit.as_ref() == Some(&command.commit),
        "Release receipt does not match command"
    );
    let observed = inspect_runtime(&state.docker, &receipt.image_ref, container_ids).await?;
    ensure!(
        receipt.image_digest.as_ref() == Some(&observed),
        "Observed runtime digest changed"
    );
    let addr =
        kaien_orchestrator::resolve_container_addr(container_ids, current_app.port, &state.docker)
            .await?;
    if probe_release(&current_app, addr).await.is_err() {
        return Ok(outcome(command, "failed", "unhealthy", Some(receipt)));
    }
    Ok(outcome(command, "success", "healthy", Some(receipt)))
}

fn outcome(
    command: &Command,
    status: &str,
    health: &str,
    receipt: Option<kaien_state::DeploymentReceipt>,
) -> Value {
    let mut result = json!({"type":"kaien-result-v2","node_id":command.node_id,"app_id":command.app_id,
        "operation_id":command.operation_id,"action":command.action,"image":command.image,
        "commit":command.commit,"status":status,"health":health,"receipt":receipt,"at":Utc::now()});
    if let Some(hash) = &command.artifact_digest {
        result["artifact_digest"] = json!(hash);
    }
    result
}

async fn poll(
    state: &AppState,
    path: &Path,
    connection: &Connection,
    client: &Client,
) -> Result<()> {
    let signer = ReceiptSigner::load(&state.config.data_dir.join("receipt.key"))?;
    ensure!(
        signer.key_id() == connection.public_key,
        "Node key changed, re-enrollment required"
    );
    let nonce = Uuid::new_v4();
    let poll = signed(
        &signer,
        json!({"type":"kaien-poll-v1","node_id":connection.node_id,
        "app_id":connection.app_id,"nonce":nonce,"at":Utc::now()}),
    )?;
    let mut response = client
        .post(connection.url("poll"))
        .json(&poll)
        .send()
        .await?;
    match response.status() {
        StatusCode::NO_CONTENT => {
            state.connection.record(connection.node_id, "online");
            return Ok(());
        }
        StatusCode::FORBIDDEN => {
            state.connection.record(connection.node_id, "denied");
            return Ok(());
        }
        StatusCode::OK => (),
        status => bail!("Dengel poll returned {status}"),
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(body.len() + chunk.len() <= 16384, "Command exceeds 16 KiB");
        body.extend_from_slice(&chunk);
    }
    let command = connection.validate(serde_json::from_slice(&body)?, nonce)?;
    state.connection.record(connection.node_id, "online");
    ensure!(
        &load(path)? == connection,
        "Enrollment changed while waiting for a command"
    );
    let result = match execute(state, &command, &connection.public_key).await {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(operation_id=%command.operation_id,"Incomplete command evidence: {error}");
            outcome(&command, "inconclusive", "unknown", None)
        }
    };
    let envelope = signed(&signer, result)?;
    let status = client
        .post(connection.url("result"))
        .json(&envelope)
        .send()
        .await?
        .status();
    ensure!(status.is_success(), "Dengel result returned {status}");
    Ok(())
}

pub async fn run(state: AppState) {
    let path = state.config.data_dir.join(CONNECTION_FILE);
    let mut cached: Option<(Connection, Client)> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if !path.exists() {
            cached = None;
            continue;
        }
        let result: Result<()> = async {
            let connection = load(&path)?;
            if cached
                .as_ref()
                .is_none_or(|(previous, _)| previous != &connection)
            {
                let client = connection.client()?;
                cached = Some((connection, client));
            }
            let (connection, client) = cached.as_ref().context("Connection missing")?;
            poll(&state, &path, connection, client).await
        }
        .await;
        if let Err(error) = result {
            if let Ok(link) = load(&path) {
                state.connection.record(link.node_id, "unreachable");
            }
            tracing::warn!("Dengel connection paused: {error}");
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use kaien_api::test_support::TestHarness;
    use kaien_state::DeploymentLog;

    fn fixture() -> (Connection, SigningKey, SigningKey) {
        let control = SigningKey::from_bytes(&[1; 32]);
        let artifact = SigningKey::from_bytes(&[2; 32]);
        let node = SigningKey::from_bytes(&[3; 32]);
        let connection = Connection {
            endpoint: "https://control.example".into(),
            node_id: Uuid::new_v4(),
            app_id: Uuid::new_v4(),
            command_key: hex::encode(control.verifying_key().as_bytes()),
            artifact_key: hex::encode(artifact.verifying_key().as_bytes()),
            public_key: hex::encode(node.verifying_key().as_bytes()),
            ca: None,
        };
        (connection, control, artifact)
    }
    fn command(connection: &Connection, artifact: &SigningKey, nonce: Uuid) -> Value {
        let image = format!("registry.test/demo@sha256:{}", "d".repeat(64));
        let commit = "b".repeat(40);
        let hash = format!("sha256:{}", "e".repeat(64));
        let statement =
            json!({"type":"dengel-kaien-artifact-v2","commit":commit,"tree":"a".repeat(40),
          "subdirectory":".","builder":"railpack","builder_version":"0.46.1","platform":platform(),
          "source_hash":hash,"plan_hash":hash,"image":image,"image_digest":hash,"sbom_digest":hash})
            .to_string();
        let sig = artifact.sign(statement.as_bytes());
        json!({"type":"kaien-command-v2","node_id":connection.node_id,"app_id":connection.app_id,
            "operation_id":Uuid::new_v4(),"nonce":nonce,"action":"deploy",
            "image":image,"commit":commit,"artifact_statement":statement,"artifact_signature":hex::encode(sig.to_bytes()),
            "expires_at":Utc::now()+chrono::Duration::minutes(1)})
    }
    fn wrap(key: &SigningKey, value: &Value) -> Envelope {
        let payload = value.to_string();
        Envelope {
            signature: hex::encode(key.sign(payload.as_bytes()).to_bytes()),
            payload,
        }
    }
    #[test]
    fn valid_signatures_cannot_substitute_a_different_build_or_platform() {
        let (cfg, key, artifact) = fixture();
        let nonce = Uuid::new_v4();
        let command = command(&cfg, &artifact, nonce);
        let verified = cfg.validate(wrap(&key, &command), nonce).unwrap();
        assert_eq!(
            verified.expected_image_digest,
            Some(format!("sha256:{}", "e".repeat(64)))
        );
        for field in [
            "commit",
            "image",
            "platform",
            "tree",
            "sbom_digest",
            "plan_hash",
            "source_hash",
            "image_digest",
            "builder",
            "subdirectory",
        ] {
            let mut changed = command.clone();
            let mut data: Value =
                serde_json::from_str(changed["artifact_statement"].as_str().unwrap()).unwrap();
            data[field] = json!("../invalid");
            let payload = data.to_string();
            changed["artifact_signature"] =
                json!(hex::encode(artifact.sign(payload.as_bytes()).to_bytes()));
            changed["artifact_statement"] = json!(payload);
            assert!(
                cfg.validate(wrap(&key, &changed), nonce).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn refuses_unsafe_origins_and_reused_keys() {
        let (mut cfg, _, _) = fixture();
        cfg.client().unwrap();
        for bad in [
            "http://localhost:3000",
            "https://user@control.test",
            "https://control.test/path",
            "https://control.test/?token=dead",
        ] {
            cfg.endpoint = bad.into();
            assert!(cfg.client().is_err());
        }
        cfg.endpoint = "https://control.test".into();
        cfg.artifact_key = cfg.command_key.clone();
        assert!(cfg.client().is_err());
    }
    #[test]
    fn requires_both_signatures_for_exact_node_app_and_poll() {
        let (cfg, key, artifact) = fixture();
        let nonce = Uuid::new_v4();
        let c = command(&cfg, &artifact, nonce);
        cfg.validate(wrap(&key, &c), nonce).unwrap();
        assert!(cfg.validate(wrap(&key, &c), Uuid::new_v4()).is_err());
        assert!(cfg.validate(wrap(&artifact, &c), nonce).is_err());
        for (field, bad) in [
            ("node_id", json!(Uuid::new_v4())),
            ("app_id", json!(Uuid::new_v4())),
            ("action", json!("exec")),
            ("command", json!("extra field")),
            (
                "expires_at",
                json!(Utc::now() - chrono::Duration::minutes(1)),
            ),
            ("commit", json!("c".repeat(40))),
            ("artifact_statement", Value::Null),
            ("artifact_statement", json!("{}")),
            ("type", json!("kaien-command-v1")),
            ("artifact_signature", Value::Null),
            ("image", json!("registry.test/demo:latest")),
            (
                "image",
                json!(format!("registry.test/demo@sha256:{}", "e".repeat(64))),
            ),
        ] {
            let mut changed = c.clone();
            changed[field] = bad;
            assert!(
                cfg.validate(wrap(&key, &changed), nonce).is_err(),
                "{field}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn repeated_commands_return_the_persisted_result_without_a_second_deploy() {
        let harness = TestHarness::new();
        let (cfg, key, artifact) = fixture();
        let nonce = Uuid::new_v4();
        let command = cfg
            .validate(wrap(&key, &command(&cfg, &artifact, nonce)), nonce)
            .unwrap();
        let app = serde_json::from_value(json!({
            "id":cfg.app_id, "name":"demo","domain":"demo.test",
            "source":{"type":"Image","image":"demo","tag":"release"},
            "build":{"build_args":[]},"port":80,"replicas":1,"auto_deploy":false,
            "status":{"state":"Idle"},"deploy_token":"fixture","created_at":Utc::now(),
            "updated_at":Utc::now(),
        }))
        .unwrap();
        let db = &harness.state.db;
        db.create_app(&app).unwrap();
        let mut existing = DeploymentLog::new(
            command.operation_id,
            cfg.app_id,
            DeployTrigger::Dengel {
                node_id: cfg.node_id,
                image: command.image.clone(),
                commit: command.commit.clone(),
                rollback: false,
                artifact_digest: command.artifact_digest.clone(),
                expected_image_digest: command.expected_image_digest.clone(),
            },
        );
        existing.finish(DeployStatus::Failed);
        db.save_deployment_log(&existing).unwrap();
        for _ in 0..2 {
            let result = execute(&harness.state, &command, &cfg.public_key)
                .await
                .unwrap();
            assert_eq!(result["status"], "failed");
            assert!(result["receipt"].is_null());
        }
        assert_eq!(
            db.get_app(cfg.app_id).unwrap().unwrap().status,
            AppStatus::Idle
        );
        assert_eq!(db.list_deployments(cfg.app_id).unwrap().len(), 1);
    }
}
