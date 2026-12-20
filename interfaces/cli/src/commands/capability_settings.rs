//! Scriptable and interactive capability settings.

use std::io::{self, IsTerminal};

use aleph_client::{AlephClient, CliConfig, CliError, CliResult};
use aleph_protocol::capability_settings::{SetCapabilitySetting, SET_METHOD};

use crate::output;

pub async fn run(
    server_url: &str,
    config: &CliConfig,
    json: bool,
    list: bool,
    change: Option<(String, bool)>,
) -> CliResult<()> {
    if change.is_none()
        && !list
        && !json
        && (!io::stdin().is_terminal() || !io::stdout().is_terminal())
    {
        return Err(CliError::Other(
            "Capability checkboxes require a terminal. Use --list or --set ID true|false.".into(),
        ));
    }

    let (client, _events) = AlephClient::connect(server_url, config).await?;
    let result = run_connected(&client, json, list, change).await;
    let closed = client.close().await;
    result.and(closed)
}

async fn run_connected(
    client: &AlephClient,
    json: bool,
    list: bool,
    change: Option<(String, bool)>,
) -> CliResult<()> {
    use aleph_tui::capability_settings::{fetch, groups, receipt_message, setting_details};

    let settings = fetch(client).await?;
    if let Some((id, enabled)) = change {
        let request = setting_change(&settings, id, enabled);
        let receipt = client.call(SET_METHOD, Some(request)).await?;
        if json {
            output::print_json(&serde_json::to_value(&receipt)?);
        } else {
            println!("{}", receipt_message(&receipt));
        }
    } else if json {
        output::print_json(&serde_json::to_value(settings)?);
    } else if list {
        for group in groups(&settings.items) {
            println!("{} · {}", group.category, group.origin);
            for index in group.items {
                let item = &settings.items[index];
                let mark = if item.configured_enabled { 'x' } else { ' ' };
                println!(
                    "  [{mark}] {} ({})  {}",
                    item.label,
                    item.id,
                    setting_details(item)
                );
            }
        }
    } else {
        aleph_tui::capability_settings::run(client, settings.items).await?;
    }
    Ok(())
}

fn setting_change(
    settings: &aleph_protocol::capability_settings::CapabilitySettingsList,
    id: String,
    enabled: bool,
) -> SetCapabilitySetting {
    let revision = settings
        .items
        .iter()
        .find(|item| item.id == id)
        .map(|item| item.revision.clone())
        .unwrap_or_default();
    SetCapabilitySetting {
        id,
        enabled,
        revision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn capability_settings_execution_changes_use_the_matching_revision() {
        let ids = [
            "tasks:native",
            "subagents:native",
            "group_chat:native",
            "teams:native",
            "workflow:native",
        ];
        let items:Vec<_>=ids.iter().enumerate().map(|(index,id)|json!({
            "id":id,"kind":"native","category":"execution","label":id,"origin":"Aleph","aliases":[],
            "configured_enabled":true,"effective_enabled":false,"runtime_state":"cold","editable":true,"revision":format!("r{index}")
        })).collect();
        let settings = serde_json::from_value(json!({"items":items})).unwrap();
        for (index, id) in ids.into_iter().enumerate() {
            let request = setting_change(&settings, id.into(), false);
            assert_eq!(
                serde_json::to_value(request).unwrap(),
                json!({"id":id,"enabled":false,"revision":format!("r{index}")})
            );
        }
    }
}
