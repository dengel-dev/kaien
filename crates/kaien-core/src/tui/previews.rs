//! The preview panel keeps a single selected item and consent across views.
use crate::{
    brand,
    operator::Operator,
    preview::{describe, field, uuid_field, Action, Gate},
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

#[derive(Default)]
pub(super) struct Panel {
    sources: Vec<Value>,
    items: Vec<Value>,
    selected: usize,
    choosing: Option<usize>,
    confirmation: Option<(Action, String)>,
    pending: Option<(Action, JoinHandle<Result<Value>>)>,
    error: String,
    scroll: u16,
    page: u16,
    keep_recovery: bool,
}

impl Drop for Panel {
    fn drop(&mut self) {
        // Let submitted mutations finish when navigating back. A disconnect
        // does not establish whether the controller executed the request.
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

    pub async fn tick(&mut self, api: &Operator) {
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
        if self.pending.is_some() {
            return Ok(matches!(key, KeyCode::Esc | KeyCode::Char('q')));
        }
        self.error.clear();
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
                KeyCode::Esc | KeyCode::Char('q') => self.choosing = None,
                KeyCode::Enter => {
                    let source = self.sources[i]["name"]
                        .as_str()
                        .context("Missing source name.")?
                        .to_owned();
                    self.choosing = None;
                    self.send(api, Action::Create { source }, false);
                }
                _ => {}
            }
        } else {
            match key {
                KeyCode::Esc | KeyCode::Char('q') => return Ok(true),
                KeyCode::Char('l') => self.send(api, Action::List, false),
                KeyCode::Char('c') => {
                    anyhow::ensure!(
                        !self.sources.is_empty(),
                        "No saved sources. Check permissions and refresh with l."
                    );
                    self.choosing = Some(0);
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
        let mut text = if let Some(index) = self.choosing {
            let source = &self.sources[index];
            if guided {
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
            "No private previews yet.\n\nPress c to choose a saved source. Verify the candidate before requesting promotion to staging.".into()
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
        let title = if self.confirmation.is_some() {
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
                Line::styled("c Create  l Refresh  Up/Down Select", accent),
                Line::raw("Enter Inspect  o Open  v Verify"),
                Line::raw("r Request  a Approve  p Promote"),
                Line::raw("b Rollback  x Discard  Esc Back"),
            ]
        } else {
            vec![
                Line::styled(
                    "c Create   l Refresh   Up/Down Select   Enter Inspect   o Open   v Verify",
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
}
