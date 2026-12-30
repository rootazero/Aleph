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
        let negotiated = vec![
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
                        return;
                    }
                    assert_eq!(versions().await, json!([1, 2]));
                    if matches!(case, Case::Disconnect) {
                        origin.disconnected.cancel();
                        assert!(tool.call(command(list.clone())).await.is_err());
                        assert!(tool.call(command(create.clone())).await.is_err());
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
                    drop(live);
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
