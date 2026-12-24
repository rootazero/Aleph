//! Wire identities for persistent project worktrees. Paths in snapshots are Core-resolved.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct ProjectId(pub String);

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct WorktreeId(pub String);

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct OperationId(pub String);

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct SessionKey(pub String);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(transparent)]
pub struct Revision(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeState {
    Creating,
    Ready,
    Archived,
    Removing,
    Removed,
    NeedsAttention,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum WorktreeResource {
    Session(SessionKey),
    Run(String),
    Pty(String),
    Browser(String),
    Preview(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorktreeSnapshot {
    pub id: WorktreeId,
    pub project_id: ProjectId,
    pub creator_id: String,
    pub title: String,
    /// Canonical Git common directory, shared across linked checkouts.
    pub repository: String,
    pub path: String,
    pub branch: String,
    pub base_ref: String,
    pub base_commit: String,
    pub merge_target: Option<String>,
    pub state: WorktreeState,
    pub revision: Revision,
    pub diagnostic: Option<String>,
    #[serde(default)]
    pub resources: Vec<WorktreeResource>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorktreeEvent {
    pub worktree_id: WorktreeId,
    pub resource: Option<WorktreeResource>,
    pub revision: Revision,
    pub sequence: u64,
    pub summary: String,
}

/// The authenticated creator and resolved repository are never caller-supplied.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateWorktree {
    pub project_id: ProjectId,
    pub operation_id: OperationId,
    pub title: String,
    pub description: Option<String>,
    pub base_ref: Option<String>,
    pub branch: Option<String>,
    pub path: Option<String>,
    pub merge_target: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeError {
    Conflict,
    NotFound,
    Forbidden,
    InvalidRequest,
    Storage,
    IsolationUnavailable,
}

pub const WORKTREES_CHANGED: &str = "worktrees.changed";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListWorktrees {
    pub project_id: ProjectId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateWorktreeSession {
    pub id: WorktreeId,
    pub operation_id: OperationId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleAction {
    Archive,
    Restore,
    Merge,
    Remove,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LifecycleRequest {
    pub id: WorktreeId,
    pub revision: Revision,
    pub operation_id: OperationId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameWorktree {
    pub id: WorktreeId,
    pub revision: Revision,
    pub operation_id: OperationId,
    pub title: String,
}

/// Omitting the ticket proposes the operation. Confirmation is a new operation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewRequest {
    pub id: WorktreeId,
    pub revision: Revision,
    pub operation_id: OperationId,
    pub ticket: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ReviewTicket {
    pub ticket: String,
    pub requested_by: String,
    pub creator_id: String,
    pub action: LifecycleAction,
    pub project_id: ProjectId,
    pub id: WorktreeId,
    pub revision: Revision,
    pub repository: String,
    pub path: String,
    pub branch: String,
    pub source_commit: String,
    pub target_branch: Option<String>,
    pub target_commit: String,
    pub changes: String,
}

/// Management responses must not expose another principal's session keys.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LifecycleSummary {
    pub id: WorktreeId,
    pub revision: Revision,
    pub creator_id: String,
    pub title: String,
    pub path: String,
    pub branch: String,
    pub state: WorktreeState,
    pub diagnostic: Option<String>,
}

impl From<&WorktreeSnapshot> for LifecycleSummary {
    fn from(tree: &WorktreeSnapshot) -> Self {
        Self {
            id: tree.id.clone(),
            revision: tree.revision,
            creator_id: tree.creator_id.clone(),
            title: tree.title.clone(),
            path: tree.path.clone(),
            branch: tree.branch.clone(),
            state: tree.state,
            diagnostic: tree.diagnostic.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewQuery {
    pub project_id: ProjectId,
    pub ticket: Option<String>,
    pub cursor: Option<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct RemovalFailure {
    pub ticket: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorktreeReviews {
    pub pending: Vec<ReviewTicket>,
    pub departed: Vec<LifecycleSummary>,
    #[serde(default)]
    pub failures: Vec<RemovalFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<usize>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub lossy: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRequest {
    pub worktree_id: WorktreeId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PreviewPort {
    Fixed { port: u16 },
    Environment { variable: String },
    Argument { placeholder: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewPreset {
    pub name: String,
    pub executable: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub port: PreviewPort,
    pub readiness_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeSettings {
    pub project_id: ProjectId,
    pub revision: Revision,
    pub default_parent: Option<String>,
    pub preview_presets: Vec<PreviewPreset>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetWorktreeSettings {
    pub project_id: ProjectId,
    pub expected_revision: Revision,
    pub default_parent: Option<String>,
    pub preview_presets: Vec<PreviewPreset>,
}

/// Argument replaces a single `{port}` token or the entire selected element.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommandPort {
    Fixed(u16),
    Env(String),
    Argument(usize),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewCommand {
    pub executable: String,
    pub argv: Vec<String>,
    pub relative_cwd: String,
    pub port: CommandPort,
    pub readiness_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartPreview {
    pub id: WorktreeId,
    pub operation_id: OperationId,
    pub command: PreviewCommand,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StopPreview {
    pub id: WorktreeId,
    pub operation_id: OperationId,
    pub process_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewViewer {
    pub id: WorktreeId,
    #[schemars(with = "serde_json::Value")]
    pub operation: crate::browser_workspace::WorkspaceRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PreviewStatus {
    ApprovalRequired {
        approval_id: String,
        command: String,
        cwd: String,
    },
    Denied,
    Failed {
        attempts: usize,
        reason: String,
    },
    Ready {
        process_id: String,
        port: u16,
        url: String,
        attempts: usize,
        tab: Option<crate::browser_workspace::WorkspaceTab>,
        warning: Option<String>,
    },
    Exited {
        process_id: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeChanges {
    pub id: WorktreeId,
    pub revision: Revision,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeDiff {
    pub id: WorktreeId,
    pub generation: String,
    pub file_id: String,
    pub cursor: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChangeScope {
    Cumulative,
    Committed,
    Staged,
    Unstaged,
    Untracked,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorktreeFile {
    /// Stable only for restoring a selection. Diff requests still require file_id.
    #[serde(default)]
    pub selection_key: String,
    pub file_id: String,
    pub scope: ChangeScope,
    pub status: String,
    /// Display names only. Raw paths remain in Core.
    pub path: String,
    pub old_path: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorktreeChangesPage {
    pub id: WorktreeId,
    pub generation: String,
    pub files: Vec<WorktreeFile>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct WorktreeDiffPage {
    pub id: WorktreeId,
    pub generation: String,
    pub file_id: String,
    pub patch: String,
    pub binary: bool,
    pub truncated: bool,
    pub next_cursor: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn worktree_preview_ownership_rejects_caller_identity_and_approval() {
        let mut request = serde_json::json!({"id":"tree","operation_id":"start", "command":{
            "executable":"dev", "argv":["0"], "relative_cwd":".","port":{"argument":0}, "readiness_path":"/"}});
        let decoded: StartPreview = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(decoded.command.port, CommandPort::Argument(0));
        for field in ["approved", "actor", "profile", "pid", "cwd"] {
            request[field] = serde_json::json!(true);
            assert!(serde_json::from_value::<StartPreview>(request.clone()).is_err());
            request.as_object_mut().unwrap().remove(field);
        }
    }

    #[test]
    fn worktree_changes_requests_reject_paths_and_require_snapshot_identity() {
        let list = json!({"id":"t", "revision":7});
        let diff = json!({"id":"t", "generation":"g", "file_id":"opaque"});
        assert!(serde_json::from_value::<WorktreeChanges>(list.clone()).is_ok());
        assert!(serde_json::from_value::<WorktreeDiff>(diff.clone()).is_ok());
        for field in ["path", "actor", "cwd", "repository"] {
            let mut forged = list.clone();
            forged[field] = json!("other");
            assert!(serde_json::from_value::<WorktreeChanges>(forged).is_err());
            let mut forged = diff.clone();
            forged[field] = json!("other");
            assert!(serde_json::from_value::<WorktreeDiff>(forged).is_err());
        }
        assert!(serde_json::from_value::<WorktreeChanges>(json!({"id":"t"})).is_err());
        assert!(serde_json::from_value::<WorktreeDiff>(json!({"id":"t","file_id":"f"})).is_err());
    }

    #[test]
    fn worktree_snapshot_round_trips_frozen_base_and_optional_resources() {
        let snapshot: WorktreeSnapshot = serde_json::from_value(json!({
            "id": "task-123", "project_id": "p", "creator_id": "alice", "title": "登录",
            "repository": "/repo/.git", "path": "/repo/.worktrees/login-123",
            "branch": "refs/heads/task/login-123", "base_ref": "refs/tags/v1",
            "base_commit": "a".repeat(40), "merge_target": "refs/heads/main",
            "state": "needs_attention", "revision": 3, "diagnostic": "missing checkout"
        }))
        .unwrap();
        assert!(snapshot.resources.is_empty());
        assert_eq!(snapshot.state, WorktreeState::NeedsAttention);
        assert_eq!(snapshot.merge_target.as_deref(), Some("refs/heads/main"));
        let wire = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(wire["id"], "task-123");
        assert_eq!(wire["base_ref"], "refs/tags/v1");
        assert_eq!(wire["base_commit"], "a".repeat(40));
        assert_eq!(
            serde_json::from_value::<WorktreeSnapshot>(wire).unwrap(),
            snapshot
        );
    }

    #[test]
    fn worktree_ticket_guidance_belongs_to_reviews_only() {
        let review = serde_json::to_value(schemars::schema_for!(ReviewRequest)).unwrap();
        let rename = serde_json::to_value(schemars::schema_for!(RenameWorktree)).unwrap();
        assert!(review["description"].as_str().unwrap().contains("ticket"));
        assert!(!rename["description"]
            .as_str()
            .unwrap_or_default()
            .contains("ticket"));
    }

    #[test]
    fn worktree_wire_identities_and_states() {
        let mut input = json!({"project_id":"p", "operation_id":"op", "title":"登录"});
        let request: CreateWorktree = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(request.operation_id, OperationId("op".into()));
        assert_eq!(request.merge_target, None);
        input["creator_id"] = json!("other");
        assert!(serde_json::from_value::<CreateWorktree>(input).is_err());
        for state in [
            "creating",
            "ready",
            "archived",
            "removing",
            "removed",
            "needs_attention",
        ] {
            let parsed: WorktreeState = serde_json::from_value(json!(state)).unwrap();
            assert_eq!(serde_json::to_value(parsed).unwrap(), state);
        }
        let event = WorktreeEvent {
            worktree_id: WorktreeId("w".into()),
            resource: Some(WorktreeResource::Session(SessionKey("s".into()))),
            revision: Revision(2),
            sequence: 3,
            summary: "ready".into(),
        };
        let encoded = serde_json::to_value(&event).unwrap();
        assert_eq!(encoded["resource"], json!({"kind":"session", "id":"s"}));
        assert_eq!(encoded["revision"], 2);
        assert_eq!(
            serde_json::from_value::<WorktreeEvent>(encoded).unwrap(),
            event
        );
        assert_eq!(
            serde_json::to_value(WorktreeError::Conflict).unwrap(),
            "conflict"
        );
    }
}
