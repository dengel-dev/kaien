//! Only emit known identifiers. Scripts, config values and parser errors can contain secrets.
use super::*;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{fmt, path::Component};

#[derive(Default)]
pub(super) struct Project {
    package: Option<Value>,
    config: Option<Value>,
    findings: BTreeSet<Finding>,
}

#[derive(Serialize, PartialOrd, Ord, PartialEq, Eq)]
struct Finding {
    status: &'static str,
    file: String,
    detail: String,
}

#[derive(Serialize)]
pub struct Report {
    schema: u8,
    advisory: bool,
    partial: bool,
    framework: Option<&'static str>,
    build: Option<&'static str>,
    output: Option<&'static str>,
    variables: BTreeSet<String>,
    findings: BTreeSet<Finding>,
    translation: Value,
}

/// A reviewed subset of Vercel routing. Construct through Report::routing_plan.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(try_from = "UnvalidatedPlan")]
pub struct RoutingPlan {
    rules: Vec<RoutingRule>,
    clean_urls: bool,
    trailing_slash: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoutingRule {
    kind: String,
    rule: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnvalidatedPlan {
    rules: Vec<RoutingRule>,
    clean_urls: bool,
    trailing_slash: Option<bool>,
}

impl TryFrom<UnvalidatedPlan> for RoutingPlan {
    type Error = String;

    fn try_from(raw: UnvalidatedPlan) -> std::result::Result<Self, Self::Error> {
        let plan = Self {
            rules: raw.rules,
            clean_urls: raw.clean_urls,
            trailing_slash: raw.trailing_slash,
        };
        plan.validate().map_err(|error| error.to_string())?;
        Ok(plan)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RouteDecision {
    pub path: String,
    pub redirect_status: Option<u16>,
    pub headers: Vec<(String, String)>,
}

fn literal_path(s: &str) -> bool {
    s.starts_with('/')
        && !s.starts_with("/.kaien")
        && !s.contains("//")
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
        && !s.split('/').any(|p| p == "." || p == "..")
}

impl Report {
    pub fn variable_names(&self) -> &BTreeSet<String> {
        &self.variables
    }

    pub fn framework(&self) -> Option<&str> {
        self.framework
    }

    pub fn build_command(&self) -> Option<&str> {
        self.build
    }

    pub fn output_directory(&self) -> Option<&str> {
        self.output
    }

    pub fn ready_for_preview(&self) -> bool {
        !self.partial
            && self.framework.is_some()
            && self.build.is_some()
            && self.output.is_some()
            && !self
                .findings
                .iter()
                .any(|finding| matches!(finding.status, "blocked" | "manual"))
            && self.routing_plan().is_ok()
    }

    /// Blocked and manual findings require review before using routing rules.
    pub fn routing_plan(&self) -> Result<RoutingPlan> {
        anyhow::ensure!(
            !self.partial
                && !self
                    .findings
                    .iter()
                    .any(|f| f.status == "blocked" || f.status == "manual"),
            "Resolve migration findings before applying routing"
        );
        let mut rules = Vec::new();
        let mut seen = BTreeSet::new();
        for entry in self.translation["rules"]
            .as_array()
            .context("Missing rules")?
        {
            let kind = entry["kind"].as_str().context("Missing rule kind")?;
            let rule = &entry["rule"];
            let source = rule["source"].as_str().context("Missing source")?;
            anyhow::ensure!(literal_path(source), "Invalid source path");
            // Redirect and rewrite matches compete for the same request.
            let category = if kind == "headers" {
                "headers"
            } else {
                "route"
            };
            anyhow::ensure!(
                seen.insert((category.to_owned(), source.to_owned())),
                "Conflicting rules for source"
            );
            if kind != "headers" {
                let destination = rule["destination"]
                    .as_str()
                    .context("Missing destination")?;
                anyhow::ensure!(
                    literal_path(destination) && destination != source,
                    "Invalid destination"
                );
            }
            rules.push(RoutingRule {
                kind: kind.into(),
                rule: rule.clone(),
            });
        }
        let options = &self.translation["options"];
        let plan = RoutingPlan {
            rules,
            clean_urls: options["cleanUrls"] == true,
            trailing_slash: options["trailingSlash"].as_bool(),
        };
        // Reject normalization loops involving literal rules.
        for rule in &plan.rules {
            let source = rule.rule["source"].as_str().unwrap();
            if rule.kind == "redirects" {
                let destination = rule.rule["destination"].as_str().unwrap();
                anyhow::ensure!(
                    plan.normalized(destination).is_none(),
                    "Redirect conflicts with URL options"
                );
            }
            if rule.kind != "headers" {
                anyhow::ensure!(
                    plan.normalized(source).is_none(),
                    "Rule conflicts with URL options"
                );
            }
        }
        Ok(plan)
    }
}

impl RoutingPlan {
    fn validate(&self) -> Result<()> {
        ensure!(self.rules.len() <= 1024, "Too many rules");
        let mut seen = BTreeSet::new();
        for entry in &self.rules {
            let rule = &entry.rule;
            let source = rule["source"].as_str().context("Missing source")?;
            ensure!(literal_path(source), "Invalid source");
            let category = match entry.kind.as_str() {
                "headers" => {
                    ensure!(
                        rule.as_object().is_some_and(|o| o.len() == 2),
                        "Invalid header rule"
                    );
                    let headers = rule["headers"].as_array().context("Missing headers")?;
                    ensure!(
                        !headers.is_empty() && headers.len() <= 16,
                        "Invalid headers"
                    );
                    for header in headers {
                        ensure!(
                            header.as_object().is_some_and(|o| o.len() == 2)
                                && matches!(
                                    (
                                        header["key"]
                                            .as_str()
                                            .map(str::to_ascii_lowercase)
                                            .as_deref(),
                                        header["value"].as_str()
                                    ),
                                    (Some("x-content-type-options"), Some("nosniff"))
                                        | (Some("x-frame-options"), Some("DENY" | "SAMEORIGIN"))
                                        | (Some("x-robots-tag"), Some("noindex"))
                                ),
                            "Invalid header"
                        );
                    }
                    "headers"
                }
                "redirects" | "rewrites" => {
                    let allowed: &[&str] = if entry.kind == "redirects" {
                        &["source", "destination", "permanent", "statusCode"]
                    } else {
                        &["source", "destination"]
                    };
                    ensure!(
                        rule.as_object()
                            .is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str()))),
                        "Invalid rule fields"
                    );
                    let destination = rule["destination"]
                        .as_str()
                        .context("Missing destination")?;
                    ensure!(
                        literal_path(destination) && destination != source,
                        "Invalid destination"
                    );
                    ensure!(
                        rule.get("permanent").is_none_or(Value::is_boolean)
                            && rule
                                .get("statusCode")
                                .is_none_or(|v| matches!(v.as_u64(), Some(301 | 302 | 307 | 308)))
                            && !(rule.get("permanent").is_some()
                                && rule.get("statusCode").is_some()),
                        "Invalid redirect status"
                    );
                    ensure!(
                        self.normalized(source).is_none(),
                        "Rule conflicts with URL options"
                    );
                    if entry.kind == "redirects" {
                        ensure!(
                            self.normalized(destination).is_none(),
                            "Redirect conflicts with URL options"
                        );
                    }
                    "route"
                }
                _ => anyhow::bail!("Unknown rule kind"),
            };
            ensure!(
                seen.insert((category, source)),
                "Conflicting rules for source"
            );
        }
        Ok(())
    }

    fn normalized(&self, path: &str) -> Option<String> {
        if path == "/" {
            return None;
        }
        let clean = if self.clean_urls {
            path.strip_suffix(".html").unwrap_or(path)
        } else {
            path
        };
        let clean = if clean.is_empty() { "/" } else { clean };
        let normalized = match self.trailing_slash {
            Some(true)
                if !clean.ends_with('/')
                    && !clean.rsplit('/').next().unwrap_or("").contains('.') =>
            {
                format!("{clean}/")
            }
            Some(false) => clean.trim_end_matches('/').to_owned(),
            _ => clean.to_owned(),
        };
        (normalized != path).then_some(normalized)
    }

    /// Evaluate one raw URL path. Query strings must be handled separately by the caller.
    /// Percent escapes, traversal and ambiguous paths are rejected.
    pub fn evaluate(&self, path: &str) -> Result<RouteDecision> {
        // Preserve encoded asset names only when they cannot select a translated
        // rule. Reject ambiguous encodings before passing a path upstream.
        if path.contains('%') {
            let mut decoded = Vec::new();
            let bytes = path.as_bytes();
            let mut index = 0;
            while index < bytes.len() {
                if bytes[index] == b'%' {
                    let hex = bytes.get(index + 1..index + 3).context("Invalid escape")?;
                    let hex = std::str::from_utf8(hex)?;
                    let byte = u8::from_str_radix(hex, 16)?;
                    ensure!(
                        !matches!(byte, b'/' | b'\\' | b'%' | b'.' | 0..=31 | 127),
                        "Ambiguous escape"
                    );
                    decoded.push(byte);
                    index += 3;
                } else {
                    decoded.push(bytes[index]);
                    index += 1;
                }
            }
            let decoded = std::str::from_utf8(&decoded)?;
            ensure!(
                decoded.starts_with('/')
                    && !decoded.contains("//")
                    && !decoded.contains('\\')
                    && !decoded.contains('?')
                    && !decoded.contains('#')
                    && !decoded.chars().any(char::is_control)
                    && !decoded.split('/').any(|p| p == "." || p == "..")
                    && !decoded.starts_with("/.kaien"),
                "Invalid request path"
            );
            ensure!(
                !self.rules.iter().any(|rule| rule.rule["source"] == decoded),
                "Encoded path conflicts with translated rule"
            );
            ensure!(
                self.normalized(decoded).is_none(),
                "Encoded path conflicts with URL options"
            );
            return Ok(RouteDecision {
                path: path.into(),
                redirect_status: None,
                headers: Vec::new(),
            });
        }
        anyhow::ensure!(literal_path(path), "Unsupported request path");
        let mut result = RouteDecision {
            path: path.into(),
            redirect_status: None,
            headers: Vec::new(),
        };
        if let Some(normalized) = self.normalized(path) {
            result.path = normalized;
            result.redirect_status = Some(308);
            return Ok(result);
        }
        for item in self.rules.iter().filter(|r| r.kind == "headers") {
            if item.rule["source"] == path {
                for header in item.rule["headers"].as_array().context("Missing headers")? {
                    result.headers.push((
                        header["key"].as_str().context("Missing header key")?.into(),
                        header["value"]
                            .as_str()
                            .context("Missing header value")?
                            .into(),
                    ));
                }
            }
        }
        for item in self.rules.iter().filter(|r| r.kind != "headers") {
            if item.rule["source"] != path {
                continue;
            }
            match item.kind.as_str() {
                "headers" => {
                    for header in item.rule["headers"].as_array().context("Missing headers")? {
                        result.headers.push((
                            header["key"].as_str().context("Missing header key")?.into(),
                            header["value"]
                                .as_str()
                                .context("Missing header value")?
                                .into(),
                        ));
                    }
                }
                "redirects" => {
                    result.path = item.rule["destination"]
                        .as_str()
                        .context("Missing destination")?
                        .into();
                    result.redirect_status = Some(
                        item.rule["statusCode"]
                            .as_u64()
                            .map(|n| n as u16)
                            .unwrap_or(if item.rule["permanent"] == true {
                                308
                            } else {
                                307
                            }),
                    );
                    return Ok(result);
                }
                "rewrites" => {
                    result.path = item.rule["destination"]
                        .as_str()
                        .context("Missing destination")?
                        .into();
                    return Ok(result);
                }
                _ => anyhow::bail!("Unknown routing rule"),
            }
        }
        Ok(result)
    }
}

const FRAMEWORKS: [(&str, &str, &str, &str); 5] = [
    ("next", "next", "next build", ".next"),
    ("@sveltejs/kit", "sveltekit", "vite build", "build"),
    ("astro", "astro", "astro build", "dist"),
    ("nuxt", "nuxt", "nuxt build", ".output"),
    ("vite", "vite", "vite build", "dist"),
];

// This is a conservative source-pattern check, not a JavaScript parser.
// Runtime-only preview inputs cannot populate values embedded by a build.
fn build_time_public_env(data: &str) -> bool {
    for (_, tail) in data
        .match_indices("process.env.")
        .map(|(i, m)| (i, &data[i + m.len()..]))
    {
        if tail.starts_with("NEXT_PUBLIC_") {
            return true;
        }
    }
    for (_, tail) in data
        .match_indices("process.env")
        .map(|(i, m)| (i, &data[i + m.len()..]))
    {
        let tail = tail.trim_start();
        if let Some(key) = tail.strip_prefix('[') {
            let key = key.trim_start();
            if key.starts_with("\"NEXT_PUBLIC_") || key.starts_with("'NEXT_PUBLIC_") {
                return true;
            }
        }
    }
    for (_, tail) in data
        .match_indices("import.meta.env")
        .map(|(i, m)| (i, &data[i + m.len()..]))
    {
        // Vite's built-in constants are available at build time without inputs.
        // Other accesses, including dynamic keys and destructuring, need review.
        let tail = tail.trim_start();
        let key = if let Some(key) = tail.strip_prefix('.') {
            key.trim_start()
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
        } else if let Some(key) = tail.strip_prefix('[') {
            let key = key.trim_start();
            key.strip_prefix(['\'', '"'])
                .and_then(|key| key.split(['\'', '"']).next())
        } else {
            None
        };
        if !matches!(key, Some("MODE" | "BASE_URL" | "DEV" | "PROD" | "SSR")) {
            return true;
        }
    }
    false
}

impl Project {
    fn flag(&mut self, status: &'static str, file: &str, detail: impl Into<String>) {
        self.findings.insert(Finding {
            status,
            file: file.to_owned(),
            detail: detail.into(),
        });
    }

    pub(super) fn observe(&mut self, path: &str, data: &str) {
        if !matches!(path, "package.json" | "vercel.json") && build_time_public_env(data) {
            self.flag(
                "blocked",
                path,
                "Public build-time environment values require a separate build configuration. Preview inputs are supplied at runtime only.",
            );
        }
        if matches!(path, "package.json" | "vercel.json") {
            match serde_json::from_str::<Value>(data) {
                Ok(v) if v.is_object() => {
                    if path == "package.json" {
                        self.package = Some(v);
                    } else {
                        self.config = Some(v);
                    }
                }
                _ => self.flag("blocked", path, "Provide a valid JSON object."),
            }
        } else if path.ends_with("/package.json") || path.ends_with("/vercel.json") {
            self.flag("manual", path, "Select this project directory separately.");
        } else if path.starts_with("api/")
            || matches!(
                path,
                "middleware.ts" | "middleware.js" | "src/middleware.ts" | "src/middleware.js"
            )
            || data.contains("@vercel/")
            || data.contains("vercel:")
        {
            self.flag(
                "manual",
                path,
                "Review provider-specific code and runtime requirements.",
            );
        }
    }

    fn translate(&mut self, cfg: &Value) -> Value {
        let mut rules = Vec::new();
        for kind in ["redirects", "rewrites", "headers"] {
            let Some(entries) = cfg.get(kind) else {
                continue;
            };
            let Some(entries) = entries.as_array() else {
                self.flag(
                    "blocked",
                    "vercel.json",
                    format!("{kind} must be an array."),
                );
                continue;
            };
            for entry in entries {
                let allowed = match kind {
                    "redirects" => vec!["source", "destination", "permanent", "statusCode"],
                    "rewrites" => vec!["source", "destination"],
                    _ => vec!["source", "headers"],
                };
                let literal = |v: &Value| {
                    v.as_str().is_some_and(|s| {
                        literal_path(s)
                            && s.starts_with('/')
                            && !s.starts_with("//")
                            && s.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
                            && !s.split('/').any(|p| p == "." || p == "..")
                            && s.len() <= 256
                    })
                };
                let valid_keys = entry
                    .as_object()
                    .is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str())));
                let mut valid = valid_keys && literal(&entry["source"]);
                if kind == "headers" {
                    // Only safe constant response headers can be copied into a plan.
                    valid &= entry["headers"].as_array().is_some_and(|hs| {
                        !hs.is_empty()
                            && hs.iter().all(|h| {
                                h.as_object().is_some_and(|o| o.len() == 2)
                                    && matches!(
                                        (
                                            h["key"]
                                                .as_str()
                                                .map(str::to_ascii_lowercase)
                                                .as_deref(),
                                            h["value"].as_str()
                                        ),
                                        (Some("x-content-type-options"), Some("nosniff"))
                                            | (
                                                Some("x-frame-options"),
                                                Some("DENY" | "SAMEORIGIN")
                                            )
                                            | (Some("x-robots-tag"), Some("noindex"))
                                    )
                            })
                    });
                } else {
                    valid &= literal(&entry["destination"]);
                    if kind == "redirects" {
                        valid &= entry.get("permanent").is_none_or(Value::is_boolean)
                            && entry
                                .get("statusCode")
                                .is_none_or(|v| matches!(v.as_u64(), Some(301 | 302 | 307 | 308)))
                            && !(entry.get("permanent").is_some()
                                && entry.get("statusCode").is_some());
                    }
                }
                if valid {
                    rules.push(json!({"kind":kind,"rule":entry}));
                } else {
                    self.flag(
                        "blocked",
                        "vercel.json",
                        format!("Unsupported {kind} rule. Review locally."),
                    );
                }
            }
        }
        let mut options = serde_json::Map::new();
        for key in ["cleanUrls", "trailingSlash"] {
            if let Some(value) = cfg.get(key) {
                if value.is_boolean() {
                    options.insert(key.into(), value.clone());
                } else {
                    self.flag("blocked", "vercel.json", format!("{key} must be boolean."));
                }
            }
        }
        json!({"rules":rules,"options":options,"requires_review":true,
            "environment":{"scope":"preview","variable_names_only":true,"production_values_copied":false}})
    }

    fn finish(mut self, variables: BTreeSet<String>, partial: bool) -> Report {
        let pkg = self.package.take().unwrap_or(Value::Null);
        let cfg = self.config.take().unwrap_or(json!({}));
        let has = |key: &str| {
            ["dependencies", "devDependencies"]
                .iter()
                .any(|d| pkg[d][key].is_string())
        };
        let mut choices = FRAMEWORKS.iter().filter(|(key, ..)| has(key));
        let detected = choices.next();
        let ambiguous = choices.any(|(key, ..)| *key != "vite");
        let (mut framework, mut build, mut output) = (None, None, None);
        if let Some(&(_, name, expected, dir)) = detected.filter(|_| !ambiguous) {
            framework = Some(name);
            output = Some(dir);
            self.flag(
                "supported",
                "package.json",
                format!("Detected {name} source layout. Verify the built app separately."),
            );
            if name == "sveltekit" && !has("@sveltejs/adapter-node") {
                self.flag(
                    "manual",
                    "package.json",
                    "Select a self-hosted SvelteKit adapter and verify its output.",
                );
                output = None;
            }
            let command = cfg.get("buildCommand").unwrap_or(&pkg["scripts"]["build"]);
            if command.as_str() == Some(expected) {
                build = Some(expected);
            } else if command == "npm run build" && pkg["scripts"]["build"] == expected {
                build = Some("npm run build");
            } else {
                self.flag(
                    "manual",
                    if cfg.get("buildCommand").is_some() {
                        "vercel.json"
                    } else {
                        "package.json"
                    },
                    "Check missing or custom build command locally. Value withheld.",
                );
            }
            if cfg.get("outputDirectory").is_some_and(|v| v != dir) {
                output = None;
                self.flag(
                    "manual",
                    "vercel.json",
                    "Verify custom outputDirectory locally.",
                );
            }
            if cfg.get("framework").is_some_and(|v| v != name) {
                self.flag(
                    "manual",
                    "vercel.json",
                    "Reconcile the framework override with package.json.",
                );
            }
        } else {
            self.flag(
                "blocked",
                "package.json",
                "Select a single supported project directory with a recognized framework.",
            );
        }
        for field in ["dependencies", "devDependencies"] {
            if let Some(deps) = pkg[field].as_object() {
                for key in deps.keys().filter(|k| k.starts_with("@vercel/")) {
                    match key.as_str() {
                        "@vercel/blob" | "@vercel/kv" | "@vercel/postgres"
                        | "@vercel/functions" | "@vercel/edge" => self.flag(
                            "blocked",
                            "package.json",
                            format!(
                                "Replace {key} or configure an external service before migrating."
                            ),
                        ),
                        _ => self.flag(
                            "manual",
                            "package.json",
                            "Check the @vercel integration and its credentials.",
                        ),
                    }
                }
            }
        }
        for field in cfg.as_object().unwrap().keys() {
            match field.as_str() {
                "$schema" | "framework" | "outputDirectory" | "buildCommand" => (),
                "crons" | "functions" | "builds" | "routes" | "regions" | "env" => self.flag(
                    "blocked",
                    "vercel.json",
                    format!("Migrate {field} separately before previewing."),
                ),
                "headers" | "rewrites" | "redirects" | "cleanUrls" | "trailingSlash" => (),
                "installCommand" => self.flag(
                    "manual",
                    "vercel.json",
                    "Review the install command locally. Value withheld.",
                ),
                _ => self.flag(
                    "manual",
                    "vercel.json",
                    "Review unknown configuration keys locally.",
                ),
            }
        }
        let translation = self.translate(&cfg);
        if partial {
            self.flag(
                "blocked",
                ".",
                "Scan incomplete. Resolve skipped files or select a smaller directory.",
            );
        }
        Report {
            schema: 1,
            advisory: true,
            partial,
            framework,
            build,
            output,
            variables,
            findings: self.findings,
            translation,
        }
    }
}

pub fn analyze(root: &Path) -> Result<Report> {
    // NOFOLLOW on the last component alone still follows intermediate symlinks.
    let mut dir = File::from(open(
        if root.is_absolute() { "/" } else { "." },
        READ | OFlags::DIRECTORY,
        Mode::empty(),
    )?);
    for part in root.components() {
        if matches!(part, Component::RootDir | Component::CurDir) {
            continue;
        }
        dir = File::from(openat(
            &dir,
            part.as_os_str(),
            READ | OFlags::DIRECTORY,
            Mode::empty(),
        )?);
    }
    let mut scan = Scan {
        migration: Some(Project::default()),
        ..Default::default()
    };
    scan.visit(&dir, ".", &filters(&dir)?, 0)?;
    let vars = scan
        .apps
        .iter()
        .find(|app| app["root"] == ".")
        .and_then(|app| app["variables"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    Ok(scan.migration.unwrap().finish(vars, scan.partial))
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Vercel source review (offline, advisory)")?;
        writeln!(
            f,
            "Framework {} | Build {} | Expected output {}",
            self.framework.unwrap_or("unknown"),
            self.build.unwrap_or("review required"),
            self.output.unwrap_or("unknown")
        )?;
        if !self.variables.is_empty() {
            writeln!(
                f,
                "Variable names: {}",
                self.variables
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )?;
        }
        if let Some(rules) = self.translation["rules"].as_array() {
            writeln!(
                f,
                "Proposed rules: {} (review before applying)",
                rules.len()
            )?;
        }
        writeln!(
            f,
            "Environment: preview variable names only; supply values separately."
        )?;
        for item in &self.findings {
            writeln!(
                f,
                "[{}] {}  {}",
                item.status,
                item.file.escape_default(),
                item.detail
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};

    #[test]
    fn public_build_inputs_block_preview_but_runtime_inputs_do_not() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        fs::write(
            p.join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
        )
        .unwrap();
        fs::write(p.join("page.jsx"), "process.env.GREETING").unwrap();
        assert!(analyze(&p).unwrap().ready_for_preview());
        for source in [
            "process.env.NEXT_PUBLIC_API_URL",
            "process.env['NEXT_PUBLIC_API_URL']",
            "import.meta.env.VITE_API_URL",
            "import.meta.env.PUBLIC_API_URL",
            "import.meta.env['VITE_API_URL']",
            "import.meta.env[key]",
            "const { VITE_API_URL } = import.meta.env",
        ] {
            fs::write(p.join("page.jsx"), source).unwrap();
            let report = analyze(&p).unwrap();
            assert!(!report.ready_for_preview(), "{source}");
            assert!(report.routing_plan().is_err());
            assert!(serde_json::to_string(&report)
                .unwrap()
                .contains("build-time"));
        }
        fs::write(
            p.join("page.jsx"),
            "import.meta.env.MODE; import.meta.env['DEV']; process.env.GREETING",
        )
        .unwrap();
        assert!(analyze(&p).unwrap().ready_for_preview());
    }
    #[test]
    fn offline_redacted_and_deterministic() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        fs::write(
            p.join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"touch PWN; echo PRIVATE_VALUE"}}"#,
        )
        .unwrap();
        fs::write(
            p.join("vercel.json"),
            r#"{"env":{"TOKEN":"PRIVATE_VALUE"},"crons":[]}"#,
        )
        .unwrap();
        fs::write(p.join("app.js"), "process.env.API_TOKEN").unwrap();
        fs::write(p.join(".dockerignore"), "ignored.js").unwrap();
        fs::write(p.join("ignored.js"), "process.env.IGNORED").unwrap();
        let report = analyze(&p).unwrap();
        let result = serde_json::to_string(&report).unwrap();
        assert_eq!(
            result,
            serde_json::to_string(&analyze(&p).unwrap()).unwrap()
        );
        assert_eq!(report.framework, Some("next"));
        assert!(result.contains("API_TOKEN") && result.contains("blocked"));
        assert!(
            !result.contains("PRIVATE_VALUE")
                && !result.contains("IGNORED")
                && !p.join("PWN").exists()
        );
        assert!(!report.to_string().contains("PRIVATE_VALUE"));
    }
    #[test]
    fn translation_preserves_order_and_rejects_dynamic_rules_and_secrets() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        fs::write(
            p.join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
        )
        .unwrap();
        fs::write(p.join("vercel.json"), r#"{"redirects":[{"source":"/old","destination":"/new","permanent":false},{"source":"/older","destination":"/new","statusCode":308},{"source":"/:path*","destination":"https://example.test/SECRET"}],"rewrites":[{"source":"/welcome","destination":"/"}],"headers":[{"source":"/","headers":[{"key":"Authorization","value":"SECRET"}]}],"env":{"TOKEN":"SECRET"},"cleanUrls":true}"#).unwrap();
        let report = analyze(&p).unwrap();
        let value = serde_json::to_value(report).unwrap();
        assert_eq!(value["translation"]["rules"].as_array().unwrap().len(), 3);
        assert_eq!(value["translation"]["rules"][0]["rule"]["source"], "/old");
        assert_eq!(value["translation"]["rules"][1]["rule"]["source"], "/older");
        assert_eq!(value["translation"]["options"]["cleanUrls"], true);
        assert!(!value.to_string().contains("SECRET"));
        assert!(value["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["status"] == "blocked"));
    }
    #[test]
    fn route_evaluation_is_literal_and_rejects_conflicts() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        fs::write(
            p.join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
        )
        .unwrap();
        fs::write(p.join("vercel.json"), r#"{"redirects":[{"source":"/old","destination":"/new","permanent":false}],"rewrites":[{"source":"/welcome","destination":"/"}],"headers":[{"source":"/welcome","headers":[{"key":"X-Robots-Tag","value":"noindex"}]}]}"#).unwrap();
        let plan = analyze(&p).unwrap().routing_plan().unwrap();
        assert_eq!(plan.evaluate("/old").unwrap().redirect_status, Some(307));
        let rewrite = plan.evaluate("/welcome").unwrap();
        assert_eq!(rewrite.path, "/");
        assert_eq!(
            plan.evaluate("/assets/my%20file.js").unwrap().path,
            "/assets/my%20file.js"
        );
        assert!(plan.evaluate("/%77elcome").is_err());
        assert_eq!(
            rewrite.headers,
            vec![("X-Robots-Tag".into(), "noindex".into())]
        );
        for invalid in [
            "/../x",
            "/%2e%2e/x",
            "//evil",
            "/.kaien/start",
            "/a?x",
            "/a\\b",
        ] {
            assert!(plan.evaluate(invalid).is_err());
        }
        fs::write(p.join("vercel.json"), r#"{"redirects":[{"source":"/same","destination":"/a"}],"rewrites":[{"source":"/same","destination":"/b"}]}"#).unwrap();
        assert!(analyze(&p).unwrap().routing_plan().is_err());
    }
    #[test]
    fn persisted_plan_is_validated() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        fs::write(
            p.join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
        )
        .unwrap();
        fs::write(
            p.join("vercel.json"),
            r#"{"redirects":[{"source":"/old","destination":"/new"}]}"#,
        )
        .unwrap();
        let report = analyze(&p).unwrap();
        assert!(report.ready_for_preview());
        let plan = report.routing_plan().unwrap();
        let mut raw = serde_json::to_value(&plan).unwrap();
        let decoded: RoutingPlan = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(decoded.evaluate("/old").unwrap().path, "/new");
        raw["rules"][0]["rule"]["destination"] = json!("https://example.test");
        assert!(serde_json::from_value::<RoutingPlan>(raw).is_err());
    }
    #[test]
    fn url_options_normalize_without_loops() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        fs::write(
            p.join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
        )
        .unwrap();
        fs::write(
            p.join("vercel.json"),
            r#"{"cleanUrls":true,"trailingSlash":true}"#,
        )
        .unwrap();
        let plan = analyze(&p).unwrap().routing_plan().unwrap();
        let decision = plan.evaluate("/about.html").unwrap();
        assert_eq!(decision.path, "/about/");
        assert_eq!(decision.redirect_status, Some(308));
        assert_eq!(plan.evaluate(&decision.path).unwrap().redirect_status, None);
        assert_eq!(plan.evaluate("/").unwrap().path, "/");
    }
    #[test]
    fn malformed_ignored_and_incomplete_inputs_do_not_pass() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().canonicalize().unwrap();
        fs::write(p.join("vercel.json"), "{broken").unwrap();
        fs::write(p.join("large.js"), vec![b'a'; 131073]).unwrap();
        symlink(&p, p.join("link")).unwrap();
        assert!(analyze(&p.join("link/link")).is_err());
        let report = analyze(&p).unwrap();
        assert!(report.partial && report.to_string().contains("valid JSON"));
        fs::remove_file(p.join("large.js")).unwrap();
        assert!(analyze(&p).unwrap().partial);
    }
}
