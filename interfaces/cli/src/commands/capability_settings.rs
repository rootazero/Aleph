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
        let revision = settings
            .items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.revision.clone())
            .unwrap_or_default();
        let request = SetCapabilitySetting {
            id,
            enabled,
            revision,
        };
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
