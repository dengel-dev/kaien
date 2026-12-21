mod deploy;
mod guided;
mod previews;
use crate::view::View;
use std::io::{self, IsTerminal, Read};
use std::time::Duration;

use crate::brand;
use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use reqwest::{Method, Response};
use serde_json::{json, Value};

use crate::operator::{next_log, Operator};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Score,
    Details,
    Deployments,
    Receipts,
    Drift,
    Environment,
    Logs,
    Config,
    Fleet,
    Services,
    Routes,
    Architecture,
}

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Self::Score => "Score preview (read only)",
            Self::Details => "App details",
            Self::Deployments => "Deployments",
            Self::Receipts => "Receipts",
            Self::Drift => "Deployment drift",
            Self::Environment => "Environment",
            Self::Logs => "Live logs",
            Self::Fleet => "Fleet",
            Self::Services => "Services",
            Self::Architecture => "Local architecture",
            Self::Routes => "Live routes",
            Self::Config => "App configuration",
        }
    }
}

enum Input {
    AddService,
    ServiceAction,
    AddServer,
    AgentToken(String, String),
    Remove(&'static str),
    Ping,
    Metrics,
    Reload,
    Manifest,
    ScorePreview,
    SyncRouting,
    EnvKey,
    EnvValue(String),
    DeleteEnv,
    VerifyReceipt,
    Confirm(&'static str),
}

impl Input {
    fn prompt(&self) -> String {
        match self {
            Self::ServiceAction => {
                "Action, service, then app / backup ID / version (rotate or deprovision: yes)"
                    .into()
            }
            Self::AddService => "Service name and template (e.g. cache redis:7)".into(),
            Self::AddServer => "Server name and HTTPS agent URL".into(),
            Self::AgentToken(name, _) => format!("Agent token for {name}"),
            Self::Remove(collection) => {
                format!("Remove from {collection}: type the name followed by yes")
            }
            Self::Ping | Self::Metrics => "Server name".into(),
            Self::Reload => "Type yes to reload all running routes".into(),
            Self::ScorePreview => "Path to local score.yaml (preview only)".into(),
            Self::Manifest => "Path to JSON registration manifest".into(),
            Self::SyncRouting => "Path to kaien.yaml".into(),
            Self::EnvKey | Self::DeleteEnv => "Environment variable key".into(),
            Self::EnvValue(key) => format!("Value for {key}"),
            Self::VerifyReceipt => "Receipt ID".into(),
            Self::Confirm(action) => format!("Type yes to confirm {action}"),
        }
    }
}

fn service_command(s: &str) -> Result<(&str, &str, Option<&str>)> {
    let parts: Vec<_> = s.split_whitespace().collect();
    match parts.as_slice() {
        [op @ ("provision"|"backup"|"runtime"|"health"),name] => Ok((op,name,None)),
        [op @ ("attach"|"detach"|"restore"|"upgrade"),name,arg] => Ok((op,name,Some(arg))),
        [op @ ("rotate"|"deprovision"),name,"yes"]=>Ok((op,name,None)),
        _=>anyhow::bail!("Use runtime/provision/health/backup NAME, attach/detach/restore/upgrade NAME ARG, rotate/deprovision NAME yes"),
    }
}

fn score_preview(path: &std::path::Path) -> Result<String> {
    anyhow::ensure!(path.is_file(), "Select a regular Score file");
    let mut yaml = String::new();
    std::fs::File::open(path)?
        .take(65537)
        .read_to_string(&mut yaml)
        .context("Could not read UTF-8 Score file")?;
    let preview = kaien_config::score::preview(&yaml)?;
    Ok(serde_json::to_string_pretty(&preview)?)
}

fn connection_summary(status: &Value) -> String {
    let mut text = String::from("Dengel connection");
    for (field, label) in [
        ("state", "State"),
        ("node_id", "Node"),
        ("last_seen", "Last seen"),
        ("operation_id", "Operation"),
        ("app_id", "App"),
        ("commit", "Commit"),
        ("artifact_digest", "Artifact digest"),
        ("image_digest", "Image digest"),
    ] {
        if let Some(value) = status[field].as_str() {
            let value: String = value
                .chars()
                .filter(|c| !c.is_control())
                .take(512)
                .collect();
            text.push_str(&format!("\n{label:17}{value}"));
        }
    }
    if let Some(verified) = status["verified"].as_bool() {
        text.push_str(if verified {
            "\nVerified"
        } else {
            "\nUnverified"
        });
    }
    if status["app_id"].is_string() {
        text.push_str("\nh Deployment history   c Receipts");
    }
    text
}

struct Dashboard {
    api: Operator,
    view: View,
    preference_error: bool,
    overview: Option<String>,
    project: Option<deploy::Project>,
    previews: Option<previews::Panel>,
    connected_app: Option<String>,
    apps: Vec<Value>,
    selection: ListState,
    tab: Tab,
    content: String,
    message: String,
    failed: bool,
    scroll: u16,
    input: Option<(Input, String)>,
    stream: Option<Response>,
    pending: Vec<u8>,
}

impl Dashboard {
    fn new(api: Operator, view: View) -> Self {
        Self {
            api,
            view,
            preference_error: false,
            overview: None,
            project: None,
            previews: None,
            connected_app: None,
            apps: Vec::new(),
            selection: ListState::default(),
            tab: Tab::Details,
            content: String::new(),
            message: String::new(),
            failed: false,
            scroll: 0,
            input: None,
            stream: None,
            pending: Vec::new(),
        }
    }

    fn fail(&mut self, message: String) {
        self.message = message;
        self.failed = true;
    }

    fn draw(&mut self, frame: &mut Frame, color: bool) {
        let area = frame.area();
        let tone = |c| {
            if color {
                Style::default().fg(c)
            } else {
                Style::default()
            }
        };
        let base = if color {
            tone(brand::TEXT).bg(brand::INK)
        } else {
            Style::default()
        };
        let accent = tone(brand::LIME).add_modifier(Modifier::BOLD);
        let selected = if color {
            tone(brand::INK).bg(brand::LIME)
        } else {
            base.add_modifier(Modifier::REVERSED)
        };
        let muted = tone(brand::MUTED);
        let error = tone(brand::ERROR).add_modifier(Modifier::BOLD);
        frame.render_widget(Block::default().style(base), area);
        if area.width < 44 || area.height < 12 {
            frame.render_widget(
                Paragraph::new(vec![
                    Line::styled("Kaien", accent),
                    Line::raw("Resize to 44 x 12 or larger."),
                    Line::styled("q Quit", muted),
                ]),
                area,
            );
            return;
        }

        let guided = self.view.guided();
        let [switch, area] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
        let tag = if self.preference_error {
            "Cannot save view "
        } else {
            "Tab / F2   "
        };
        let switcher = Line::from(vec![
            Span::styled(tag, if self.preference_error { error } else { muted }),
            Span::styled("  Guided  ", if guided { selected } else { muted }),
            Span::styled("  Developer  ", if guided { muted } else { selected }),
        ])
        .right_aligned();
        frame.render_widget(switcher, switch);
        let compact = area.width < 77;
        let [body, footer] = Layout::vertical([
            Constraint::Min(4),
            Constraint::Length(if compact { 6 } else { 5 }),
        ])
        .areas(area);
        let show_mark = color && !compact && body.height >= 13;
        let left = if show_mark {
            Constraint::Length(38)
        } else {
            Constraint::Percentage(33)
        };
        let [sidebar, detail] = Layout::horizontal([left, Constraint::Min(1)]).areas(body);
        let [header, apps] = Layout::vertical([
            Constraint::Length(if show_mark { brand::HEIGHT + 1 } else { 1 }),
            Constraint::Min(1),
        ])
        .areas(sidebar);
        if show_mark {
            let [logo, wordmark] =
                Layout::horizontal([Constraint::Length(brand::WIDTH + 4), Constraint::Min(1)])
                    .areas(header);
            for (y, rect) in (0..brand::HEIGHT).zip(logo.rows()) {
                let pixels = brand::row(y).map(|(fg, bg)| Span::styled("▀", tone(fg).bg(bg)));
                let mut line = Line::styled("  ", tone(brand::INK).bg(brand::LIME));
                line.spans.extend(pixels);
                line.push_span(Span::styled("  ", tone(brand::INK).bg(brand::LIME)));
                frame.render_widget(line, rect);
            }
            frame.render_widget(
                Paragraph::new(vec![
                    Line::raw(""),
                    Line::styled("  Kaien", accent),
                    Line::styled(concat!("  v", env!("CARGO_PKG_VERSION")), muted),
                ]),
                wordmark,
            );
        } else {
            frame.render_widget(Line::styled("Kaien", accent), header);
        }
        if let Some(panel) = &mut self.previews {
            panel.draw(frame, apps, detail, footer, color, guided);
            return;
        }
        if let Some(project) = &self.project {
            project.draw(frame, apps, detail, footer, color, guided);
            return;
        }
        let block = |title: String| {
            Block::default()
                .borders(Borders::ALL)
                .border_style(tone(Color::Rgb(87, 96, 74)))
                .title(Line::styled(title, accent))
        };
        let items = self.apps.iter().enumerate().map(|(i, app)| {
            let name = app["name"].as_str().unwrap_or("Unknown");
            let status = app["status"]["state"].as_str().unwrap_or("");
            let status_style = match status {
                "Error" | "Failed" | "Unhealthy" => error,
                "Running" => tone(brand::LIME),
                _ => muted,
            };
            let style = if self.selection.selected() == Some(i) {
                selected
            } else {
                status_style
            };
            Line::from(vec![
                Span::raw(name),
                Span::styled(format!("  {status}"), style),
            ])
        });
        let app_list = List::new(items)
            .block(block(format!(" Apps ({}) ", self.apps.len())))
            .highlight_style(selected.add_modifier(Modifier::BOLD))
            .highlight_symbol("> ");
        frame.render_stateful_widget(app_list, apps, &mut self.selection);
        let body = if guided {
            self.overview.as_deref().unwrap_or(&self.content)
        } else {
            &self.content
        };
        let content = Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .block(block(format!(" {} ", self.tab.title())))
            .scroll((self.scroll, 0));
        frame.render_widget(content, detail);

        let lines = if let Some((input, value)) = &self.input {
            let displayed = if matches!(input, Input::EnvValue(_) | Input::AgentToken(..)) {
                "*".repeat(value.chars().count())
            } else {
                value.clone()
            };
            let prompt = if matches!(input, Input::Confirm("rollback")) {
                let name = self
                    .selection
                    .selected()
                    .and_then(|i| self.apps.get(i))
                    .and_then(|app| app["name"].as_str())
                    .unwrap_or("this app");
                format!("Roll back {name}? Data stays. Automatic Git updates need fresh approval. Type yes to confirm rollback.")
            } else {
                input.prompt()
            };
            vec![
                Line::styled(prompt, accent),
                Line::raw(format!("> {displayed}")),
                Line::styled("Enter confirm  Esc cancel", muted),
            ]
        } else {
            let actions = match self.tab {
                Tab::Score => "w Open another score.yaml  1 Return to apps",
                Tab::Architecture => "Page Up / Down to scroll",
                Tab::Fleet => "a Add server  x Remove  p Ping  m Metrics",
                Tab::Services => "a Register  m Manage  x Remove registration",
                Tab::Routes => "l Reload routes",
                Tab::Receipts => "v Verify receipt signature",
                Tab::Drift => "r Check drift again",
                Tab::Environment => "e Set variable  u Unset",
                Tab::Config => "c Sync routing from kaien.yaml",
                _ if compact => "a Add d Deploy b Rollback t Restart s Stop x Delete",
                _ => "a Add  d Deploy  b Roll back  t Restart  s Stop  x Delete",
            };
            let mut lines = if compact {
                vec![
                    Line::styled("1 App  2 Deploys  3 Receipts  4 Env  5 Logs", muted),
                    Line::styled("6 Config 7 Fleet 8 Services 9 Routes g Drift", muted),
                    Line::styled("0 Sys w Score D App P Previews r Sync q Quit", muted),
                ]
            } else {
                vec![
                    Line::styled("1 App  2 Deployments  3 Receipts  4 Env  5 Logs  6 Config  w Score",muted),
                    Line::styled("7 Fleet 8 Services 9 Routes 0 System D Project P Previews g Drift r Refresh q Quit",muted),
                ]
            };
            if guided && self.tab == Tab::Details {
                lines.insert(
                    0,
                    Line::from(vec![
                        Span::styled("  D  Publish your app  ", selected),
                        Span::styled(
                            if self.selection.selected().is_some() {
                                "   b  Review rollback"
                            } else {
                                "   a  Register app"
                            },
                            accent,
                        ),
                    ]),
                );
            } else {
                lines.push(Line::styled(actions, accent));
            }
            lines.push(if self.failed {
                Line::styled(format!("Error  {}", self.message), error)
            } else {
                Line::raw(&self.message)
            });
            lines
        };
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), footer);
    }

    fn app_path(&self) -> Result<String> {
        let index = self.selection.selected().context("Select an app first")?;
        let id = self.apps[index]["id"]
            .as_str()
            .context("App ID is missing")?;
        Ok(format!("/apps/{id}"))
    }

    async fn refresh(&mut self) -> Result<()> {
        self.stream = None;
        self.pending.clear();
        let selected = self
            .selection
            .selected()
            .and_then(|index| self.apps.get(index))
            .map(|app| app["id"].clone());
        self.apps = self.api.get("/apps").await?;
        let index = selected.and_then(|id| self.apps.iter().position(|app| app["id"] == id));
        self.selection
            .select(index.or_else(|| (!self.apps.is_empty()).then_some(0)));
        self.load_tab().await
    }

    async fn load_tab(&mut self) -> Result<()> {
        self.scroll = 0;
        self.overview = None;
        if self.tab == Tab::Score {
            return Ok(());
        }
        self.content.clear();
        self.stream = None;
        self.pending.clear();
        let global = match self.tab {
            Tab::Fleet => Some("/servers"),
            Tab::Services => Some("/services"),
            Tab::Architecture => Some("/architecture"),
            Tab::Routes => Some("/system/routes"),
            _ => None,
        };
        if let Some(path) = global {
            if self.tab == Tab::Fleet {
                self.connected_app = None;
                self.content = match self.api.get::<Value>("/projects/connection").await {
                    Ok(status) => {
                        self.connected_app = status["app_id"].as_str().map(str::to_owned);
                        connection_summary(&status)
                    }
                    Err(_) => "Dengel connection unavailable".into(),
                };
                self.content.push_str("\n\nServers\n");
            }
            let data = self.api.get::<Value>(path).await?;
            if self.tab == Tab::Routes {
                let p = &data["proxy"];
                self.content = if p["available"] == true {
                    format!(
                        "Pingora  {} requests  {} reused / {} connections  {} errors\n",
                        p["requests"],
                        p["upstream_reused"],
                        p["upstream_connections"],
                        p["proxy_errors"]
                    )
                } else {
                    "Proxy metrics unavailable\n".into()
                };
            }
            self.content.push_str(&serde_json::to_string_pretty(&data)?);
            return Ok(());
        }
        if self.selection.selected().is_none() {
            self.overview=Some("Publish your first app\n\nPress D to choose Dengel Git, GitHub, a saved source or a Score file.\n\nReview the website and any service changes before you publish.".into());
            self.content = "Press D to deploy a project or a to register an app.".into();
            return Ok(());
        }
        let path = self.app_path()?;
        let suffix = match self.tab {
            Tab::Fleet | Tab::Services | Tab::Routes | Tab::Architecture | Tab::Score => {
                unreachable!()
            }
            Tab::Details => "",
            Tab::Deployments => "/deployments",
            Tab::Receipts => "/receipts",
            Tab::Drift => "/drift",
            Tab::Environment => "/env",
            Tab::Config => {
                self.content = Operator::send(
                    self.api
                        .request(Method::GET, &format!("{path}/config?redact_env=true")),
                )
                .await?
                .text()
                .await?;
                return Ok(());
            }
            Tab::Logs => {
                self.stream = Some(
                    Operator::send(
                        self.api
                            .request(Method::GET, &format!("{path}/logs"))
                            .timeout(Duration::from_secs(30 * 60)),
                    )
                    .await?,
                );
                return Ok(());
            }
        };
        let mut value: Value = self.api.get(&format!("{path}{suffix}")).await?;
        self.overview = guided::overview(self.tab, &value);
        if self.tab == Tab::Details {
            if let Some(args) = value["build"]["build_args"].as_array_mut() {
                for arg in args {
                    if let Some(pair) = arg.as_array_mut().filter(|v| v.len() == 2) {
                        pair[1] = json!("[hidden]");
                    }
                }
            }
        }
        self.content = serde_json::to_string_pretty(&value)?;
        Ok(())
    }

    async fn submit(&mut self, input: Input, value: String) -> Result<()> {
        if matches!(input, Input::ScorePreview) {
            self.tab = Tab::Score;
            self.overview = None;
            self.pending.clear();
            self.stream = None;
            self.scroll = 0;
            self.content.clear();
            self.content = score_preview(std::path::Path::new(value.trim()))?;
            self.message = "Press D to plan a deployment, then f for a local Score file.".into();
            return Ok(());
        }
        if matches!(input, Input::Manifest) {
            let manifest = serde_json::from_slice(&std::fs::read(value.trim())?)?;
            let created: Value = self.api.post("/apps", manifest).await?.json().await?;
            self.tab = Tab::Details;
            self.refresh().await?;
            self.selection
                .select(self.apps.iter().position(|app| app["id"] == created["id"]));
            self.load_tab().await?;
            self.message = "App registered".into();
            return Ok(());
        }

        if matches!(input, Input::SyncRouting) {
            let name = self
                .api
                .sync_routing(std::path::Path::new(value.trim()))
                .await?;
            self.refresh().await?;
            self.message = format!("Synced routing for {name}");
            return Ok(());
        }
        match input {
            Input::ServiceAction => {
                let (action, name, arg) = service_command(&value)?;
                let result = self.api.service(name, action, arg).await?;
                self.content = serde_json::to_string_pretty(&result)?;
                self.scroll = 0;
                self.message = match action {
                    "attach" | "detach" => "Redeploy the app to apply the binding change".into(),
                    _ => format!("{action} completed for {name}"),
                };
                return Ok(());
            }
            Input::AddServer | Input::AddService => {
                let (name, spec) = value
                    .trim()
                    .split_once(' ')
                    .context("Provide both a name and a value")?;
                if matches!(input, Input::AddServer) {
                    self.input = Some((
                        Input::AgentToken(name.into(), spec.trim().into()),
                        String::new(),
                    ));
                } else {
                    self.api
                        .post(
                            "/services",
                            crate::operator::service_request(name, spec.trim())?,
                        )
                        .await?;
                    self.load_tab().await?;
                }
                return Ok(());
            }
            Input::AgentToken(name, url) => {
                self.api.add_server(&name, &url, &value).await?;
                return self.load_tab().await;
            }
            Input::Remove(collection) => {
                let name = value
                    .trim()
                    .strip_suffix(" yes")
                    .context("Removal cancelled")?;
                self.api.remove(collection, name).await?;
                return self.load_tab().await;
            }
            Input::Ping | Input::Metrics => {
                let result = if matches!(input, Input::Ping) {
                    self.api.ping(value.trim()).await?
                } else {
                    self.api.server(value.trim(), "/metrics/history").await?
                };
                self.content = serde_json::to_string_pretty(&result)?;
                self.scroll = 0;
                return Ok(());
            }
            Input::Reload => {
                anyhow::ensure!(value == "yes", "Reload cancelled");
                let report: Value = self
                    .api
                    .post("/system/routes/reload", json!({}))
                    .await?
                    .json()
                    .await?;
                self.content = serde_json::to_string_pretty(&report)?;
                self.scroll = 0;
                return Ok(());
            }
            _ => {}
        }
        let path = self.app_path()?;
        match input {
            Input::EnvKey => {
                self.input = Some((Input::EnvValue(value.trim().to_owned()), String::new()))
            }
            Input::EnvValue(key) => {
                self.api
                    .post(
                        &format!("{path}/env"),
                        json!({ "key": key, "value": value }),
                    )
                    .await?;
                self.load_tab().await?;
                self.message = "Environment variable saved".into();
            }
            Input::DeleteEnv => {
                self.api.delete_env(&path, value.trim()).await?;
                self.load_tab().await?;
                self.message = "Environment variable removed".into();
            }
            Input::VerifyReceipt => {
                let receipt_id: uuid::Uuid = value.trim().parse()?;
                let result: Value = self
                    .api
                    .get(&format!("{path}/receipts/{receipt_id}/verify"))
                    .await?;
                self.failed = result["verified"] != true;
                self.message = if !self.failed {
                    format!("Verified receipt {receipt_id}")
                } else {
                    format!("Receipt {receipt_id} failed signature verification")
                };
            }
            Input::Confirm(action) => {
                if value != "yes" {
                    self.message = "Cancelled".into();
                    return Ok(());
                }
                if action == "delete" {
                    Operator::send(self.api.request(Method::DELETE, &path)).await?;
                    self.refresh().await?;
                    self.message = "App removed".into();
                } else if action == "stop" {
                    self.api.post(&format!("{path}/stop"), json!({})).await?;
                    self.refresh().await?;
                    self.message = "App stopped".into();
                } else {
                    let result: Value = self
                        .api
                        .post(&format!("{path}/{action}"), json!({}))
                        .await?
                        .json()
                        .await?;
                    self.tab = Tab::Deployments;
                    self.load_tab().await?;
                    self.message = format!(
                        "Queued {action}  {}  Press r to refresh.",
                        result["deployment_id"]
                    );
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    async fn on_key(&mut self, key: KeyCode) -> Result<bool> {
        if matches!(key, KeyCode::Tab | KeyCode::F(2)) {
            self.preference_error = self.view.toggle().is_err();
            return Ok(true);
        }
        self.failed = false;
        self.message.clear();
        if let Some(panel) = &mut self.previews {
            if panel.on_key(key, &self.api) {
                self.previews = None;
                self.refresh().await?;
            }
            return Ok(true);
        }
        if let Some(project) = &mut self.project {
            let destination = project.destination(key);
            if project.close(key) || destination.is_some() {
                let app = destination.or_else(|| project.app());
                // Leave the completed project before refreshing. If the app was
                // removed, an error must not trap the operator on the receipt.
                self.project = None;
                if let Some(id) = app {
                    let apps: Vec<Value> = self
                        .api
                        .get("/apps")
                        .await
                        .context("Cannot refresh apps. Press r to retry.")?;
                    let target = apps
                        .iter()
                        .position(|a| a["id"] == json!(id))
                        .context("App unavailable. Refresh the list.")?;
                    self.apps = apps;
                    self.selection.select(Some(target));
                    self.tab = match key {
                        KeyCode::Char('2') => Tab::Deployments,
                        KeyCode::Char('3') => Tab::Receipts,
                        _ => Tab::Details,
                    };
                    self.load_tab().await?;
                    if key == KeyCode::Char('b') {
                        self.prompt(Input::Confirm("rollback"));
                    }
                } else {
                    self.refresh().await?;
                }
            } else {
                project.on_key(key, &self.api);
            }
            return Ok(true);
        }
        if let Some((_, value)) = self.input.as_mut() {
            match key {
                KeyCode::Esc => self.input = None,
                KeyCode::Backspace => {
                    value.pop();
                }
                KeyCode::Char(character) if !character.is_control() => value.push(character),
                KeyCode::Enter => {
                    let (input, value) = self.input.take().context("Input was closed")?;
                    self.submit(input, value).await?;
                }
                _ => {}
            }
            return Ok(true);
        }

        match key {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(false),
            KeyCode::Char('r') => self.refresh().await?,
            KeyCode::Up | KeyCode::Down if !self.apps.is_empty() => {
                let index = self.selection.selected().unwrap_or(0);
                let next = if key == KeyCode::Up {
                    index.saturating_sub(1)
                } else {
                    (index + 1).min(self.apps.len() - 1)
                };
                self.selection.select(Some(next));
                self.load_tab().await?;
            }
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::Char('0'..='9') => {
                self.tab = match key {
                    KeyCode::Char('0') => Tab::Architecture,
                    KeyCode::Char('1') => Tab::Details,
                    KeyCode::Char('2') => Tab::Deployments,
                    KeyCode::Char('3') => Tab::Receipts,
                    KeyCode::Char('4') => Tab::Environment,
                    KeyCode::Char('5') => Tab::Logs,
                    KeyCode::Char('6') => Tab::Config,
                    KeyCode::Char('7') => Tab::Fleet,
                    KeyCode::Char('8') => Tab::Services,
                    _ => Tab::Routes,
                };
                self.load_tab().await?;
            }
            KeyCode::Char('g') => {
                self.tab = Tab::Drift;
                self.load_tab().await?;
            }
            KeyCode::Char('P') => {
                self.previews = Some(previews::Panel::open(&self.api));
                self.stream = None;
                self.pending.clear();
            }
            KeyCode::Char('D') => {
                let app = self.selection.selected().and_then(|i| self.apps.get(i));
                self.project = Some(
                    deploy::Project::open(&self.api, app)
                        .await
                        .context("Cannot load project sources. Check controller permissions.")?,
                );
                self.stream = None;
                self.pending.clear();
            }
            KeyCode::Char('w') => self.prompt(Input::ScorePreview),
            _ if self.tab == Tab::Score => {}
            _ if self.tab == Tab::Fleet => match key {
                KeyCode::Char('h' | 'c') if self.connected_app.is_some() => {
                    let index = self
                        .apps
                        .iter()
                        .position(|a| a["id"].as_str() == self.connected_app.as_deref())
                        .context("Connected app not found. Refresh the app list.")?;
                    self.selection.select(Some(index));
                    self.tab = if key == KeyCode::Char('h') {
                        Tab::Deployments
                    } else {
                        Tab::Receipts
                    };
                    self.load_tab().await?;
                }
                KeyCode::Char('a') => self.prompt(Input::AddServer),
                KeyCode::Char('x') => self.prompt(Input::Remove("/servers")),
                KeyCode::Char('p') => self.prompt(Input::Ping),
                KeyCode::Char('m') => self.prompt(Input::Metrics),
                _ => {}
            },
            _ if self.tab == Tab::Services => match key {
                KeyCode::Char('m') => self.prompt(Input::ServiceAction),
                KeyCode::Char('a') => self.prompt(Input::AddService),
                KeyCode::Char('x') => self.prompt(Input::Remove("/services")),
                _ => {}
            },
            KeyCode::Char('l') if self.tab == Tab::Routes => self.prompt(Input::Reload),
            _ if matches!(self.tab, Tab::Routes | Tab::Architecture) => {}
            KeyCode::Char('a') => self.prompt(Input::Manifest),
            _ if self.selection.selected().is_none() => {}
            KeyCode::Char('c') if self.tab == Tab::Config => self.prompt(Input::SyncRouting),
            KeyCode::Char('v') if self.tab == Tab::Receipts => self.prompt(Input::VerifyReceipt),
            KeyCode::Char('e') if self.tab == Tab::Environment => self.prompt(Input::EnvKey),
            KeyCode::Char('u') if self.tab == Tab::Environment => self.prompt(Input::DeleteEnv),
            KeyCode::Char('d') => self.prompt(Input::Confirm("deploy")),
            KeyCode::Char('b') => self.prompt(Input::Confirm("rollback")),
            KeyCode::Char('s') => self.prompt(Input::Confirm("stop")),
            KeyCode::Char('t') => self.prompt(Input::Confirm("restart")),
            KeyCode::Char('x') => self.prompt(Input::Confirm("delete")),
            _ => {}
        }
        Ok(true)
    }

    fn prompt(&mut self, input: Input) {
        self.input = Some((input, String::new()));
    }
}

pub async fn run(api: Operator, view: View) -> Result<()> {
    anyhow::ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "kaien tui requires a terminal"
    );
    let mut dashboard = Dashboard::new(api, view);
    dashboard.refresh().await?;
    terminal::enable_raw_mode()?;
    let _restore = RestoreTerminal;
    crossterm::execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;

    let color = brand::interactive();
    loop {
        if let Some(panel) = &mut dashboard.previews {
            panel.tick(&dashboard.api).await;
        }
        if let Some(project) = &mut dashboard.project {
            project.tick(&dashboard.api).await;
        }
        terminal.draw(|frame| dashboard.draw(frame, color))?;
        if event::poll(Duration::from_millis(50))? {
            if let Event::Key(key) = event::read()? {
                if key.kind != KeyEventKind::Press {
                    continue;
                }
                if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
                    break;
                }
                let size = terminal.size()?;
                if size.width < 44 || size.height < 12 {
                    if matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) {
                        break;
                    }
                    continue;
                }
                match dashboard.on_key(key.code).await {
                    Ok(false) => break,
                    Ok(true) => {}
                    Err(error) => dashboard.fail(error.to_string()),
                }
            }
        }
        if let Some(response) = dashboard.stream.as_mut() {
            match tokio::time::timeout(
                Duration::from_millis(30),
                next_log(response, &mut dashboard.pending),
            )
            .await
            {
                Ok(Ok(Some(line))) => {
                    let line =
                        line.replace(|ch: char| ch.is_control() && ch != '\n' && ch != '\t', "");
                    dashboard.content.push_str(&line);
                    dashboard.content.push('\n');
                    if dashboard.content.len() > 64 * 1024 {
                        if let Some(end) = dashboard.content.find('\n') {
                            dashboard.content.drain(..=end);
                        }
                    }
                    dashboard.scroll = (dashboard.content.lines().count() as u16)
                        .saturating_sub(terminal.size()?.height.saturating_sub(8));
                }
                Ok(Ok(None)) => dashboard.stream = None,
                Ok(Err(error)) => {
                    dashboard.stream = None;
                    dashboard.fail(error.to_string());
                }
                Err(_) => {}
            }
        }
    }
    Ok(())
}

struct RestoreTerminal;

impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = crossterm::execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_uses_kaien_alone_in_every_layout() {
        let api = Operator::with_config(&kaien_state::KaienConfig::default()).unwrap();
        let mut dashboard = Dashboard::new(api, View::Guided);
        for (width, height, color) in [
            (93, 25, true),
            (93, 25, false),
            (60, 18, true),
            (40, 10, true),
        ] {
            let backend = ratatui::backend::TestBackend::new(width, height);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal.draw(|frame| dashboard.draw(frame, color)).unwrap();
            let rendered: String = terminal
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(rendered.contains("Kaien"));
            assert!(!rendered.contains("by Dengel"));
            if color && width == 93 {
                assert!(rendered.contains(concat!("v", env!("CARGO_PKG_VERSION"))));
            }
        }
    }

    #[test]
    fn score_preview_loads_only_bounded_local_files_and_redacts_values() {
        let temp = tempfile::tempdir().unwrap();
        assert!(score_preview(temp.path()).is_err());
        let file = temp.path().join("score.yaml");
        let yaml = include_str!("../../../examples/score-env.yaml")
            .replace("${metadata.name}", "SENSITIVE_TEST_VALUE");
        assert!(yaml.contains("SENSITIVE_TEST_VALUE"));
        std::fs::write(&file, &yaml).unwrap();
        let preview = score_preview(&file).unwrap();
        assert!(preview.contains("API_TOKEN"));
        assert!(!preview.contains("SENSITIVE_TEST_VALUE"));
        std::fs::write(&file, format!("{yaml}# {}", "x".repeat(65536))).unwrap();
        assert!(score_preview(&file).is_err());
    }

    #[test]
    fn management_requires_exact_arguments_and_confirmation() {
        assert_eq!(
            service_command("attach db api").unwrap(),
            ("attach", "db", Some("api"))
        );
        assert_eq!(
            service_command("rotate db yes").unwrap(),
            ("rotate", "db", None)
        );
        for text in [
            "rotate db",
            "deprovision db",
            "restore db",
            "delete db yes",
            "backup db junk",
            "../deploy db",
        ] {
            assert!(service_command(text).is_err());
        }
    }
}
