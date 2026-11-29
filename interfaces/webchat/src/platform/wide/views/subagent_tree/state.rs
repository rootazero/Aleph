//! Leptos subagent selection and shared forest presentation.

use aleph_protocol::subagent_tree::SubagentNode;

pub use aleph_protocol::subagent_tree::{apply_event, summarize};
pub use shared_ui_logic::subagent_tree::{arrange, FilterMode, SortMode};

/// Return the selected node and its immutable child-session address.
///
/// Keeping this projection pure lets the UI memo re-run when a cold snapshot
/// arrives, while equality suppresses repeats for unrelated progress ticks.
#[must_use]
pub(crate) fn selected_child_address(
    nodes: &[SubagentNode],
    selected: Option<&str>,
) -> Option<(String, String)> {
    let selected = selected?;
    nodes
        .iter()
        .find(|node| node.node_id == selected)
        .and_then(|node| node.child_session.clone())
        .map(|child| (selected.to_owned(), child))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::subagent_tree::{build_tree, NodeLifecycle};

    fn node(id: &str, lc: NodeLifecycle) -> SubagentNode {
        SubagentNode {
            node_id: id.to_string(),
            parent_id: None,
            depth: 1,
            root_session: "agent:s".to_string(),
            task: format!("task {id}"),
            model: None,
            lifecycle: lc,
            started_at_ms: 0,
            elapsed_ms: 1000,
            tool_count: 1,
            last_tool: None,
            last_activity: None,
            result_preview: None,
            child_session: None,
            total_tokens: None,
        }
    }

    #[test]
    fn selected_child_address_is_missing_until_the_target_snapshot_arrives() {
        let mut target = node("target", NodeLifecycle::Running);
        target.child_session = Some("child:target".to_string());
        let nodes = vec![target, node("other", NodeLifecycle::Completed)];

        assert_eq!(
            selected_child_address(&nodes, Some("target")),
            Some(("target".to_string(), "child:target".to_string()))
        );
        assert_eq!(selected_child_address(&[], Some("target")), None);
        assert_eq!(selected_child_address(&nodes, Some("stale")), None);
    }

    #[test]
    fn filter_failed_and_sort_status() {
        let flat = vec![
            node("ok", NodeLifecycle::Completed),
            node("bad", NodeLifecycle::Failed),
            node("run", NodeLifecycle::Running),
        ];
        let forest = build_tree(&flat);
        let failed = arrange(forest.clone(), SortMode::Status, FilterMode::Failed);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].node.node_id, "bad");
        // status sort: running first
        let all = arrange(forest, SortMode::Status, FilterMode::All);
        assert_eq!(all[0].node.node_id, "run");
    }

    #[test]
    fn summary_counts_active_and_depth() {
        let flat = vec![
            node("a", NodeLifecycle::Running),
            node("b", NodeLifecycle::Completed),
        ];
        let s = summarize(&flat);
        assert_eq!(s.agents, 2);
        assert_eq!(s.active, 1);
        assert_eq!(s.tools, 2);
        assert_eq!(s.max_depth, 1);
        // depth_counts[1] == 2 (both at depth 1)
        assert_eq!(s.depth_counts.get(1).copied(), Some(2));
    }
}
