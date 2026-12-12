//! Classification and publication of tool calls that carry protected input.

use serde_json::{json, Value};

use crate::builtin_tools::{bash_interaction, bash_jsonl};
use crate::sandbox::command_policy::credential;

fn profile(args: &Value) -> Option<&'static str> {
    match args.get("stdin_profile")?.as_str()? {
        bash_jsonl::PROFILE => Some(bash_jsonl::PROFILE),
        bash_interaction::PROFILE => Some(bash_interaction::PROFILE),
        _ => None,
    }
}

/// Classify before deserialization, including mismatched names and mixed modes.
pub(crate) fn is_protected(name: &str, args: &Value) -> bool {
    if profile(args).is_some()
        || bash_jsonl::input_action(args).is_some()
        || args.get("native_action").is_some()
        || (args.get("prompt_id").is_some() && args.get("answer").is_some())
    {
        return true;
    }
    let fields: &[&str] = if name.eq_ignore_ascii_case("bash") {
        if !args.is_object()
            || [
                "stdin_profile",
                "record",
                "answer",
                "prompt_id",
                "stdin",
                "password",
                "passphrase",
                "token",
                "private_key",
            ]
            .iter()
            .any(|key| args.get(*key).is_some())
        {
            return true;
        }
        &["cmd", "command"]
    } else if name.eq_ignore_ascii_case("code_exec") {
        &["code"]
    } else if name.eq_ignore_ascii_case("automation") {
        &["script"]
    } else {
        return false;
    };
    fields
        .iter()
        .filter_map(|key| args.get(*key)?.as_str())
        .any(credential::protect)
}

/// Publish only recognized discriminants and numeric IDs, even on errors.
pub(crate) fn project_arguments(name: &str, args: &Value) -> Option<Value> {
    if !is_protected(name, args) {
        return None;
    }
    let mut projected = json!({ "redacted": true });
    if let Some(action) = bash_jsonl::input_action(args) {
        projected["process_action"] = json!(action);
    }
    if let Some(id) = args.get("process_id").and_then(Value::as_u64) {
        projected["process_id"] = json!(id);
    }
    if let Some(profile) = profile(args) {
        projected["stdin_profile"] = json!(profile);
    }
    Some(projected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn protected_discriminants_survive_a_mismatched_tool_name() {
        for (key, value) in [
            ("stdin_profile", "jsonl_inspect"),
            ("process_action", "write_stdin"),
            ("process_action", "close_stdin"),
        ] {
            let input =
                json!({(key): value, "process_id": 19, "record": "private", "path": "extra"});
            assert!(is_protected("other-tool", &input));
            assert_eq!(
                project_arguments("other-tool", &input),
                Some(json!({"redacted": true, (key): value, "process_id": 19}))
            );
        }
    }

    #[test]
    fn malformed_bash_fields_are_protected_without_copying_arbitrary_text() {
        for input in [
            json!("private"),
            json!({"stdin_profile": "private", "record": "secret", "process_id": "19"}),
        ] {
            assert!(is_protected("BaSh", &input));
            assert_eq!(
                project_arguments("BaSh", &input),
                Some(json!({"redacted": true}))
            );
        }
    }

    #[test]
    fn bash_interaction_never_publishes_unparsed_fields() {
        for args in [
            json!({"prompt_id":"CANARY", "answer":{"line":"CANARY"}}),
            json!({"cmd":"pwd", "answer":false}),
            json!({"native_action":"CANARY", "password":"CANARY"}),
            json!({"process_action":"poll", "password":"CANARY"}),
            json!({"stdin":"CANARY"}),
        ] {
            assert!(is_protected("BaSh", &args));
            assert_eq!(
                project_arguments("bash", &args),
                Some(json!({"redacted":true}))
            );
        }
        for args in [
            json!({"stdin_profile":"git_object_type", "cmd":"CANARY"}),
            json!({"native_action":"github_login", "account":"CANARY"}),
            json!({"prompt_id":"CANARY", "answer":"CANARY"}),
        ] {
            let safe = project_arguments("mismatched", &args).expect("protected shape");
            assert!(!safe.to_string().contains("CANARY"));
        }
        assert!(!is_protected("ask_user", &json!({"answer":true})));
    }

    #[test]
    fn credential_arguments_are_private_at_every_shell_entry() {
        for (tool, key) in [
            ("bash", "cmd"),
            ("code_exec", "code"),
            ("automation", "script"),
        ] {
            for command in [
                "echo CANARY | sudo -S id",
                "gh auth login --with-token",
                "sshpass -p CANARY",
                "s'ud'o -S id",
            ] {
                let args = json!({(key): command});
                assert_eq!(
                    project_arguments(tool, &args),
                    Some(json!({"redacted":true})),
                    "{tool}"
                );
            }
        }
    }

    #[test]
    fn ordinary_tool_arguments_need_no_projection() {
        for (name, input) in [
            ("bash", json!({"command": "pwd"})),
            ("other-tool", json!({"record": "ordinary"})),
        ] {
            assert!(!is_protected(name, &input));
            assert_eq!(project_arguments(name, &input), None);
        }
    }
}
