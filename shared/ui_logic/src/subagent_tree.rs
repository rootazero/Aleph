//! Presentation of an already admitted subagent forest.

use std::collections::VecDeque;

use aleph_protocol::subagent_tree::{
    apply_event, NodeLifecycle, SubagentNode, SubagentTreeEvent, TreeNode,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Snapshot {
    nodes: Vec<SubagentNode>,
}

const PENDING_CHILD_EVENTS: usize = 256;

/// Session-scoped fold shared by the conversation surfaces. A snapshot can add
/// missing nodes or settle them while preserving already observed progress.
#[derive(Debug, Default)]
pub struct SubagentActivity {
    nodes: Vec<SubagentNode>,
    pending: VecDeque<SubagentTreeEvent>,
    request: u32,
    overflowed: bool,
}

impl SubagentActivity {
    pub fn nodes(&self) -> &[SubagentNode] {
        &self.nodes
    }

    pub fn clear(&mut self) {
        self.nodes.clear();
        self.pending.clear();
        self.begin_snapshot();
    }

    pub fn begin_snapshot(&mut self) -> u32 {
        self.request = self.request.wrapping_add(1);
        self.overflowed = false;
        self.request
    }

    pub fn merge_response(&mut self, root: &str, request: u32, response: Value) -> Option<bool> {
        let Snapshot { nodes } = serde_json::from_value(response).ok()?;
        Some(self.merge_snapshot(root, request, nodes))
    }

    /// Returns true if events overflowed while this snapshot was pending and
    /// the caller should refresh again. Ignores superseded snapshots.
    pub fn merge_snapshot(&mut self, root: &str, request: u32, nodes: Vec<SubagentNode>) -> bool {
        if request != self.request {
            return false;
        }
        for node in nodes.into_iter().filter(|node| node.root_session == root) {
            self.merge_node(node);
        }
        self.replay_pending(root);
        self.overflowed
    }

    /// Returns true when a missing child needs reconciliation from a snapshot.
    pub fn accept(&mut self, root: &str, event: SubagentTreeEvent) -> Option<bool> {
        let (event_root, id) = match &event {
            SubagentTreeEvent::Spawned { node } => (&node.root_session, &node.node_id),
            SubagentTreeEvent::Progress {
                root_session,
                node_id,
                ..
            }
            | SubagentTreeEvent::Settled {
                root_session,
                node_id,
                ..
            } => (root_session, node_id),
        };
        if event_root != root {
            return None;
        }
        if let SubagentTreeEvent::Spawned { node } = event {
            self.merge_node(node);
            self.replay_pending(root);
        } else if let Some(node) = self.nodes.iter().find(|node| &node.node_id == id) {
            if allows_update(node, &event) {
                apply_event(&mut self.nodes, event);
            }
        } else {
            if self.pending.len() == PENDING_CHILD_EVENTS {
                self.pending.pop_front();
                self.overflowed = true;
            }
            self.pending.push_back(event);
            return Some(true);
        }
        Some(false)
    }

    fn merge_node(&mut self, node: SubagentNode) {
        if let Some(current) = self
            .nodes
            .iter_mut()
            .find(|current| current.node_id == node.node_id)
        {
            let current_running = current.lifecycle == NodeLifecycle::Running;
            let incoming_running = node.lifecycle == NodeLifecycle::Running;
            if current_running && (!incoming_running || node.tool_count > current.tool_count) {
                *current = node;
            } else {
                if current_running == incoming_running {
                    current.elapsed_ms = current.elapsed_ms.max(node.elapsed_ms);
                    current.tool_count = current.tool_count.max(node.tool_count);
                }
                current.result_preview = current.result_preview.take().or(node.result_preview);
                current.total_tokens = current.total_tokens.or(node.total_tokens);
                current.child_session = current.child_session.take().or(node.child_session);
            }
        } else {
            self.nodes.push(node);
        }
    }

    fn replay_pending(&mut self, root: &str) {
        for event in std::mem::take(&mut self.pending) {
            self.accept(root, event);
        }
    }
}

fn allows_update(node: &SubagentNode, event: &SubagentTreeEvent) -> bool {
    node.lifecycle == NodeLifecycle::Running
        && match event {
            SubagentTreeEvent::Progress { tool_count, .. } => *tool_count >= node.tool_count,
            SubagentTreeEvent::Settled { lifecycle, .. } => *lifecycle != NodeLifecycle::Running,
            SubagentTreeEvent::Spawned { .. } => false,
        }
}

#[cfg(test)]
mod activity_tests {
    use super::SubagentActivity;
    use aleph_protocol::subagent_tree::{NodeLifecycle, SubagentNode, SubagentTreeEvent};
    use serde_json::json;

    #[test]
    fn settled_child_survives_inflight_snapshot_and_late_progress() {
        let mut activity = SubagentActivity::default();
        let old = activity.begin_snapshot();
        let current = activity.begin_snapshot();
        let node: SubagentNode = serde_json::from_value(json!({
            "node_id":"child", "root_session":"root", "depth":1,
            "task":"Investigate", "lifecycle":"running", "started_at_ms":1,
            "elapsed_ms":2, "tool_count":1
        }))
        .unwrap();
        let settled = SubagentTreeEvent::Settled {
            node_id: node.node_id.clone(),
            root_session: node.root_session.clone(),
            lifecycle: NodeLifecycle::Completed,
            duration_ms: 90,
            iterations: 1,
            tool_calls_made: 3,
            total_tokens: 200,
        };
        activity.accept("root", settled);
        activity.merge_snapshot("root", old, vec![node.clone()]);
        assert!(activity.nodes().is_empty());
        let mut foreign = node.clone();
        foreign.root_session = "other".into();
        foreign.node_id = "foreign".into();
        activity.merge_snapshot("root", current, vec![node.clone(), foreign]);
        let progress = SubagentTreeEvent::Progress {
            node_id: node.node_id.clone(),
            root_session: node.root_session.clone(),
            step: 1,
            activity: "thinking".into(),
            tool_name: None,
            tool_count: 0,
        };
        activity.accept("root", progress);
        activity.accept("root", SubagentTreeEvent::Spawned { node });
        let [node] = activity.nodes() else {
            panic!("expected one scoped child")
        };
        assert_eq!(node.lifecycle, NodeLifecycle::Completed);
        assert_eq!(
            (node.elapsed_ms, node.tool_count, node.total_tokens),
            (90, 3, Some(200))
        );
        assert!(node.last_activity.is_none());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Status,
    Tools,
    Duration,
    Depth,
}

/// Which nodes to surface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FilterMode {
    All,
    Running,
    Failed,
    Leaves,
}

impl SortMode {
    pub const ALL: [Self; 4] = [Self::Status, Self::Tools, Self::Duration, Self::Depth];
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Tools => "tools",
            Self::Duration => "duration",
            Self::Depth => "depth",
        }
    }
}

impl FilterMode {
    pub const ALL: [Self; 4] = [Self::All, Self::Running, Self::Failed, Self::Leaves];
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Leaves => "leaves",
        }
    }
    /// Single-node predicate (descendants handled by `keep_recursive`).
    fn keep(self, node: &TreeNode) -> bool {
        match self {
            Self::All | Self::Leaves => true,
            Self::Running => node.node.lifecycle == NodeLifecycle::Running,
            Self::Failed => node.node.lifecycle.is_failure(),
        }
    }
}

/// Sort + filter the forest. `Leaves` flattens to leaf nodes (drops hierarchy);
/// other filters keep a node when it OR any descendant matches, so the path to
/// a match stays visible.
#[must_use]
pub fn arrange(forest: Vec<TreeNode>, sort: SortMode, filter: FilterMode) -> Vec<TreeNode> {
    let mut roots = if filter == FilterMode::Leaves {
        let mut leaves = Vec::new();
        collect_leaves(&forest, &mut leaves);
        leaves
    } else {
        let mut kept = forest;
        kept.retain(|n| keep_recursive(n, filter));
        kept
    };
    roots.sort_by(|a, b| match sort {
        SortMode::Depth => b
            .rollup
            .max_depth_from_here
            .cmp(&a.rollup.max_depth_from_here),
        SortMode::Tools => b.rollup.total_tools.cmp(&a.rollup.total_tools),
        SortMode::Duration => b.rollup.total_duration_ms.cmp(&a.rollup.total_duration_ms),
        SortMode::Status => status_rank(a).cmp(&status_rank(b)),
    });
    roots
}

fn keep_recursive(node: &TreeNode, filter: FilterMode) -> bool {
    filter.keep(node) || node.children.iter().any(|c| keep_recursive(c, filter))
}

fn collect_leaves(forest: &[TreeNode], out: &mut Vec<TreeNode>) {
    for node in forest {
        if node.children.is_empty() {
            out.push(node.clone());
        } else {
            collect_leaves(&node.children, out);
        }
    }
}

/// Ordering rank: running first, then failed, then completed.
const fn status_rank(n: &TreeNode) -> u8 {
    match n.node.lifecycle {
        NodeLifecycle::Running => 0,
        NodeLifecycle::Failed | NodeLifecycle::TimedOut | NodeLifecycle::Cancelled => 1,
        NodeLifecycle::Completed => 2,
    }
}
