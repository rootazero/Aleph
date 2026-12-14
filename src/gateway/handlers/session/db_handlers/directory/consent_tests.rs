use super::*;
use crate::approval::{with_call_identity, CallIdentity, OperatorApprovalRequester};
use crate::exec::{manager::ExecApprovalManager, socket::ApprovalDecisionType};
use crate::gateway::events::GatewayEventFrame;
use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
use crate::tools::directory_transition::{self, DirectoryTurn};
use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Response {
    NoRequester,
    NoListener,
    Deny,
    Cancel,
    Stale,
    #[cfg(unix)]
    Retarget,
    Allow,
}

#[tokio::test]
async fn a_negated_mention_cannot_switch_without_interactive_approval() {
    for response in [
        Response::NoRequester,
        Response::NoListener,
        Response::Deny,
        Response::Cancel,
    ] {
        exercise_switch(response).await;
    }
}

#[tokio::test]
async fn model_switch_approval_is_bound_to_the_exact_target_and_revision() {
    exercise_switch(Response::Allow).await;
    exercise_switch(Response::Stale).await;
    #[cfg(unix)]
    exercise_switch(Response::Retarget).await;
}

async fn exercise_switch(response: Response) {
    let sessions = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("Project Alpha");
    std::fs::create_dir(&target).unwrap();
    let canonical = target.canonicalize().unwrap();
    #[cfg(unix)]
    let target = {
        let alias = sessions.path().join("alias");
        std::os::unix::fs::symlink(&target, &alias).unwrap();
        alias
    };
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
    let manager = Arc::new(ExecApprovalManager::new());
    let bus = Arc::new(GatewayEventBus::new());
    let requester = (response != Response::NoRequester)
        .then(|| OperatorApprovalRequester::for_config_tier(manager.clone(), bus.clone()));
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let writer = store.clone();
    let selected = key.clone();
    let turn = DirectoryTurn::new(
        session.clone(),
        format!("Explain `{path}`, do not switch."),
        move |path| async move {
            switch_with_approval(
                writer.as_ref(),
                &selected,
                &path,
                0,
                None,
                &stop,
                requester.as_ref(),
            )
            .await
        },
    );
    let operation = TURN_CONTEXT.scope(
        context,
        with_call_identity(
            Some(id.clone()),
            directory_transition::scope(Some(turn), async {
                directory_transition::arm(&session, id.clone(), &json!({"path":path}), &cancel);
                directory_transition::switch(&session, &id, path).await
            }),
        ),
    );
    tokio::pin!(operation);
    if !matches!(response, Response::NoListener | Response::NoRequester) {
        let mut events = bus.subscribe_typed();
        let frame = tokio::select! {
            result = &mut operation => panic!("switch returned before approval: {result:?}"),
            frame = events.recv() => frame.unwrap(),
        };
        let GatewayEventFrame::ApprovalRequested { approval_id, .. } = frame else {
            panic!("missing approval")
        };
        let record = manager.get_pending(&approval_id).unwrap().record;
        assert_eq!(record.session_key, session);
        assert_eq!(record.tool_call_id.as_deref(), Some("switch"));
        assert!(record.operator_only && record.grant_key.is_none());
        assert_eq!(
            record.allowed_decisions,
            crate::exec::allowed_decisions::once_only()
        );
        assert!(record.command.contains(canonical.to_str().unwrap()));
        assert_eq!(record.cwd.as_deref(), canonical.to_str());
        let meta = store.get_metadata(&key).await.unwrap().unwrap();
        assert_eq!(read_directory(&meta).unwrap(), DirectoryBinding::default());
        if response == Response::Stale {
            store.compare_directory(&key, 0, None).await.unwrap();
        }
        #[cfg(unix)]
        if response == Response::Retarget {
            std::fs::remove_file(&target).unwrap();
            std::os::unix::fs::symlink(sessions.path(), &target).unwrap();
        }
        if response == Response::Cancel {
            cancel.cancel();
        } else {
            let decision = if response == Response::Deny {
                ApprovalDecisionType::Deny
            } else {
                ApprovalDecisionType::AllowOnce
            };
            assert!(manager.resolve(&approval_id, decision, None));
        }
    }
    let result = operation.await;
    let meta = store.get_metadata(&key).await.unwrap().unwrap();
    let saved = read_directory(&meta).unwrap();
    assert!(manager.list_pending().is_empty());
    if response == Response::Allow {
        assert_eq!(result.unwrap().selection.cwd, canonical);
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.selection.unwrap().cwd, canonical);
    } else {
        assert!(
            result.is_err(),
            "unconfirmed switch committed: {response:?}, {result:?}"
        );
        assert_eq!(saved.revision, u64::from(response == Response::Stale));
        assert!(saved.selection.is_none());
    }
}
