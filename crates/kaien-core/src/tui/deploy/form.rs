use anyhow::{ensure, Context, Result};
use crossterm::event::KeyCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Read;
use std::path::Path;

#[derive(Deserialize)]
pub(super) struct Source {
    pub name: String,
    pub has_score: bool,
    pub has_inputs: bool,
    pub git: Option<GitSource>,
    pub publication: Option<Value>,
}

#[derive(Deserialize)]
pub(super) struct GitSource {
    pub repository: String,
    pub branch: String,
    pub subdirectory: String,
    pub auto_deploy: bool,
    pub deployment_windows: Option<Value>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Default)]
pub(super) struct Form {
    pub sources: Vec<Source>,
    pub github_enabled: bool,
    pub dengel_enabled: bool,
    provider: Option<Provider>,
    repository: String,
    branch: String,
    subdirectory: String,
    pub selected: Option<usize>,
    builder: usize,
    score: String,
    name: String,
    domain: String,
    port: String,
    health: String,
    inputs: String,
    bind: String,
    provision: String,
}

const BUILDERS: [&str; 3] = ["auto", "railpack", "dockerfile"];

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Field {
    Source,
    Repository,
    Dengel,
    Branch,
    Subdirectory,
    Score,
    Override,
    Name,
    Domain,
    Port,
    Health,
    Inputs,
    Bind,
    Provision,
    Confirm,
}

#[derive(Clone, Copy, PartialEq)]
enum Provider {
    Dengel,
    Github,
}

impl Provider {
    fn from_url(value: &str) -> Option<Self> {
        if value.starts_with("https://dengel.dev/") || value.starts_with("https://git.dengel.dev/")
        {
            Some(Self::Dengel)
        } else if value.starts_with("https://github.com/") {
            Some(Self::Github)
        } else {
            None
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Dengel => "dengel",
            Self::Github => "github",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Dengel => "Dengel Git",
            Self::Github => "GitHub",
        }
    }
}

pub(super) fn provider_label(value: &str) -> &'static str {
    Provider::from_url(value).map_or("Git", Provider::label)
}

impl Field {
    pub fn prompt(self) -> &'static str {
        match self {
            Self::Override => "Local Score path for the checkout",
            Self::Repository => "GitHub owner/repo or HTTPS URL",
            Self::Dengel => "Dengel Git owner/repo or HTTPS URL",
            Self::Branch => "Branch (empty restores default)",
            Self::Subdirectory => "Relative folder (. for repository root)",
            Self::Source => "Controller source name",
            Self::Score => "Local score.yaml path (image workload)",
            Self::Name => "App name",
            Self::Domain => "Domain without scheme or port",
            Self::Port => "Container port (1-65535)",
            Self::Health => "Health path, e.g. /ready",
            Self::Inputs => "External KEY=value file path (hidden)",
            Self::Bind => "Existing resources, e.g. db cache",
            Self::Provision => "Create resources, e.g. db=16.7",
            Self::Confirm => "Type yes to deploy this plan",
        }
    }
}

fn read_file(path: &Path, max: u64) -> Result<String> {
    let meta = path
        .symlink_metadata()
        .context("Cannot read the selected file")?;
    ensure!(
        meta.is_file() && meta.len() <= max,
        "Select a regular file up to {max} bytes"
    );
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(max + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= max, "Input file is too large");
    Ok(text)
}

impl Form {
    pub fn source(&self) -> Option<&Source> {
        self.selected.and_then(|i| self.sources.get(i))
    }

    fn git(&self) -> Option<&GitSource> {
        self.source().and_then(|s| s.git.as_ref())
    }

    pub fn git_selected(&self) -> bool {
        self.git().is_some() || !self.repository.is_empty()
    }

    pub fn automatic(&self) -> bool {
        self.git().is_some_and(|s| s.auto_deploy)
    }

    pub fn follows_publication(&self) -> bool {
        self.git()
            .is_some_and(|g| g.auto_deploy && kaien_build::git_project::is_dengel(&g.repository))
    }

    pub fn refresh_publication(&mut self, listing: &Value) {
        // Refresh this snapshot only. Never change the selected source or
        // transfer approvals to a different alias, repository or branch.
        if let Some(source) = self.selected.and_then(|i| self.sources.get_mut(i)) {
            source.publication = source.git.as_ref().and_then(|git| {
                crate::project::publication_for(
                    listing,
                    &source.name,
                    &git.repository,
                    &git.branch,
                    &git.subdirectory,
                )
                .cloned()
            });
        }
    }

    pub fn has_update_status(&self) -> bool {
        self.follows_publication()
            || self.git().is_some_and(|git| {
                git.auto_deploy && git.deployment_windows.as_ref().is_some_and(Value::is_array)
            })
    }

    fn publication(&self, details: bool) -> String {
        if !self.has_update_status() {
            return String::new();
        }
        let status = self
            .source()
            .and_then(|s| s.publication.as_ref())
            .unwrap_or(&Value::Null);
        let message = crate::project::publication_status(status, details);
        format!("{message}\nR  Refresh publication status\n")
    }

    fn fixed(&self) -> bool {
        self.managed_inputs() || self.git().is_some_and(|s| s.pinned)
    }

    pub fn managed_inputs(&self) -> bool {
        self.source().is_some_and(|s| s.has_inputs) || self.automatic()
    }

    fn clear_approvals(&mut self) {
        self.inputs.clear();
        self.bind.clear();
        self.provision.clear();
    }

    fn change_source(
        &mut self,
        selected: Option<usize>,
        repository: &str,
        provider: Option<Provider>,
    ) {
        if selected != self.selected || repository != self.repository || self.provider != provider {
            // Overrides and runtime inputs must never cross project boundaries.
            *self = Self {
                sources: std::mem::take(&mut self.sources),
                github_enabled: self.github_enabled,
                dengel_enabled: self.dengel_enabled,
                provider,
                selected,
                repository: repository.to_owned(),
                ..Self::default()
            };
        }
    }

    fn check_provider(&self, provider: Provider) -> Result<()> {
        match provider {
            Provider::Dengel => ensure!(self.dengel_enabled, "Public Dengel Git is disabled"),
            Provider::Github => ensure!(self.github_enabled, "Public GitHub is disabled"),
        }
        Ok(())
    }

    pub fn matches_git(&self, git: &Value) -> bool {
        if !self.git_selected() {
            return git.is_null();
        }
        let configured = self.git();
        let fallback = |key| match configured {
            Some(source) if key == "branch" => source.branch.as_str(),
            Some(source) => source.subdirectory.as_str(),
            None if key == "branch" => "main",
            None => ".",
        };
        let branch = if self.branch.is_empty() {
            fallback("branch")
        } else {
            &self.branch
        };
        let folder = if self.subdirectory.is_empty() {
            fallback("folder")
        } else {
            &self.subdirectory
        };
        let repo = configured.map_or(self.repository.as_str(), |s| s.repository.as_str());
        git["repository"] == repo && git["branch"] == branch && git["subdirectory"] == folder
    }

    pub fn key(&mut self, key: KeyCode) -> Result<Option<Field>> {
        let field = match key {
            KeyCode::Up | KeyCode::Down if !self.sources.is_empty() => {
                let count = self.sources.len();
                let next = match (key, self.selected) {
                    (KeyCode::Up, Some(i)) => (i + count - 1) % count,
                    (KeyCode::Up, None) => count - 1,
                    (_, Some(i)) => (i + 1) % count,
                    _ => 0,
                };
                self.change_source(Some(next), "", None);
                return Ok(None);
            }
            KeyCode::Char('b') => {
                self.builder = (self.builder + 1) % BUILDERS.len();
                return Ok(None);
            }
            KeyCode::Char('s') => Field::Source,
            KeyCode::Char('j') => {
                self.check_provider(Provider::Dengel)?;
                Field::Dengel
            }
            KeyCode::Char('g') => {
                self.check_provider(Provider::Github)?;
                Field::Repository
            }
            KeyCode::Char('r' | 'u') => {
                ensure!(self.git_selected(), "Select a Git repository first");
                ensure!(!self.fixed(), "Controller pins this branch and directory");
                if key == KeyCode::Char('r') {
                    ensure!(!self.public_dengel(), "Dengel Git uses published main only");
                    Field::Branch
                } else {
                    Field::Subdirectory
                }
            }
            KeyCode::Char('f') => Field::Score,
            KeyCode::Char('o') => {
                ensure!(
                    (self.source().is_some() || self.git_selected()) && !self.fixed(),
                    "Choose a source that permits overrides"
                );
                Field::Override
            }
            KeyCode::Char('i') => {
                ensure!(!self.managed_inputs(), "Controller manages these inputs");
                Field::Inputs
            }
            KeyCode::Char('n') => {
                ensure!(!self.automatic(), "Controller pins the app name");
                Field::Name
            }
            KeyCode::Char('d') => Field::Domain,
            KeyCode::Char('p') => Field::Port,
            KeyCode::Char('h') => Field::Health,
            KeyCode::Char('k') => Field::Bind,
            KeyCode::Char('v') => Field::Provision,
            _ => return Ok(None),
        };
        Ok(Some(field))
    }

    pub fn set(&mut self, field: Field, value: &str) -> Result<()> {
        let value = value.trim();
        match field {
            Field::Source => {
                let i = self
                    .sources
                    .iter()
                    .position(|s| s.name == value)
                    .context("Choose a listed controller source")?;
                self.change_source(Some(i), "", None);
            }
            Field::Repository | Field::Dengel => {
                let chosen = if field == Field::Dengel {
                    Provider::Dengel
                } else {
                    Provider::Github
                };
                // A pasted HTTPS address unambiguously identifies its own provider.
                // Recheck the resolved provider grant, never the preselected one.
                let provider = Provider::from_url(value).unwrap_or(chosen);
                self.check_provider(provider)?;
                let git = kaien_build::git_project::direct(value, Some(provider.key()), None, None)
                    .map_err(|_| {
                        anyhow::anyhow!("Use public owner/repo or an HTTPS URL without credentials")
                    })?;
                self.change_source(None, &git.repository, Some(provider));
            }
            Field::Branch | Field::Subdirectory => {
                ensure!(
                    self.git_selected() && !self.fixed(),
                    "This source does not permit Git overrides"
                );
                ensure!(
                    field != Field::Branch || !self.public_dengel() || matches!(value, "" | "main"),
                    "Dengel Git uses published main only"
                );
                self.clear_approvals();
                self.score.clear();
                if field == Field::Branch {
                    self.branch = value.into();
                } else {
                    self.subdirectory = value.into();
                }
            }
            Field::Score | Field::Override => {
                if field == Field::Score {
                    self.change_source(None, "", None);
                }
                if value != self.score {
                    self.clear_approvals();
                }
                self.score = value.into();
            }
            Field::Name => self.name = value.into(),
            Field::Domain => self.domain = value.into(),
            Field::Port => self.port = value.into(),
            Field::Health => self.health = value.into(),
            Field::Inputs => self.inputs = value.into(),
            Field::Bind => self.bind = value.into(),
            Field::Provision => self.provision = value.into(),
            Field::Confirm => unreachable!(),
        }
        Ok(())
    }

    pub fn request(&self) -> Result<Value> {
        let mut body = json!({"builder":BUILDERS[self.builder]});
        if let Some(source) = self.source() {
            ensure!(
                !self.managed_inputs() || self.inputs.is_empty(),
                "Use the configured controller inputs"
            );
            ensure!(
                !self.automatic() || self.name.is_empty(),
                "Controller pins the app name"
            );
            body["source"] = json!(source.name);
        } else if !self.repository.is_empty() {
            let provider = self.provider.context("Choose Dengel Git or GitHub")?;
            self.check_provider(provider)?;
            body["provider"] = json!(provider.key());
            body["repository"] = json!(self.repository);
        } else {
            ensure!(
                !self.score.is_empty(),
                "Choose j Dengel Git, g GitHub, s saved source or f Score"
            );
        }
        if !self.score.is_empty() {
            ensure!(!self.fixed(), "Use the configured controller Score");
            body["score_yaml"] = json!(read_file(Path::new(&self.score), 65536)?);
        }
        if !self.inputs.is_empty() {
            let path = Path::new(&self.inputs);
            if !self.score.is_empty() {
                let score = Path::new(&self.score).canonicalize()?;
                ensure!(
                    !path
                        .canonicalize()?
                        .starts_with(score.parent().context("Invalid Score path")?),
                    "Keep runtime inputs outside the Score directory"
                );
            }
            let text = read_file(path, 1 << 20)?;
            let inputs = kaien_api::workload::env_file(&text).map_err(|_| {
                anyhow::anyhow!("Check KEY=value file for invalid or duplicate keys")
            })?;
            body["inputs"] = json!(inputs);
        }
        if !self.port.is_empty() {
            let port = self
                .port
                .parse::<u16>()
                .ok()
                .filter(|n| *n > 0)
                .context("Port must be 1-65535")?;
            body["port"] = json!(port);
        }
        for (key, value) in [
            ("branch", &self.branch),
            ("subdirectory", &self.subdirectory),
            ("name", &self.name),
            ("domain", &self.domain),
            ("health_path", &self.health),
        ] {
            if !value.is_empty() {
                body[key] = json!(value);
            }
        }
        for (key, value) in [("bind", &self.bind), ("provision", &self.provision)] {
            if !value.is_empty() {
                body[key] = json!(value.split_whitespace().collect::<Vec<_>>());
            }
        }
        Ok(body)
    }

    pub fn public_dengel(&self) -> bool {
        self.provider == Some(Provider::Dengel)
            || self.git().is_some_and(|git| {
                !git.pinned && Provider::from_url(&git.repository) == Some(Provider::Dengel)
            })
    }

    /// Restore the verified origin only. Never transfer local file paths,
    /// service approvals or access to a now-disabled provider.
    pub fn restore(&mut self, source: &Value, name: &str) -> Result<()> {
        let git = &source["git"];
        let repo = git["repository"].as_str().context("Missing repository")?;
        let branch = git["branch"].as_str().context("Missing branch")?;
        let folder = git["subdirectory"].as_str().context("Missing folder")?;
        if let Some(alias) = source["source"].as_str() {
            let selected = self
                .sources
                .iter()
                .position(|v| {
                    v.name == alias
                        && v.git.as_ref().is_some_and(|s| {
                            s.repository == repo
                                && git["auto_deploy"] == s.auto_deploy
                                && (!s.pinned || (s.branch == branch && s.subdirectory == folder))
                        })
                })
                .context("Saved Git source has changed")?;
            self.change_source(Some(selected), "", None);
        } else {
            ensure!(
                git["auto_deploy"] == false && git["pinned"] != true,
                "Use the saved Git source"
            );
            let provider = Provider::from_url(repo).context("Unknown Git provider")?;
            self.check_provider(provider)?;
            let direct = kaien_build::git_project::direct(
                repo,
                Some(provider.key()),
                Some(branch.into()),
                Some(folder.into()),
            )?;
            self.change_source(None, &direct.repository, Some(provider));
        }
        if !self.automatic() {
            self.name = name.to_owned();
        }
        if !self.fixed() {
            if self.git().map_or("main", |g| g.branch.as_str()) != branch {
                self.branch = branch.to_owned();
            }
            if self.git().map_or(".", |g| g.subdirectory.as_str()) != folder {
                self.subdirectory = folder.to_owned();
            }
        }
        Ok(())
    }

    pub fn configured(&self) -> bool {
        self.source().is_some() || self.provider.is_some() || !self.score.is_empty()
    }

    pub fn choices(&self) -> String {
        let option = |enabled| if enabled { "" } else { " off" };
        format!(
            "j Dengel Git{}   g GitHub{}",
            option(self.dengel_enabled),
            option(self.github_enabled)
        )
    }

    pub fn guided(&self, compact: bool) -> String {
        let mut text = format!("{}\n", self.choices());
        text.push_str("s Saved source   f Local Score file\n");
        if !self.configured() {
            text.push_str("\nChoose where your code lives.\nDengel Git uses published main only.\nGitHub uses your selected branch.\n");
        } else {
            let git = self.git();
            let repo = git.map_or(self.repository.as_str(), |g| {
                super::repository_label(&g.repository)
            });
            if let Some(source) = self.source() {
                text.push_str(&format!("\nSaved source   {}\n", source.name));
            }
            if self.git_selected() {
                let branch = if self.branch.is_empty() {
                    git.map_or("main", |g| g.branch.as_str())
                } else {
                    &self.branch
                };
                let folder = if self.subdirectory.is_empty() {
                    git.map_or(".", |g| g.subdirectory.as_str())
                } else {
                    &self.subdirectory
                };
                text.push_str(&format!(
                    "{}   {repo}\nBranch   {branch}    Folder   {folder}\n",
                    provider_label(repo)
                ));
                if self.public_dengel() {
                    text.push_str("Published changes only. Proposals wait.\n");
                }
                text.push_str(&self.publication(false));
                text.push_str(&super::policy(repo, self.automatic()));
                if self
                    .git()
                    .is_some_and(|git| git.deployment_windows.is_some())
                {
                    text.push_str(
                        "Automatic admission follows configured UTC deployment windows.\n",
                    );
                }
            } else {
                text.push_str("Future changes need your approval.\n");
            }
            if self.managed_inputs() {
                text.push_str("Inputs managed by the controller.\n");
            }
            text.push_str("\nKaien will detect how to run your app.\n");
        }
        text.push_str(&self.custom());
        text.push_str("\nUse Developer to see all settings.");
        if compact && !self.sources.is_empty() {
            text.push_str("\nSaved sources (Up/Down)\n");
            text.push_str(
                &self
                    .sources
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        text
    }

    pub fn custom(&self) -> String {
        let mut settings = Vec::new();
        if self.builder != 0 {
            settings.push(format!("Build with {}", BUILDERS[self.builder]));
        }
        for (label, value) in [
            ("Branch", &self.branch),
            ("Folder", &self.subdirectory),
            ("App", &self.name),
            ("Website", &self.domain),
            ("Port", &self.port),
            ("Health check", &self.health),
            ("Bind", &self.bind),
            ("Provision", &self.provision),
        ] {
            if !value.is_empty() {
                settings.push(format!("{label}  {value}"));
            }
        }
        if !self.score.is_empty() {
            settings.push("Local Score file".to_owned());
        }
        if !self.inputs.is_empty() {
            settings.push("External inputs selected".to_owned());
        }
        if settings.is_empty() {
            String::new()
        } else {
            format!("\nYour settings\n{}\n", settings.join("\n"))
        }
    }

    pub fn summary(&self, compact: bool) -> String {
        let source = self.source();
        let name = source.map_or(self.provider.map_or("Local Score", Provider::label), |s| {
            s.name.as_str()
        });
        let score = match source {
            _ if !self.score.is_empty() => "Local file selected",
            _ if self.git_selected() => "Detect in repository",
            Some(s) if s.has_score => "score.yaml in checkout",
            Some(_) => "None",
            None => "Select a file",
        };
        let inputs = if source.is_some_and(|s| s.has_inputs) {
            "Controller file"
        } else if self.automatic() {
            "Managed by controller"
        } else if self.inputs.is_empty() {
            "None"
        } else {
            "External file selected"
        };
        let mut text = format!(
            "s  Source       {name}\nf  Score file   {score}\nb  Builder      {}\ni  Inputs       {inputs}\n",
            BUILDERS[self.builder]
        );
        if self.git_selected() {
            let git = self.git();
            let repo = git.map_or(self.repository.as_str(), |g| {
                super::repository_label(&g.repository)
            });
            let branch = if self.branch.is_empty() {
                git.map_or("main", |g| &g.branch)
            } else {
                &self.branch
            };
            let folder = if self.subdirectory.is_empty() {
                git.map_or(".", |g| &g.subdirectory)
            } else {
                &self.subdirectory
            };
            let (r, u) = if self.fixed() { (" ", " ") } else { ("r", "u") };
            let r = if self.public_dengel() { " " } else { r };
            let mut policy = super::policy(repo, self.automatic());
            if self
                .git()
                .is_some_and(|git| git.deployment_windows.is_some())
            {
                policy.push_str("Automatic admission follows configured UTC deployment windows.\n");
            }
            text.push_str(&format!(
                "   Repository   {repo}\n{r}  Branch       {branch}\n{u}  Subdirectory {folder}\n"
            ));
            text.push_str(&self.publication(true));
            text.push_str(&format!("   Policy       {policy}"));
        }
        for (label, value) in [
            ("n  App name", &self.name),
            ("d  Domain", &self.domain),
            ("p  Port", &self.port),
            ("h  Health path", &self.health),
            ("k  Bind", &self.bind),
            ("v  Provision", &self.provision),
        ] {
            if label == "n  App name" && self.automatic() {
                text.push_str(&format!("   App name     {name} (pinned)\n"));
                continue;
            }
            text.push_str(&format!(
                "{label:16}{}\n",
                if value.is_empty() { "-" } else { value }
            ));
        }
        if compact && !self.sources.is_empty() {
            text.push_str("\nController sources (Up/Down)\n");
            text.push_str(
                &self
                    .sources
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        text
    }
}
