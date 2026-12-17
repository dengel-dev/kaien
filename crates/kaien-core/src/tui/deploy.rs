//! Plan locally selected inputs against the controller. Only the server-issued
//! plan handle crosses the explicit approval boundary.
mod form;
mod presentation;
use presentation::{guidance, Review};
#[cfg(test)]
mod tests;

use super::{brand, Operator};
use anyhow::{ensure, Context, Result};
use crossterm::event::KeyCode;
use form::{Field, Form};
use ratatui::{
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Paragraph, Wrap},
    Frame,
};
use reqwest::{Method, RequestBuilder};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use uuid::Uuid;

enum Request {
    Publication,
    Plan,
    Apply,
    Status(Uuid),
    Log(Uuid, Uuid),
}

enum Stage {
    Edit,
    Review {
        plan: Option<String>,
        expires: Instant,
    },
    Job {
        id: Uuid,
        next: Instant,
    },
    Done(Option<Uuid>),
}

pub(super) struct Project {
    form: Form,
    input: Option<(Field, String)>,
    stage: Stage,
    pending: Option<(Request, JoinHandle<Result<Value>>)>,
    text: String,
    error: String,
    guided: String,
    review: Review,
    operation: Option<(Uuid, Uuid)>,
    log: Option<String>,
    scroll: u16,
}

impl Drop for Project {
    fn drop(&mut self) {
        if let Some((_, task)) = self.pending.take() {
            task.abort();
        }
    }
}

fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(512).collect()
}

fn repository_label(value: &str) -> &str {
    if value == "local" {
        return "Local Git repository";
    }
    if reqwest::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    }) {
        value
    } else {
        "Unavailable"
    }
}

fn valid_revision(git: &Value, automatic: bool) -> bool {
    ["commit", "tree"].iter().all(|k| {
        git[*k].as_str().is_some_and(|s| {
            matches!(s.len(), 40 | 64)
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    }) && ["branch", "subdirectory"]
        .iter()
        .all(|k| git[*k].as_str().is_some_and(|v| !v.is_empty()))
        && git["repository"]
            .as_str()
            .is_some_and(|v| repository_label(v) != "Unavailable")
        && git["auto_deploy"].as_bool() == Some(automatic)
}

fn policy(repo: &str, automatic: bool) -> String {
    let trigger = crate::project::update_policy(repo, automatic);
    if automatic {
        format!("{trigger}\n{}\n", crate::project::REAPPROVAL)
    } else {
        format!("{trigger}\n")
    }
}

fn git_summary(git: &Value) -> String {
    if git.is_null() {
        return String::new();
    }
    let repo = repository_label(git["repository"].as_str().unwrap_or_default());
    let mut text = format!("Repository       {}\n", clean(repo));
    for (field, label) in [
        ("branch", "Branch"),
        ("subdirectory", "Subdirectory"),
        ("commit", "Commit"),
        ("tree", "Tree"),
        ("selected_tree", "Directory tree"),
        ("score_hash", "Score hash"),
    ] {
        if field == "selected_tree" && git[field] == git["tree"] {
            continue;
        }
        if let Some(value) = git[field].as_str() {
            text.push_str(&format!("{label:17}{}\n", clean(value)));
        }
    }
    text.push_str("Policy           ");
    text.push_str(&policy(repo, git["auto_deploy"] == true));
    text
}

// The raw body and plan ID never go to the renderer. Show approved public
// metadata, names of required inputs and the exact service approvals.
fn summary(value: &Value) -> String {
    let mut text = git_summary(&value["git"]);
    for key in ["analysis", "capacity"] {
        if let Some(line) = value[key]["summary"].as_str() {
            text.push_str(&format!("{}\n", clean(line)));
        }
    }
    for (field, label) in [
        ("missing_env", "Missing inputs"),
        ("missing_services", "Missing services"),
        ("source", "Source"),
        ("name", "App"),
        ("domain", "Domain"),
        ("port", "Port"),
        ("health_path", "Health"),
        ("builder", "Builder"),
        ("image", "Image"),
        ("required_env", "Required keys"),
        ("variable_keys", "Variable keys"),
        ("services", "Services"),
        ("approvals", "Approvals"),
        ("previous", "Previous"),
        ("source_hash", "Source hash"),
        ("plan_hash", "Plan hash"),
        ("railpack_version", "Railpack"),
        ("frontend", "Frontend"),
    ] {
        let v = &value[field];
        if v.is_null()
            || v.as_array().is_some_and(Vec::is_empty)
            || v.as_object().is_some_and(serde_json::Map::is_empty)
        {
            continue;
        }
        let display = match v {
            Value::String(s) => clean(s),
            Value::Array(values) if field == "services" => values
                .iter()
                .map(|s| {
                    let get = |k: &str| clean(s[k].as_str().unwrap_or("?"));
                    format!("{} ({}) -> {}", get("name"), get("kind"), get("variable"))
                })
                .collect::<Vec<_>>()
                .join(", "),
            Value::Array(values) => values
                .iter()
                .filter_map(Value::as_str)
                .map(clean)
                .collect::<Vec<_>>()
                .join(", "),
            Value::Object(values) if field == "approvals" => values
                .iter()
                .map(|(name, version)| match version.as_str() {
                    Some(v) => format!("Provision {}={}", clean(name), clean(v)),
                    None => format!("Bind {}", clean(name)),
                })
                .collect::<Vec<_>>()
                .join(", "),
            Value::Number(_) | Value::Bool(_) => v.to_string(),
            _ => continue,
        };
        text.push_str(&format!("{label:17}{display}\n"));
    }
    text
}

// Keep the scroll limit and the rendered rows identical, including long hashes.
pub(super) fn rows(text: &str, width: usize) -> Vec<Line<'_>> {
    let mut result = Vec::new();
    for line in text.lines() {
        let (mut start, mut used) = (0, 0);
        let mut last_space = None;
        for (i, ch) in line.char_indices() {
            let w = if ch.is_ascii() {
                1
            } else {
                Line::raw(ch.to_string()).width()
            };
            if used + w > width {
                // Prefer whole words for prose, but split long identifiers
                // without losing bytes. Offsets and cell widths can differ.
                let (end, cells) = last_space
                    .take()
                    .filter(|&(_, cells)| ch != ' ' && used + w <= width + cells)
                    .unwrap_or((i, used));
                result.push(Line::raw(&line[start..end]));
                start = end;
                used -= cells;
            }
            used += w;
            if ch == ' ' && !line[start..i].trim_start().is_empty() {
                last_space = Some((i + 1, used));
            }
        }
        result.push(Line::raw(&line[start..]));
    }
    result
}

impl Project {
    async fn restore_origin(api: &Operator, form: &mut Form, app: &Value) -> Result<()> {
        let id = serde_json::from_value::<Uuid>(app["id"].clone())?;
        let receipts: Vec<Value> = api.get(&format!("/apps/{id}/receipts")).await?;
        let Some(latest) = receipts.first() else {
            return Ok(());
        };
        let Some(raw) = latest["source"]
            .as_str()
            .and_then(|v| v.strip_prefix("project:git:"))
        else {
            return Ok(());
        };
        let receipt = serde_json::from_value::<Uuid>(latest["id"].clone())?;
        let verified: Value = api
            .get(&format!("/apps/{id}/receipts/{receipt}/verify"))
            .await?;
        ensure!(
            verified["verified"] == true
                && verified["receipt_id"] == json!(receipt)
                && latest["app_id"] == json!(id)
                && latest["app_name"] == app["name"]
                && latest["domain"] == app["domain"],
            "Receipt identity mismatch"
        );
        let source: Value = serde_json::from_str(raw)?;
        form.restore(&source, app["name"].as_str().context("Missing app name")?)
    }

    pub async fn open(api: &Operator, selected: Option<&Value>) -> Result<Self> {
        #[derive(Deserialize)]
        struct Sources {
            sources: Vec<form::Source>,
            #[serde(default)]
            github_enabled: bool,
            #[serde(default)]
            dengel_enabled: bool,
        }
        let mut form = Form::default();
        let response = api.get::<Sources>("/projects/sources").await?;
        form.sources = response.sources;
        form.github_enabled = response.github_enabled;
        form.dengel_enabled = response.dengel_enabled;
        let mut error = String::new();
        if let Some(app) = selected {
            if Self::restore_origin(api, &mut form, app).await.is_err() {
                error = "Cannot restore the verified origin. Choose a source.".into();
            }
        } else if !form.sources.is_empty() && !form.github_enabled && !form.dengel_enabled {
            form.selected = Some(0);
        }
        Ok(Self {
            form,
            input: None,
            stage: Stage::Edit,
            pending: None,
            text: String::new(),
            guided: String::new(),
            review: Review::default(),
            operation: None,
            log: None,
            error,
            scroll: 0,
        })
    }

    pub fn app(&self) -> Option<Uuid> {
        if let Stage::Done(id) = self.stage {
            id
        } else {
            None
        }
    }

    fn send(&mut self, req: Request, request: RequestBuilder) {
        let timeout = if matches!(req, Request::Plan) {
            240
        } else {
            15
        };
        self.pending = Some((
            req,
            tokio::spawn(async move {
                Ok(
                    Operator::send(request.timeout(Duration::from_secs(timeout)))
                        .await?
                        .json()
                        .await?,
                )
            }),
        ));
    }

    pub async fn tick(&mut self, api: &Operator) {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, task)| task.is_finished())
        {
            let (req, task) = self.pending.take().unwrap();
            let response = task
                .await
                .context("Controller request interrupted")
                .and_then(|r| r)
                .and_then(|body| self.receive(&req, body));
            if let Err(e) = response {
                self.error = guidance(&e.to_string()).into();
                self.stage = match req {
                    Request::Log(_, _) => {
                        self.error = "Log unavailable. Inspect deployment history.".into();
                        return;
                    }
                    Request::Publication => {
                        self.form.refresh_publication(&Value::Null);
                        self.error = "Unable to refresh publication status.".into();
                        Stage::Edit
                    }
                    Request::Plan => Stage::Edit,
                    Request::Apply => {
                        self.text =
                            "Apply unconfirmed. Check deployments before replanning.".into();
                        self.guided = self.text.clone();
                        Stage::Done(None)
                    }
                    Request::Status(id) => {
                        self.text = format!("Cannot confirm status of job {id}. Retrying.");
                        self.guided = "Waiting to reconnect. The job may still be running.".into();
                        Stage::Job {
                            id,
                            next: Instant::now() + Duration::from_secs(5),
                        }
                    }
                };
            }
        }
        if self.pending.is_none() {
            if let Stage::Job { id, next } = self.stage {
                if Instant::now() >= next {
                    self.send(
                        Request::Status(id),
                        api.request(Method::GET, &format!("/projects/jobs/{id}")),
                    );
                }
            }
        }
    }

    fn receive(&mut self, request: &Request, body: Value) -> Result<()> {
        self.error.clear();
        self.scroll = 0;
        match request {
            Request::Publication => self.form.refresh_publication(&body),
            Request::Log(app, id) => {
                ensure!(
                    body["id"] == json!(id) && body["app_id"] == json!(app),
                    "Unexpected deployment log"
                );
                let events = presentation::milestones(body["log"].as_str().unwrap_or_default());
                self.log = Some(format!(
                    "Deployment {id}\n{events}\n\nRaw build output is private."
                ));
            }
            Request::Plan => {
                ensure!(
                    self.form.matches_git(&body["git"]),
                    "Git repository or branch mismatch"
                );
                ensure!(
                    !self.form.git_selected()
                        || valid_revision(&body["git"], self.form.automatic()),
                    "Missing Git revision or unexpected policy"
                );
                let ready = ["missing_env", "missing_services"]
                    .iter()
                    .all(|key| body[*key].as_array().is_some_and(Vec::is_empty));
                let plan = body["plan_id"]
                    .as_str()
                    .filter(|id| ready && !id.is_empty())
                    .map(str::to_owned);
                let seconds = body["expires_in"].as_u64().unwrap_or_default();
                let expires = Instant::now()
                    .checked_add(Duration::from_secs(seconds))
                    .context("Invalid plan expiry")?;
                ensure!(!summary(&body).is_empty(), "Missing deployment plan");
                self.review = Review::from_plan(&body, &self.form);
                self.text = self.review.developer.clone();
                self.guided = self.review.guided.clone();
                self.stage = Stage::Review { plan, expires };
            }
            Request::Apply | Request::Status(_) => {
                let id: Uuid = serde_json::from_value(body["job_id"].clone())?;
                if let Request::Status(expected) = request {
                    ensure!(*expected == id, "Unexpected job ID");
                }
                match body["status"].as_str() {
                    Some(status @ ("queued" | "running")) => {
                        self.text = format!(
                            "Job {id}\nStatus  {status}\n\nWaiting for readiness and a signed receipt."
                        );
                        self.guided = format!(
                            "{}\nWaiting for the server to start the app and check it.\n\n{}",
                            if status == "queued" {
                                "Queued for deployment"
                            } else {
                                "Publishing your app"
                            },
                            self.review.guided
                        );
                        self.text += &format!("\n\n{}", self.review.developer);
                        self.stage = Stage::Job {
                            id,
                            next: Instant::now() + Duration::from_millis(750),
                        };
                    }
                    Some("success") => {
                        let result = &body["result"];
                        let app: Uuid = serde_json::from_value(result["app_id"].clone())?;
                        let receipt: Uuid =
                            serde_json::from_value(result["deployment_id"].clone())?;
                        let digest = result["image_digest"]
                            .as_str()
                            .filter(|s| kaien_state::fleet::is_digest(s));
                        self.stage = Stage::Done(None);
                        self.operation = Some((app, receipt));
                        let git = &result["git"];
                        let same_revision = self.form.matches_git(git)
                            && self.review.revision.as_ref().is_none_or(|(commit, tree)| {
                                git["commit"] == *commit
                                    && git["tree"] == *tree
                                    && valid_revision(git, self.form.automatic())
                            });
                        if let (Some(digest), Some(url), Some(true), true) = (
                            digest,
                            result["url"]
                                .as_str()
                                .filter(|url| repository_label(url) != "Unavailable"),
                            result["verified"].as_bool(),
                            same_revision,
                        ) {
                            self.text = format!(
                                "Verified receipt {receipt}\nURL  {}\nImage  {digest}\nApp  {app}\nJob  {id}\n{}\n\
                                 Esc returns to this app. Use 2 for history, 3 for receipts or b to roll back.",
                                clean(url), git_summary(&result["git"])
                            );
                            self.text += &format!("\n\n{}", self.review.developer);
                            self.guided = format!(
                                "Your app is live\n{}\n\nVerified receipt {receipt}\n",
                                clean(url)
                            );
                            if let Some((commit, _)) = &self.review.revision {
                                self.guided += &format!(
                                    "Revision   {}\n",
                                    commit.chars().take(12).collect::<String>()
                                );
                            }
                            if self.form.automatic() {
                                self.guided +=
                                    &policy(git["repository"].as_str().unwrap_or_default(), true);
                            }
                            self.guided += "\nPress 3 to inspect the signed receipt.";
                            self.stage = Stage::Done(Some(app));
                        } else {
                            self.text = format!("Job {id}");
                            self.guided = "The running version could not be verified.".into();
                            self.error = "Incomplete receipt evidence. Inspect deployments.".into();
                        }
                    }
                    Some("failed") => {
                        self.operation = serde_json::from_value::<Uuid>(body["app_id"].clone())
                            .ok()
                            .zip(
                                serde_json::from_value::<Uuid>(body["deployment_id"].clone()).ok(),
                            );
                        let diagnostic = guidance(body["error"].as_str().unwrap_or_default());
                        self.text = format!(
                            "Job {id}\nDeployment failed. {diagnostic}\n\n{}",
                            self.review.developer
                        );
                        if let Some((app, op)) = self.operation {
                            self.text = format!("App {app}\nDeployment {op}\n{}", self.text);
                        }
                        self.error = diagnostic.to_owned();
                        self.guided=format!("Deployment failed.\n{diagnostic}\n\nUse e to edit and review the plan again.\n\n{}", self.review.guided);
                        self.stage = Stage::Done(None);
                    }
                    _ => anyhow::bail!("Unknown deployment status"),
                }
            }
        }
        Ok(())
    }

    fn approved(&self) -> Option<&str> {
        if let Stage::Review {
            plan: Some(id),
            expires,
        } = &self.stage
        {
            if Instant::now() < *expires {
                return Some(id);
            }
        }
        None
    }

    pub fn on_key(&mut self, key: KeyCode, api: &Operator) {
        if let Err(e) = self.handle(key, api) {
            self.error = clean(&e.to_string());
        }
    }

    fn handle(&mut self, key: KeyCode, api: &Operator) -> Result<()> {
        if let Some((_, value)) = &mut self.input {
            match key {
                KeyCode::Esc => self.input = None,
                KeyCode::Backspace => {
                    value.pop();
                }
                KeyCode::Char(c) if !c.is_control() && value.len() < 4096 => value.push(c),
                KeyCode::Enter => {
                    let (field, value) = self.input.take().unwrap();
                    if field == Field::Confirm {
                        ensure!(value == "yes", "Deployment cancelled");
                        let plan = self
                            .approved()
                            .context("Plan expired. Edit and plan again.")?;
                        let body = json!({"plan_id":plan,"confirm":true});
                        self.stage = Stage::Done(None);
                        self.text = format!("Submitting approval...\n\n{}", self.review.developer);
                        self.guided = format!("Submitting approval...\n\n{}", self.review.guided);
                        self.send(
                            Request::Apply,
                            api.request(Method::POST, "/projects/apply").json(&body),
                        );
                    } else {
                        self.form.set(field, &value)?;
                    }
                }
                _ => {}
            }
            return Ok(());
        }
        match key {
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_sub(4);
                return Ok(());
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(4);
                return Ok(());
            }
            _ => {}
        }
        if self.pending.is_some() || matches!(self.stage, Stage::Job { .. }) {
            return Ok(());
        }
        self.scroll = 0;
        if self.log.is_some() {
            if matches!(key, KeyCode::Esc | KeyCode::Char('l')) {
                self.log = None;
            }
            return Ok(());
        }
        self.error.clear();
        match self.stage {
            Stage::Edit if key == KeyCode::Char('R') && self.form.follows_publication() => {
                self.send(
                    Request::Publication,
                    api.request(Method::GET, "/projects/sources"),
                );
            }
            Stage::Edit if key == KeyCode::Enter => {
                let request = api
                    .request(Method::POST, "/projects/plan")
                    .json(&self.form.request()?);
                self.operation = None;
                self.review = Review::default();
                self.send(Request::Plan, request);
            }
            Stage::Edit => self.input = self.form.key(key)?.map(|f| (f, String::new())),
            Stage::Review { .. } if key == KeyCode::Char('a') => {
                ensure!(
                    self.approved().is_some(),
                    "Edit and plan again before applying"
                );
                self.input = Some((Field::Confirm, String::new()));
            }
            Stage::Done(_) if key == KeyCode::Char('l') => {
                let (app, id) = self
                    .operation
                    .context("No recorded deployment log for this job")?;
                self.send(
                    Request::Log(app, id),
                    api.request(Method::GET, &format!("/apps/{app}/deployments/{id}")),
                );
            }
            Stage::Review { plan: None, .. } if matches!(key, KeyCode::Char('i' | 'k' | 'v')) => {
                let field = self.form.key(key)?;
                self.stage = Stage::Edit;
                self.input = field.map(|f| (f, String::new()));
            }
            _ if key == KeyCode::Char('e') => self.stage = Stage::Edit,
            _ => {}
        }
        Ok(())
    }

    pub fn destination(&self, key: KeyCode) -> Option<Uuid> {
        if self.input.is_some()
            || self.log.is_some()
            || self.pending.is_some()
            || !matches!(self.stage, Stage::Done(_))
        {
            return None;
        }
        match key {
            KeyCode::Char('2') => self.operation.map(|(app, _)| app),
            KeyCode::Char('3' | 'b') => self.app(),
            _ => None,
        }
    }

    pub fn close(&self, key: KeyCode) -> bool {
        self.input.is_none()
            && self.log.is_none()
            && !matches!(self.pending, Some((Request::Apply, _)))
            && matches!(key, KeyCode::Esc | KeyCode::Char('q'))
    }
}

impl Project {
    pub fn draw(
        &self,
        frame: &mut Frame,
        apps: ratatui::layout::Rect,
        detail: ratatui::layout::Rect,
        footer: ratatui::layout::Rect,
        color: bool,
        guided: bool,
    ) {
        use ratatui::widgets::{Borders, List, ListState};
        let tone = |c| {
            if color {
                Style::default().fg(c)
            } else {
                Style::default()
            }
        };
        let accent = tone(brand::LIME).add_modifier(Modifier::BOLD);
        let muted = tone(brand::MUTED);
        let panel = |label: &'static str| {
            Block::default()
                .borders(Borders::ALL)
                .border_style(muted)
                .title(Line::styled(label, accent))
        };
        let compact = frame.area().width < 77;
        let area = if compact {
            ratatui::layout::Rect {
                width: apps.width + detail.width,
                ..apps
            }
        } else {
            let entries = self.form.sources.iter().map(|s| {
                format!(
                    "{}{}{}{}",
                    s.name,
                    s.git
                        .as_ref()
                        .map(|g| format!("  {}", form::provider_label(&g.repository)))
                        .unwrap_or_default(),
                    if s.has_score { "  Score" } else { "" },
                    if s.has_inputs { "  inputs" } else { "" }
                )
            });
            let mut list = ListState::default().with_selected(self.form.selected);
            let menu = List::new(entries)
                .block(panel(" Controller sources "))
                .highlight_symbol("> ")
                .highlight_style(accent);
            frame.render_stateful_widget(menu, apps, &mut list);
            detail
        };
        let (title, action) = match self.stage {
            _ if self.log.is_some() => (" Deployment log ", "Esc Return to deployment"),
            Stage::Edit if guided && !self.form.configured() => {
                (" Where is your code? ", "Choose a source   Esc Close")
            }
            Stage::Edit if guided => (" Publish your app ", "Enter Review changes   Esc Close"),
            Stage::Edit => (" Deploy project ", "Enter Plan   Esc Close"),
            Stage::Review { plan: None, .. } => (
                " Missing inputs or services ",
                if self.review.missing_inputs && !self.form.managed_inputs() {
                    "i Select inputs   e Edit   Esc Close"
                } else if self.review.missing_services {
                    "k Bind   v Provision   e Edit   Esc Close"
                } else {
                    "e Edit and plan again   Esc Close"
                },
            ),
            Stage::Review { .. } if self.approved().is_none() => {
                (" Plan expired ", "e Edit and plan again   Esc Close")
            }
            Stage::Review { .. } if guided => {
                (" Ready to publish? ", "a Publish   e Edit   Esc Close")
            }
            Stage::Review { .. } => (" Deployment plan ", "a Apply   e Edit   Esc Close"),
            Stage::Job { .. } => (
                " Deployment in progress ",
                "Auto-refreshing. Esc leaves job running.",
            ),
            Stage::Done(Some(_)) => (
                " Deployment verified ",
                "3 Receipt   b Review rollback   Esc App",
            ),
            Stage::Done(None) if self.pending.is_some() => {
                (" Deployment ", "Submitting approval...")
            }
            Stage::Done(None) => (" Needs attention ", "e Edit and plan again   Esc Close"),
        };
        let text = if let Some(log) = &self.log {
            log.clone()
        } else if matches!(self.stage, Stage::Edit) {
            if guided {
                self.form.guided(compact)
            } else {
                self.form.summary(compact)
            }
        } else if guided {
            self.guided.clone()
        } else {
            self.text.clone()
        };
        let pad = u16::from(guided && area.width >= 56 && area.height >= 20);
        let width = usize::from(area.width.saturating_sub(2 + 2 * pad).max(1));
        let mut content = rows(&text, width);
        let button = if color {
            tone(brand::INK)
                .bg(brand::LIME)
                .add_modifier(Modifier::BOLD)
        } else {
            accent.add_modifier(Modifier::REVERSED)
        };
        if guided {
            if matches!(self.stage, Stage::Edit) && self.log.is_none() && width >= 37 {
                let item = |label, enabled| {
                    ratatui::text::Span::styled(label, if enabled { button } else { muted })
                };
                content[0] = Line::from(vec![
                    item(
                        if self.form.dengel_enabled {
                            "  j Dengel Git  "
                        } else {
                            "j Dengel Git off"
                        },
                        self.form.dengel_enabled,
                    ),
                    ratatui::text::Span::raw("   "),
                    item(
                        if self.form.github_enabled {
                            "  g GitHub  "
                        } else {
                            "g GitHub off"
                        },
                        self.form.github_enabled,
                    ),
                ]);
            } else if let Some(first) = content.first_mut() {
                first.style = accent;
            }
        }
        let max = content
            .len()
            .saturating_sub(usize::from(area.height.saturating_sub(2 + pad)));
        let body = Paragraph::new(content)
            .block(panel(title).padding(ratatui::widgets::Padding::new(pad, pad, pad, 0)))
            .scroll((self.scroll.min(max as u16), 0));
        frame.render_widget(body, area);
        let mut lines = Vec::new();
        if let Some((field, value)) = &self.input {
            let display = match field {
                Field::Inputs | Field::Score | Field::Override => {
                    "*".repeat(value.chars().count().min(36))
                }
                Field::Dengel | Field::Repository
                    if value.contains([':', '@', '?', '#'])
                        && ![
                            "https://github.com/",
                            "https://git.dengel.dev/",
                            "https://dengel.dev/",
                        ]
                        .iter()
                        .any(|prefix| {
                            value.starts_with(prefix)
                                && !value[prefix.len()..].contains([':', '@', '?', '#'])
                        }) =>
                {
                    "HTTPS address hidden until validated".to_owned()
                }
                _ => value
                    .chars()
                    .rev()
                    .take(usize::from(footer.width.saturating_sub(3)))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect(),
            };
            lines.push(Line::styled(field.prompt(), accent));
            lines.push(Line::raw(format!("> {display}")));
            lines.push(Line::styled("Enter Confirm   Esc Cancel", muted));
            if *field == Field::Confirm {
                lines.push(Line::styled("Cost unknown. Review services first.", muted));
            }
        } else {
            if matches!(self.pending, Some((Request::Publication, _))) {
                lines.push(Line::styled("Refreshing publication status...", accent));
            } else if matches!(self.pending, Some((Request::Plan, _))) {
                lines.push(Line::styled("Preparing plan...  Esc Cancel", accent));
            } else if matches!(self.pending, Some((Request::Apply, _))) {
                lines.push(Line::styled("Submitting approval...", accent));
            } else if matches!(self.pending, Some((Request::Log(..), _))) {
                lines.push(Line::styled("Loading deployment log...", accent));
            } else if guided {
                let (primary, rest) = action.split_once("   ").unwrap_or((action, ""));
                lines.push(Line::from(vec![
                    ratatui::text::Span::styled(format!("  {primary}  "), button),
                    ratatui::text::Span::styled(format!("  {rest}"), muted),
                ]));
            } else {
                lines.push(Line::styled(action, accent));
            }
            if matches!(self.stage, Stage::Edit) {
                if !guided {
                    lines.push(Line::styled(self.form.choices(), muted));
                    lines.push(Line::styled("s Source   f Local Score   o Override", muted));
                } else if !self.form.sources.is_empty() {
                    lines.push(Line::styled("Up/Down Select saved source", muted));
                }
            } else if self.operation.is_some() && self.log.is_none() {
                lines.push(Line::styled("l Deployment log   2 History", muted));
            } else if let Stage::Review {
                plan: Some(_),
                expires,
            } = self.stage
            {
                lines.push(Line::styled(
                    format!(
                        "Expires in {}s   Cost unknown",
                        expires.saturating_duration_since(Instant::now()).as_secs()
                    ),
                    muted,
                ));
            }
            if max > 0 {
                lines.push(Line::styled("Page Up / Down to scroll", muted));
            }
            if !self.error.is_empty() {
                lines.insert(
                    0,
                    Line::styled(
                        format!("Error  {}", self.error),
                        tone(brand::ERROR).add_modifier(Modifier::BOLD),
                    ),
                );
            }
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), footer);
    }
}
