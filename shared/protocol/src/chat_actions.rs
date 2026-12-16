//! Client interactions and authorized command discovery share a namespace.
//! A snapshot is never a grant. The receiving RPC still checks the caller.
use crate::commands::CommandTreeNode;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChatActionTarget {
    Local,
    Authorized { source: String, internal_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatActionSpec {
    pub id: String,
    pub names: Vec<String>,
    pub argument_hint: Option<String>,
    pub contexts: Vec<String>,
    pub default_keys: Vec<String>,
    pub target: ChatActionTarget,
}

macro_rules! local {
    ($(($name:literal, [$($alias:literal),*], $args:literal, [$($key:literal),*], $help:literal)),* $(,)?) => {
        pub const LOCAL_COMMAND_CATALOG: &[(&str, &str)] = &[$(
            (concat!("/", $name), $help),
            $((concat!("/", $alias), concat!("Alias for /", $name)),)*
        )*];
        pub fn canonical(word: &str) -> Option<&'static str> {
            match word {
                $($name $(| $alias)* => Some($name),)*
                _ => None,
            }
        }
        pub fn accepts_arguments(word: &str) -> bool {
            match word {
                $($name $(| $alias)* => !$args.is_empty(),)*
                _ => false,
            }
        }
        pub fn local_actions() -> Vec<ChatActionSpec> {
            vec![$(ChatActionSpec {
                id: concat!("chat.", $name).into(), names: vec![$name.into() $(, $alias.into())*],
                argument_hint: (!$args.is_empty()).then(|| $args.into()),
                contexts: vec!["chat".into()], default_keys: vec![$($key.into()),*],
                target: ChatActionTarget::Local,
            }),*]
        }
    };
}

local! {
    ("clear", [], "", [], "Restore the startup view (keeps server history)"),
    ("new", [], "[closing topic]", [], "Start a new session"),
    ("detail", [], "brief|full", [], "Step detail level"),
    ("cwd", [], "[path | --reset | --create | --cancel]", [], "Core directory / 工作目录"),
    ("diff", [], "auto|unified|split", [], "Diff layout"),
    ("verbose", [], "", [], "Toggle verbose/debug output"),
    ("usage", [], "", [], "Show token usage and cost estimate"),
    ("compress", ["compact"], "[instructions]", [], "Summarize older turns"),
    ("stop", ["abort"], "", [], "Abort the currently active run"),
    ("undo", [], "", [], "Remove the last turn from history"),
    ("retry", [], "", [], "Undo and resend the previous user message"),
    ("tools", [], "off|new|all|verbose", [], "Tool progress mode"),
    ("tier", [], "plan|ask|auto|full|default", [], "Set execution tier"),
    ("mode", [], "[id|default]", [], "Show or set session mode"),
    ("memory-mode", [], "on|off|default", [], "Inject curated memory, notes and recall"),
    ("sessions", ["resume"], "", ["mod+shift+k"], "Browse and switch sessions"),
    ("providers", [], "[query]", [], "Browse provider catalogs (admin)"),
    ("pick-model", [], "[query]", [], "Choose a chat model"),
    ("agents", [], "", [], "Browse sub-agents"),
    ("todo", [], "[expand|collapse|next|prev|retry]", [], "Toggle or navigate tasks"),
    ("context", [], "", [], "Inspect context usage"),
    ("requests", [], "", ["ctrl+p"], "Reopen a pending question or approval"),
    ("tool-output", [], "<tool_call_id>", [], "Inspect tool output"),
    ("config", [], "[setting]", [], "Local font and theme settings"),
    ("theme", [], "[name]", [], "Choose a theme"),
    ("browser", [], "[resource_id]", [], "List or open browser resources"),
    ("jump-user", [], "", [], "Jump to your most recent message"),
    ("replays", [], "", [], "List recent persisted trace replays"),
    ("replay", [], "<task_id>", [], "Load a persisted trace replay"),
    ("help", [], "", ["f1"], "Show available commands"),
    ("quit", ["q", "exit"], "", ["ctrl+d"], "Exit this client"),
}

/// Device controls have no slash aliases. A host may reserve their default keys.
pub fn controls() -> Vec<ChatActionSpec> {
    let mut controls = Vec::new();
    let mut add = |id: &str, key: &str, context: &str| {
        controls.push(ChatActionSpec {
            id: id.into(),
            names: vec![],
            argument_hint: None,
            contexts: vec![context.into()],
            default_keys: (!key.is_empty())
                .then(|| key.to_owned())
                .into_iter()
                .collect(),
            target: ChatActionTarget::Local,
        })
    };
    add("shell.palette", "mod+k", "global");
    add("shell.settings", "mod+,", "global");
    add("shell.scheme", "", "global");
    add("shell.reconnect", "", "global");
    for slot in 1..=9 {
        add(
            &format!("shell.slot.{slot}"),
            &format!("mod+{slot}"),
            "global",
        );
    }
    add("chat.expand", "ctrl+o", "chat");
    add("chat.bottom", "ctrl+end", "chat");
    add("chat.cycle", "shift+tab", "composer");
    add("chat.save-default", "ctrl+s", "thinking");
    add("chat.cancel", "ctrl+c", "chat");
    add("chat.newline", "ctrl+j", "composer");
    add("chat.refresh-provider", "ctrl+r", "provider");
    add("chat.dismiss-request", "ctrl+x", "request");
    controls
}

pub fn catalog(tree: &[CommandTreeNode]) -> Vec<ChatActionSpec> {
    let mut actions = local_actions();
    actions.extend(controls());
    let mut seen: HashSet<_> = actions
        .iter()
        .flat_map(|a| a.names.iter().cloned())
        .collect();
    let mut add = |name: String, source: &str, internal_id: &str, args: &Option<String>| {
        if !seen.insert(name.to_ascii_lowercase()) {
            return;
        }
        let id = format!("rpc:{source}:{internal_id}");
        if let Some(action) = actions.iter_mut().find(|a| a.id == id) {
            action.names.push(name);
        } else {
            actions.push(ChatActionSpec {
                id,
                names: vec![name],
                argument_hint: args.clone(),
                contexts: vec!["chat".into()],
                default_keys: vec![],
                target: ChatActionTarget::Authorized {
                    source: source.into(),
                    internal_id: internal_id.into(),
                },
            });
        }
    };
    for node in tree {
        if node.is_namespace {
            if canonical(&node.name.to_ascii_lowercase()).is_some() {
                continue;
            }
            for child in &node.children {
                add(
                    format!("{} {}", node.name, child.name),
                    &child.source_type,
                    &child.internal_id,
                    &child.param_hint,
                );
            }
        } else {
            add(
                node.name.clone(),
                node.source_type.as_deref().unwrap_or("builtin"),
                node.internal_id.as_deref().unwrap_or(&node.name),
                &node.param_hint,
            );
        }
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn action_parity_reserves_aliases_and_drops_revoked_commands() {
        let node = |word: &str| {
            serde_json::from_value(serde_json::json!({"name": word, "is_namespace": false, "hint":"example", "internal_id":"test", "source_type":"plugin", "children":[]})).unwrap()
        };
        let current = catalog(&[node("Q"), node("example"), node("alias")]);
        assert_eq!(current.last().unwrap().names, ["example", "alias"]);
        assert_eq!(canonical("q"), Some("quit"));
        assert_eq!(catalog(&[]).len(), local_actions().len() + controls().len());
        let words: HashSet<_> = LOCAL_COMMAND_CATALOG
            .iter()
            .map(|(word, _)| *word)
            .collect();
        assert_eq!(words.len(), LOCAL_COMMAND_CATALOG.len());
        for action in local_actions() {
            for name in &action.names {
                assert!(words.contains(format!("/{name}").as_str()));
                assert_eq!(canonical(name), Some(action.names[0].as_str()));
            }
        }
    }
}
