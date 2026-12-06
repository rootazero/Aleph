//! Keyboard-shortcut resolution using the host's keystroke normalizer.

use std::collections::BTreeMap;

use super::Binding;

/// A command and the key it ships with.
#[derive(Debug, Clone, Copy)]
pub struct CommandKey<'a> {
    pub id: &'a str,
    pub default_key: Option<&'a str>,
}

/// Where a command's key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Default,
    User,
    Cleared,
}

/// Why a key is not in effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyProblem {
    /// The text is not a keystroke.
    Invalid,
    /// An earlier command already owns the same keystroke (its id).
    Conflict(String),
}

/// The outcome for one command. `key` is the normalised keystroke; it is
/// filled for conflicts too so settings can show it, and only takes effect
/// when `problem` is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedKey {
    pub id: String,
    pub key: Option<String>,
    pub source: KeySource,
    pub problem: Option<KeyProblem>,
}

/// Resolve every command's key in order. User overrides beat defaults; a
/// keystroke `normalize` rejects is `Invalid`; a keystroke an earlier command
/// already owns is a `Conflict` and does not take effect.
pub fn resolve_bindings(
    commands: &[CommandKey<'_>],
    overrides: &BTreeMap<String, Binding>,
    normalize: impl Fn(&str) -> Option<String>,
) -> Vec<ResolvedKey> {
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    let mut resolved = Vec::with_capacity(commands.len());
    for command in commands {
        let (text, source) = match overrides.get(command.id) {
            Some(Binding::Key(text)) => (Some(text.as_str()), KeySource::User),
            Some(Binding::Cleared) => (None, KeySource::Cleared),
            None => (command.default_key, KeySource::Default),
        };
        let mut entry = ResolvedKey {
            id: command.id.to_owned(),
            key: None,
            source,
            problem: None,
        };
        if let Some(text) = text {
            match normalize(text) {
                None => entry.problem = Some(KeyProblem::Invalid),
                Some(key) => {
                    if let Some(owner) = owners.get(&key) {
                        entry.problem = Some(KeyProblem::Conflict(owner.clone()));
                    } else {
                        owners.insert(key.clone(), command.id.to_owned());
                    }
                    entry.key = Some(key);
                }
            }
        }
        resolved.push(entry);
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lowercases and treats `mod` as `cmd`; rejects text containing spaces.
    fn normalize(text: &str) -> Option<String> {
        (!text.contains(' ')).then(|| text.to_lowercase().replace("mod", "cmd"))
    }

    fn keys<'a>(pairs: &[(&'a str, Option<&'a str>)]) -> Vec<CommandKey<'a>> {
        pairs
            .iter()
            .map(|(id, default_key)| CommandKey {
                id,
                default_key: *default_key,
            })
            .collect()
    }

    #[test]
    fn user_override_beats_default() {
        let commands = keys(&[("palette", Some("mod+k"))]);
        let overrides = BTreeMap::from([("palette".to_owned(), Binding::Key("mod+j".into()))]);
        let resolved = resolve_bindings(&commands, &overrides, normalize);
        assert_eq!(resolved[0].key.as_deref(), Some("cmd+j"));
        assert_eq!(resolved[0].source, KeySource::User);
        assert_eq!(resolved[0].problem, None);
    }

    #[test]
    fn cleared_has_no_key() {
        let commands = keys(&[("palette", Some("mod+k"))]);
        let overrides = BTreeMap::from([("palette".to_owned(), Binding::Cleared)]);
        let resolved = resolve_bindings(&commands, &overrides, normalize);
        assert_eq!(resolved[0].key, None);
        assert_eq!(resolved[0].source, KeySource::Cleared);
        assert_eq!(resolved[0].problem, None);
    }

    #[test]
    fn invalid_override_is_reported() {
        let commands = keys(&[("palette", Some("mod+k")), ("settings", Some("mod+,"))]);
        let overrides = BTreeMap::from([("palette".to_owned(), Binding::Key("not a key".into()))]);
        let resolved = resolve_bindings(&commands, &overrides, normalize);
        assert_eq!(resolved[0].key, None);
        assert_eq!(resolved[0].problem, Some(KeyProblem::Invalid));
        // One bad entry leaves the others alone.
        assert_eq!(resolved[1].key.as_deref(), Some("cmd+,"));
        assert_eq!(resolved[1].problem, None);
    }

    #[test]
    fn conflict_on_equivalent_keystrokes() {
        let commands = keys(&[("palette", Some("mod+k")), ("settings", None)]);
        let overrides = BTreeMap::from([("settings".to_owned(), Binding::Key("cmd+K".into()))]);
        let resolved = resolve_bindings(&commands, &overrides, normalize);
        assert_eq!(resolved[0].problem, None);
        assert_eq!(resolved[1].key.as_deref(), Some("cmd+k"));
        assert_eq!(
            resolved[1].problem,
            Some(KeyProblem::Conflict("palette".to_owned()))
        );
    }
}
