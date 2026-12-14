use super::*;
use crate::approval::{with_call_identity, CallIdentity};
use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
use crate::tools::directory_transition::{self, DirectoryTurn};
use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn a_negated_mention_cannot_switch_without_interactive_approval() {
    let sessions = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("Project Alpha");
    std::fs::create_dir(&target).unwrap();
    let path = target.to_str().unwrap();
    let store = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: sessions.path().into(),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::main("consent");
    store.get_or_create(&key).await.unwrap();
    let session = key.to_key_string();
    let context = TurnContext {
        session_key: key.clone(),
        run_id: "model-switch".into(),
        channel_id: String::new(),
        conversation_id: String::new(),
        caller_role: Some("operator".into()),
        channel_tool_permissions: None,
        unattended: false,
        plan_gate: None,
        side_question: false,
        telecom_authority: None,
    };
    let id = CallIdentity {
        turn_id: uuid::Uuid::new_v4(),
        call_id: "switch".into(),
    };
    let writer = store.clone();
    let selected = key.clone();
    let turn = DirectoryTurn::new(
        session.clone(),
        format!("Explain `{path}`, do not switch."),
        move |path| async move { switch_model_directory(writer.as_ref(), &selected, &path, 0).await },
    );
    let cancel = CancellationToken::new();
    let result = TURN_CONTEXT
        .scope(
            context,
            with_call_identity(
                Some(id.clone()),
                directory_transition::scope(Some(turn), async {
                    directory_transition::arm(&session, id.clone(), &json!({"path":path}), &cancel);
                    directory_transition::switch(&session, &id, path).await
                }),
            ),
        )
        .await;
    assert!(result.is_err(), "unconfirmed switch committed: {result:?}");
    let meta = store.get_metadata(&key).await.unwrap().unwrap();
    assert_eq!(read_directory(&meta).unwrap(), DirectoryBinding::default());
}
