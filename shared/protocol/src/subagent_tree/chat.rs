//! Chat-facing records for admitted child executions under one root session.

use super::{NodeLifecycle, SubagentNode};
use crate::plan::decimal_revision;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatRun {
    pub id: String,
    pub number: NonZeroU32,
    pub parent: Option<String>,
    pub role: String,
    pub source: String,
    pub workflow: Option<WorkflowOrigin>,
    pub phase: ChatPhase,
    pub task: String,
    pub model: Option<String>,
    pub child_session: Option<String>,
    pub metrics: ChatMetrics,
}

impl ChatRun {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn from_legacy_node(
        node: SubagentNode,
        number: NonZeroU32,
        role: String,
        source: String,
    ) -> Self {
        Self {
            id: node.node_id,
            number,
            parent: node.parent_id,
            role,
            source,
            workflow: None,
            phase: node.lifecycle.into(),
            task: node.task,
            model: node.model,
            child_session: node.child_session,
            metrics: ChatMetrics {
                started_at_ms: node.started_at_ms,
                elapsed_ms: node.elapsed_ms,
                tool_count: node.tool_count,
                last_tool: node.last_tool,
                last_activity: node.last_activity,
                result_preview: node.result_preview,
                total_tokens: node.total_tokens,
            },
        }
    }

    #[must_use]
    pub fn into_legacy_node(self, root_session: String, depth: u32) -> Option<SubagentNode> {
        let lifecycle = self.phase.legacy_lifecycle()?;
        Some(SubagentNode {
            node_id: self.id,
            parent_id: self.parent,
            depth,
            root_session,
            task: self.task,
            model: self.model,
            lifecycle,
            started_at_ms: self.metrics.started_at_ms,
            elapsed_ms: self.metrics.elapsed_ms,
            tool_count: self.metrics.tool_count,
            last_tool: self.metrics.last_tool,
            last_activity: self.metrics.last_activity,
            result_preview: self.metrics.result_preview,
            child_session: self.child_session,
            total_tokens: self.metrics.total_tokens,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMetrics {
    pub started_at_ms: u64,
    pub elapsed_ms: u64,
    pub tool_count: u32,
    pub last_tool: Option<String>,
    pub last_activity: Option<String>,
    pub result_preview: Option<String>,
    pub total_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowOrigin {
    pub run_id: String,
    pub task_id: String,
    pub attempt: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatPhase {
    Running,
    WaitingParent,
    WaitingUser,
    Complete,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
    Unknown,
}

impl ChatPhase {
    #[must_use]
    pub const fn is_running(self) -> bool {
        matches!(
            self,
            Self::Running | Self::WaitingParent | Self::WaitingUser
        )
    }

    /// Returns a lifecycle only when a legacy event can represent this phase.
    #[must_use]
    pub const fn legacy_lifecycle(self) -> Option<NodeLifecycle> {
        match self {
            Self::Running => Some(NodeLifecycle::Running),
            Self::Complete => Some(NodeLifecycle::Completed),
            Self::Failed => Some(NodeLifecycle::Failed),
            Self::Cancelled => Some(NodeLifecycle::Cancelled),
            Self::TimedOut => Some(NodeLifecycle::TimedOut),
            Self::WaitingParent | Self::WaitingUser | Self::Interrupted | Self::Unknown => None,
        }
    }
}

impl From<NodeLifecycle> for ChatPhase {
    fn from(lifecycle: NodeLifecycle) -> Self {
        match lifecycle {
            NodeLifecycle::Running => Self::Running,
            NodeLifecycle::Completed => Self::Complete,
            NodeLifecycle::Failed => Self::Failed,
            NodeLifecycle::Cancelled => Self::Cancelled,
            NodeLifecycle::TimedOut => Self::TimedOut,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatNoticeKind {
    Question,
    ReplySent,
    ReplyFailed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatNotice {
    pub event_id: String,
    pub request_id: Option<String>,
    pub run_id: String,
    pub kind: ChatNoticeKind,
    /// Summary prepared for display by the producer.
    pub summary: String,
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCounts {
    pub complete: u32,
    pub total: u32,
    pub running: u32,
}

impl RunCounts {
    /// Counts a complete set of rows for one root session.
    #[must_use]
    pub fn from_rows(rows: &[ChatRun]) -> Self {
        let mut counts = Self::default();
        for row in rows {
            counts.total += 1;
            counts.complete += u32::from(row.phase == ChatPhase::Complete);
            counts.running += u32::from(row.phase.is_running());
        }
        counts
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSnapshot {
    pub root_session: String,
    pub instance_id: String,
    #[serde(with = "decimal_revision")]
    pub revision: u64,
    /// Counts for the entire root session across all pages.
    pub counts: RunCounts,
    pub rows: Vec<ChatRun>,
    pub next_cursor: Option<u32>,
    pub notices: Vec<ChatNotice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatDelta {
    pub root_session: String,
    pub instance_id: String,
    #[serde(with = "decimal_revision")]
    pub revision: u64,
    pub change: ChatChange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatChange {
    Admitted { run: ChatRun },
    Progress { run: ChatRun },
    Settled { run: ChatRun },
    Notice { notice: ChatNotice },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{de::DeserializeOwned, Serialize};
    use serde_json::json;

    fn roundtrip<T: DeserializeOwned + Serialize>(value: &T) -> T {
        serde_json::from_slice(&serde_json::to_vec(value).unwrap()).unwrap()
    }

    fn run(phase: ChatPhase) -> ChatRun {
        ChatRun {
            id: "child-2".into(),
            number: 2.try_into().unwrap(),
            parent: Some("child-1".into()),
            role: "coder".into(),
            source: "builtin".into(),
            workflow: Some(WorkflowOrigin {
                run_id: "workflow-1".into(),
                task_id: "task-1".into(),
                attempt: "attempt-1".into(),
            }),
            phase,
            task: "Update the parser".into(),
            model: Some("model-1".into()),
            child_session: Some("session-2".into()),
            metrics: ChatMetrics::default(),
        }
    }

    #[test]
    fn chat_wire_roundtrip() {
        let row = run(ChatPhase::WaitingParent);
        let notice = ChatNotice {
            event_id: "event-1".into(),
            request_id: Some("request-1".into()),
            run_id: row.id().into(),
            kind: ChatNoticeKind::Question,
            summary: "Parser decision requested".into(),
            detail: Some("Which file format should the parser accept?".into()),
        };
        let snapshot = ChatSnapshot {
            root_session: "root-1".into(),
            instance_id: "core-1".into(),
            revision: 9_007_199_254_740_993,
            counts: RunCounts {
                complete: 1,
                total: 2,
                running: 1,
            },
            rows: vec![row.clone()],
            next_cursor: Some(2),
            notices: vec![notice.clone()],
        };
        assert_eq!(roundtrip(&snapshot), snapshot);
        let wire = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(wire["revision"], "9007199254740993");
        assert_eq!(wire["rows"][0]["phase"], "waiting_parent");
        assert!(wire["rows"][0].get("lifecycle").is_none());
        assert!(serde_json::from_str::<std::num::NonZeroU32>("0").is_err());
        for invalid in [json!(1), json!("+1"), json!("18446744073709551616")] {
            let mut invalid_wire = wire.clone();
            invalid_wire["revision"] = invalid;
            assert!(serde_json::from_value::<ChatSnapshot>(invalid_wire).is_err());
        }

        for (kind, change) in [
            (
                "admitted",
                ChatChange::Admitted {
                    run: run(ChatPhase::Running),
                },
            ),
            ("progress", ChatChange::Progress { run: row }),
            (
                "settled",
                ChatChange::Settled {
                    run: run(ChatPhase::Complete),
                },
            ),
            ("notice", ChatChange::Notice { notice }),
        ] {
            let delta = ChatDelta {
                root_session: snapshot.root_session.clone(),
                instance_id: snapshot.instance_id.clone(),
                revision: u64::MAX,
                change,
            };
            assert_eq!(roundtrip(&delta), delta);
            let wire = serde_json::to_value(delta).unwrap();
            assert_eq!(wire["change"]["kind"], kind);
            assert_eq!(wire["revision"], "18446744073709551615");
        }
    }

    #[test]
    fn chat_legacy_node() {
        let legacy = json!({
            "node_id": "child-2",
            "parent_id": "child-1",
            "depth": 2,
            "root_session": "root-1",
            "task": "Update the parser",
            "model": "model-1",
            "lifecycle": "completed",
            "started_at_ms": 100,
            "elapsed_ms": 50,
            "tool_count": 3,
            "last_tool": "read",
            "last_activity": "tool_returned"
        });
        assert!(serde_json::from_value::<SubagentNode>(legacy.clone()).is_ok());
        let node = serde_json::from_value::<SubagentNode>(legacy.clone()).unwrap();
        let row = ChatRun::from_legacy_node(
            node,
            2.try_into().unwrap(),
            "coder".into(),
            "builtin".into(),
        );
        assert_eq!(row.id(), "child-2");
        assert_eq!(row.parent.as_deref(), Some("child-1"));
        assert_eq!(row.phase, ChatPhase::Complete);
        assert_eq!(row.metrics.elapsed_ms, 50);
        assert_eq!(row.metrics.last_tool.as_deref(), Some("read"));
        assert_eq!(row.metrics.total_tokens, None);
        let old_node = row.into_legacy_node("root-1".into(), 2).unwrap();
        assert_eq!(serde_json::to_value(old_node).unwrap(), legacy);

        let mut legacy_with_metrics = legacy;
        legacy_with_metrics["result_preview"] = json!("Parser updated");
        legacy_with_metrics["child_session"] = json!("session-2");
        legacy_with_metrics["total_tokens"] = json!(42);
        for (lifecycle, phase) in [
            (NodeLifecycle::Running, ChatPhase::Running),
            (NodeLifecycle::Completed, ChatPhase::Complete),
            (NodeLifecycle::Failed, ChatPhase::Failed),
            (NodeLifecycle::Cancelled, ChatPhase::Cancelled),
            (NodeLifecycle::TimedOut, ChatPhase::TimedOut),
        ] {
            legacy_with_metrics["lifecycle"] = json!(lifecycle);
            let node = serde_json::from_value(legacy_with_metrics.clone()).unwrap();
            let row = ChatRun::from_legacy_node(
                node,
                2.try_into().unwrap(),
                "coder".into(),
                "builtin".into(),
            );
            assert_eq!(row.phase, phase);
            assert_eq!(
                row.metrics.result_preview.as_deref(),
                Some("Parser updated")
            );
            assert_eq!(row.child_session.as_deref(), Some("session-2"));
            assert_eq!(row.metrics.total_tokens, Some(42));
            let restored = row.into_legacy_node("root-1".into(), 2).unwrap();
            assert_eq!(serde_json::to_value(restored).unwrap(), legacy_with_metrics);
        }

        for phase in [
            ChatPhase::WaitingParent,
            ChatPhase::WaitingUser,
            ChatPhase::Interrupted,
            ChatPhase::Unknown,
        ] {
            assert!(run(phase).into_legacy_node("root-1".into(), 2).is_none());
        }
    }

    #[test]
    fn chat_phase_counts() {
        for (phase, running) in [
            (ChatPhase::Running, true),
            (ChatPhase::WaitingParent, true),
            (ChatPhase::WaitingUser, true),
            (ChatPhase::Complete, false),
            (ChatPhase::Failed, false),
            (ChatPhase::Cancelled, false),
            (ChatPhase::TimedOut, false),
            (ChatPhase::Interrupted, false),
            (ChatPhase::Unknown, false),
        ] {
            let row = run(phase);
            assert_eq!(phase.is_running(), running);
            assert_eq!(
                RunCounts::from_rows(&[row]),
                RunCounts {
                    complete: u32::from(phase == ChatPhase::Complete),
                    total: 1,
                    running: u32::from(running),
                }
            );
        }
        assert_eq!(RunCounts::from_rows(&[]), RunCounts::default());
    }

    #[test]
    fn chat_replay_fixture_wire() {
        let suite: serde_json::Value =
            serde_json::from_str(include_str!("../../../../qa/subagent_chat/traces.json")).unwrap();
        let cases = suite["cases"].as_array().unwrap();
        assert_eq!(
            cases
                .iter()
                .map(|case| case["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "standalone",
                "mixed",
                "queued",
                "duplicate",
                "terminal",
                "old_client",
                "reordered"
            ]
        );
        for case in cases {
            let frames = case["frames"].as_array().unwrap();
            assert!(!frames.is_empty());
            for frame in frames {
                let payload = frame["payload"].clone();
                match frame["type"].as_str().unwrap() {
                    "snapshot" => {
                        let snapshot: ChatSnapshot = serde_json::from_value(payload).unwrap();
                        assert_eq!(snapshot, roundtrip(&snapshot));
                    }
                    "delta" => {
                        let delta: ChatDelta = serde_json::from_value(payload).unwrap();
                        assert_eq!(delta, roundtrip(&delta));
                    }
                    "legacy_node" => {
                        let node: SubagentNode = serde_json::from_value(payload.clone()).unwrap();
                        assert_eq!(serde_json::to_value(node).unwrap(), payload);
                    }
                    other => panic!("unexpected frame type {other}"),
                }
            }
        }
    }
}
