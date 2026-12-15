use super::*;
use crate::session::events::{ErrorKind, ToolOutput};
use crate::tools::result_processing::{spill_replacement, RecoveryTools};
use crate::tools::result_store::ToolResultStore;
use crate::tools::turn_budget::{TurnId, TurnResult, TurnResultBudget};
use uuid::Uuid;

fn lineage(turn: Uuid) -> store::Lineage {
    let db = Connection::open_in_memory().unwrap();
    store::migrate(&db).unwrap();
    ArchiveTarget::admit(&db, "run", "root", "owner", true).unwrap();
    let dispatch = Uuid::new_v4().to_string();
    bind_dispatch(&db, "run", "step", 1, &dispatch).unwrap();
    store::register(
        &db,
        "root",
        Some(&dispatch),
        None,
        "child",
        &turn.to_string(),
    )
    .unwrap();
    store::lineage(&db, "child").unwrap().unwrap()
}

#[test]
fn effective_input_and_terminal_errors_belong_to_the_child_turn() {
    let turn = Uuid::new_v4();
    let info = lineage(turn);
    let input = SessionEvent::tool_call_effective_input(
        turn,
        "c1".into(),
        json!({
            "actual":"rewritten", "args":[{"password":"PRIVATE"}], "url":"?key=PRIVATE"
        }),
    );
    let (kind, body) = project(&input, &info).unwrap().unwrap();
    assert_eq!(kind, "effective_input");
    assert!(!body.contains("PRIVATE"));
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["id"], "c1");
    assert_eq!(body["input"]["actual"], "rewritten");
    let error = SessionEvent::Error {
        turn_id: Some(turn),
        kind: ErrorKind::Subagent,
        message: "failed: token=PRIVATE".into(),
        recoverable: false,
        at: 1,
    };
    assert_eq!(
        project(&error, &info).unwrap().unwrap(),
        ("error", "failed: ***".to_owned())
    );
    let other = lineage(Uuid::new_v4());
    for event in [input, error] {
        assert!(project(&event, &other).unwrap().is_none());
    }
}

#[test]
fn real_turn_spill_keeps_only_a_verified_redacted_original_outside_model_text() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(ToolResultStore::with_dir_for_tests(dir.path().to_owned()));
    let turn = Uuid::new_v4();
    let info = lineage(turn);
    let id = TurnId::new(turn);
    let budget = TurnResultBudget::new(10);
    budget.begin_turn(id);
    let long = format!("{}🚀end", "汉".repeat(CHUNK_BYTES));
    let original =
        json!({"text":long, "password":"PRIVATE", "nested":{"reasoning":"PRIVATE"}}).to_string();
    let mut spills = budget.record(
        &id,
        TurnResult {
            call_id: "c1".into(),
            tool_name: "test".into(),
            tokens_in_context: crate::context::budget::pressure::estimate_tokens_smart(&original),
            in_context_text: original,
        },
    );
    let spill = spills.pop().unwrap();
    let model = spill_replacement(
        Some(&store),
        "c1",
        "test",
        &spill.original_text,
        RecoveryTools {
            ctx_search: false,
            file_read: true,
        },
    );
    assert!(model.len() < spill.original_text.len());
    let reference = original::persist(&store, &info, "c1", &spill.original_text).unwrap();
    let mut output = ToolOutput {
        value: json!(model),
        metadata: Default::default(),
    };
    output.metadata.workflow_result = Some(reference.clone());
    let event = SessionEvent::ToolResult {
        turn_id: turn,
        call_id: "c1".into(),
        output,
        at: 1,
    };
    let encoded = serde_json::to_string(&event).unwrap();
    assert!(encoded.len() < long.len());
    let event: SessionEvent = serde_json::from_str(&encoded).unwrap();
    let projected = crate::session::projection::model_tool_reply(&event, "test", &[]).unwrap();
    let crate::providers::message::UnifiedMessage::ToolResult { content, .. } = projected else {
        panic!("expected a tool result")
    };
    assert!(
        matches!(&content[..], [crate::providers::message::ContentBlock::Json { value }] if value == &json!(model))
    );
    let body = project_with_store(&event, &info, Some(&store))
        .unwrap()
        .unwrap()
        .1;
    assert!(!body.contains("PRIVATE"));
    let result: serde_json::Value = serde_json::from_str(&body).unwrap();
    let recovered: serde_json::Value =
        serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
    assert_eq!(recovered["text"], long);
    assert!(original::read(&store, &info, "c2", &reference).is_err());
    let mut other = info.clone();
    other.child = "sibling".into();
    assert!(original::read(&store, &other, "c1", &reference).is_err());
    assert!(project_with_store(&event, &info, None).is_err());
    let scoped = ToolResultStore::for_session(&store, info.child.clone());
    let path = scoped.blob_path(&reference, "workflow");
    assert!(!std::fs::read_to_string(&path).unwrap().contains("PRIVATE"));
    std::fs::write(path, "PRIVATE").unwrap();
    assert!(project_with_store(&event, &info, Some(&store)).is_err());
}
