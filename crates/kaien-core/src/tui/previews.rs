//! The preview panel keeps a single selected item and consent across views.
use crate::{
    brand, migration,
    operator::Operator,
    preview::{check_commit, describe, field, uuid_field, Action, Gate},
};
use anyhow::{Context, Result};
use crossterm::event::KeyCode;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, List, ListState, Paragraph, Wrap},
    Frame,
};
use serde_json::Value;
use tokio::task::JoinHandle;

// Source selection stays frozen throughout commit entry and confirmation.
// This confirmation only submits a prepare request and grants no release rights.
enum Preparation {
    Choose,
    Commit(String),
    Review {
        commit: String,
        typed: String,
    },
    Migration {
        source: String,
        commit: String,
        plan: Value,
        typed: String,
    },
}

#[derive(Default)]
pub(super) struct Panel {
    sources: Vec<Value>,
    items: Vec<Value>,
    selected: usize,
    choosing: Option<usize>,
    preparation: Option<Preparation>,
    confirmation: Option<(Action, String)>,
    pending: Option<(Action, JoinHandle<Result<Value>>)>,
    migration_job: Option<(String, String, bool, JoinHandle<Result<Value>>)>,
    error: String,
    scroll: u16,
    page: u16,
    keep_recovery: bool,
}

impl Drop for Panel {
    fn drop(&mut self) {
        // Let submitted mutations finish when navigating back. A disconnect
        // does not establish whether the controller executed the request.
        if self
            .migration_job
            .as_ref()
            .is_some_and(|(_, _, create, _)| !create)
        {
            if let Some((_, _, _, task)) = self.migration_job.take() {
                task.abort();
            }
        }
        if let Some((Action::List | Action::Inspect { .. } | Action::Open { .. }, task)) =
            self.pending.take()
        {
            task.abort();
        }
    }
}

impl Panel {
    pub fn open(api: &Operator) -> Self {
        let mut panel = Self::default();
        panel.send(api, Action::List, false);
        panel
    }

    fn send(&mut self, api: &Operator, action: Action, confirmed: bool) {
        let request = action.clone();
        let client = api.clone();
        self.pending = Some((
            action,
            tokio::spawn(async move { request.execute(&client, confirmed).await }),
        ));
    }

    fn migration_send(
        &mut self,
        api: &Operator,
        source: String,
        commit: String,
        create: bool,
        request: Value,
    ) {
        let client = api.clone();
        let task = tokio::spawn(async move {
            let response = if create {
                Operator::send(
                    client
                        .request(reqwest::Method::POST, "/previews")
                        .json(&request)
                        .timeout(std::time::Duration::from_secs(900)),
                )
                .await?
            } else {
                client.post("/previews", request).await?
            };
            Ok(response.json().await?)
        });
        self.migration_job = Some((source, commit, create, task));
    }

    pub async fn tick(&mut self, api: &Operator) {
        if self
            .migration_job
            .as_ref()
            .is_some_and(|(_, _, _, task)| task.is_finished())
        {
            let (source, commit, create, task) = self.migration_job.take().unwrap();
            let result = task
                .await
                .context("Migration interrupted. Inspect before retrying.")
                .and_then(|r| r);
            self.scroll = 0;
            self.error.clear();
            match result {
                Ok(plan) if !create => {
                    // Validate the binding before offering consent. Even blocked plans
                    // remain visible so the operator can inspect their findings.
                    let valid = migration::create_request(&source, &commit, &plan, true).is_ok();
                    self.preparation = Some(Preparation::Migration {
                        source,
                        commit,
                        plan,
                        typed: String::new(),
                    });
                    if !valid {
                        self.error = "Migration plan is blocked or invalid. Esc to cancel.".into();
                    }
                }
                Ok(result) => match migration::check_result(&source, &commit, &result) {
                    Ok(()) => self.receive(
                        &Action::Create {
                            source,
                            commit: Some(commit),
                        },
                        result,
                    ),
                    Err(error) => self.error = error.to_string(),
                },
                Err(error) => {
                    self.error = format!("{error}. Review the migration again before retrying.")
                }
            }
            return;
        }
        if !self
            .pending
            .as_ref()
            .is_some_and(|(_, job)| job.is_finished())
        {
            return;
        }
        let (action, job) = self.pending.take().unwrap();
        let result = job
            .await
            .context("Operation interrupted. Inspect again before retrying.")
            .and_then(|r| r);
        match result {
            Ok(item) => {
                self.receive(&action, item);
                // Promotion and recovery can also change the status of the
                // previous release. Refresh the collection, preserving selection.
                if matches!(action, Action::Promote(_) | Action::Rollback { .. }) {
                    self.keep_recovery = matches!(action, Action::Rollback { .. });
                    self.send(api, Action::List, false);
                }
            }
            Err(error) => {
                self.scroll = 0;
                self.error = error.to_string();
            }
        }
    }

    fn receive(&mut self, action: &Action, mut result: Value) {
        self.scroll = 0;
        self.error.clear();
        if matches!(action, Action::List) {
            let previous = self.items.get(self.selected).map(|p| &p["id"]);
            let entries = result["previews"].take();
            if let Value::Array(mut items) = entries {
                let selected = items.iter().position(|p| Some(&p["id"]) == previous);
                // Only the rollback response contains the restored receipt.
                // Keep that exact response across the automatic list refresh
                // if the same release is still serving.
                if let Some(index) = selected.filter(|_| self.keep_recovery) {
                    let prior = &mut self.items[self.selected];
                    if prior["recovery"].is_object()
                        && prior["recovery"]["id"] == items[index]["live_id"]
                        && prior["recovery"]["commit"] == items[index]["live_commit"]
                    {
                        items[index] = prior.take();
                    }
                }
                self.keep_recovery = false;
                self.selected = selected.unwrap_or_default();
                self.items = items;
            }
            if let Value::Array(sources) = result["sources"].take() {
                self.sources = sources;
            }
        } else {
            // Replace only the matching preview. A new source may also reuse
            // an existing candidate, so do not assume creation yields a new ID.
            if let Some(i) = self.items.iter().position(|p| p["id"] == result["id"]) {
                self.selected = i;
                self.items[i] = result;
            } else {
                self.selected = 0;
                self.items.insert(0, result);
            }
        }
    }

    fn choose(&mut self, key: KeyCode) {
        let (index, count) = if let Some(source) = self.choosing.as_mut() {
            (source, self.sources.len())
        } else {
            (&mut self.selected, self.items.len())
        };
        *index = if key == KeyCode::Up {
            index.saturating_sub(1)
        } else {
            (*index + 1).min(count.saturating_sub(1))
        };
        self.scroll = 0;
    }

    fn selected_action(&self, key: KeyCode) -> Result<Option<Action>> {
        let Some(item) = self.items.get(self.selected) else {
            return Ok(None);
        };
        let id = uuid_field(item, "id")?;
        let action = match key {
            KeyCode::Enter | KeyCode::Char('i') => Action::Inspect { id },
            KeyCode::Char('o') => Action::Open { id },
            KeyCode::Char('v') => Action::Verify { id },
            KeyCode::Char('r') => Action::Request { id },
            KeyCode::Char('a' | 'p') => {
                let approval_id = item["approval_id"]
                    .as_str()
                    .context("Request promotion and review the approval ID first.")?
                    .to_owned();
                let gate = Gate {
                    id,
                    approval_id,
                    yes: false,
                };
                if key == KeyCode::Char('a') {
                    Action::Approve(gate)
                } else {
                    Action::Promote(gate)
                }
            }
            KeyCode::Char('b') => Action::Rollback {
                id,
                expected_live: uuid_field(item, "live_id")?,
                yes: false,
            },
            KeyCode::Char('x') => Action::Destroy { id, yes: false },
            _ => return Ok(None),
        };
        Ok(Some(action))
    }

    pub fn on_key(&mut self, key: KeyCode, api: &Operator) -> bool {
        match self.handle(key, api) {
            Ok(close) => close,
            Err(error) => {
                self.error = error.to_string();
                false
            }
        }
    }

    fn prepare_key(&mut self, key: KeyCode, api: &Operator) -> Result<()> {
        self.scroll = 0;
        if key == KeyCode::Esc {
            self.choosing = None;
            self.preparation = None;
            return Ok(());
        }
        match self.preparation.as_mut() {
            Some(Preparation::Commit(commit)) => match key {
                KeyCode::Char(c) if commit.len() <= 40 => {
                    commit.push(if c.is_ascii_hexdigit() { c } else { '?' })
                }
                KeyCode::Backspace => {
                    commit.pop();
                }
                KeyCode::Enter => {
                    check_commit(commit)?;
                    if let Some(source) = self
                        .choosing
                        .and_then(|i| self.sources.get(i))
                        .filter(|s| s["vercel"] == true)
                    {
                        let name = source["name"]
                            .as_str()
                            .context("Missing source name.")?
                            .to_owned();
                        let sha = commit.clone();
                        let request = migration::plan_request(&name, &sha)?;
                        self.choosing = None;
                        self.preparation = None;
                        self.migration_send(api, name, sha, false, request);
                    } else {
                        self.preparation = Some(Preparation::Review {
                            commit: std::mem::take(commit),
                            typed: String::new(),
                        });
                    }
                }
                _ => {}
            },
            Some(Preparation::Migration {
                source,
                commit,
                plan,
                typed,
            }) => match key {
                KeyCode::Char(c) if c.is_ascii_alphabetic() && typed.len() < 12 => typed.push(c),
                KeyCode::Backspace => {
                    typed.pop();
                }
                KeyCode::Enter => {
                    anyhow::ensure!(typed == "yes", "Type yes to create or Esc to cancel.");
                    let request = migration::create_request(source, commit, plan, true)?;
                    let (source, commit) = (source.clone(), commit.clone());
                    self.preparation = None;
                    self.choosing = None;
                    self.migration_send(api, source, commit, true, request);
                }
                _ => {}
            },
            Some(Preparation::Review { commit, typed }) => match key {
                KeyCode::Char(c) if typed.len() < 12 => {
                    typed.push(if c.is_ascii_alphabetic() { c } else { '?' })
                }
                KeyCode::Backspace => {
                    typed.pop();
                }
                KeyCode::Enter => {
                    anyhow::ensure!(typed == "yes", "Type yes to prepare or Esc to cancel.");
                    let source = self
                        .choosing
                        .and_then(|i| self.sources.get(i))
                        .and_then(|s| s["name"].as_str())
                        .context("Choose a saved source.")?
                        .to_owned();
                    let action = if self
                        .choosing
                        .is_some_and(|i| self.sources[i]["web"] == true)
                    {
                        Action::Create {
                            source,
                            commit: Some(commit.clone()),
                        }
                    } else {
                        Action::Prepare {
                            source,
                            commit: commit.clone(),
                        }
                    };
                    self.choosing = None;
                    self.preparation = None;
                    self.send(api, action, false);
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn handle(&mut self, key: KeyCode, api: &Operator) -> Result<bool> {
        match key {
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_sub(self.page);
                return Ok(false);
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(self.page);
                return Ok(false);
            }
            _ => {}
        }
        if self.pending.is_some() || self.migration_job.is_some() {
            return Ok(matches!(key, KeyCode::Esc | KeyCode::Char('q')));
        }
        self.error.clear();
        if matches!(
            self.preparation,
            Some(
                Preparation::Commit(_) | Preparation::Review { .. } | Preparation::Migration { .. }
            )
        ) {
            self.prepare_key(key, api)?;
            return Ok(false);
        }
        if let Some((_, text)) = self.confirmation.as_mut() {
            match key {
                KeyCode::Esc => self.confirmation = None,
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) if c.is_ascii_alphabetic() && text.len() < 12 => text.push(c),
                KeyCode::Enter => {
                    let (action, typed) = self.confirmation.take().unwrap();
                    anyhow::ensure!(typed == "yes", "Cancelled. Type yes to confirm.");
                    action.check_review(
                        self.items
                            .get(self.selected)
                            .context("Inspect the preview again.")?,
                    )?;
                    self.send(api, action, true);
                }
                _ => {}
            }
            return Ok(false);
        }
        self.scroll = 0;
        if matches!(key, KeyCode::Up | KeyCode::Down) {
            self.choose(key);
        } else if let Some(i) = self.choosing {
            match key {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.choosing = None;
                    self.preparation = None;
                }
                KeyCode::Enter
                    if self.preparation.is_some()
                        || self.sources[i]["web"] == true
                        || self.sources[i]["vercel"] == true =>
                {
                    self.preparation = Some(Preparation::Commit(String::new()));
                }
                KeyCode::Enter => {
                    let source = self.sources[i]["name"]
                        .as_str()
                        .context("Missing source name.")?
                        .to_owned();
                    self.choosing = None;
                    self.send(
                        api,
                        Action::Create {
                            commit: None,
                            source,
                        },
                        false,
                    );
                }
                _ => {}
            }
        } else {
            match key {
                KeyCode::Esc | KeyCode::Char('q') => return Ok(true),
                KeyCode::Char('l') => self.send(api, Action::List, false),
                KeyCode::Char('c' | 'g') => {
                    anyhow::ensure!(
                        !self.sources.is_empty(),
                        "No saved sources. Check permissions and refresh with l."
                    );
                    self.choosing = Some(0);
                    self.preparation = (key == KeyCode::Char('g')).then_some(Preparation::Choose);
                }
                _ => {
                    if let Some(action) = self.selected_action(key)? {
                        let item = &self.items[self.selected];
                        if action.question(item).is_some() {
                            action.check_review(item)?;
                            self.confirmation = Some((action, String::new()));
                        } else {
                            self.send(api, action, false);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    fn content(&self, guided: bool) -> String {
        let mut text = if let Some(Preparation::Migration {
            source,
            commit,
            plan,
            ..
        }) = &self.preparation
        {
            format!("Review Vercel migration\nSource  {source}\nCommit  {commit}\n{plan:#}\nCreate a private preview only. No traffic change.")
        } else if let Some(index) = self.choosing {
            let source = &self.sources[index];
            if let Some(step) = &self.preparation {
                let instruction = match step {
                    Preparation::Migration { .. } => unreachable!(),
                    Preparation::Choose => "Choose the source of the reviewed commit.".to_owned(),
                    Preparation::Commit(_) => {
                        "Enter the 40 lowercase hexadecimal characters of the reviewed Git commit."
                            .to_owned()
                    }
                    Preparation::Review { commit, .. } => {
                        format!("Prepare this commit for review?\n{commit}")
                    }
                };
                let details = if guided {
                    format!(
                        "{}\n{}\nBranch  {}",
                        field(source, "name"),
                        field(source, "repository"),
                        field(source, "branch")
                    )
                } else {
                    format!("{source:#}")
                };
                format!("{instruction}\n\n{details}\n\nBuild a private preview, check the route, worker and runtime, then request review. No approval or traffic change.")
            } else if guided {
                let mode = if source["preview_first"] == true {
                    "Kaien also creates and verifies private previews for new revisions."
                } else {
                    "Create and verify each private preview manually."
                };
                format!("Create or reuse a private preview\n\n{}\n{}\nBranch  {}\n\n{mode} Staging stays on its current release.",
                    field(source,"name"),field(source,"repository"),field(source,"branch"))
            } else {
                format!("{source:#}")
            }
        } else if let Some(item) = self.items.get(self.selected) {
            describe(item, guided)
        } else if self.pending.is_some() {
            "Loading previews...".into()
        } else if self.sources.is_empty() {
            "No visible previews or configured sources. Check controller permissions.".into()
        } else {
            "No private previews yet.\n\nPress g to prepare a reviewed commit. Press c to create a preview and run each check manually.".into()
        };
        if let Some((op, _)) = &self.confirmation {
            let question = op
                .question(&self.items[self.selected])
                .unwrap_or("Review this action.");
            text = format!("{question}\n\n{text}");
        }
        if !self.error.is_empty() {
            text = format!("{}\n\n{text}", self.error);
        }
        text
    }

    pub fn draw(
        &mut self,
        frame: &mut Frame,
        apps: Rect,
        detail: Rect,
        footer: Rect,
        color: bool,
        guided: bool,
    ) {
        let tone = |c| {
            if color {
                Style::default().fg(c)
            } else {
                Style::default()
            }
        };
        let accent = tone(brand::LIME).add_modifier(Modifier::BOLD);
        let selected = if color {
            tone(brand::INK).bg(brand::LIME)
        } else {
            accent.add_modifier(Modifier::REVERSED)
        };
        let muted = tone(brand::MUTED);
        let panel = |title| {
            Block::default()
                .borders(Borders::ALL)
                .border_style(muted)
                .title(Line::styled(title, accent))
        };
        let compact = frame.area().width < 77;
        let area = if compact {
            apps.union(detail)
        } else {
            let (title, entries, index) = if let Some(i) = self.choosing {
                (
                    " Saved sources ",
                    self.sources
                        .iter()
                        .map(|s| field(s, "name"))
                        .collect::<Vec<_>>(),
                    i,
                )
            } else {
                (
                    " Private previews ",
                    self.items
                        .iter()
                        .map(|p| {
                            let commit = field(p, "commit");
                            let short = commit.chars().take(8).collect::<String>();
                            format!("{}  {}  {short}", field(p, "source"), field(p, "status"))
                        })
                        .collect(),
                    self.selected,
                )
            };
            let list = List::new(entries)
                .block(panel(title))
                .highlight_symbol("> ")
                .highlight_style(selected);
            let mut state = ListState::default().with_selected(Some(index));
            frame.render_stateful_widget(list, apps, &mut state);
            detail
        };
        let title = if self.preparation.is_some() {
            " Prepare for review "
        } else if self.confirmation.is_some() {
            " Review action "
        } else if self.choosing.is_some() {
            " Create preview "
        } else {
            " Private previews "
        };
        let text = self.content(guided);
        let mut lines =
            super::deploy::rows(&text, usize::from(area.width.saturating_sub(2).max(1)));
        let extra = lines
            .len()
            .saturating_sub(usize::from(area.height.saturating_sub(2)));
        self.page = area.height.saturating_sub(3).max(1);
        self.scroll = self.scroll.min(extra as u16);
        if let Some(first) = lines.first_mut() {
            first.style = if !self.error.is_empty()
                || (self.choosing.is_none()
                    && self
                        .items
                        .get(self.selected)
                        .is_some_and(|item| item["status"] == "blocked"))
            {
                tone(brand::ERROR).add_modifier(Modifier::BOLD)
            } else {
                accent
            };
        }
        frame.render_widget(
            Paragraph::new(lines)
                .block(panel(title))
                .scroll((self.scroll, 0)),
            area,
        );
        let mut help = if let Some((op, _)) = &self.pending {
            vec![
                Line::styled(format!("Waiting for {}...", op.name()), accent),
                Line::raw("Esc closes. Inspect before retrying."),
            ]
        } else if self.migration_job.is_some() {
            vec![
                Line::styled("Waiting for migration controller...", accent),
                Line::raw("Esc closes. Inspect before retrying."),
            ]
        } else if let Some(step) = &self.preparation {
            match step {
                Preparation::Migration {
                    source,
                    commit,
                    plan,
                    ..
                } if migration::create_request(source, commit, plan, true).is_err() => vec![
                    Line::styled("Plan blocked or invalid", muted),
                    Line::raw("Esc Cancel"),
                ],
                Preparation::Migration { typed, .. } => vec![
                    Line::styled("Type yes to create private preview", accent),
                    Line::raw(format!("> {typed}")),
                    Line::raw("Enter Confirm   Esc Cancel"),
                ],
                Preparation::Choose => vec![
                    Line::styled("Up/Down Choose   Enter Set commit", accent),
                    Line::raw("Esc Cancel"),
                ],
                Preparation::Commit(text) => vec![
                    Line::styled("Full Git commit", accent),
                    Line::raw(format!("> {text}")),
                    Line::raw("Enter Review   Esc Cancel"),
                ],
                Preparation::Review { commit, typed } => vec![
                    Line::raw(commit.as_str()),
                    Line::styled("Type yes to prepare", accent),
                    Line::raw(format!("> {typed}")),
                    Line::raw("Enter Confirm   Esc Cancel"),
                ],
            }
        } else if let Some((op, typed)) = &self.confirmation {
            // Keep the exact target in sight even while paging through the
            // evidence. The ID line fits at the 44-column minimum.
            let verb = if matches!(op, Action::Rollback { .. }) {
                "roll back"
            } else {
                op.name()
            };
            vec![
                Line::raw(format!("ID  {}", field(&self.items[self.selected], "id"))),
                Line::styled(format!("Type yes to {verb}"), accent),
                Line::raw(format!("> {typed}")),
                Line::styled("Enter Confirm   Esc Cancel", muted),
            ]
        } else if self.choosing.is_some() {
            vec![
                Line::styled("Up/Down Choose   Enter Create", accent),
                Line::raw("Esc Cancel"),
            ]
        } else if compact {
            vec![
                Line::styled("g Prepare  c Create  l Refresh  Up/Down", accent),
                Line::raw("Enter Inspect  o Open  v Verify"),
                Line::raw("r Request  a Approve  p Promote"),
                Line::raw("b Rollback  x Discard  Esc Back"),
            ]
        } else {
            vec![
                Line::styled(
                    "g Prepare  c Create  l Refresh  Up/Down  Enter Inspect  o Open  v Verify",
                    accent,
                ),
                Line::raw(
                    "r Request    a Approve    p Promote    b Rollback    x Discard    Esc Back",
                ),
            ]
        };
        if extra > 0 {
            help.push(Line::styled("Page Up / Down to scroll", muted));
        }
        frame.render_widget(Paragraph::new(help).wrap(Wrap { trim: false }), footer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn migration_requires_valid_bound_plan_and_consent() -> Result<()> {
        use kaien_api::test_support::TestHarness;
        let fixture = TestHarness::with_config(|_| {});
        let api = Operator::with_config(&fixture.state.config)?;
        let commit = "a".repeat(40);
        let plan = json!({"status":"ready","source":"site","commit":commit,
            "plan_hash":format!("sha256:{}", "b".repeat(64)), "findings":["review"]});
        let mut panel = Panel::default();
        for invalid in [false, true] {
            let mut candidate = plan.clone();
            if invalid {
                candidate["commit"] = json!("c".repeat(40));
            }
            panel.preparation = Some(Preparation::Migration {
                source: "site".into(),
                commit: commit.clone(),
                plan: candidate,
                typed: String::new(),
            });
            assert!(panel.content(true).contains("review"));
            assert!(panel.handle(KeyCode::Enter, &api).is_err());
            for c in "yes".chars() {
                panel.handle(KeyCode::Char(c), &api)?;
            }
            if invalid {
                assert!(panel.handle(KeyCode::Enter, &api).is_err());
                assert!(panel.migration_job.is_none());
            }
            panel.handle(KeyCode::Esc, &api)?;
            assert!(panel.preparation.is_none() && panel.migration_job.is_none());
        }
        let request = migration::create_request("site", &commit, &plan, true)?;
        assert_eq!(request["expected_commit"], commit);
        assert_eq!(request["plan_hash"], plan["plan_hash"]);
        panel.preparation = Some(Preparation::Migration {
            source: "site".into(),
            commit: commit.clone(),
            plan,
            typed: "yes".into(),
        });
        panel.handle(KeyCode::Enter, &api)?;
        let (source, sha, create, task) = panel.migration_job.take().unwrap();
        task.abort();
        assert_eq!((source, sha, create), ("site".into(), commit, true));
        Ok(())
    }

    #[tokio::test]
    async fn vercel_selection_only_queues_review_and_rejects_bad_plans() -> Result<()> {
        use kaien_api::test_support::TestHarness;
        let fixture = TestHarness::with_config(|_| {});
        let api = Operator::with_config(&fixture.state.config)?;
        let commit = "a".repeat(40);
        for key in ['c', 'g'] {
            let mut panel = Panel::default();
            panel.sources = vec![json!({"name":"site","web":true,"vercel":true})];
            panel.handle(KeyCode::Char(key), &api)?;
            panel.handle(KeyCode::Enter, &api)?;
            for c in commit.chars() {
                panel.handle(KeyCode::Char(c), &api)?;
            }
            panel.handle(KeyCode::Enter, &api)?;
            let (source, sha, create, task) = panel.migration_job.take().unwrap();
            task.abort();
            assert_eq!(
                (source, sha, create),
                ("site".into(), commit.clone(), false)
            );
            assert!(panel.pending.is_none() && panel.preparation.is_none());
        }
        for plan in [
            json!({"status":"blocked","source":"site","commit":commit}),
            json!({"status":"ready","source":"site","commit":commit,"plan_hash":"bad"}),
            json!({"status":"ready","source":"other","commit":commit,"plan_hash":format!("sha256:{}", "b".repeat(64))}),
            Value::Null,
        ] {
            let mut panel = Panel::default();
            panel.preparation = Some(Preparation::Migration {
                source: "site".into(),
                commit: commit.clone(),
                plan,
                typed: "yes".into(),
            });
            assert!(panel.handle(KeyCode::Enter, &api).is_err());
            assert!(panel.migration_job.is_none());
            panel.handle(KeyCode::Esc, &api)?;
            assert!(panel.preparation.is_none());
        }
        Ok(())
    }

    #[tokio::test]
    async fn authenticated_migration_rejects_changed_inputs() -> Result<()> {
        use kaien_api::test_support::TestHarness;
        use std::{os::unix::fs::PermissionsExt, process::Command, time::Duration};

        let source = tempfile::tempdir()?;
        let inputs = tempfile::tempdir()?;
        std::fs::write(
            source.path().join("package.json"),
            r#"{"dependencies":{"next":"1"},"scripts":{"build":"next build"}}"#,
        )?;
        std::fs::write(source.path().join("page.jsx"), "process.env.GREETING")?;
        let git = |args: &[&str]| -> Result<String> {
            let output = Command::new("git")
                .current_dir(source.path())
                .args(args)
                .output()?;
            anyhow::ensure!(output.status.success(), "Fixture Git command failed");
            Ok(String::from_utf8(output.stdout)?.trim().to_owned())
        };
        git(&["init", "-b", "main"])?;
        git(&["add", "package.json", "page.jsx"])?;
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-m",
            "fixture",
        ])?;
        let commit = git(&["rev-parse", "HEAD"])?;
        let file = inputs.path().join("preview.env");
        std::fs::write(&file, "GREETING=first-secret\n")?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let fixture = TestHarness::with_config(|config| {
            config.admin_port = port;
            config.preview_web = Some(kaien_state::models::WebPreviewListener {
                domain: "preview.test".into(),
                bind: ([127, 0, 0, 1], 0).into(),
                certificate: Default::default(),
                key: Default::default(),
            });
            let source = serde_json::from_value(json!({
                "repository":source.path(), "migration":"none", "preview_first":false,
                "web_port":8080, "vercel":true, "preview_env_file":file
            }))
            .unwrap();
            config.preview_sources.insert("site".into(), source);
        });
        let router = fixture.admin_router();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        struct ServerGuard(tokio::task::JoinHandle<()>);
        impl Drop for ServerGuard {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let _server = ServerGuard(server);
        let api = Operator::with_config(&fixture.state.config)?;
        let mut panel = Panel::open(&api);
        async fn settle(panel: &mut Panel, api: &Operator) -> Result<()> {
            tokio::time::timeout(Duration::from_secs(30), async {
                while panel.pending.is_some() || panel.migration_job.is_some() {
                    panel.tick(api).await;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await?;
            Ok(())
        }
        settle(&mut panel, &api).await?;
        anyhow::ensure!(panel.error.is_empty(), "{}", panel.error);
        panel.handle(KeyCode::Char('c'), &api)?;
        panel.handle(KeyCode::Enter, &api)?;
        for c in commit.chars() {
            panel.handle(KeyCode::Char(c), &api)?;
        }
        panel.handle(KeyCode::Enter, &api)?;
        settle(&mut panel, &api).await?;
        anyhow::ensure!(panel.error.is_empty(), "{}", panel.error);
        assert!(
            matches!(&panel.preparation, Some(Preparation::Migration { plan, .. })
            if plan["status"] == "ready" && plan["source"] == "site" && plan["commit"] == commit)
        );
        assert!(panel.content(true).contains("GREETING"));
        assert!(!panel.content(true).contains("first-secret"));
        std::fs::write(&file, "GREETING=second-secret\n")?;
        for c in "yes".chars() {
            panel.handle(KeyCode::Char(c), &api)?;
        }
        panel.handle(KeyCode::Enter, &api)?;
        settle(&mut panel, &api).await?;
        assert!(
            panel
                .error
                .contains("Migration plan changed or is blocked. Review again."),
            "{}",
            panel.error
        );
        let listing = Action::List.execute(&api, false).await?;
        assert_eq!(listing["previews"], json!([]));
        assert!(panel.items.is_empty());
        Ok(())
    }

    #[test]
    fn refresh_tracks_the_same_preview_when_order_changes() {
        let mut panel = Panel::default();
        let first = json!({"id":Uuid::new_v4(),"source":"site"});
        let second = json!({"id":Uuid::new_v4(),"source":"garden"});
        panel.receive(
            &Action::List,
            json!({"sources":[],"previews":[first,second]}),
        );
        panel.choose(KeyCode::Down);
        panel.receive(
            &Action::List,
            json!({"sources":[],"previews":[second,first]}),
        );
        assert_eq!(panel.selected, 0);
        let mut updated = second.clone();
        updated["status"] = json!("ready");
        panel.receive(
            &Action::Create {
                commit: None,
                source: "garden".into(),
            },
            updated.clone(),
        );
        assert_eq!(panel.items, vec![updated, first]);
    }

    #[test]
    fn views_preserve_identity_and_partially_typed_consent() -> Result<()> {
        let mut panel = Panel::default();
        let id = Uuid::new_v4();
        let approval = format!("sha256:{}", "a".repeat(64));
        panel.items.push(json!({"id":id,"approval_id":approval,"status":"requested","source":"garden","environment":"staging"}));
        let op = panel.selected_action(KeyCode::Char('a'))?.unwrap();
        panel.confirmation = Some((op, "ye".into()));
        for guided in [true, false, true] {
            let text = panel.content(guided);
            assert!(
                text.contains("Approve this exact staging release") && text.contains(&approval)
            );
            assert!(panel.pending.is_none());
            assert_eq!(panel.confirmation.as_ref().unwrap().1, "ye");
        }
        panel.items[0]["approval_id"] = Value::Null;
        assert!(panel
            .confirmation
            .as_ref()
            .unwrap()
            .0
            .check_review(&panel.items[0])
            .is_err());
        assert!(panel.selected_action(KeyCode::Char('p')).is_err());
        assert!(panel.selected_action(KeyCode::Char('b')).is_err());
        Ok(())
    }
    #[test]
    fn recovery_snapshot_survives_refresh_only_for_the_restored_release() {
        let id = Uuid::new_v4();
        let recovered = Uuid::new_v4();
        let mut item = json!({"id":id,"live_id":recovered,"live_commit":"b".repeat(40),
            "status":"rolled_back","recovery":{"id":recovered,"commit":"b".repeat(40),"receipt":{"signature":"proof"},"checks":{"worker":"passed"}}});
        let mut panel = Panel::default();
        let rollback = Action::Rollback {
            id,
            expected_live: id,
            yes: false,
        };
        panel.receive(&rollback, item.clone());
        panel.keep_recovery = true;
        item["recovery"] = Value::Null;
        panel.receive(&Action::List, json!({"sources":[],"previews":[item]}));
        assert!(panel.content(true).contains("Restored commit"));
        assert!(panel.content(true).contains("Worker  passed"));
        assert!(panel.content(false).contains("proof"));
        item["live_id"] = json!(Uuid::new_v4());
        panel.keep_recovery = true;
        panel.receive(&Action::List, json!({"sources":[],"previews":[item]}));
        assert!(!panel.content(false).contains("proof"));
    }
    #[tokio::test]
    async fn prepare_requires_a_full_commit_and_explicit_review_with_no_preview_selected(
    ) -> Result<()> {
        use kaien_api::test_support::TestHarness;
        let fixture = TestHarness::with_config(|_| {});
        let api = Operator::with_config(&fixture.state.config)?;
        let mut panel = Panel::default();
        panel.sources = vec![json!({"name":"garden"}), json!({"name":"second"})];
        let commit = "a".repeat(40);
        panel.handle(KeyCode::Char('g'), &api)?;
        panel.handle(KeyCode::Enter, &api)?;
        panel.handle(KeyCode::Char('b'), &api)?;
        assert!(panel.handle(KeyCode::Enter, &api).is_err());
        panel.handle(KeyCode::Backspace, &api)?;
        for c in commit.chars() {
            panel.handle(KeyCode::Char(c), &api)?;
        }
        panel.handle(KeyCode::Char('b'), &api)?;
        assert!(panel.handle(KeyCode::Enter, &api).is_err());
        panel.handle(KeyCode::Backspace, &api)?;
        panel.handle(KeyCode::Enter, &api)?;
        panel.handle(KeyCode::Down, &api)?;
        assert!(panel.handle(KeyCode::Enter, &api).is_err());
        for c in "ye".chars() {
            panel.handle(KeyCode::Char(c), &api)?;
        }
        for guided in [true, false, true] {
            let content = panel.content(guided);
            assert!(content.contains("garden") && content.contains(&commit));
            assert!(content.contains("No approval or traffic change"));
            assert!(panel.pending.is_none());
        }
        panel.handle(KeyCode::Esc, &api)?;
        assert!(panel.choosing.is_none() && panel.preparation.is_none() && panel.pending.is_none());
        panel.handle(KeyCode::Char('g'), &api)?;
        panel.handle(KeyCode::Down, &api)?;
        panel.handle(KeyCode::Enter, &api)?;
        for c in commit.chars() {
            panel.handle(KeyCode::Char(c), &api)?;
        }
        panel.handle(KeyCode::Enter, &api)?;
        for c in "yes".chars() {
            panel.handle(KeyCode::Char(c), &api)?;
        }
        panel.handle(KeyCode::Enter, &api)?;
        let (op, task) = panel.pending.take().unwrap();
        // Inspect the queued operation before this single-threaded test
        // yields to the HTTP client. Do not submit to a local controller.
        task.abort();
        assert!(
            matches!(op, Action::Prepare { source, commit: sha } if source == "second" && sha == commit)
        );
        Ok(())
    }
}
