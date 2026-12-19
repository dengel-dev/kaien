use super::*;
use kaien_state::receipts::{verify_signature, ReceiptSigner};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Verdict {
    Passed,
    Failed,
    #[default]
    Inconclusive,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Checks {
    pub route: Verdict,
    pub worker: Verdict,
    pub runtime: Verdict,
}

impl Checks {
    pub fn passed(&self) -> bool {
        [&self.route, &self.worker, &self.runtime]
            .iter()
            .all(|v| **v == Verdict::Passed)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Contract {
    pub route: String,
    pub jobs: String,
    pub migration: String,
}

impl Contract {
    pub fn parse(raw: &[u8]) -> Result<Self> {
        ensure!(raw.len() <= 4096, "Preview contract too large");
        let value: Self =
            serde_json::from_slice(raw).map_err(|_| anyhow!("Check kaien-preview.json"))?;
        for path in [&value.route, &value.jobs] {
            ensure!(
                path.len() <= 80
                    && path.starts_with('/')
                    && path[1..].split('/').all(|segment| !segment.is_empty()
                        && segment
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))),
                "Use fixed relative preview paths"
            );
        }
        ensure!(
            matches!(
                value.migration.as_str(),
                "none" | "compatible" | "incompatible" | "unknown"
            ),
            "Invalid migration assessment"
        );
        Ok(value)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct Target {
    #[serde(default)]
    pub github_event: Option<super::GithubEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_review_digest: Option<String>,
    pub live: Option<Uuid>,
    pub previous: Option<Uuid>,
    pub generation: u64,
    pub latest: Option<Uuid>,
    pub seen: Option<String>,
    // Persist the prior route before a provisional switch. Restore on restart.
    pub pending: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Item {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<kaien_build::source::analysis::vercel::RoutingPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migration_plan_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_port: Option<u16>,
    pub id: Uuid,
    pub source: String,
    pub repository: String,
    pub commit: String,
    pub image_digest: String,
    pub config_hash: String,
    pub policy_hash: String,
    pub migration: String,
    pub contract: Contract,
    pub owner: String,
    pub expires_at: chrono::DateTime<Utc>,
    pub status: String,
    pub checks: Checks,
    pub events: Vec<Value>,
    pub approval_id: Option<String>,
    pub requester: Option<String>,
    pub reviewer: Option<String>,
    pub receipt: Option<Value>,
    pub generation: u64,
    pub previous_live_id: Option<Uuid>,
    pub previous_revision: Option<Value>,
    pub verified_job: Option<String>,
    pub cleaned: bool,
}

pub(super) fn digest(v: &impl Serialize) -> Result<String> {
    Ok(format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(v)?)
    ))
}

impl Item {
    pub fn terminal(&self) -> bool {
        matches!(self.status.as_str(), "expired" | "destroyed")
    }
    pub fn safe(&self) -> bool {
        self.web_port.is_none() && matches!(self.migration.as_str(), "none" | "compatible")
    }
    pub fn event(&mut self, action: &str, actor: &str) {
        self.events
            .push(json!({"action":action,"actor":actor,"at":Utc::now()}));
        if self.events.len() > 64 {
            self.events.remove(0);
        }
    }
    pub fn invalidate(&mut self) {
        self.approval_id = None;
        self.requester = None;
        self.reviewer = None;
        self.receipt = None;
    }
    fn binding(&self) -> Value {
        json!({"type":"kaien-preview-v1","environment":"staging","id":self.id,"source":self.source,
            "repository":self.repository,"commit":self.commit,"image_digest":self.image_digest,
            "config_hash":self.config_hash,"policy_hash":self.policy_hash,"contract":self.contract,"migration":self.migration,"checks":self.checks,
            "previous_live_id":self.previous_live_id,"generation":self.generation,
            "previous_revision":self.previous_revision,"verified_job":self.verified_job,
            "recovery_limit":"Compatible image only. No schema, volume or queue restoration.",
            "expires_at":self.expires_at,"requester":self.requester})
    }
    pub fn sign(&mut self, key: &ReceiptSigner, action: &str, actor: &str) -> Result<()> {
        let mut payload = self.binding();
        payload["action"] = json!(action);
        payload["actor"] = json!(actor);
        payload["at"] = json!(Utc::now());
        payload["approval_id"] = json!(self.approval_id);
        payload["reviewer"] = json!(self.reviewer);
        self.receipt = Some(
            json!({"signature":key.sign_preview(&payload)?,"payload":payload,"signing_key_id":key.key_id()}),
        );
        Ok(())
    }
    pub fn check_signature(&self, key: &ReceiptSigner, action: &str) -> Result<()> {
        let r = self
            .receipt
            .as_ref()
            .context("Review the candidate again")?;
        let p = &r["payload"];
        ensure!(
            p["action"] == action
                && p["approval_id"] == json!(self.approval_id)
                && p["reviewer"] == json!(self.reviewer)
                && self
                    .binding()
                    .as_object()
                    .unwrap()
                    .iter()
                    .all(|(k, v)| &p[k] == v)
                && r["signing_key_id"] == key.key_id()
                && verify_signature(
                    &key.key_id(),
                    &serde_json::to_vec(p)?,
                    r["signature"].as_str().unwrap_or_default()
                ),
            "Receipt mismatch. Review again"
        );
        Ok(())
    }

    pub fn request(&mut self, t: &Target, key: &ReceiptSigner, actor: &str) -> Result<()> {
        ensure!(
            self.status == "ready"
                && self.checks.passed()
                && self.verified_job.is_some()
                && self.safe()
                && t.latest == Some(self.id),
            "Verify the latest compatible candidate first"
        );
        self.previous_live_id = t.live;
        self.generation = t.generation;
        self.requester = Some(actor.to_owned());
        self.approval_id = Some(digest(&(self.binding(), Uuid::new_v4()))?);
        self.status = "requested".into();
        self.sign(key, "request", actor)
    }

    pub fn guard(
        &self,
        t: &Target,
        key: &ReceiptSigner,
        approval: Option<&str>,
        action: &str,
    ) -> Result<()> {
        ensure!(
            approval.is_some()
                && self.approval_id.as_deref() == approval
                && self.previous_live_id == t.live
                && self.generation == t.generation
                && t.latest == Some(self.id)
                && self.checks.passed()
                && self.verified_job.is_some()
                && self.safe()
                && self.expires_at > Utc::now(),
            "Approval is stale. Review the latest candidate and serving revision"
        );
        self.check_signature(key, action)
    }

    pub fn view(&self, db: &Ledger) -> Value {
        let t = db.target(&self.source);
        let live = t.live.and_then(|id| db.items.get(&id));
        let rollback = t.previous.and_then(|id| db.items.get(&id));
        let reason = if rollback.is_none() {
            Some("No previous staging release")
        } else if !live.is_some_and(Item::safe) || !rollback.is_some_and(Item::safe) {
            Some("Recovery plan required")
        } else {
            None
        };
        json!({"web":self.web_port.is_some(),"id":self.id,"source":self.source,"environment":"staging","repository":self.repository,
            "commit":self.commit,"image_digest":self.image_digest,"config_hash":self.config_hash,
            "migration":self.migration,"status":self.status,"checks":self.checks,"expires_at":self.expires_at,
            "review_url":format!("/previews?id={}",self.id),"url":format!("/api/previews/{}/open",self.id),"log_ref":format!("/api/previews/{}/events",self.id),
            "approval_id":self.approval_id,"live_id":t.live,"live_commit":live.map(|i|&i.commit),
            "live_url":format!("/api/previews/live/{}",self.source),"rollback_id":t.previous,
            "rollback_reason":reason,"receipt":self.receipt,"events":self.events,"verified_job":self.verified_job})
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Ledger {
    pub items: BTreeMap<Uuid, Item>,
    pub targets: BTreeMap<String, Target>,
}

impl Ledger {
    pub fn target(&self, name: &str) -> Target {
        self.targets.get(name).cloned().unwrap_or_default()
    }
    fn path(s: &AppState) -> std::path::PathBuf {
        s.config.data_dir.join("preview-state-v1.json")
    }
    pub fn read(s: &AppState) -> Result<Self> {
        match std::fs::read(Self::path(s)) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(|_| anyhow!("Preview state invalid")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            _ => bail!("Cannot read preview state"),
        }
    }
    pub fn save(&self, s: &AppState) -> Result<()> {
        let path = Self::path(s);
        let tmp = path.with_extension(Uuid::new_v4().to_string());
        let result = (|| -> Result<()> {
            let mut f = std::fs::OpenOptions::new()
                .mode(0o600)
                .create_new(true)
                .write(true)
                .open(&tmp)?;
            f.write_all(&serde_json::to_vec(self)?)?;
            f.sync_all()?;
            std::fs::rename(&tmp, path)?;
            std::fs::File::open(&s.config.data_dir)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result.map_err(|_| anyhow!("Cannot save preview state"))
    }
}
