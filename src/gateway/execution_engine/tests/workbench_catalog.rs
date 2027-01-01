use super::*;
use crate::gateway::{
    server::connection::dispatch::PanelShellOrigin, session_manager::SessionState,
    session_store::SessionStore,
};
use crate::session::service::{AnswerAuthority, AnswerGuard};
use crate::{
    builtin_tools::workbench::WorkbenchTool,
    capability::{
        ownership::OwnershipTree,
        projection_host::{set_projection_host, ProjectionHost},
    },
    gateway::{
        agent_instance::AgentRegistry,
        busy_queue::with_paired_shell_worker_fixture,
        caller_identity::with_verified_caller_identity,
        handlers::{agent::accept_chat_message, workbench::prepare_catalog_session},
        security::store::OWNER_USER_ID,
        server::connection::dispatch::{workbench_test_origin_with_features, PANEL_SHELL_ORIGIN},
    },
    tools::{
        turn_context::{carry_tool_invocation, TurnContext, TURN_CONTEXT, USER_GRANT},
        AlephTool,
    },
};
use aleph_protocol::system_hello::Feature;
use serde_json::{json, Value};

// Build each large future in its own frame so nested task-local scopes only move a
// pinned pointer on the default Windows test stack.
#[inline(never)]
fn boxed_scenario<F: std::future::Future<Output = ()>>(
    build: impl FnOnce() -> F,
) -> std::pin::Pin<Box<F>> {
    Box::pin(build())
}

#[tokio::test]
async fn workbench_catalog_requires_live_negotiated_root_across_tool_owner() {
    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let _events = crate::session::store::install_test_event_store();
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        Arc::new(OwnershipTree::new()),
    );
    host.mount_gateway_resources().unwrap();
    let permit = host.workbench.clone();
    set_projection_host(host);
    let bus = Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
    crate::gateway::event_emitter::team_fanout::set_team_event_bus(bus.clone());
    let temp = tempfile::tempdir().unwrap();
    let owners = panel_test_owners(&temp, Arc::new(AgentRegistry::new()));
    let user = OWNER_USER_ID.to_string();
    let check = boxed_scenario(|| async {
        let key = SessionKey::main("catalog-test");
        let session = owners.sessions.get_or_create(&key).await.unwrap();
        let mut request = gate_test_request(&key, &uuid::Uuid::new_v4().to_string());
        request
            .metadata
            .insert("catalog_version".into(), "2".into());
        let accepted = accept_chat_message(&request, &session, None, None).unwrap();
        let id = accepted.message_id().unwrap();

        let context = TurnContext {
            session_key: key.clone(),
            run_id: request.run_id.clone(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: Some("operator".into()),
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let tool = WorkbenchTool(Some(owners.sessions.clone()));
        let command = |value: Value| serde_json::from_value(value).unwrap();
        let list = json!({"action":"list","session":session.key,"include_catalog":true});
        let versions = || async {
            tool.call(command(list.clone())).await.unwrap()["catalog_versions"].clone()
        };
        let resource = json!({"session":session.key,"kind":"surface","id":"s"});
        let create = json!({
            "action":"create", "request_id":"new",
            "document":{"key":resource, "revision":"0", "body":{
                "kind":"surface", "catalog_version":2, "surface_kind":"dashboard",
                "layout":[{"id":"title"}], "components":[{"type":"text","id":"title","text":"Title"}],
                "inputs":{}, "references":[], "complete":false
            }}
        });
        let answer = json!({"action":"present_answer","block":{"catalog_version":2,"id":"a","fallback":"inline","complete":true,
            "layout":[{"id":"t"}],"components":[{"type":"text","id":"t","text":"answer"}],"inputs":{},"series":[]}});
        let negotiated = vec![
            Feature::LiveEvents,
            Feature::ChatTranscript,
            Feature::WorkspaceV1,
            Feature::WorkspaceCatalogV1,
            Feature::WorkspaceCatalogV2,
        ];
        enum Case {
            Legacy,
            Retry,
            Disconnect,
            Recreate,
            RecreateBeforeBind,
        }
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
            async {
                let draft = crate::gateway::router::DesktopChat::new("main").unwrap();
                let first = gate_test_request(draft.key(), "first");
                let origin = workbench_test_origin_with_features("first", negotiated.clone()).await;
                assert!(owners
                    .sessions
                    .workbench_instance(&first.session_key)
                    .await
                    .is_err());
                let (published, witness) = PANEL_SHELL_ORIGIN
                    .scope(
                        Some(origin),
                        prepare_catalog_session(owners.sessions.as_ref(), &first, None, async {
                            assert!(permit.try_lock().is_err());
                            owners.sessions.create_desktop_chat(draft).await
                        }),
                    )
                    .await
                    .unwrap();
                assert!(permit.try_lock().is_ok());
                assert_eq!(published, first.session_key);
                assert!(witness.is_some());
            },
        )
        .await;
        for (features, case) in [
            (vec![], Case::Legacy),
            (negotiated.clone(), Case::Retry),
            (negotiated.clone(), Case::Disconnect),
            (negotiated.clone(), Case::Recreate),
            (negotiated, Case::RecreateBeforeBind),
        ] {
            let origin = workbench_test_origin_with_features("catalog", features).await;
            let retry = matches!(case, Case::Retry).then_some(id.as_str());
            let (metadata, witness) = PANEL_SHELL_ORIGIN
                .scope(
                    Some(origin.clone()),
                    prepare_catalog_session(owners.sessions.as_ref(), &request, retry, async {
                        assert_eq!(
                            permit.try_lock().is_ok(),
                            matches!(case, Case::Legacy | Case::Retry)
                        );
                        owners.sessions.get_or_create(&key).await
                    }),
                )
                .await
                .unwrap();
            assert!(permit.try_lock().is_ok());
            assert_eq!(
                witness.is_none(),
                matches!(case, Case::Legacy | Case::Retry)
            );
            let message = accept_chat_message(&request, &metadata, retry, None).unwrap();
            if matches!(case, Case::RecreateBeforeBind) {
                let old = owners.sessions.workbench_instance(&key).await.unwrap();
                assert!(owners.sessions.delete_session(&key).await.unwrap().deleted);
                owners.sessions.get_or_create(&key).await.unwrap();
                assert_ne!(owners.sessions.workbench_instance(&key).await.unwrap(), old);
            }
            let message = message.bind_workbench_catalog(witness);
            let run = boxed_scenario(|| async {
                let live = LiveUserTurn::bind(&request).unwrap();
                let grant = LiveUserTurn::grant(&request).unwrap();
                let check_tool = boxed_scenario(|| async {
                    if matches!(case, Case::RecreateBeforeBind) {
                        assert!(tool.call(command(list.clone())).await.is_err());
                        assert!(tool.call(command(create.clone())).await.is_err());
                        assert!(tool.call(command(answer.clone())).await.is_err());
                        return;
                    }
                    assert_eq!(
                        tool.call(command(json!({"action":"list","session":session.key})))
                            .await
                            .unwrap(),
                        json!([])
                    );
                    if matches!(case, Case::Legacy | Case::Retry) {
                        assert_eq!(versions().await, json!([1]));
                        assert!(tool.call(command(create.clone())).await.is_err());
                        assert!(tool.call(command(answer.clone())).await.is_err());
                        return;
                    }
                    assert_eq!(versions().await, json!([1, 2]));
                    for other in [
                        TurnContext {
                            unattended: true,
                            ..context.clone()
                        },
                        TurnContext {
                            side_question: true,
                            ..context.clone()
                        },
                        TurnContext {
                            run_id: "other".into(),
                            ..context.clone()
                        },
                    ] {
                        assert!(TURN_CONTEXT
                            .scope(other.clone(), tool.call(command(answer.clone())))
                            .await
                            .is_err());
                        assert_eq!(TURN_CONTEXT.scope(other, versions()).await, json!([1]));
                    }
                    let other = TurnContext {
                        session_key: SessionKey::main("other"),
                        ..context.clone()
                    };
                    assert!(TURN_CONTEXT
                        .scope(other, tool.call(command(list.clone())))
                        .await
                        .is_err());
                    assert_eq!(USER_GRANT.scope(None, versions()).await, json!([1]));
                    let instance = owners.sessions.workbench_instance(&key).await.unwrap();
                    let mut events = bus.subscribe();
                    let mut partial = answer.clone();
                    partial["block"]["complete"] = json!(false);
                    if matches!(case, Case::Recreate) {
                        let publish = tool.call(command(partial.clone()));
                        assert!(
                            stop_during_busy(&origin, owners.sessions.as_ref(), &key, publish)
                                .await
                                .is_err()
                        );
                        assert!(events.try_recv().is_err());
                        owners
                            .sessions
                            .set_state(&key, SessionState::Running)
                            .await
                            .unwrap();
                    }
                    // Both calls capture revision zero before waiting for this permit.
                    let blocked = permit.lock().await;
                    let mut first = tool.call(command(partial.clone()));
                    let mut racing = tool.call(command(answer.clone()));
                    assert!(futures::poll!(&mut first).is_pending());
                    assert!(futures::poll!(&mut racing).is_pending());
                    drop(blocked);
                    assert_eq!(first.await.unwrap(), json!({"revision":"1"}));
                    assert!(racing.await.is_err());
                    assert!(live
                        .final_answer(&request, OWNER_USER_ID, &instance)
                        .unwrap()
                        .is_none());
                    let stamp = || {
                        crate::gateway::handlers::workbench::answer_stamp(
                            Some(&owners.sessions),
                            &request,
                            Some(&live),
                        )
                    };
                    assert!(stamp().await.is_none());
                    for _ in 0..2 {
                        assert_eq!(
                            tool.call(command(answer.clone())).await.unwrap(),
                            json!({"revision":"2"})
                        );
                    }
                    for revision in ["1", "2"] {
                        let frame: Value =
                            serde_json::from_str(&events.try_recv().unwrap()).unwrap();
                        assert_eq!(frame["topic"], "stream.chat_answer");
                        assert_eq!(frame["data"]["answer"]["revision"], revision);
                        assert_eq!(frame["data"]["answer"]["run_id"], request.run_id);
                    }
                    assert!(events.try_recv().is_err());
                    assert!(tool.call(command(partial)).await.is_err());
                    assert!(live.final_answer(&request, "other", &instance).is_err());
                    assert!(live.final_answer(&request, OWNER_USER_ID, "other").is_err());
                    assert!(
                        live.final_answer(&request, OWNER_USER_ID, &instance)
                            .unwrap()
                            .unwrap()
                            .block
                            .complete
                    );
                    if matches!(case, Case::Disconnect) {
                        let candidate = stamp().await.unwrap();
                        queued_meta(&request, stamp().await.unwrap(), false, async {
                            let blocked = origin.block_answer_connection().await;
                            let mut guard = candidate.authority.try_guard();
                            assert!(futures::poll!(&mut guard).is_pending());
                            origin.disconnected.cancel();
                            drop(blocked);
                            assert!(guard.await.is_none());
                        })
                        .await;
                        assert!(tool.call(command(list.clone())).await.is_err());
                        assert!(tool.call(command(create.clone())).await.is_err());
                        assert!(tool.call(command(answer.clone())).await.is_err());
                        return;
                    }
                    let blocked = origin.block_answer_connection().await;
                    let mut pending = Box::pin(stamp());
                    assert!(futures::poll!(&mut pending).is_pending());
                    drop(blocked);
                    let candidate = pending.await.expect("busy connection recovered");
                    queued_meta(&request, candidate, true, async {}).await;
                    for action in [FinalBusy::Recover, FinalBusy::Persistent, FinalBusy::Stop] {
                        let mut candidate = stamp().await.unwrap();
                        candidate.authority = Box::new(BusyAtFinalGuard {
                            inner: candidate.authority,
                            origin: origin.clone(),
                            store: owners.sessions.clone(),
                            key: key.clone(),
                            action,
                        });
                        queued_meta(
                            &request,
                            candidate,
                            matches!(action, FinalBusy::Recover),
                            async {},
                        )
                        .await;
                        if matches!(action, FinalBusy::Stop) {
                            assert!(stamp().await.is_none());
                            owners
                                .sessions
                                .set_state(&key, SessionState::Running)
                                .await
                                .unwrap();
                        }
                    }
                    let candidate = stamp().await.unwrap();
                    let blocked = origin.block_answer_connection().await;
                    queued_meta(&request, candidate, false, async {}).await;
                    drop(blocked);
                    let busy = permit.lock().await;
                    let under_read = stamp().await.expect("ordinary reads admit answers");
                    queued_meta(&request, under_read, true, async {}).await;
                    drop(busy);
                    let before_delete = stamp().await.unwrap();
                    let committing = before_delete
                        .authority
                        .try_enter(&request.session_key, &request.run_id)
                        .await
                        .unwrap();
                    let mut deleting =
                        Box::pin(crate::gateway::handlers::workbench::SessionDeletion::enter(
                            &request.session_key,
                        ));
                    assert!(futures::poll!(&mut deleting).is_pending());
                    drop(committing);
                    let deletion = deleting.await;
                    assert!(stamp().await.is_none());
                    queued_meta(&request, before_delete, false, async {}).await;
                    drop(deletion);
                    check_answer_history(
                        &origin,
                        &owners.sessions,
                        &request,
                        stamp().await.unwrap(),
                    )
                    .await;
                    assert!(
                        events.try_recv().is_err(),
                        "history must not replay a live answer"
                    );
                    let owned = tool.clone();
                    let args = command(create.clone());
                    tokio::spawn(carry_tool_invocation(async move { owned.call(args).await }))
                        .await
                        .unwrap()
                        .unwrap();
                    let sheet = json!({"session":session.key,"kind":"sheet","id":"sheet"});
                    let create_sheet = json!({
                        "action":"create", "request_id":"sheet",
                        "document":{"key":sheet,"revision":"0","body":{
                            "kind":"sheet", "rows":["r"], "columns":["c"], "cells":{}
                        }}
                    });
                    tool.call(command(create_sheet)).await.unwrap();
                    let denied = json!({"action":"apply","edit":{
                        "key":resource, "base_revision":"1", "request_id":"ungranted",
                        "ops":[{"op":"append_components",
                            "components":[{"type":"embed","id":"grid","reference":"r","role":"grid"}],
                            "layout":[{"id":"grid"}],
                            "references":[{"id":"r","key":sheet,"revision":"1"}]
                        }]
                    }});
                    assert!(tool.call(command(denied)).await.is_err());
                    let append = json!({"action":"apply","edit":{
                        "key":resource,"base_revision":"1","request_id":"append",
                        "ops":[{"op":"append_components",
                            "components":[{"type":"text","id":"body","text":"Body"}],
                            "layout":[{"id":"body"}]
                        },{"op":"finish_surface"}]
                    }});
                    tool.call(command(append)).await.unwrap();
                    let get = json!({"action":"get","key":resource});
                    let saved = tool.call(command(get.clone())).await.unwrap();
                    assert_eq!(saved["body"]["complete"], true);
                    assert_eq!(saved["body"]["layout"][1]["id"], "body");
                    queued_meta(&request, stamp().await.unwrap(), false, async {
                        let old = owners.sessions.workbench_instance(&key).await.unwrap();
                        assert!(owners.sessions.delete_session(&key).await.unwrap().deleted);
                        owners.sessions.get_or_create(&key).await.unwrap();
                        assert_ne!(owners.sessions.workbench_instance(&key).await.unwrap(), old);
                    })
                    .await;
                    assert!(tool.call(command(list.clone())).await.is_err());
                    assert!(tool.call(command(get)).await.is_err());
                    assert!(tool.call(command(answer.clone())).await.is_err());
                    assert!(
                        stamp().await.is_none(),
                        "the recreated session cannot receive the old answer"
                    );
                    drop(live);
                    assert!(tool.call(command(answer.clone())).await.is_err());
                    assert_eq!(versions().await, json!([1]));
                });
                TURN_CONTEXT
                    .scope(context.clone(), USER_GRANT.scope(Some(grant), check_tool))
                    .await;
            });
            PANEL_SHELL_ORIGIN
                .scope(
                    Some(origin.clone()),
                    with_paired_shell_worker_fixture(&request, owners.clone(), message.scope(run)),
                )
                .await;
        }
    });
    with_verified_caller_identity(
        Some("operator".into()),
        Some(user.clone()),
        false,
        None,
        Some(user),
        check,
    )
    .await;
}

async fn check_answer_history(
    origin: &PanelShellOrigin,
    store: &Arc<dyn crate::gateway::session_store::SessionStore>,
    request: &RunRequest,
    stamp: crate::session::service::AnswerStamp,
) {
    use crate::gateway::{
        handlers::chat::handle_history, protocol::JsonRpcRequest,
        session_store::types::MessageRecord,
    };
    use crate::session::{events::SessionEvent, store::SessionEventStore};
    let log = crate::session::store::install_test_event_store();
    let key = &request.session_key;
    let canonical = key.to_key_string();
    let start = log.load_head_seq(key).await.unwrap() + 1;
    let event = |v| serde_json::from_value::<SessionEvent>(v).unwrap();
    let records = [
        event(json!({"type":"run_started","run_id":request.run_id,"at":1})),
        event(
            json!({"type":"assistant_message","turn_id":uuid::Uuid::new_v4(),"content":{"text":"inline"},"at":2}),
        ),
        event(json!({"type":"run_finished","run_id":request.run_id,"outcome":"completed","at":3})),
    ];
    for (index, record) in records.iter().enumerate() {
        log.append(key, start + index as u64, record, index as i64 + 1)
            .await
            .unwrap();
    }
    let svc = crate::session::InProcessActorSessionService::new(log.clone());
    let expected = stamp.value.clone();
    crate::gateway::execution_engine::helpers::stamp_run_meta(
        Some(&svc),
        key,
        &request.run_id,
        None,
        Some(stamp),
    )
    .await;
    assert_eq!(log.load_head_seq(key).await.unwrap(), start + 3);
    store
        .append_message(
            key,
            MessageRecord {
                id: crate::session::projection::row_id(&canonical, start + 1),
                role: "assistant".into(),
                content: "inline".into(),
                timestamp: 1_700_000_000,
                metadata: None,
                input_tokens: 0,
                output_tokens: 0,
                tool_call_id: None,
                tool_name: None,
            },
        )
        .await
        .unwrap();
    store
        .stamp_and_bill_in_range(
            key,
            start,
            start + 3,
            &json!({"run_id":request.run_id}),
            None,
        )
        .await
        .unwrap();
    let read = |params| {
        handle_history(
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: "chat.history".into(),
                params: Some(params),
                id: Some(json!(1)),
            },
            store.clone(),
            None,
        )
    };
    let stopped = stop_during_busy(
        origin,
        store.as_ref(),
        key,
        read(json!({"session_key":canonical})),
    )
    .await
    .result
    .unwrap();
    assert!(stopped.get("session_instance").is_none());
    assert!(stopped["messages"][0].get("answer").is_none());
    assert_eq!(stopped["messages"][0]["content"], "inline");
    store.set_state(key, SessionState::Running).await.unwrap();
    for params in [
        json!({"session_key":canonical}),
        json!({"session_key":canonical,"scrollback":{},"limit":1}),
    ] {
        let page = read(params.clone()).await.result.unwrap();
        assert_eq!(
            page["session_instance"],
            expected["answer"]["session_instance"]
        );
        assert_eq!(page["messages"][0]["answer"], expected["answer"]);
        let legacy = PANEL_SHELL_ORIGIN
            .scope(None, read(params))
            .await
            .result
            .unwrap();
        assert!(legacy.get("session_instance").is_none());
        assert!(legacy["messages"][0].get("answer").is_none());
        assert_eq!(legacy["messages"][0]["content"], "inline");
    }
}

// Poll through any metadata I/O and freeze the operation at its first Busy delay.
async fn stop_during_busy<T>(
    origin: &PanelShellOrigin,
    store: &dyn SessionStore,
    key: &SessionKey,
    operation: impl std::future::Future<Output = T>,
) -> T {
    use crate::gateway::handlers::workbench::ANSWER_BUSY;
    let blocked = origin.block_answer_connection().await;
    let busy = Arc::new(tokio::sync::Notify::new());
    let mut pending = Box::pin(ANSWER_BUSY.scope(busy.clone(), operation));
    tokio::select! {
        biased;
        _ = busy.notified() => {},
        _ = &mut pending => panic!("operation completed before Busy"),
    }
    store.set_state(key, SessionState::Stopped).await.unwrap();
    drop(blocked);
    pending.await
}

#[derive(Clone, Copy)]
enum FinalBusy {
    Recover,
    Persistent,
    Stop,
}

struct BusyAtFinalGuard {
    inner: Box<dyn AnswerAuthority>,
    origin: PanelShellOrigin,
    store: Arc<dyn SessionStore>,
    key: SessionKey,
    action: FinalBusy,
}

#[async_trait::async_trait]
impl AnswerAuthority for BusyAtFinalGuard {
    async fn try_enter(
        &self,
        key: &SessionKey,
        run_id: &str,
    ) -> Option<tokio::sync::OwnedRwLockReadGuard<()>> {
        Some(
            self.inner
                .try_enter(key, run_id)
                .await
                .expect("uncontended entry"),
        )
    }

    async fn try_guard(&self) -> Option<Box<dyn AnswerGuard + '_>> {
        let mut guard = self.inner.try_guard();
        if matches!(self.action, FinalBusy::Stop) {
            return stop_during_busy(&self.origin, self.store.as_ref(), &self.key, guard).await;
        }
        let blocked = self.origin.block_answer_connection().await;
        assert!(futures::poll!(&mut guard).is_pending());
        if matches!(self.action, FinalBusy::Recover) {
            drop(blocked);
            return guard.await;
        }
        tokio::time::timeout(std::time::Duration::from_millis(500), guard)
            .await
            .expect("bounded final authority retry")
    }
}

async fn queued_meta(
    request: &RunRequest,
    stamp: crate::session::service::AnswerStamp,
    expect_answer: bool,
    change: impl std::future::Future<Output = ()>,
) {
    use crate::gateway::execution_engine::helpers::{stamp_run_meta, RunContextOccupancy};
    use crate::session::{events::SessionEvent, service::SessionService, store::SessionEventStore};
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    crate::session::store::migrate_add_session_events(&conn).unwrap();
    let log = Arc::new(crate::session::store::SqliteEventStore::new(conn));
    let svc = crate::session::InProcessActorSessionService::new(log.clone());
    let key = &request.session_key;
    svc.attach(key.clone()).await.unwrap();
    let mut rx = svc.subscribe(key).await.unwrap();
    let mut forged =
        crate::gateway::execution_engine::helpers::run_meta_event(&request.run_id, None, 4);
    if let SessionEvent::AssistantRunMeta { answer, .. } = &mut forged {
        *answer = Some(stamp.value.clone());
    }
    assert!(svc.emit_event(key, forged).await.is_err());
    let blocked = log.block_answer_commit().await;
    let occupancy = RunContextOccupancy {
        context_tokens: 11,
        context_window: 128,
        total_tokens: 19,
        cost_usd: Some(0.25),
        cost_coverage: None,
        model: None,
        model_provider: None,
    };
    // Cancel the caller after enqueue. Only the actor owns the pending write.
    {
        let mut send = Box::pin(stamp_run_meta(
            Some(&svc),
            key,
            &request.run_id,
            Some(occupancy),
            Some(stamp),
        ));
        assert!(futures::poll!(&mut send).is_pending());
    }
    change.await;
    drop(blocked);
    let record = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let rows = log.load_events_range(key, None, None).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(json!(record.event), json!(rows[0].event));
    let SessionEvent::AssistantRunMeta {
        answer,
        run_id,
        cost_usd,
        total_tokens,
        ..
    } = &rows[0].event
    else {
        panic!()
    };
    assert_eq!(run_id, &request.run_id);
    assert_eq!((*cost_usd, *total_tokens), (Some(0.25), Some(19)));
    assert_eq!(answer.is_some(), expect_answer);
}

#[tokio::test]
async fn workbench_application_publish_requires_the_negotiated_live_turn() {
    use crate::gateway::handlers::workbench::{agent, publication};
    use crate::workbench::{Command, WorkbenchError};
    use aleph_protocol::workbench::{
        application::SnapshotRef, ResourceKey, ResourceKind, Revision,
    };

    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        Arc::new(OwnershipTree::new()),
    );
    host.mount_gateway_resources().unwrap();
    let permit = host.workbench.clone();
    set_projection_host(host);
    let bus = Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
    crate::gateway::event_emitter::team_fanout::set_team_event_bus(bus.clone());
    let temp = tempfile::tempdir().unwrap();
    let owners = panel_test_owners(&temp, Arc::new(AgentRegistry::new()));
    let key = SessionKey::main("app-publish");
    let session = key.to_key_string();
    let check = boxed_scenario(|| async {
        for negotiated in [false, true] {
            let mut features = vec![
                Feature::LiveEvents,
                Feature::WorkspaceV1,
                Feature::WorkspaceCatalogV1,
                Feature::WorkspaceCatalogV2,
            ];
            if negotiated {
                features.push(Feature::WorkspaceAppsV1);
            }
            let origin = workbench_test_origin_with_features("apps", features).await;
            let request = gate_test_request(&key, &uuid::Uuid::new_v4().to_string());
            let (meta, witness) = PANEL_SHELL_ORIGIN
                .scope(
                    Some(origin.clone()),
                    prepare_catalog_session(
                        owners.sessions.as_ref(),
                        &request,
                        None,
                        owners.sessions.get_or_create(&key),
                    ),
                )
                .await
                .unwrap();
            let message = accept_chat_message(&request, &meta, None, None)
                .unwrap()
                .bind_workbench_catalog(witness);
            let context = TurnContext {
                session_key: key.clone(),
                run_id: request.run_id.clone(),
                channel_id: String::new(),
                conversation_id: String::new(),
                caller_role: Some("operator".into()),
                channel_tool_permissions: None,
                unattended: false,
                plan_gate: None,
                side_question: false,
                telecom_authority: None,
            };
            let run = boxed_scenario(|| async {
                let live = LiveUserTurn::bind(&request).unwrap();
                let grant = LiveUserTurn::grant(&request).unwrap();
                let calls = boxed_scenario(|| async {
                    let publish = || agent(owners.sessions.clone(), publication(&session));
                    let mut events = bus.subscribe();
                    if !negotiated {
                        assert!(matches!(publish().await, Err(WorkbenchError::Denied)));
                        assert!(events.try_recv().is_err());
                        return;
                    }
                    assert!(USER_GRANT.scope(None, publish()).await.is_err());
                    let mut forged = publication(&session);
                    let Command::PublishApplication { bundle, .. } = &mut forged else {
                        unreachable!()
                    };
                    bundle.sources.push(SnapshotRef {
                        key: ResourceKey {
                            session: session.clone(),
                            kind: ResourceKind::Simulation,
                            id: "market".into(),
                        },
                        revision: Revision(1),
                        fields: vec!["bars.close".into()],
                    });
                    assert!(matches!(
                        agent(owners.sessions.clone(), forged).await,
                        Err(WorkbenchError::Denied)
                    ));
                    assert!(events.try_recv().is_err());
                    let instance = owners.sessions.workbench_instance(&key).await.unwrap();
                    let receipt = publish().await.unwrap();
                    assert_eq!(receipt["revision"], "1");
                    assert_eq!(receipt["session_instance"], instance);
                    assert_eq!(publish().await.unwrap(), receipt);
                    let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
                    assert_eq!(event["topic"], "workbench.changed");
                    assert_eq!(
                        event["data"],
                        json!({"kind":"application","session_key":session,"session_instance":instance})
                    );
                    let blocked = permit.lock().await;
                    let mut late = Box::pin(publish());
                    assert!(futures::poll!(&mut late).is_pending());
                    drop(live);
                    drop(blocked);
                    assert!(matches!(late.await, Err(WorkbenchError::Denied)));
                    assert!(events.try_recv().is_err());
                });
                TURN_CONTEXT
                    .scope(context, USER_GRANT.scope(Some(grant), calls))
                    .await;
            });
            PANEL_SHELL_ORIGIN
                .scope(
                    Some(origin),
                    with_paired_shell_worker_fixture(&request, owners.clone(), message.scope(run)),
                )
                .await;
        }
    });
    let user = OWNER_USER_ID.to_owned();
    with_verified_caller_identity(
        Some("operator".into()),
        Some(user.clone()),
        false,
        None,
        Some(user),
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
            check,
        ),
    )
    .await;
}
