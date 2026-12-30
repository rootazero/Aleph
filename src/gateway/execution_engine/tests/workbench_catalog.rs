use super::*;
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
    let check = async {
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
            let run = async {
                let live = LiveUserTurn::bind(&request).unwrap();
                let grant = LiveUserTurn::grant(&request).unwrap();
                let check_tool = async {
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
                    if matches!(case, Case::Disconnect) {
                        origin.disconnected.cancel();
                        assert!(tool.call(command(list.clone())).await.is_err());
                        assert!(tool.call(command(create.clone())).await.is_err());
                        assert!(tool.call(command(answer.clone())).await.is_err());
                        return;
                    }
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
                            Some(owners.sessions.as_ref()),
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
                    check_answer_history(&owners.sessions, &request, stamp().await.unwrap()).await;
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
                    let old = owners.sessions.workbench_instance(&key).await.unwrap();
                    assert!(owners.sessions.delete_session(&key).await.unwrap().deleted);
                    owners.sessions.get_or_create(&key).await.unwrap();
                    assert_ne!(owners.sessions.workbench_instance(&key).await.unwrap(), old);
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
                };
                TURN_CONTEXT
                    .scope(context.clone(), USER_GRANT.scope(Some(grant), check_tool))
                    .await;
            };
            PANEL_SHELL_ORIGIN
                .scope(
                    Some(origin.clone()),
                    with_paired_shell_worker_fixture(&request, owners.clone(), message.scope(run)),
                )
                .await;
        }
    };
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
    store: &Arc<dyn crate::gateway::session_store::SessionStore>,
    request: &RunRequest,
    stamp: Value,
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
        crate::gateway::execution_engine::helpers::run_meta_event(
            &request.run_id,
            None,
            Some(stamp.clone()),
            4,
        ),
    ];
    for (index, record) in records.iter().enumerate() {
        log.append(key, start + index as u64, record, index as i64 + 1)
            .await
            .unwrap();
    }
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
    for params in [
        json!({"session_key":canonical}),
        json!({"session_key":canonical,"scrollback":{},"limit":1}),
    ] {
        let page = read(params.clone()).await.result.unwrap();
        assert_eq!(
            page["session_instance"],
            stamp["answer"]["session_instance"]
        );
        assert_eq!(page["messages"][0]["answer"], stamp["answer"]);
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
