//! Resolve once when the client starts. Key events never read preferences from disk.
use aleph_protocol::chat_actions::{catalog, ChatActionSpec};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use shared_ui_logic::prefs::{
    commands::{resolve_bindings, CommandKey},
    Binding,
};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Default)]
pub(super) struct Shortcuts(HashMap<String, String>);

// TextArea uses Shift to extend a selection on top of its navigation chords.
// Keep Ctrl+Alt distinct: it has its own line and document motions.
pub(super) fn editor_chord(event: KeyEvent) -> bool {
    let KeyCode::Char(ch) = event.code else {
        return false;
    };
    let modifiers = event.modifiers - KeyModifiers::SHIFT;
    let ch = ch.to_ascii_lowercase();
    if modifiers == (KeyModifiers::CONTROL | KeyModifiers::ALT) {
        "bfnp".contains(ch)
    } else if modifiers == KeyModifiers::ALT {
        "bdfhnpv[]<>".contains(ch)
    } else if modifiers == KeyModifiers::CONTROL {
        "abcdefhjkmnpruvwxy".contains(ch)
    } else {
        // Printable shifted characters are text, including Shift+letter.
        event.modifiers == KeyModifiers::SHIFT
    }
}

fn normalize(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let mut parts = lower.split('+');
    let code = parts.next_back()?;
    if !matches!(code, "f1" | "end" | "tab") && !(code.len() == 1 && code.is_ascii()) {
        return None;
    }
    let mut modifiers = Vec::new();
    for part in parts {
        let modifier = match part {
            "ctrl" | "mod" => "ctrl",
            "shift" | "alt" => part,
            _ => return None,
        };
        if modifiers.contains(&modifier) {
            return None;
        }
        modifiers.push(modifier);
    }
    if modifiers.is_empty() && code != "f1" {
        return None;
    }
    modifiers.sort_unstable();
    modifiers.push(code);
    Some(modifiers.join("+"))
}

#[cfg(test)]
#[test]
fn action_parity_reserved_shortcuts_cannot_be_reassigned() {
    for chord in ["ctrl+a", "ctrl+k", "ctrl+r", "ctrl+x", "ctrl+s", "ctrl+end"] {
        let resolved =
            Shortcuts::resolve(&[("chat.quit".into(), Binding::Key(chord.into()))].into());
        assert_ne!(
            resolved.0.get(chord).map(String::as_str),
            Some("chat.quit"),
            "{chord}"
        );
    }
}

impl Shortcuts {
    pub(super) fn load() -> Self {
        let overrides = std::env::var("ALEPH_TUI_KEYBINDINGS")
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self::resolve(&overrides)
    }
    pub(super) fn resolve(overrides: &BTreeMap<String, Binding>) -> Self {
        let actions: Vec<ChatActionSpec> = catalog(&[])
            .into_iter()
            .filter(|a| {
                !a.names.is_empty()
                    || matches!(
                        a.id.as_str(),
                        "shell.settings"
                            | "shell.palette"
                            | "shell.reconnect"
                            | "shell.scheme"
                            | "chat.expand"
                            | "chat.bottom"
                    )
            })
            .collect();
        let mut keys: Vec<_> = actions
            .iter()
            .map(|a| CommandKey {
                id: &a.id,
                default_key: a.default_keys.first().map(String::as_str),
            })
            .collect();
        // Dynamic bindings have no defaults. A saved ID is only a candidate,
        // and must resolve against the authorized tree again at dispatch.
        keys.extend(
            overrides
                .keys()
                .filter(|id| id.starts_with("rpc:"))
                .map(|id| CommandKey {
                    id,
                    default_key: None,
                }),
        );
        let bindings = resolve_bindings(&keys, overrides, normalize);
        Self(
            bindings
                .into_iter()
                .filter(|r| r.problem.is_none())
                .filter_map(|r| {
                    let key = r.key?;
                    // Keep widget shortcuts and the textarea's editing keys out
                    // of the global override pool, even if a default is cleared.
                    let owner = match key.as_str() {
                        "ctrl+k" => "shell.palette",
                        "ctrl+d" => "chat.quit",
                        "ctrl+p" => "chat.requests",
                        "ctrl+end" => "chat.bottom",
                        "ctrl+c" | "ctrl+j" | "shift+tab" | "ctrl+s" | "ctrl+r" | "ctrl+x"
                        | "ctrl+a" | "ctrl+b" | "ctrl+e" | "ctrl+f" | "ctrl+h" | "ctrl+m"
                        | "ctrl+n" | "ctrl+u" | "ctrl+v" | "ctrl+w" | "ctrl+y" | "ctrl+["
                        | "ctrl+]" | "alt+b" | "alt+d" | "alt+f" | "alt+h" | "alt+v" | "alt+<"
                        | "alt+>" => return None,
                        _ => &r.id,
                    };
                    if owner != r.id {
                        return None;
                    }
                    Some((key, r.id))
                })
                .collect(),
        )
    }
    #[cfg(test)]
    pub(super) fn registered(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter()
    }
    pub(super) fn lookup(&self, key: KeyEvent) -> Option<&str> {
        if key.modifiers.is_empty() && key.code != KeyCode::F(1) {
            return None;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META)
        {
            return None;
        }
        let mut chord = String::new();
        if key.modifiers.contains(KeyModifiers::ALT) {
            chord.push_str("alt+");
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            chord.push_str("ctrl+");
        }
        if key.modifiers.contains(KeyModifiers::SHIFT) {
            chord.push_str("shift+");
        }
        match key.code {
            KeyCode::F(1) => chord.push_str("f1"),
            KeyCode::End => chord.push_str("end"),
            KeyCode::Tab => chord.push_str("tab"),
            KeyCode::Char(c) => chord.push(c.to_ascii_lowercase()),
            _ => return None,
        }
        self.0.get(&chord).map(String::as_str)
    }
}
