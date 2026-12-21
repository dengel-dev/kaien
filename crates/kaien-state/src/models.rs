use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

// ── App ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct App {
    pub id: Uuid,
    pub server_id: Option<Uuid>,
    pub name: String,
    pub domain: String,
    pub source: AppSource,
    pub build: BuildConfig,
    pub port: u16,
    pub replicas: u8,
    pub health_check: Option<HealthCheck>,
    pub auto_deploy: bool,
    /// Host paths bind-mounted into the app's container. Empty for every app
    /// that predates volume support, which is also what makes an app with no
    /// volumes produce a container identical to one from before this field
    /// existed — see `VolumeMount` for what that mount does and does not
    /// restrict.
    #[serde(default)]
    pub volumes: Vec<VolumeMount>,
    /// Hard memory cap for the app's container, in MiB. `None` means no cap,
    /// which is what every app that predates this field runs with. Applied as
    /// both `memory` and `memory_swap` so the container cannot spill into
    /// swap: past the cap the kernel OOM-kills it inside its own cgroup
    /// instead of taking the host down.
    #[serde(default)]
    pub memory_limit_mb: Option<u32>,
    /// Random token used to authenticate `POST /webhooks/deploy/:id`.
    /// Never included in ordinary app serialization; reveal it only from an
    /// explicitly credential-bearing endpoint.
    #[serde(skip_serializing)]
    pub deploy_token: String,
    pub status: AppStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_deployed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AppSource {
    Git {
        url: String,
        branch: String,
        commit: Option<String>,
    },
    Image {
        registry: Option<String>,
        image: String,
        tag: String,
    },
    Compose {
        git_url: String,
        branch: String,
        compose_file: String,
        service_name: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BuildConfig {
    pub dockerfile: Option<String>,
    pub build_args: Vec<(String, String)>,
    pub build_target: Option<String>,
}

/// A host path bind-mounted into an app's container.
///
/// What this does and does not restrict: a bind mount gives the container
/// read access (and, unless `read_only` is set, write access) to whatever
/// `host_path` names on the host, with whatever privileges the Docker
/// daemon itself runs with — typically root — regardless of the user the
/// container process runs as. That makes it a privilege escalation surface:
/// an app that can choose its own `host_path` can read or write anything
/// the daemon can. This type does not decide which host paths are safe to
/// expose (`/`, `/etc`, the Docker socket, ...) — that is a policy decision
/// nobody has made yet, so nothing here refuses a dangerous-but-well-formed
/// path. What is rejected at construction is a relative path on either side:
/// "relative to what" has no single right answer for `host_path` (the
/// orchestrator's cwd? the app's checkout? something else?) and is never what
/// someone configuring a bind mount actually means, while a relative
/// `container_path` is not a thing Docker accepts at all - it is the mount
/// target, and the daemon requires it absolute. Storing one anyway would
/// defer a certain failure to container-creation time, long after the sync
/// that accepted it reported success.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VolumeMount {
    pub host_path: String,
    pub container_path: String,
    #[serde(default)]
    pub read_only: bool,
}

impl VolumeMount {
    /// Construct a validated mount. See the type doc comment for exactly
    /// what "validated" does and does not mean here.
    pub fn new(
        host_path: impl Into<String>,
        container_path: impl Into<String>,
        read_only: bool,
    ) -> anyhow::Result<Self> {
        let mount = Self {
            host_path: host_path.into(),
            container_path: container_path.into(),
            read_only,
        };
        mount.validate()?;
        Ok(mount)
    }

    /// Re-run the same check `new` does. Exposed separately so a caller that
    /// deserialized a `VolumeMount` straight off the wire or out of the
    /// database (both bypass `new`) can still check it before acting on it.
    ///
    /// This alone does not decide whether `host_path` is safe to mount, only
    /// whether it is well-formed — see `validate_against_allowed_roots` for
    /// the check that actually confines it.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !Path::new(&self.host_path).is_absolute() {
            anyhow::bail!(
                "volume host path must be absolute, got '{}'",
                self.host_path
            );
        }
        if !Path::new(&self.container_path).is_absolute() {
            anyhow::bail!(
                "volume container path must be absolute, got '{}'",
                self.container_path
            );
        }
        Ok(())
    }

    /// Re-run `validate`, then additionally require `host_path` to fall
    /// under one of `allowed_roots` once both are lexically normalised.
    ///
    /// This is the check that actually confines a bind mount. `validate`
    /// alone only rejects a relative path and, per this type's own doc
    /// comment, does not decide which absolute paths are safe — that policy
    /// decision belongs to whoever owns the box, expressed as
    /// `KaienConfig::allowed_volume_roots`. Every entry point that accepts a
    /// volume from outside the process (`create_app` and `sync_app_volumes`
    /// in kaien-api) calls this, not `validate` alone, before writing.
    ///
    /// `allowed_roots` empty means no mount is ever permitted — the
    /// capability does not exist until an operator deliberately lists at
    /// least one root. This is default-deny on purpose: a config that says
    /// nothing about volumes must not be read as "anything goes".
    ///
    /// Normalisation is lexical only — `.` and `..` components are collapsed
    /// by walking the path's components, never by calling
    /// `Path::canonicalize`, because the host path frequently does not exist
    /// yet (creating it is often what a mount is *for*) and `canonicalize`
    /// fails outright on a path that is not there.
    ///
    /// Lexical is therefore not sufficient on its own, and this method is
    /// not the whole confinement story: a symlink inside an allowed root
    /// passes every textual check while Docker follows it somewhere else
    /// entirely. `confirm_resolved_within_roots` is the half that consults
    /// the filesystem, and it must be called at mount time. Callers that
    /// only store a mount call this one; callers that are about to hand a
    /// path to the daemon call both.
    pub fn validate_against_allowed_roots(&self, allowed_roots: &[PathBuf]) -> anyhow::Result<()> {
        self.validate()?;

        if allowed_roots.is_empty() {
            anyhow::bail!(
                "volume mounts are disabled: no allowed_volume_roots configured on this server"
            );
        }

        let host_path = lexically_normalize(Path::new(&self.host_path));
        let permitted = allowed_roots
            .iter()
            .map(|root| lexically_normalize(root))
            .any(|root| host_path.starts_with(&root));

        if !permitted {
            anyhow::bail!(
                "volume host path '{}' is not under any configured allowed_volume_roots",
                self.host_path
            );
        }

        Ok(())
    }

    /// Re-check confinement against the filesystem, immediately before the
    /// path is handed to the Docker daemon.
    ///
    /// Docker resolves symlinks when it binds a mount source, so a symlink
    /// planted inside an allowed root aims the mount wherever its target
    /// says while `validate_against_allowed_roots` still sees a path
    /// textually under that root.
    ///
    /// An earlier version of this type argued that planting such a symlink
    /// required host access, "a strictly higher privilege than committing to
    /// a repo". That was wrong, and the counterexample is this feature
    /// itself: an app granted a *writable* mount under an allowed root can
    /// create `<root>/escape -> /` from inside its own container, with no
    /// host access at all, after which any later manifest naming
    /// `<root>/escape` mounts the host root. The privilege the attack needs
    /// is not higher than the one this feature hands out — it is exactly the
    /// one this feature hands out.
    ///
    /// What this does NOT do is close the time-of-check/time-of-use gap, and
    /// it should not be read as claiming to: between this call and the
    /// daemon's own resolution, a symlink can still be swapped in. What it
    /// closes is the durable form of the attack — plant a link, wait for the
    /// next deploy — leaving only a race against the daemon, which needs
    /// both write access under an allowed root and precise timing. Closing
    /// the remainder would need the daemon to accept an already-opened
    /// directory handle, which the Docker API does not offer.
    pub fn confirm_resolved_within_roots(&self, allowed_roots: &[PathBuf]) -> anyhow::Result<()> {
        self.validate_against_allowed_roots(allowed_roots)?;

        let resolved = resolve_existing_prefix(Path::new(&self.host_path))?;

        // A root that cannot itself be resolved cannot confine anything, so
        // it is dropped rather than compared as text. If that leaves no
        // usable root the mount is refused: fail closed, never open.
        let permitted = allowed_roots
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .any(|root| resolved.starts_with(&root));

        if !permitted {
            anyhow::bail!(
                "volume host path '{}' resolves to '{}', which is not under any \
                 configured allowed_volume_roots",
                self.host_path,
                resolved.display()
            );
        }

        Ok(())
    }
}

/// Canonicalize as much of `path` as exists on disk, then re-append the
/// components that do not.
///
/// Canonicalizing the whole path is not available: a mount source routinely
/// does not exist until the deploy that needs it creates it, and
/// `Path::canonicalize` errors on a missing path rather than resolving what
/// it can. Resolving the deepest *existing* ancestor is enough for the
/// question being asked, because a component that does not exist cannot be a
/// symlink — only the existing prefix can redirect the path anywhere.
///
/// Existence is tested with `symlink_metadata`, not `exists`: `exists`
/// follows symlinks and so reports a dangling one as absent, which would
/// walk straight past exactly the kind of entry this function is here to
/// catch. A dangling symlink stops the walk and then fails `canonicalize`,
/// which refuses the mount — the right outcome for a source whose target
/// cannot be established.
fn resolve_existing_prefix(path: &Path) -> anyhow::Result<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();

    while existing.symlink_metadata().is_err() {
        match existing.file_name().map(|name| name.to_os_string()) {
            Some(name) => missing.push(name),
            None => anyhow::bail!(
                "volume host path '{}' has no existing ancestor to resolve against",
                path.display()
            ),
        }
        if !existing.pop() {
            anyhow::bail!(
                "volume host path '{}' has no existing ancestor to resolve against",
                path.display()
            );
        }
    }

    let mut resolved = existing.canonicalize().map_err(|e| {
        anyhow::anyhow!(
            "cannot resolve volume host path '{}': '{}' could not be resolved: {}",
            path.display(),
            existing.display(),
            e
        )
    })?;
    for name in missing.iter().rev() {
        resolved.push(name);
    }
    Ok(resolved)
}

/// Lexically resolve `.` and `..` components of `path` without touching the
/// filesystem — see `VolumeMount::validate_against_allowed_roots` for why
/// this must not be `Path::canonicalize` in disguise.
///
/// Walks components left to right: `CurDir` is dropped, `ParentDir` pops the
/// last `Normal` component if there is one, is absorbed at a root (nothing
/// above `/` to pop), and otherwise accumulates as a literal leading `..`
/// (only reachable for a relative input, which callers here never pass a
/// root-confinement check on its own — `validate` already requires
/// `host_path` to be absolute).
fn lexically_normalize(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheck {
    pub path: String,
    pub interval_secs: u32,
    pub timeout_secs: u32,
    pub retries: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "state")]
pub enum AppStatus {
    Idle,
    Building {
        started_at: DateTime<Utc>,
        log_stream_id: Uuid,
    },
    Deploying {
        started_at: DateTime<Utc>,
    },
    Running {
        container_ids: Vec<String>,
        since: DateTime<Utc>,
        health: HealthStatus,
    },
    Failed {
        error: String,
        at: DateTime<Utc>,
    },
    Stopped {
        at: DateTime<Utc>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum HealthStatus {
    Healthy,
    Unhealthy,
    Unknown,
}

// ── Deployment Log ────────────────────────────────────────────────────────────

/// A signed, immutable statement about what was deployed.
///
/// Distinct from `DeploymentLog` on purpose. The log is operational: mutable
/// while a deploy runs, full of progress lines, useful for debugging and
/// uninteresting afterwards. A receipt answers one question — *what exactly is
/// serving this domain, built from what, since when* — and must not change
/// after the fact, because its value is that someone else can check it.
///
/// Fields are deliberately content-addressed where possible: a commit SHA and
/// an image digest name specific bytes, where a branch name and an image tag
/// name whatever they currently point at.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeploymentReceipt {
    pub id: Uuid,
    pub app_id: Uuid,
    pub app_name: String,
    pub domain: String,
    /// Resolved commit the image was built from, when the source is git.
    pub commit: Option<String>,
    /// Source repository URL, so the commit can be located.
    pub source: Option<String>,
    /// Content digest of the image that ran. Not the tag.
    pub image_digest: Option<String>,
    /// The mutable reference, kept for humans; the digest is the claim.
    pub image_ref: String,
    pub trigger: DeployTrigger,
    /// Digest this deployment replaced, forming a chain per app.
    pub previous_image_digest: Option<String>,
    pub deployed_at: DateTime<Utc>,
    /// Ed25519 signature over the canonical form. None until signed.
    pub signature: Option<String>,
    /// Key that produced the signature, so verifiers know what to check against.
    pub signing_key_id: Option<String>,
    /// Present only on an agent-signed container start observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<crate::fleet::Observation>,
    /// Present on a signed local Compose deployment observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose: Option<ComposeObservation>,
}

/// Signed snapshot of the managed services in a local Compose project. The
/// inventory deliberately omits environment values and volume contents.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ComposeContainer {
    pub container_id: String,
    pub service: String,
    pub image_digest: String,
    pub config_hash: Option<String>,
    pub state: String,
    pub exit_code: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ComposeObservation {
    pub branch: String,
    pub compose_file: String,
    pub service_name: Option<String>,
    pub port: u16,
    pub route_container_id: String,
    pub containers: Vec<ComposeContainer>,
}

impl DeploymentReceipt {
    /// Canonical bytes for signing and verification.
    ///
    /// Deterministic field order, and deliberately excludes `signature` and
    /// `signing_key_id` — a signature cannot cover itself. Any change here
    /// invalidates every previously issued receipt, so treat it as a wire
    /// format rather than an implementation detail.
    pub fn signing_payload(&self) -> String {
        if let Some(compose) = &self.compose {
            // Preserve v1 and v2 signing bytes for every prior receipt.
            let payload = serde_json::to_string(&(
                self.id,
                self.app_id,
                &self.app_name,
                &self.domain,
                &self.commit,
                &self.source,
                &self.image_digest,
                &self.image_ref,
                &self.trigger,
                &self.previous_image_digest,
                self.deployed_at,
                &self.remote,
                compose,
            ))
            .expect("serializing Compose receipt fields");
            return format!("kaien-compose-receipt-v3\n{payload}");
        }
        if let Some(remote) = &self.remote {
            // The v2 tuple includes trigger and destination, with unambiguous
            // lengths and escaping. Keep the v1 bytes unchanged for local records.
            let payload = serde_json::to_string(&(
                self.id,
                self.app_id,
                &self.app_name,
                &self.domain,
                &self.commit,
                &self.source,
                &self.image_digest,
                &self.image_ref,
                &self.trigger,
                &self.previous_image_digest,
                self.deployed_at,
                remote,
            ))
            .expect("serializing deployment receipt fields");
            return format!("kaien-remote-receipt-v2\n{payload}");
        }
        format!(
            "kaien-receipt-v1\nid={}\napp={}\nname={}\ndomain={}\ncommit={}\nsource={}\ndigest={}\nimage={}\nprev={}\nat={}",
            self.id,
            self.app_id,
            self.app_name,
            self.domain,
            self.commit.as_deref().unwrap_or("-"),
            self.source.as_deref().unwrap_or("-"),
            self.image_digest.as_deref().unwrap_or("-"),
            self.image_ref,
            self.previous_image_digest.as_deref().unwrap_or("-"),
            self.deployed_at.to_rfc3339(),
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeploymentLog {
    pub id: Uuid,
    pub app_id: Uuid,
    pub trigger: DeployTrigger,
    pub status: DeployStatus,
    pub image: String,
    /// Resolved commit this deploy built from, carried from the build step to
    /// the receipt issued at the end. Not persisted with the log: the receipt is
    /// the durable record, and two copies would drift.
    #[serde(default, skip_serializing)]
    pub commit: Option<String>,
    pub old_containers: Vec<String>,
    pub new_containers: Vec<String>,
    pub log: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl DeploymentLog {
    pub fn new(id: Uuid, app_id: Uuid, trigger: DeployTrigger) -> Self {
        Self {
            id,
            app_id,
            trigger,
            status: DeployStatus::Running,
            image: String::new(),
            commit: None,
            old_containers: vec![],
            new_containers: vec![],
            log: String::new(),
            started_at: Utc::now(),
            finished_at: None,
        }
    }

    pub fn append(&mut self, line: &str) {
        if !self.log.is_empty() {
            self.log.push('\n');
        }
        self.log.push_str(line);
        tracing::info!("{}", line);
    }

    pub fn finish(&mut self, status: DeployStatus) {
        self.status = status;
        self.finished_at = Some(Utc::now());
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum DeployTrigger {
    /// An opted-in, signed project baseline followed a public main update.
    DengelPublication {
        commit: String,
    },
    Dengel {
        node_id: Uuid,
        image: String,
        commit: String,
        rollback: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact_digest: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_image_digest: Option<String>,
    },
    Manual {
        user: String,
    },
    Webhook {
        provider: WebhookProvider,
        commit: String,
        author: String,
    },
    Api,
    Rollback {
        from_deploy_id: String,
        to_deploy_id: String,
    },
    /// An agent acting over MCP. Recorded in the receipt so a deployment can be
    /// attributed to a specific credential rather than to "the API".
    Agent {
        agent_id: String,
        agent_name: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum DeployStatus {
    Running,
    Success,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum WebhookProvider {
    GitHub,
    Gitea,
    GitLab,
    Forgejo,
}

// ── Service ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    pub id: Uuid,
    pub name: String,
    pub template: ServiceTemplate,
    pub volume: Option<String>,
    pub status: AppStatus,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum ServiceTemplate {
    Postgres { version: String },
    Redis { version: String },
    Valkey { version: String },
    SurrealDB { version: String },
    Minio { version: String },
    Custom { image: String, tag: String },
}

impl ServiceTemplate {
    pub fn image_tag(&self) -> (String, String) {
        match self {
            ServiceTemplate::Postgres { version } => ("postgres".into(), version.clone()),
            ServiceTemplate::Valkey { version } => ("valkey/valkey".into(), version.clone()),
            ServiceTemplate::Redis { version } => ("redis".into(), version.clone()),
            ServiceTemplate::SurrealDB { version } => {
                ("surrealdb/surrealdb".into(), version.clone())
            }
            ServiceTemplate::Minio { version } => ("minio/minio".into(), version.clone()),
            ServiceTemplate::Custom { image, tag } => (image.clone(), tag.clone()),
        }
    }

    pub fn default_port(&self) -> u16 {
        match self {
            ServiceTemplate::Postgres { .. } => 5432,
            ServiceTemplate::Redis { .. } | ServiceTemplate::Valkey { .. } => 6379,
            ServiceTemplate::SurrealDB { .. } => 8000,
            ServiceTemplate::Minio { .. } => 9000,
            ServiceTemplate::Custom { .. } => 3000,
        }
    }
}

// ── Encrypted env var ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedEnvVar {
    pub id: Uuid,
    pub app_id: Option<Uuid>,
    pub service_id: Option<Uuid>,
    pub key: String,
    /// AES-256-GCM encrypted, base64-encoded nonce || ciphertext
    pub value: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryAuth {
    pub username: String,
    pub password_file: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitSource {
    /// Optional UTC weekly windows for automatic publication admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_windows: Option<Vec<DeploymentWindow>>,
    /// Directory roots and direct dependencies. An absent graph disables skipping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<std::collections::BTreeMap<String, Vec<String>>>,
    pub repository: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default = "default_root")]
    pub subdirectory: String,
    pub token_file: Option<PathBuf>,
    pub env_file: Option<PathBuf>,
    #[serde(default)]
    pub auto_deploy: bool,
    pub webhook_secret_file: Option<PathBuf>,
}
/// Monday is 1 and Sunday is 7. A window crossing midnight belongs to
/// the day on which it starts. The start is inclusive, the end exclusive.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeploymentWindow {
    pub days: Vec<u8>,
    pub start: String,
    pub end: String,
}

impl DeploymentWindow {
    fn bounds(&self) -> anyhow::Result<(u32, u32)> {
        use chrono::{NaiveTime, Timelike};
        let parse = |value: &str| -> anyhow::Result<u32> {
            anyhow::ensure!(
                value.len() == 5
                    && value.as_bytes()[2] == b':'
                    && value
                        .bytes()
                        .enumerate()
                        .all(|(i, b)| i == 2 || b.is_ascii_digit()),
                "Use HH:MM UTC"
            );
            let time = NaiveTime::parse_from_str(value, "%H:%M")?;
            Ok(time.hour() * 60 + time.minute())
        };
        let (start, end) = (parse(&self.start)?, parse(&self.end)?);
        anyhow::ensure!(
            start != end,
            "Deployment window must have a nonzero duration"
        );
        anyhow::ensure!(
            !self.days.is_empty() && self.days.iter().all(|d| (1..=7).contains(d)),
            "Use ISO weekdays 1 through 7"
        );
        Ok((start, end))
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        self.bounds().map(|_| ())
    }

    pub fn contains(&self, now: DateTime<Utc>) -> anyhow::Result<bool> {
        use chrono::{Datelike, Timelike};
        let (start, end) = self.bounds()?;
        let today = now.weekday().number_from_monday() as u8;
        let yesterday = now.weekday().pred().number_from_monday() as u8;
        let minute = now.hour() * 60 + now.minute();
        Ok(if start < end {
            self.days.contains(&today) && (start..end).contains(&minute)
        } else {
            (self.days.contains(&today) && minute >= start)
                || (self.days.contains(&yesterday) && minute < end)
        })
    }
}

impl GitSource {
    pub fn validate_windows(&self) -> anyhow::Result<()> {
        if let Some(windows) = &self.deployment_windows {
            anyhow::ensure!(
                !windows.is_empty() && windows.len() <= 32,
                "Configure 1 to 32 deployment windows"
            );
            for window in windows {
                window.validate()?;
            }
        }
        Ok(())
    }

    pub fn window_open(&self, now: DateTime<Utc>) -> anyhow::Result<bool> {
        let Some(windows) = &self.deployment_windows else {
            return Ok(true);
        };
        anyhow::ensure!(
            !windows.is_empty() && windows.len() <= 32,
            "Configure 1 to 32 deployment windows"
        );
        let mut open = false;
        for window in windows {
            open |= window.contains(now)?;
        }
        Ok(open)
    }

    /// None means admission is already open (including an unscheduled source).
    pub fn next_window_open(&self, now: DateTime<Utc>) -> anyhow::Result<Option<DateTime<Utc>>> {
        use chrono::{Datelike, Days};
        if self.window_open(now)? {
            return Ok(None);
        }
        let mut next = None;
        for window in self.deployment_windows.as_deref().unwrap_or_default() {
            let (start, _) = window.bounds()?;
            for days in 0..=7 {
                let Some(date) = now.date_naive().checked_add_days(Days::new(days)) else {
                    continue;
                };
                if window
                    .days
                    .contains(&(date.weekday().number_from_monday() as u8))
                {
                    let candidate = date
                        .and_hms_opt(start / 60, start % 60, 0)
                        .unwrap()
                        .and_utc();
                    if candidate > now && next.is_none_or(|old| candidate < old) {
                        next = Some(candidate);
                    }
                }
            }
        }
        Ok(next)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebPreviewListener {
    pub domain: String,
    pub bind: std::net::SocketAddr,
    pub certificate: PathBuf,
    pub key: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewSource {
    #[serde(default, skip_serializing_if = "is_false")]
    pub vercel: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_env_file: Option<PathBuf>,
    /// Optional GitHub webhook signing secret, stored outside the checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_webhook_secret_file: Option<PathBuf>,
    /// Optional read-only GitHub credential for private repository fetches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_read_token_file: Option<PathBuf>,
    /// Optional GitHub credential with pull request comment write access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_review_token_file: Option<PathBuf>,
    /// Public HTTPS origin of the authenticated Kaien dashboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_review_origin: Option<String>,
    /// Select the read-only, browser-only contract for this trusted source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_port: Option<u16>,
    pub repository: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default = "default_root")]
    pub subdirectory: String,
    #[serde(default)]
    pub preview_first: bool,
    #[serde(default = "preview_ttl")]
    pub ttl_seconds: u64,
    /// Operator assertion, separate from the workload's declaration.
    pub migration: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn preview_ttl() -> u64 {
    1800
}

fn default_branch() -> String {
    "main".into()
}
fn default_root() -> String {
    ".".into()
}
fn github_default() -> bool {
    true
}

/// Named, trusted source on this controller. Paths never come from remote callers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSource {
    pub path: PathBuf,
    pub env_file: Option<PathBuf>,
}

/// Operator-selected, disposable Cloudflare Workers preview experiment.
/// The token is read from a private file, separately from ACME credentials.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudflarePreviewConfig {
    pub account_id: String,
    pub worker_id: String,
    pub account_subdomain: String,
    pub preview_name: String,
    pub owner_tag: String,
    pub token_file: PathBuf,
}

// ── Global config ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KaienConfig {
    pub domain: String,
    pub admin_password_hash: String,
    pub encryption_key: String,
    pub acme_email: String,
    pub acme_staging: bool,
    /// Cloudflare API token with `Zone:DNS:Edit` permission.
    /// When set, ACME uses DNS-01 challenge (works behind CF proxy).
    /// When absent, falls back to HTTP-01 (requires grey-cloud).
    #[serde(default)]
    pub cloudflare_api_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloudflare_preview: Option<CloudflarePreviewConfig>,
    /// Additional hostnames that should also serve the admin UI, beyond `domain`.
    /// Empty by default — an instance inherits no operator's domain but its own.
    #[serde(default)]
    pub admin_aliases: Vec<String>,
    /// Upstream proxy addresses whose `X-Forwarded-Proto` is believed.
    /// Empty by default: the header is client-controlled, so trusting it from
    /// anyone lets any client suppress the HTTPS redirect.
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
    /// Host path prefixes an app's `volumes` may bind-mount from. Enforced by
    /// `VolumeMount::validate_against_allowed_roots`, which every entry point
    /// that accepts a volume (see its own doc comment) calls before writing.
    ///
    /// Empty by default, and empty means no mounts are permitted at all — not
    /// "any path", which is the more permissive-looking but wrong default.
    /// `kaien.yaml`, the manifest volumes are configured through, is
    /// repository-owned, so anyone who can commit to an app's repo can name
    /// any `host_path` unless the box owner has confined it — including `/`
    /// or the Docker socket's directory, either of which hands the container
    /// whatever privileges the Docker daemon runs with. This field is the
    /// operator's explicit opt-in: the capability does not exist until they
    /// list the roots they are willing to expose.
    #[serde(default)]
    pub allowed_volume_roots: Vec<PathBuf>,
    /// Exact app names for which local Docker runs a signal-forwarding init.
    /// Leave other apps on the Docker daemon's own default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docker_init_apps: Vec<String>,
    #[serde(default)]
    pub project_sources: std::collections::BTreeMap<String, ProjectSource>,
    #[serde(default)]
    pub capacity: Option<Capacity>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sleep: std::collections::BTreeMap<String, SleepPolicy>,
    #[serde(default)]
    pub git_sources: std::collections::BTreeMap<String, GitSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_web: Option<WebPreviewListener>,
    /// Trusted staging sources only. Never inherit a deployment alias or its inputs.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub preview_sources: std::collections::BTreeMap<String, PreviewSource>,
    #[serde(default = "github_default")]
    pub github_enabled: bool,
    /// Unset inherits the previous controller policy for direct access.
    #[serde(default)]
    pub dengel_enabled: Option<bool>,
    /// Used only until an operator selects a view in their own local profile.
    #[serde(default)]
    pub guided_by_default: bool,
    #[serde(default)]
    pub registry_auth: std::collections::BTreeMap<String, RegistryAuth>,
    /// Credential presented by the local CLI. Distinct from the password hash
    /// so it can be rotated without changing the operator's password, and so
    /// that reading the hash is no longer equivalent to being an administrator.
    /// Generated on first start when empty.
    #[serde(default)]
    pub cli_token: String,
    /// Route managed containers' HTTP traffic through a logging proxy, so what a
    /// workload reached can be recorded alongside what was deployed.
    ///
    /// Off by default: turning it on changes the runtime environment of every
    /// managed container, which should be a decision rather than something that
    /// arrives with an upgrade.
    /// Agents permitted to operate this instance over MCP.
    ///
    /// One entry per agent, holding a hash rather than the token — reading this
    /// file does not yield a usable credential.
    #[serde(default)]
    pub agents: Vec<crate::agents::AgentKey>,
    #[serde(default)]
    pub egress_observation: bool,
    /// Where that proxy lives. Defaults to `http://kaien-egress:3128`.
    #[serde(default)]
    pub egress_proxy_url: Option<String>,
    /// Webhook to POST a JSON alert to on deploy failure, cert renewal
    /// failure, or a remote server going offline/recovering.
    ///
    /// Unset by default: kaien previously had no way to say anything went
    /// wrong except a person going looking, which is how 31 expired
    /// certificates served production traffic undetected.
    #[serde(default)]
    pub alert_webhook_url: Option<String>,
    /// Legacy shared MCP token. Migrated into a hashed read-only AgentKey and
    /// cleared on startup; retained only so pre-agent config files deserialize.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mcp_read_key: String,
    pub data_dir: PathBuf,
    pub docker_socket: PathBuf,
    pub http_port: u16,
    pub https_port: u16,
    pub admin_port: u16,
}

impl KaienConfig {
    /// Parsed `trusted_proxies`, skipping entries that are not IP addresses.
    pub fn trusted_proxies(&self) -> Vec<std::net::IpAddr> {
        self.trusted_proxies
            .iter()
            .filter_map(|s| match s.trim().parse() {
                Ok(ip) => Some(ip),
                Err(_) => {
                    tracing::warn!("Ignoring unparseable trusted_proxies entry: {:?}", s);
                    None
                }
            })
            .collect()
    }
}

impl Default for KaienConfig {
    fn default() -> Self {
        Self {
            domain: "localhost".into(),
            admin_password_hash: String::new(),
            encryption_key: String::new(),
            acme_email: String::new(),
            acme_staging: true,
            cloudflare_api_token: None,
            cloudflare_preview: None,
            admin_aliases: Vec::new(),
            trusted_proxies: Vec::new(),
            allowed_volume_roots: Vec::new(),
            docker_init_apps: Vec::new(),
            project_sources: Default::default(),
            capacity: None,
            sleep: Default::default(),
            git_sources: Default::default(),
            preview_web: None,
            preview_sources: Default::default(),
            github_enabled: true,
            dengel_enabled: None,
            guided_by_default: true,
            registry_auth: Default::default(),
            cli_token: String::new(),
            agents: Vec::new(),
            egress_observation: false,
            egress_proxy_url: None,
            alert_webhook_url: None,
            mcp_read_key: String::new(),
            data_dir: PathBuf::from("/var/lib/kaien"),
            docker_socket: PathBuf::from("/var/run/docker.sock"),
            http_port: 80,
            https_port: 443,
            admin_port: 3900,
        }
    }
}

// ── Servers ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Server {
    pub id: Uuid,
    pub name: String,
    pub hostname: String,
    pub agent_url: String,
    /// Encrypted at rest and never returned by serialization.
    #[serde(skip_serializing)]
    pub agent_token: String,
    pub status: ServerStatus,
    pub last_seen: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

// ── Server Metrics ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerMetricsRecord {
    pub id: Option<i64>,
    pub server_id: String,
    pub cpu_percent: f64,
    pub memory_used_mb: f64,
    pub memory_total_mb: f64,
    pub disk_used_gb: f64,
    pub disk_total_gb: f64,
    pub container_count: i64,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state")]
pub enum ServerStatus {
    Online { latency_ms: u32 },
    Offline { since: DateTime<Utc> },
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SleepPolicy {
    pub app: String,
    pub idle_seconds: u64,
    pub stateless_http: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capacity {
    pub host_mib: u32,
    pub host_mcpu: u32,
    pub app_mib: u32,
    pub app_mcpu: u32,
    pub monthly_cents: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::VolumeMount;
    use std::path::PathBuf;

    /// Property 4 of the volume-mounts feature: a bind mount is a privilege
    /// escalation surface, so a relative host path — which has no single
    /// answer for "relative to what" — must be refused rather than silently
    /// resolved against whatever the orchestrator's cwd happens to be.
    #[test]
    fn volume_mount_rejects_a_relative_host_path() {
        let result = VolumeMount::new("relative/path", "/app/bin", true);
        assert!(
            result.is_err(),
            "a relative host path must be rejected, got {result:?}"
        );
    }

    #[test]
    fn volume_mount_accepts_an_absolute_host_path() {
        let mount = VolumeMount::new("/srv/kaien/artifacts/current", "/app/bin", true)
            .expect("an absolute host path must be accepted");
        assert_eq!(mount.host_path, "/srv/kaien/artifacts/current");
        assert_eq!(mount.container_path, "/app/bin");
        assert!(mount.read_only);
    }

    // ── Confining mounts to operator-configured roots ────────────────────

    /// With no `allowed_volume_roots` configured, every volume is refused —
    /// the capability does not exist until an operator opts in, so an empty
    /// allowlist must not be read as "unrestricted".
    #[test]
    fn validate_against_allowed_roots_refuses_everything_when_none_are_configured() {
        let mount = VolumeMount::new("/srv/dengel/data", "/app/data", false).unwrap();
        let result = mount.validate_against_allowed_roots(&[]);
        assert!(
            result.is_err(),
            "an empty allowlist must refuse every mount, got {result:?}"
        );
    }

    /// The ordinary case: a host path genuinely under a configured root is
    /// accepted.
    #[test]
    fn validate_against_allowed_roots_accepts_a_path_under_an_allowed_root() {
        let mount = VolumeMount::new("/srv/dengel/data", "/app/data", false).unwrap();
        let allowed = [PathBuf::from("/srv/dengel")];
        assert!(mount.validate_against_allowed_roots(&allowed).is_ok());
    }

    /// `..` must not be able to walk a path back out of an allowed root just
    /// because the un-normalised string still starts with it — the host
    /// path has to be lexically normalised before the boundary check runs,
    /// not after.
    #[test]
    fn validate_against_allowed_roots_refuses_dot_dot_escaping_the_root() {
        let mount = VolumeMount::new("/srv/dengel/../../etc", "/app/data", false).unwrap();
        let allowed = [PathBuf::from("/srv/dengel")];
        let result = mount.validate_against_allowed_roots(&allowed);
        assert!(
            result.is_err(),
            "'..' escaping the allowed root must be refused, got {result:?}"
        );
    }

    /// A sibling directory that merely shares a textual prefix with an
    /// allowed root (`/srv/dengel-evil` vs. `/srv/dengel`) must not pass —
    /// a naive `str::starts_with` would accept it, which is exactly the
    /// classic way an allowlist leaks. The boundary check has to compare
    /// path components, not characters.
    #[test]
    fn validate_against_allowed_roots_refuses_a_sibling_sharing_a_textual_prefix() {
        let mount = VolumeMount::new("/srv/dengel-evil/data", "/app/data", false).unwrap();
        let allowed = [PathBuf::from("/srv/dengel")];
        let result = mount.validate_against_allowed_roots(&allowed);
        assert!(
            result.is_err(),
            "'/srv/dengel-evil' must not be accepted just because it starts with the \
             string '/srv/dengel', got {result:?}"
        );
    }

    /// A relative host path must still be refused even with roots
    /// configured — `validate_against_allowed_roots` re-runs `validate`
    /// first rather than jumping straight to the boundary check.
    #[test]
    fn validate_against_allowed_roots_still_refuses_a_relative_host_path() {
        let mount = VolumeMount {
            host_path: "relative/path".into(),
            container_path: "/app/data".into(),
            read_only: false,
        };
        let allowed = [PathBuf::from("/srv/dengel")];
        let result = mount.validate_against_allowed_roots(&allowed);
        assert!(
            result.is_err(),
            "a relative host path must be rejected even with roots configured, got {result:?}"
        );
    }

    // ── Rejecting a container path Docker would refuse ───────────────────

    /// Only `host_path` used to be validated, so `container_path: "app/bin"`
    /// was accepted and stored. `volume_mounts` then passes it straight to
    /// Docker as the mount target, which must be absolute - so the sync
    /// reported success and the *next deploy* failed at container creation,
    /// far away from the change that caused it.
    #[test]
    fn volume_mount_rejects_a_relative_container_path() {
        let result = VolumeMount::new("/srv/kaien/artifacts", "app/bin", true);
        assert!(
            result.is_err(),
            "a relative container path must be rejected, got {result:?}"
        );
    }

    #[test]
    fn volume_mount_rejects_an_empty_container_path() {
        let result = VolumeMount::new("/srv/kaien/artifacts", "", true);
        assert!(
            result.is_err(),
            "an empty container path must be rejected, got {result:?}"
        );
    }

    // ── Resolving symlinks at mount time ─────────────────────────────────

    /// The escalation the lexical check alone does not stop: a symlink
    /// inside an allowed root is textually under that root, and Docker
    /// follows it out. An app with a writable mount under the root can
    /// create this from inside its own container - no host access needed -
    /// so `validate_against_allowed_roots` passing is not sufficient.
    #[test]
    fn confirm_resolved_within_roots_refuses_a_symlink_out_of_an_allowed_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("allowed");
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();

        let host_path = root.join("escape").join("secret");
        let mount = VolumeMount::new(host_path.to_str().unwrap(), "/app/data", false).unwrap();
        let roots = vec![root.clone()];

        // The lexical check is satisfied - which is exactly the problem.
        mount
            .validate_against_allowed_roots(&roots)
            .expect("the lexical check sees a path textually under the root");

        let result = mount.confirm_resolved_within_roots(&roots);
        assert!(
            result.is_err(),
            "a symlink pointing out of an allowed root must be refused at mount time, \
             got {result:?}"
        );
    }

    /// The check must not reject the ordinary case it exists to permit: a
    /// path under an allowed root whose leaf does not exist yet, because
    /// creating it is frequently what the mount is for.
    #[test]
    fn confirm_resolved_within_roots_accepts_a_not_yet_existing_path_under_a_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("allowed");
        std::fs::create_dir(&root).unwrap();

        let host_path = root.join("artifacts").join("current");
        let mount = VolumeMount::new(host_path.to_str().unwrap(), "/app/bin", true).unwrap();

        mount
            .confirm_resolved_within_roots(&[root])
            .expect("a path under an allowed root must be accepted before it exists");
    }

    /// A dangling symlink is refused rather than walked past. `Path::exists`
    /// follows symlinks and reports one as absent, which would treat the
    /// link as a component still to be created - precisely the entry the
    /// check is here to catch - so existence is tested with
    /// `symlink_metadata` instead.
    #[test]
    fn confirm_resolved_within_roots_refuses_a_dangling_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("allowed");
        std::fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), root.join("dangling")).unwrap();

        let host_path = root.join("dangling");
        let mount = VolumeMount::new(host_path.to_str().unwrap(), "/app/data", false).unwrap();

        let result = mount.confirm_resolved_within_roots(&[root]);
        assert!(
            result.is_err(),
            "a dangling symlink must be refused, got {result:?}"
        );
    }

    /// Fail closed: a configured root that does not resolve confines
    /// nothing, and must not fall back to a textual comparison that would
    /// let the mount through.
    #[test]
    fn confirm_resolved_within_roots_refuses_when_no_root_resolves() {
        let tmp = tempfile::tempdir().unwrap();

        // Configured, lexically matching, but not present on disk.
        let phantom = tmp.path().join("allowed-but-gone");
        std::fs::create_dir(&phantom).unwrap();
        let mount_under_phantom =
            VolumeMount::new(phantom.join("data").to_str().unwrap(), "/app/data", false).unwrap();
        std::fs::remove_dir(&phantom).unwrap();

        let result = mount_under_phantom.confirm_resolved_within_roots(&[phantom]);
        assert!(
            result.is_err(),
            "an unresolvable root must confine nothing, got {result:?}"
        );
    }
}

#[cfg(test)]
mod deployment_window_tests {
    use super::*;

    #[test]
    fn weekly_windows_are_half_open_including_overnight_and_week_wrap() {
        let window = DeploymentWindow {
            days: vec![7],
            start: "22:00".into(),
            end: "02:00".into(),
        };
        for (now, expected) in [
            ("2026-12-20T21:59:59Z", false),
            ("2026-12-20T22:00:00Z", true),
            ("2026-12-21T01:59:59Z", true),
            ("2026-12-21T02:00:00Z", false),
            ("2026-12-21T22:00:00Z", false),
        ] {
            assert_eq!(
                window.contains(now.parse().unwrap()).unwrap(),
                expected,
                "{now}"
            );
        }
        let window = DeploymentWindow {
            days: vec![1],
            start: "09:00".into(),
            end: "17:00".into(),
        };
        assert!(window
            .contains("2026-12-21T09:00:00Z".parse().unwrap())
            .unwrap());
        assert!(!window
            .contains("2026-12-21T17:00:00Z".parse().unwrap())
            .unwrap());
    }

    #[test]
    fn next_window_and_legacy_serialization() {
        let mut source: GitSource = serde_json::from_value(serde_json::json!({
            "repository":"https://git.dengel.dev/demo/site.git", "auto_deploy":true
        }))
        .unwrap();
        let now = "2026-12-21T18:00:00Z".parse().unwrap();
        assert!(source.window_open(now).unwrap());
        assert!(serde_json::to_value(&source)
            .unwrap()
            .get("deployment_windows")
            .is_none());
        source.deployment_windows = Some(vec![
            DeploymentWindow {
                days: vec![1],
                start: "09:00".into(),
                end: "17:00".into(),
            },
            DeploymentWindow {
                days: vec![3],
                start: "11:30".into(),
                end: "12:30".into(),
            },
        ]);
        assert_eq!(
            source.next_window_open(now).unwrap(),
            Some("2026-12-23T11:30:00Z".parse().unwrap())
        );
        assert_eq!(
            source
                .next_window_open("2026-12-23T11:30:00Z".parse().unwrap())
                .unwrap(),
            None
        );
        source.deployment_windows = Some(vec![]);
        assert!(source.window_open(now).is_err());
    }

    #[test]
    fn invalid_windows_fail_closed() {
        for (days, start, end) in [
            (vec![], "09:00", "17:00"),
            (vec![8], "09:00", "17:00"),
            (vec![1], "24:00", "17:00"),
            (vec![1], "09:00", "09:00"),
            (vec![1], "9:00", "17:00"),
        ] {
            assert!(DeploymentWindow {
                days,
                start: start.into(),
                end: end.into()
            }
            .validate()
            .is_err());
        }
    }
}
