pub(crate) use aleph_skills_parser::cc_tool_aliases::{
    cc_spellings, normalize_cc_tool_entry, scoped_tool_head,
};

#[cfg(test)]
use aleph_skills_parser::cc_tool_aliases::{
    CC_TOOL_ALIASES, CC_TOOLS_WITHOUT_COUNTERPART, aleph_name,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_aleph_target_is_a_real_tool_name() {
        // The table is hand-written; the registry is not. Every right-hand
        // side must be a name the executor can dispatch, or the alias maps a
        // CC hook onto nothing while looking like it works. "Real" is the one
        // predicate slash-row registration also reads
        // (`executor::is_builtin_tool_name`: the definitions plus
        // `TOOLS_OUTSIDE_DEFINITIONS`), so a target this guard accepts is one
        // registration keeps.
        for (cc, aleph) in CC_TOOL_ALIASES {
            assert!(
                crate::executor::is_builtin_tool_name(aleph),
                "{cc} -> {aleph}: no such Aleph tool"
            );
        }
    }

    #[test]
    fn cc_to_aleph_is_exact_and_case_sensitive() {
        assert_eq!(aleph_name("Bash"), Some("bash"));
        assert_eq!(aleph_name("Read"), Some("file_read"));
        assert_eq!(aleph_name("bash"), None, "an Aleph name is not a CC name");
        assert_eq!(aleph_name("NotebookEdit"), None, "documented gap");
        // A command's `Skill` must keep the tool that loads a skill.
        assert_eq!(aleph_name("Skill"), Some("skill_read"));
        assert_eq!(cc_spellings("skill_read"), vec!["Skill"]);
    }

    #[test]
    fn aleph_to_cc_yields_every_spelling_including_mcp() {
        let mut bash = cc_spellings("bash");
        bash.sort();
        assert_eq!(bash, vec!["Bash"]);
        let mut edit = cc_spellings("file_edit");
        edit.sort();
        assert_eq!(edit, vec!["Edit", "MultiEdit"]);
        assert_eq!(
            cc_spellings("github__delete_repo"),
            vec!["mcp__github__delete_repo"]
        );
        assert!(
            cc_spellings("scratchpad").is_empty(),
            "no alias, no spelling"
        );
    }

    #[test]
    fn allowed_tools_entries_fold_by_mode() {
        // `Bash(gh pr view:*)` — CC's per-argument scoping. Restrict mode folds
        // it to bare `bash` (the tier gate still applies to the call);
        // pre-grant mode DROPS it (pre-granting all of bash for a scoped grant
        // would widen an approval skip).
        assert_eq!(
            normalize_cc_tool_entry("Bash(gh pr view:*)", true).as_deref(),
            Some("bash")
        );
        assert_eq!(normalize_cc_tool_entry("Bash(gh pr view:*)", false), None);
        assert_eq!(
            normalize_cc_tool_entry("Read", true).as_deref(),
            Some("file_read")
        );
        assert_eq!(
            normalize_cc_tool_entry("grep", true).as_deref(),
            Some("grep"),
            "Aleph names pass through"
        );
        assert_eq!(
            normalize_cc_tool_entry("mcp__srv__tool", true).as_deref(),
            Some("srv__tool")
        );
        assert_eq!(
            normalize_cc_tool_entry("mcp__plugin_x_srv__tool", true).as_deref(),
            Some("plugin_x_srv__tool"),
            "a plugin server's Aleph key keeps its `plugin_<p>_` part"
        );
        assert_eq!(
            normalize_cc_tool_entry("mcp__github", true),
            None,
            "a server-wide grant names no single Aleph tool"
        );
        assert_eq!(normalize_cc_tool_entry("*", true).as_deref(), Some("*"));
    }

    #[test]
    fn a_cc_tool_with_no_counterpart_is_dropped_never_forwarded() {
        // Forwarded, `TodoWrite` would reach `register_plugin_commands` as an
        // unknown name and cost the command its slash entry.
        for cc in CC_TOOLS_WITHOUT_COUNTERPART {
            assert_eq!(aleph_name(cc), None, "{cc} is in both tables");
            assert_eq!(normalize_cc_tool_entry(cc, true), None, "{cc}");
            assert_eq!(normalize_cc_tool_entry(cc, false), None, "{cc}");
        }
    }

    /// The CC side is what Claude Code writes; the Aleph side comes from the
    /// naming owner (`McpHandler::qualified_name` over
    /// `mcp_config::plugin_server_id`), never a literal. A dash in the plugin
    /// id and an underscore in the server name are the shapes a split of the
    /// CC name into plugin / server parts would get wrong.
    #[test]
    fn mcp_names_round_trip_through_alephs_own_naming() {
        let aleph = |server_id: String| {
            crate::tools::handlers::mcp::McpHandler::from_binding(
                crate::mcp::manager::test_support::unready_binding(&server_id),
                server_id,
                "do_thing".into(),
                String::new(),
                serde_json::json!({"type": "object"}),
            )
            .qualified_name()
        };
        for (cc, server_id) in [
            (
                "mcp__plugin_my-plug_my_srv__do_thing",
                crate::extension::mcp_config::plugin_server_id("my-plug", "my_srv"),
            ),
            ("mcp__github__do_thing", "github".to_string()),
        ] {
            let name = aleph(server_id);
            assert_eq!(
                normalize_cc_tool_entry(cc, true).as_deref(),
                Some(name.as_str()),
                "{cc}"
            );
            assert!(
                cc_spellings(&name).iter().any(|s| s == cc),
                "{name} must be spelled {cc} for a CC matcher"
            );
        }
    }
}
