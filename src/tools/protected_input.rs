//! Classification and publication of tool calls that carry protected input.

use serde_json::Value;

use crate::builtin_tools::bash_jsonl;

/// Whether the call must bypass ordinary tool dispatch and input publication.
pub(crate) fn is_protected(name: &str, args: &Value) -> bool {
    bash_jsonl::is_private(name, args)
}

/// The publishable arguments for a protected call. Ordinary calls return `None`.
pub(crate) fn project_arguments(name: &str, args: &Value) -> Option<Value> {
    bash_jsonl::project_arguments(name, args)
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
