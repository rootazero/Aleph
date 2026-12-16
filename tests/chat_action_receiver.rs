//! Replay client wire requests through the production slash parser without executing tools.

use alephcore::command::{CommandContext, CommandParser};
use alephcore::tool_metadata::{ToolCatalog, ToolSource, UnifiedTool};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

async fn parser(snapshot: &Value) -> CommandParser {
    let mut tools = BTreeMap::new();
    for root in snapshot["commands"].as_array().unwrap() {
        let name = root["name"].as_str().unwrap();
        let children = root["children"].as_array().into_iter().flatten();
        for (word, entry) in children
            .map(|c| (format!("{name}_{}", c["name"].as_str().unwrap()), c))
            .chain(std::iter::once((name.to_owned(), root)))
        {
            let Some(id) = entry["internal_id"].as_str() else {
                continue;
            };
            let tool = tools.entry(id).or_insert_with(|| {
                let source = match entry["source_type"].as_str().unwrap() {
                    "builtin" => ToolSource::Builtin,
                    "plugin" => ToolSource::Plugin {
                        plugin_id: "fixture".into(),
                    },
                    other => panic!("unexpected fixture source {other}"),
                };
                let canonical = id.strip_prefix("builtin:").unwrap_or(&word);
                UnifiedTool::new(id, canonical, "fixture", source)
            });
            if tool.name != word {
                tool.aliases.push(word);
            }
        }
    }
    let registry = Arc::new(ToolCatalog::new());
    for tool in tools.into_values() {
        registry.register_with_conflict_resolution(tool).await;
    }
    CommandParser::new(registry)
}

#[tokio::test]
#[ignore = "requires the isolated IPC and paired Web captures from qa/chat_action_parity.py"]
async fn action_parity_receiver() {
    let directory = PathBuf::from(std::env::var_os("ALEPH_RECEIVER_DIR").unwrap());
    let read = |name: &str| std::fs::read_to_string(directory.join(name)).unwrap();
    let snapshot = |name| serde_json::from_str::<Value>(&read(name)).unwrap();
    let owner = parser(&snapshot("tui.json")).await;
    let member = parser(&snapshot("member.json")).await;
    let mut results = BTreeMap::new();
    for (face, log, method, field) in [
        ("TUI", "tui-actions.log", "agent.run", "input"),
        ("PANEL", "panel-dispatch.log", "chat.send", "message"),
    ] {
        let mut routes = BTreeMap::new();
        let marker = format!("{face}_RECEIVED ");
        for line in read(log).lines() {
            let Some((_, data)) = line.split_once(&marker) else {
                continue;
            };
            let request: Value = serde_json::from_str(data).unwrap();
            if request[0] == "sessions.patch" {
                continue;
            }
            assert_eq!(request[0], method);
            let text = request[1][field].as_str().unwrap();
            let parsed = owner
                .parse_async(text)
                .await
                .unwrap_or_else(|| panic!("{face} {text}"));
            let visible = member
                .parse_async(text)
                .await
                .is_some_and(|m| m.tool_id == parsed.tool_id);
            let CommandContext::Builtin { tool_name } = parsed.context else {
                panic!("unexpected destination for {text}");
            };
            let target = json!({
                "id":parsed.tool_id, "tool":tool_name,
                "args":parsed.arguments.unwrap_or_default(), "member_visible":visible
            });
            assert!(routes.insert(text.to_owned(), target).is_none());
        }
        assert!(!routes.is_empty());
        results.insert(face, routes);
    }
    assert_eq!(results["TUI"], results["PANEL"]);
    std::fs::write(
        directory.join("parser.json"),
        serde_json::to_vec_pretty(&results).unwrap(),
    )
    .unwrap();
}
