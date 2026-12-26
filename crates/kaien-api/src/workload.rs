//! Shared application inputs for local and controller-side deployment.
use crate::handlers::projects::validate_route;
use kaien_config::score;
use kaien_state::Service;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

use anyhow::{bail, ensure, Context, Result};
use kaien_config::score::Binding;
use kaien_state::ServiceTemplate;
use std::{collections::BTreeMap, fs, path::Path};
pub fn read_file(path: &Path, outside: Option<&Path>) -> Result<String> {
    let meta = path
        .symlink_metadata()
        .context("Expected a readable input file")?;
    ensure!(
        meta.is_file() && meta.len() <= 1024 * 1024,
        "Expected a regular file of at most 1 MiB"
    );
    if let Some(root) = outside {
        ensure!(
            !path.canonicalize()?.starts_with(root),
            "Keep operator config and runtime inputs outside the project"
        );
    }
    Ok(fs::read_to_string(path)?)
}

pub fn env_file(text: &str) -> Result<BTreeMap<String, String>> {
    let mut vars = BTreeMap::new();
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
    {
        let (key, value) = line
            .split_once('=')
            .context("Expected KEY=value in runtime inputs")?;
        ensure!(
            !key.is_empty()
                && key.len() <= 256
                && !key.as_bytes()[0].is_ascii_digit()
                && key.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
                && !value.contains('\0')
                && value.len() <= 16384
                && vars.insert(key.to_owned(), value.to_owned()).is_none(),
            "Invalid or duplicate runtime input"
        );
    }
    Ok(vars)
}

fn template(binding: &Binding, version: &str) -> Result<ServiceTemplate> {
    let version = version.to_string();
    let t = match binding.kind.as_str() {
        "postgres" => ServiceTemplate::Postgres { version },
        "valkey" => ServiceTemplate::Valkey { version },
        _ => bail!("Unsupported Score resource"),
    };
    kaien_orchestrator::services::validate_template(&t)?;
    Ok(t)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub source: Option<String>,
    pub repository: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub branch: Option<String>,
    pub subdirectory: Option<String>,
    pub score_yaml: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose_yaml: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_service: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub static_files: Option<Vec<kaien_build::static_site::Asset>>,
    pub builder: Option<String>,
    pub name: Option<String>,
    pub domain: Option<String>,
    pub port: Option<u16>,
    pub health_path: Option<String>,
    pub inputs: BTreeMap<String, String>,
    pub bind: Vec<String>,
    pub provision: Vec<String>,
}

pub struct Review {
    pub summary: Value,
    pub prepared: Option<kaien_build::source::Prepared>,
    pub image: String,
    pub variables: BTreeMap<String, String>,
    pub services: Vec<Binding>,
    pub approvals: BTreeMap<String, Option<String>>,
}

impl Request {
    fn approvals(&self, services: &[Binding]) -> Result<BTreeMap<String, Option<String>>> {
        let mut approvals = BTreeMap::new();
        for arg in &self.provision {
            let (name, version) = arg
                .split_once('=')
                .context("Expected --provision RESOURCE=VERSION")?;
            let binding = services
                .iter()
                .find(|s| s.name == name)
                .context("Unknown Score resource")?;
            template(binding, version)?;
            ensure!(
                approvals
                    .insert(name.to_string(), Some(version.to_string()))
                    .is_none(),
                "Duplicate resource approval"
            );
        }
        for name in &self.bind {
            ensure!(
                services.iter().any(|s| s.name == *name)
                    && approvals.insert(name.clone(), None).is_none(),
                "Duplicate or unknown resource approval"
            );
        }

        Ok(approvals)
    }

    // Compose is an input format here. Never run the supplied text through
    // Docker Compose or let the caller replace a Git checkout or its policy.
    pub(crate) fn import_compose(&mut self) -> Result<Option<Value>> {
        let Some(text) = self.compose_yaml.take() else {
            ensure!(self.public_service.is_none(), "Choose a Compose file first");
            return Ok(None);
        };
        ensure!(
            self.source.is_none()
                && self.repository.is_none()
                && self.provider.is_none()
                && self.branch.is_none()
                && self.subdirectory.is_none()
                && self.static_files.is_none()
                && self.score_yaml.is_none()
                && self.builder.is_none()
                && self.port.is_none()
                && self.bind.is_empty()
                && self.provision.is_empty(),
            "Choose Compose alone. Remove build, port and service overrides"
        );
        let name = self.name.as_deref().context("Name the Compose app")?;
        let service = self
            .public_service
            .take()
            .context("Select the public Compose service")?;
        let web = kaien_config::compose_import::parse(&text, &service)?;
        let mut keys = web.environment.clone();
        for peer in web.peers.values() {
            keys.extend(peer.environment.iter().cloned());
        }
        keys.sort();
        keys.dedup();
        ensure!(
            self.inputs.keys().all(|k| keys.contains(k)),
            "Supply only the variable names declared by this service"
        );

        // Use the ordinary image workload validator for readiness, inputs
        // and redaction. Generate placeholders only and keep values private.
        let mut manifest = json!({
            "apiVersion":"score.dev/v1b1", "metadata":{"name":name},
            "containers":{"app":{"image":web.image}},
            "service":{"ports":{"http":{"port":web.port}}}
        });
        if !keys.is_empty() {
            manifest["resources"] = json!({"env":{"type":"environment"}});
            let variables: BTreeMap<_, _> = keys
                .iter()
                .map(|key| (key, format!("${{resources.env.{key}}}")))
                .collect();
            manifest["containers"]["app"]["variables"] = json!(variables);
        }
        self.score_yaml = Some(serde_json::to_string(&manifest)?);
        use sha2::{Digest, Sha256};
        Ok(Some(
            json!({"service":service, "peers":web.peers, "public_environment":web.environment, "manifest_hash":format!("sha256:{:x}", Sha256::digest(text.as_bytes()))}),
        ))
    }

    /// The caller resolves the checkout. The request never supplies a filesystem path.
    pub async fn review(mut self, root: Option<&Path>, fallback: &str) -> Result<Review> {
        let builder = self.builder.as_deref().unwrap_or("auto");
        ensure!(
            matches!(builder, "auto" | "railpack" | "dockerfile"),
            "Unknown builder"
        );
        let yaml = match (self.score_yaml.take(), root) {
            (Some(yaml), _) => Some(yaml),
            (None, Some(root)) => {
                ensure!(
                    !root
                        .join("score.yml")
                        .try_exists()
                        .context("Cannot check workload file")?,
                    "Use one score.yaml at the project root"
                );
                let path = root.join("score.yaml");
                if path.is_symlink() || path.try_exists().context("Cannot check workload file")? {
                    Some(read_file(&path, None).context("Expected a regular score.yaml")?)
                } else {
                    None
                }
            }
            _ => bail!("Choose a project source or supply a Score image"),
        };
        let mut vars = std::mem::take(&mut self.inputs);
        ensure!(
            vars.len() <= 256
                && vars.iter().all(|(k, v)| !k.is_empty()
                    && k.len() <= 256
                    && !k.as_bytes()[0].is_ascii_digit()
                    && k.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
                    && v.len() <= 16384
                    && !v.contains('\0')),
            "Invalid runtime inputs"
        );
        let mut required = BTreeSet::new();
        let mut missing = Vec::new();
        let (name, image, explicit_port, health, services) = if let Some(yaml) = yaml {
            required = score::required_env(&yaml)?;
            for k in &required {
                if vars.get(k).is_none_or(String::is_empty) {
                    missing.push(k.clone());
                    // This preview cannot be applied or stored until all inputs exist.
                    vars.insert(k.clone(), "preview".into());
                }
            }
            let w = score::parse_with_env(&yaml, &vars)?;
            ensure!(
                self.name.as_ref().is_none_or(|n| n == &w.name)
                    && self.port.is_none_or(|p| p == w.port)
                    && (self.health_path.is_none()
                        || w.health_path.is_none()
                        || self.health_path == w.health_path),
                "Options conflict with score.yaml. Update the manifest or remove the override"
            );
            vars = w.variables;
            (
                w.name,
                w.image,
                Some(w.port),
                w.health_path.or(self.health_path.clone()),
                w.services,
            )
        } else {
            (
                self.name.clone().unwrap_or_else(|| fallback.to_owned()),
                ".".to_string(),
                self.port,
                self.health_path.clone(),
                vec![],
            )
        };
        let approvals = self.approvals(&services)?;
        let unapproved = services
            .iter()
            .filter(|s| !approvals.contains_key(&s.name))
            .map(|s| s.name.clone())
            .collect::<Vec<_>>();
        let domain = self.domain.unwrap_or_else(|| format!("{name}.localhost"));
        validate_route(
            &name,
            &domain,
            explicit_port.unwrap_or(8080),
            health.as_deref(),
        )?;
        let prepared = if image == "." {
            let root = root.context("Choose a trusted source to build image: .")?;
            Some(kaien_build::source::prepare(root, builder).await?)
        } else {
            ensure!(
                builder == "auto",
                "Score selects an existing image. Use image: . to build"
            );
            None
        };
        let mut plan = prepared
            .as_ref()
            .map(|p| p.summary.clone())
            .unwrap_or_else(|| json!({"builder":"image","image":image}));
        let port = explicit_port
            .or_else(|| plan["port"].as_u64().and_then(|n| u16::try_from(n).ok()))
            .unwrap_or(8080);
        validate_route(&name, &domain, port, health.as_deref())?;
        if prepared.is_some() {
            ensure!(
                vars.entry("PORT".into())
                    .or_insert_with(|| port.to_string())
                    == &port.to_string(),
                "PORT disagrees with the target port"
            );
        }
        let keys: BTreeSet<_> = vars
            .keys()
            .chain(services.iter().map(|s| &s.variable))
            .collect();
        if let Some(dir) = root.map(Path::to_owned) {
            // Hints never change the workload, authorize an input or break a valid plan.
            if let Ok(Ok(hints)) =
                tokio::task::spawn_blocking(move || kaien_build::source::analysis::analyze(&dir))
                    .await
            {
                plan["analysis"] = hints;
            }
        }
        plan["name"] = json!(name);
        plan["domain"] = json!(domain);
        plan["port"] = json!(port);
        plan["health_path"] = json!(health);
        plan["required_env"] = json!(required);
        plan["variable_keys"] = json!(keys);
        plan["services"] = json!(services);
        plan["approvals"] = json!(approvals);

        plan["missing_env"] = json!(missing);
        plan["missing_services"] = json!(unapproved);
        plan["source"] = json!(self.source);
        Ok(Review {
            summary: plan,
            prepared,
            image,
            variables: vars,
            services,
            approvals,
        })
    }
}

impl Review {
    pub fn complete(&self) -> Result<()> {
        ensure!(self.summary["missing_env"]==json!([]),"Missing required environment inputs. Supply the listed keys with --env-file or runtime inputs");
        if let Some(name) = self.summary["missing_services"][0].as_str() {
            bail!("Approve resource {name} with --bind {name} or --provision {name}=VERSION");
        }
        Ok(())
    }
}

pub struct Bindings {
    pub existing: BTreeMap<String, Uuid>,
    pub create: Vec<(Binding, ServiceTemplate)>,
}

pub fn check_bindings(
    existing: &[Service],
    services: &[Binding],
    approvals: &BTreeMap<String, Option<String>>,
    current: &Value,
) -> Result<Bindings> {
    let mut ids = BTreeMap::new();
    let mut create = Vec::new();
    for s in services {
        let version = approvals.get(&s.name).context("Missing service approval")?;
        if let Some(found) = existing.iter().find(|item| item.name == s.name) {
            let actual = match (&found.template, s.kind.as_str()) {
                (ServiceTemplate::Postgres { version }, "postgres")
                | (ServiceTemplate::Valkey { version }, "valkey") => version,
                _ => bail!("Wrong service type for {}", s.name),
            };
            if let Some(v) = version {
                ensure!(
                    actual == v && current["bindings"][&s.variable] == json!(found.id),
                    "Service already exists. Review it before using --bind {}",
                    s.name
                );
            }
            ensure!(
                current["app_id"].is_null() || current["bindings"][&s.variable] == json!(found.id),
                "Review changed service bindings before deploying"
            );
            ids.insert(s.variable.clone(), found.id);
        } else {
            ensure!(
                current["app_id"].is_null(),
                "Attach new services before updating this project"
            );
            let v = version
                .as_deref()
                .context("Missing service. Use --provision RESOURCE=VERSION")?;
            create.push((s.clone(), template(s, v)?));
        }
    }
    ensure!(
        current["app_id"].is_null() || current["bindings"] == json!(ids),
        "Detach removed services explicitly before deploying"
    );
    Ok(Bindings {
        existing: ids,
        create,
    })
}

/// Include reviewed Git identity and the automatic deployment policy in
/// the signed receipt, independently of the visible application name.
pub fn git_provenance(plan: &Value) -> String {
    let data = json!({"source":plan["source"],"git":plan["git"],"builder":plan["builder"],
        "source_hash":plan["source_hash"],"plan_hash":plan["plan_hash"],"services":plan["services"],
        "approvals":plan["approvals"],"port":plan["port"],"health_path":plan["health_path"]});
    format!("project:git:{data}")
}

/// Bind the imported service and reviewed route to the signed image record.
/// Secret inputs and the raw user document stay outside the receipt.
pub fn image_provenance(plan: &Value) -> String {
    if !plan["compose_import"].is_object() {
        return "project:image".into();
    }
    let identity = json!({"compose":plan["compose_import"], "image":plan["image"],
        "port":plan["port"], "health_path":plan["health_path"], "variables":plan["variable_keys"]});
    format!("project:compose-import:{identity}")
}

/// Check that the signed record and current project refer to this operation.
pub fn verified_result(
    mut plan: Value,
    signed: &Value,
    active: &Value,
    image: &str,
    app: Uuid,
    op: Uuid,
    https_port: u16,
) -> Result<Value> {
    let domain = plan["domain"]
        .as_str()
        .context("Missing domain")?
        .to_owned();
    ensure!(
        signed["app_id"] == json!(app) && signed["id"] == json!(op),
        "Receipt identity mismatch"
    );
    let digest = signed["image_digest"]
        .as_str()
        .filter(|v| kaien_state::fleet::is_digest(v))
        .context("Missing running image digest")?;
    let source = if plan["builder"] != "image" {
        ensure!(digest == image, "Running image differs from the build");
        format!(
            "project:{}:{}:{}",
            plan["builder"].as_str().unwrap(),
            plan["source_hash"].as_str().unwrap(),
            plan["plan_hash"].as_str().unwrap()
        )
    } else {
        // The controller augments the reviewed peer specifications with the
        // immutable image IDs observed before switching the public route.
        if let Some(peers) = plan
            .get_mut("compose_import")
            .and_then(|c| c.get_mut("peers"))
            .and_then(Value::as_object_mut)
        {
            if !peers.is_empty() {
                let proof: Value = serde_json::from_str(
                    signed["source"]
                        .as_str()
                        .and_then(|s| s.strip_prefix("project:compose-import:"))
                        .context("Missing Compose evidence")?,
                )?;
                for (name, peer) in peers {
                    let digest = proof["compose"]["peers"][name]["digest"]
                        .as_str()
                        .filter(|id| kaien_state::fleet::is_digest(id))
                        .context("Missing private image digest")?;
                    peer["digest"] = json!(digest);
                }
            }
        }
        image_provenance(&plan)
    };

    let source = if plan["git"].is_object() {
        ensure!(
            signed["commit"] == plan["git"]["commit"],
            "Git receipt commit mismatch"
        );
        git_provenance(&plan)
    } else {
        source
    };
    ensure!(
        signed["source"] == source
            && signed["domain"] == domain
            && active["deployment_id"] == json!(op)
            && active["app_id"] == json!(app),
        "Cannot confirm this release is current"
    );
    let suffix = if https_port == 443 {
        String::new()
    } else {
        format!(":{}", https_port)
    };
    plan["url"] = json!(format!("https://{domain}{suffix}"));
    plan["app_id"] = json!(app);
    plan["deployment_id"] = json!(op);
    plan["image_digest"] = json!(digest);
    plan["verified"] = json!(true);
    Ok(plan)
}
