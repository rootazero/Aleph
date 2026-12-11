use super::*;
use std::path::PathBuf;

#[test]
fn worktree_created_serializes_with_path() {
    let event = LoopTraceEvent::WorktreeCreated {
        path: PathBuf::from("/tmp/aleph-subagent-x"),
    };
    let json = serde_json::to_string(&event).expect("serialize");
    assert!(json.contains(r#""type":"worktree_created""#));
    assert!(json.contains(r#""path":"/tmp/aleph-subagent-x""#));
}

#[test]
fn worktree_cleaned_up_serializes_with_leaked_flag() {
    let event = LoopTraceEvent::WorktreeCleanedUp {
        path: PathBuf::from("/tmp/aleph-subagent-y"),
        leaked: true,
    };
    let json = serde_json::to_string(&event).expect("serialize");
    assert!(json.contains(r#""type":"worktree_cleaned_up""#));
    assert!(json.contains(r#""leaked":true"#));
}
