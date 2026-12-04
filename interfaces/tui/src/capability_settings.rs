//! Terminal checkbox editor for Core capability settings.

use std::collections::BTreeMap;

use aleph_client::{AlephClient, CliError, CliResult};
use aleph_protocol::capability_settings::{
    CapabilitySetting, CapabilitySettingOutcome, CapabilitySettingReceipt, CapabilitySettingsList,
    SetCapabilitySetting, LIST_METHOD, SET_METHOD,
};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Wrap};

pub struct Group<'a> {
    pub category: &'a str,
    pub origin: &'a str,
    pub items: Vec<usize>,
}

pub fn groups(items: &[CapabilitySetting]) -> Vec<Group<'_>> {
    let mut positions = BTreeMap::new();
    let mut groups = Vec::<Group>::new();
    for (index, item) in items.iter().enumerate() {
        let key = (item.category.as_str(), item.origin.as_str());
        let position = positions.entry(key).or_insert_with(|| {
            groups.push(Group {
                category: key.0,
                origin: key.1,
                items: Vec::new(),
            });
            groups.len() - 1
        });
        groups[*position].items.push(index);
    }
    groups
}

pub fn setting_details(item: &CapabilitySetting) -> String {
    let effective = if item.effective_enabled {
        "enabled"
    } else {
        "disabled"
    };
    let mut details = format!("Effective {effective} · {}", item.runtime_state);
    if !item.editable {
        details.push_str(" · read only");
    }
    if let Some(scope) = &item.scope {
        details.push_str(" · ");
        details.push_str(scope);
    }
    if let Some(reason) = &item.blocked_reason {
        details.push_str(" · ");
        details.push_str(reason);
    }
    if !item.aliases.is_empty() {
        details.push_str(" · ");
        details.push_str(&item.aliases.join(", "));
    }
    details
}

pub fn receipt_message(receipt: &CapabilitySettingReceipt) -> String {
    let outcome = match receipt.outcome {
        CapabilitySettingOutcome::Applied => "Applied",
        CapabilitySettingOutcome::RestartRequired => "Saved · restart required",
        CapabilitySettingOutcome::ApplyFailed => "Saved · apply failed",
        CapabilitySettingOutcome::Unchanged => "Unchanged",
    };
    let detail = receipt.message.as_deref().unwrap_or(&receipt.item.label);
    format!("{outcome} · {detail}")
}

pub async fn fetch(client: &AlephClient) -> CliResult<CapabilitySettingsList> {
    client.call(LIST_METHOD, None::<()>).await
}

pub async fn run(client: &AlephClient, items: Vec<CapabilitySetting>) -> CliResult<()> {
    let mut terminal = ratatui::try_init()?;
    let result = edit(client, &mut terminal, items).await;
    let restored = ratatui::try_restore().map_err(CliError::from);
    result.and(restored)
}

async fn edit(
    client: &AlephClient,
    terminal: &mut ratatui::DefaultTerminal,
    mut items: Vec<CapabilitySetting>,
) -> CliResult<()> {
    let mut selection = 0usize;
    let mut list_state = ListState::default();
    let mut status = String::new();
    let mut filter = String::new();
    let mut filtering = false;
    loop {
        let needle = filter.to_lowercase();
        let mut rows = Vec::new();
        let mut choices = Vec::new();
        for group in groups(&items) {
            let group_matches = group.category.to_lowercase().contains(&needle)
                || group.origin.to_lowercase().contains(&needle);
            let indices = group
                .items
                .into_iter()
                .filter(|&index| {
                    let item = &items[index];
                    group_matches
                        || item.label.to_lowercase().contains(&needle)
                        || item.id.to_lowercase().contains(&needle)
                        || item
                            .aliases
                            .iter()
                            .any(|alias| alias.to_lowercase().contains(&needle))
                })
                .collect::<Vec<_>>();
            if indices.is_empty() {
                continue;
            }
            rows.push(
                ListItem::new(format!("{} · {}", group.category, group.origin))
                    .style(Style::new().add_modifier(Modifier::BOLD)),
            );
            for index in indices {
                let item = &items[index];
                let mark = if item.configured_enabled { 'x' } else { ' ' };
                choices.push((rows.len(), index));
                rows.push(ListItem::new(format!("[{mark}] {}", item.label)));
            }
        }
        if choices.is_empty() {
            rows.push(ListItem::new(if filter.is_empty() {
                "No capability settings are available."
            } else {
                "No capability settings match the filter."
            }));
        }
        selection = selection.min(choices.len().saturating_sub(1));
        let selected = choices.get(selection);
        list_state.select(selected.map(|(row, _)| *row));
        let current = selected.map(|(_, index)| &items[*index]);
        let details = current.map(setting_details).unwrap_or_default();
        terminal.draw(|frame| {
            let [list_area, details_area, status_area] = Layout::vertical([
                Constraint::Min(1),
                Constraint::Length(2),
                Constraint::Length(2),
            ])
            .areas(frame.area());
            let list = List::new(rows)
                .block(
                    Block::bordered()
                        .title("Capabilities")
                        .title_bottom(if filtering {
                            " Type to filter  Enter Done  Esc Clear "
                        } else {
                            " ↑↓ Select  Space Toggle  / Filter  r Refresh  Esc Exit "
                        }),
                )
                .highlight_symbol("› ")
                .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
            frame.render_stateful_widget(list, list_area, &mut list_state);
            frame.render_widget(
                Paragraph::new(details).wrap(Wrap { trim: true }),
                details_area,
            );
            let filter_status;
            let message = if filtering || !filter.is_empty() {
                filter_status = format!("Filter  {filter}    {status}");
                filter_status.as_str()
            } else {
                status.as_str()
            };
            frame.render_widget(
                Paragraph::new(message).wrap(Wrap { trim: true }),
                status_area,
            );
        })?;

        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        if matches!(key.code, KeyCode::Char('c')) && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(());
        }
        if filtering {
            match key.code {
                KeyCode::Esc => {
                    filter.clear();
                    filtering = false;
                }
                KeyCode::Enter => filtering = false,
                KeyCode::Backspace => {
                    filter.pop();
                    selection = 0;
                }
                KeyCode::Char(character) => {
                    filter.push(character);
                    selection = 0;
                }
                _ => {}
            }
            continue;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return Ok(()),
            KeyCode::Char('/') => filtering = true,
            KeyCode::Up | KeyCode::Char('k') => selection = selection.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => selection = selection.saturating_add(1),
            KeyCode::Home => selection = 0,
            KeyCode::End => selection = choices.len().saturating_sub(1),
            KeyCode::Char('r') => match fetch(client).await {
                Ok(settings) => {
                    items = settings.items;
                    status = "Refreshed".into();
                }
                Err(error) => status = error.to_string(),
            },
            KeyCode::Char(' ') | KeyCode::Enter if key.kind == KeyEventKind::Press => {
                if let Some((_, index)) = selected {
                    status = toggle(client, &mut items, *index).await;
                }
            }
            _ => {}
        }
    }
}

async fn toggle(client: &AlephClient, items: &mut Vec<CapabilitySetting>, index: usize) -> String {
    let item = &items[index];
    if !item.editable {
        return item
            .blocked_reason
            .clone()
            .unwrap_or_else(|| "This setting is read only.".into());
    }
    let request = SetCapabilitySetting {
        id: item.id.clone(),
        enabled: !item.configured_enabled,
        revision: item.revision.clone(),
    };
    match client
        .call::<_, CapabilitySettingReceipt>(SET_METHOD, Some(request))
        .await
    {
        Ok(receipt) => {
            let status = receipt_message(&receipt);
            items[index] = receipt.item;
            status
        }
        Err(CliError::Rpc {
            message,
            data: Some(data),
            ..
        }) if data.get("kind").and_then(serde_json::Value::as_str) == Some("revision_conflict") => {
            match fetch(client).await {
                Ok(settings) => {
                    *items = settings.items;
                    format!("{message} · settings refreshed")
                }
                Err(error) => format!("{message} · refresh failed: {error}"),
            }
        }
        Err(error) => error.to_string(),
    }
}
