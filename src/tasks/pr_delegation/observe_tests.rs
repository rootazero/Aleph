use super::{
    domain::DelegationError as Error,
    identity::{Action, Authority, Permit},
    identity_tests::{as_owner, connect, publish, Fixture},
    observe::Observer,
    transition::{Attempt, AttemptState, Change, Command, Outcome},
};
use crate::{
    capability::{ownership::OwnershipTree, zahir_facade::ZahirFacade},
    mcp::manager::{
        test_support::{BindingFixture, ManagerFixture},
        McpManagerConfig,
    },
    session::{
        in_process::InProcessActorSessionService,
        store::{migrate_add_session_events, SqliteEventStore},
    },
    tools::{
        handlers::registration::register_mcp_binding_tools,
        registration_scope::ToolRegistrationScope, registry::ToolHandlerRegistry,
        scoped::McpReadScope,
    },
};
use aleph_mcp_provider_ipc::{
    CallbackRequest, CoreFrame, Diagnosis, Request, Response, ToolDiagnostic, WireFailure,
};
use aleph_protocol::pr_delegation::{OperationId, Reason};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicI64, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

struct Read {
    fixture: Fixture,
    manager: ManagerFixture,
    authority: Authority,
    live: BindingFixture,
    observer: Observer,
    scope: McpReadScope,
    _mount: ToolRegistrationScope,
    clock: Arc<AtomicI64>,
    events: rusqlite::Connection,
    attempt: Attempt,
}

impl Read {
    async fn new() -> Self {
        let fixture = Fixture::new().await;
        let manager = ManagerFixture::from_config(fixture.config.clone());
        let authority = fixture.authority(&manager).await.unwrap();
        let live = connect(&manager);
        Self::admit(fixture, manager, authority, live).await
    }

    async fn admit(
        fixture: Fixture,
        manager: ManagerFixture,
        authority: Authority,
        live: BindingFixture,
    ) -> Self {
        let row = fixture.confirm(&authority).await;
        let Outcome::Attempt(attempt) = fixture
            .store
            .apply(Change::ClaimRead(row.due()), 0)
            .unwrap()
        else {
            panic!()
        };
        let (observer, scope, mount, clock, events) = mounted(&fixture, &live).await;
        Self {
            fixture,
            manager,
            authority,
            live,
            observer,
            scope,
            _mount: mount,
            clock,
            events,
            attempt,
        }
    }

    async fn permit(&self) -> Permit {
        let row = self.fixture.store.get(&self.attempt.delegation_id).unwrap();
        self.authority.authorize(&row, Action::Read).await.unwrap()
    }

    fn journal(&self) -> String {
        self.events
            .query_row(
                "SELECT coalesce(group_concat(payload_json), '') FROM session_events",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    async fn reply(
        &mut self,
        response: Result<Response, WireFailure>,
    ) -> super::domain::Result<super::domain::Snapshot> {
        let permit = self.permit().await;
        let read = self.observer.read(&self.attempt, permit);
        fn require_send<T: Send>(_: &T) {}
        require_send(&read);
        let serve = async {
            let Some(CoreFrame::Request {
                id,
                request:
                    Request::CallTool {
                        key,
                        name,
                        arguments,
                    },
            }) = self.live.outgoing.recv().await
            else {
                panic!()
            };
            assert_eq!(&key, self.live.binding.key());
            assert_eq!(arguments, json!({"repository":"example/app", "pr":412}));
            let calls = [(
                name.strip_prefix("checks:").unwrap(),
                arguments["repository"].as_str().unwrap(),
                arguments["pr"].as_u64().unwrap(),
            )];
            assert_eq!(calls, [("pr_checks", "example/app", 412)]);
            let current = self
                .fixture
                .store
                .clone()
                .attempts(&self.attempt.delegation_id)
                .unwrap();
            assert_eq!(current[0].state, AttemptState::Dispatched);
            assert_eq!(current[0].id, self.attempt.id);
            drop(self.live.hold_dispatch().await);
            self.live.session().reply_for_test(id, response);
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(read, serve) })
                .await
                .unwrap();
        assert!(self.live.outgoing.try_recv().is_err());
        result
    }
}

pub(super) async fn mounted(
    fixture: &Fixture,
    live: &BindingFixture,
) -> (
    Observer,
    McpReadScope,
    ToolRegistrationScope,
    Arc<AtomicI64>,
    rusqlite::Connection,
) {
    let path = fixture.manifest.root.join("journal.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    migrate_add_session_events(&conn).unwrap();
    let sessions = Arc::new(InProcessActorSessionService::new(Arc::new(
        SqliteEventStore::new(conn),
    )));
    let clock = Arc::new(AtomicI64::new(1));
    let now = clock.clone();
    let registry = Arc::new(ToolHandlerRegistry::new());
    let mut mount = ToolRegistrationScope::new("mcp:server:checks");
    let installed = register_mcp_binding_tools(
        &registry,
        None,
        live.binding.clone(),
        "checks",
        &live.binding.list_tools(),
        None,
        &mut mount,
    )
    .await;
    assert_eq!(installed, ["checks__pr_checks"]);
    let facade = ZahirFacade::new(registry.as_ref().clone(), Arc::new(OwnershipTree::new()));
    let mut config = crate::Config::default();
    config.policies.tool_permissions.overrides.insert(
        installed[0].clone(),
        crate::extension::PermissionAction::Allow,
    );
    let scope = McpReadScope {
        hooks: Some(Arc::new(crate::extension::hooks::HookRegistry::new(
            crate::extension::hooks::HookExecutor::empty(),
        ))),
        registry,
        facade,
        config: Arc::new(tokio::sync::RwLock::new(config)),
    };
    let observer = Observer::new(sessions, scope.clone(), move || now.load(Ordering::SeqCst));
    let events = rusqlite::Connection::open(path).unwrap();
    (observer, scope, mount, clock, events)
}

pub(super) fn report() -> Value {
    json!({"account":"A", "repository":"example/app", "pr":412, "head":"h2", "run":"r2", "status":"failed", "failed_step":"unit-test"})
}

pub(super) fn text(value: Value) -> Result<Response, WireFailure> {
    Ok(Response::CallTool {
        content: json!({"content":[{"type":"text","text":value.to_string()}]}),
    })
}

#[tokio::test]
async fn one_exact_read() {
    let mut r = Read::new().await;
    let snapshot = r.reply(text(report())).await.unwrap();
    assert!(snapshot.matches(&r.fixture.grant));
    assert_eq!((snapshot.head(), snapshot.run()), ("h2", "r2"));
    let journal = r.journal();
    assert!(journal.contains("checks__pr_checks") && journal.contains(&r.attempt.id.0));
    assert!(journal.to_lowercase().contains("succeeded"));
    assert!(!journal.contains("example/app") && !journal.contains("unit-test"));
    let permit = r.permit().await;
    assert!(r.observer.read(&r.attempt, permit).await.is_err());
    assert!(r.live.outgoing.try_recv().is_err());
}

#[tokio::test]
async fn unknown_hook_policy_denies_background_dispatch() {
    let mut r = Read::new().await;
    r.scope.hooks = None;
    let permit = r.permit().await;
    let (binding, revision, _) = permit.read_target().unwrap();
    let entry = r
        .scope
        .capture(binding, revision, "checks:pr_checks", "checks__pr_checks")
        .unwrap();
    let result = permit
        .with_read_entry(entry)
        .dispatch(&r.attempt, || 1, |_, _| ())
        .await;
    assert_eq!(result, Err(Error::ScopeMismatch));
    r.assert_not_submitted();
}

#[tokio::test]
async fn tool_hooks_published_after_capture_block_background_dispatch() {
    use crate::extension::hooks::load_registered_user_hooks;
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join(".aleph");
    std::fs::create_dir(&path).unwrap();
    let r = Read::new().await;
    let hooks = r.scope.hooks.as_ref().unwrap();
    for event in [
        "before_tool_call",
        "after_tool_call",
        "after_tool_call_failure",
        "tool_result_persist",
        "permission_denied",
    ] {
        let permit = r.observer.prepare(r.permit().await).unwrap();
        let config =
            json!({"hooks":{(event):[{"hooks":[{"type":"command", "command":"echo denied"}]}]}});
        std::fs::write(path.join("hooks.json"), config.to_string()).unwrap();
        let inputs = load_registered_user_hooks(Some(project.path()), &[]);
        hooks
            .publish_transition(hooks.begin_transition(), vec![], inputs)
            .await
            .unwrap();
        assert!(
            hooks
                .read()
                .await
                .has_hooks_for(serde_json::from_value(json!(event)).unwrap()),
            "{event}"
        );
        let result = permit.dispatch(&r.attempt, || 1, |_, _| ()).await;
        assert_eq!(result, Err(Error::ScopeMismatch), "{event}");
        r.assert_not_submitted();
        hooks
            .publish_transition(hooks.begin_transition(), vec![], vec![])
            .await
            .unwrap();
    }
    let permit = r.observer.prepare(r.permit().await).unwrap();
    permit.dispatch(&r.attempt, || 1, |_, _| ()).await.unwrap();
}

#[tokio::test]
async fn revoked_at_handoff() {
    for change in [
        "revoke",
        "catalog",
        "replace",
        "unmount",
        "ask",
        "deny",
        "switch",
        "switch-remove",
    ] {
        let mut r = Read::new().await;
        let permit = r.permit().await;
        let gate = r.live.hold_dispatch().await;
        let mutate = async {
            while !r.journal().contains(&r.attempt.id.0) {
                tokio::task::yield_now().await;
            }
            match change {
                "switch" | "switch-remove" => {
                    let chat = &r.fixture.chat;
                    as_owner(chat.service().switch_agent(
                        aleph_protocol::chat_handoff::SwitchAgent {
                            session_key: chat.key.to_key_string(),
                            agent_id: "main".into(),
                            expected_revision: 1,
                            request_id: "switch-at-dispatch".into(),
                        },
                    ))
                    .await
                    .unwrap();
                    if change == "switch-remove" {
                        chat.agents.remove("second").await.unwrap();
                    }
                }
                "unmount" => {
                    r.scope.registry.unregister("checks__pr_checks").unwrap();
                }
                "ask" | "deny" => {
                    use crate::extension::PermissionAction;
                    let policy = if change == "ask" {
                        PermissionAction::Ask
                    } else {
                        PermissionAction::Deny
                    };
                    r.scope
                        .config
                        .write()
                        .await
                        .policies
                        .tool_permissions
                        .overrides
                        .insert("checks__pr_checks".into(), policy);
                }
                "catalog" => publish(&r.live, 2, "pr_checks"),
                "replace" => publish(&r.live, 2, "other"),
                _ => {
                    r.fixture
                        .store
                        .apply(
                            Change::Control {
                                principal: "alice".into(),
                                op: OperationId("stop".into()),
                                id: r.attempt.delegation_id.clone(),
                                version: r.attempt.control_version,
                                command: Command::Revoke,
                            },
                            1,
                        )
                        .unwrap();
                }
            }
            drop(gate);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(r.observer.read(&r.attempt, permit), mutate)
        })
        .await
        .unwrap();
        let expected = match change {
            "catalog" | "unmount" => Error::Unavailable,
            "revoke" => Error::Conflict,
            "switch" => Error::BindingChanged,
            _ => Error::ScopeMismatch,
        };
        assert_eq!(result.unwrap_err(), expected, "{change}");
        if matches!(change, "revoke" | "catalog" | "unmount") {
            assert!(
                r.journal().contains("\"settlement\":\"failed\""),
                "{change}"
            );
        } else if matches!(change, "ask" | "deny" | "switch" | "switch-remove") {
            assert!(
                r.journal().contains("authorization_refused_before_entry"),
                "{change}"
            );
        }
        assert!(r.live.outgoing.try_recv().is_err());
        assert_eq!(
            r.fixture.store.attempts(&r.attempt.delegation_id).unwrap()[0].dispatched_at,
            None
        );
    }
}

#[tokio::test]
async fn no_sampling_or_fallback() {
    let mut f = Fixture::new().await;
    f.config
        .upsert_server(McpManagerConfig::stdio("other", "other", "fixture"));
    let manager = ManagerFixture::from_config(f.config.clone());
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    manager
        .handle
        .set_sampling_callback(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            async { Err(crate::error::AlephError::other("fixture")) }
        })
        .await
        .unwrap();
    let authority = f.authority(&manager).await.unwrap();
    let mut other = manager.connect("other", Duration::from_secs(3));
    publish(&other, 1, "pr_checks");
    let sample = || serde_json::from_value(json!({"messages":[]})).unwrap();
    manager
        .callback(&mut other, CallbackRequest::Sampling { request: sample() })
        .await;
    assert_eq!(count.swap(0, Ordering::SeqCst), 1);
    for _ in 0..2 {
        let mut live = connect(&manager);
        assert!(!manager.sampling_enabled("checks"));
        manager
            .callback(&mut live, CallbackRequest::Sampling { request: sample() })
            .await;
        manager
            .callback(
                &mut live,
                CallbackRequest::MrtrSampling {
                    request: sample(),
                    input_id: "request".into(),
                },
            )
            .await;
        let (stop, ()) = tokio::join!(manager.handle.stop_server("checks"), async {
            let Some(CoreFrame::Request {
                id,
                request: Request::Disconnect { .. },
            }) = live.outgoing.recv().await
            else {
                panic!()
            };
            live.session().reply_for_test(id, Ok(Response::Disconnect));
        });
        stop.unwrap();
    }
    let live = connect(&manager);
    let mut r = Read::admit(f, manager, authority, live).await;
    let error = r
        .reply(Err(WireFailure::OutcomeUnknown {
            diagnosis: Diagnosis::TimedOut,
        }))
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        Error::ReadFailed {
            reason: Reason::Unavailable,
            ..
        }
    ));
    let sampling = count.load(Ordering::SeqCst);
    let messages = r.journal().matches("MessageAdded").count();
    let fallback_calls = other.outgoing.len();
    assert_eq!((sampling, messages, fallback_calls), (0, 0, 0));
    assert!(!r.manager.sampling_enabled("checks"));
}

#[tokio::test]
async fn rejected_or_malformed_read_cannot_become_a_candidate() {
    let mut missing = report();
    missing.as_object_mut().unwrap().remove("head");
    let mut wrong = report();
    wrong["account"] = json!("B");
    for response in [
        text(missing),
        text(wrong),
        Ok(Response::CallTool {
            content: json!({"content":[{"type":"text","text":report().to_string()},{"type":"text","text":"extra"}]}),
        }),
    ] {
        let mut r = Read::new().await;
        assert!(matches!(
            r.reply(response).await,
            Err(Error::ReadFailed {
                reason: Reason::InvalidSnapshot | Reason::Forbidden,
                ..
            })
        ));
    }
    let mut r = Read::new().await;
    assert!(matches!(
        r.reply(text(json!({"status":"rate_limited", "retry_at":610000})))
            .await,
        Err(Error::ReadFailed {
            reason: Reason::RateLimited,
            retry_at: Some(610000),
            ..
        })
    ));
}

#[tokio::test]
async fn capacity_refusal_is_a_failure_without_provider_dispatch() {
    let mut r = Read::new().await;
    assert!(matches!(
        r.reply(Err(WireFailure::NotDispatched {
            diagnosis: Diagnosis::Capacity
        }))
        .await,
        Err(Error::ReadFailed {
            reason: Reason::Unavailable,
            not_dispatched: true,
            ..
        })
    ));
    assert!(r.journal().contains("\"settlement\":\"failed\""));
}

#[tokio::test]
async fn stale_attempt_or_expired_budget_never_reaches_provider() {
    let mut r = Read::new().await;
    let mut stale = r.attempt.clone();
    stale.control_version += 1;
    assert!(r.observer.read(&stale, r.permit().await).await.is_err());
    let mut wrong = r.attempt.clone();
    wrong.target = "other".into();
    assert!(r.observer.read(&wrong, r.permit().await).await.is_err());
    r.clock
        .store(r.fixture.grant.draft().deadline, Ordering::SeqCst);
    assert!(r.observer.read(&r.attempt, r.permit().await).await.is_err());
    assert!(r.live.outgoing.try_recv().is_err());
    assert_eq!(
        r.fixture.store.attempts(&r.attempt.delegation_id).unwrap()[0],
        r.attempt
    );
}

#[tokio::test]
async fn already_sampling_connection_cannot_be_adopted() {
    let f = Fixture::new().await;
    let manager = ManagerFixture::from_config(f.config.clone());
    manager
        .handle
        .set_sampling_callback(|_| async { panic!("should not sample") })
        .await
        .unwrap();
    let _live = connect(&manager);
    assert!(manager.sampling_enabled("checks"));
    assert!(matches!(
        f.authority(&manager).await,
        Err(Error::ScopeMismatch)
    ));
}

async fn remount(scope: &McpReadScope, live: &BindingFixture) -> ToolRegistrationScope {
    scope.registry.unregister("checks__pr_checks").unwrap();
    let mut mount = ToolRegistrationScope::new("mcp:server:checks");
    let names = register_mcp_binding_tools(
        &scope.registry,
        None,
        live.binding.clone(),
        "checks",
        &live.binding.list_tools(),
        None,
        &mut mount,
    )
    .await;
    assert_eq!(names, ["checks__pr_checks"]);
    mount
}

impl Read {
    fn assert_not_submitted(&self) {
        assert_eq!(self.live.outgoing.len(), 0);
        assert_eq!(
            self.fixture
                .store
                .attempts(&self.attempt.delegation_id)
                .unwrap()[0],
            self.attempt
        );
    }
}

#[tokio::test]
async fn capture_separates_bridge_refresh_from_a_different_connection() {
    for change in ["missing", "lagging", "replacement"] {
        let r = Read::new().await;
        let other = ManagerFixture::from_config(r.fixture.config.clone());
        let replacement = connect(&other);
        let _mount = match change {
            "missing" => {
                r.scope.registry.unregister("checks__pr_checks").unwrap();
                None
            }
            "lagging" => {
                publish(&r.live, 2, "pr_checks");
                None
            }
            _ => Some(remount(&r.scope, &replacement).await),
        };
        let error = r
            .observer
            .read(&r.attempt, r.permit().await)
            .await
            .unwrap_err();
        assert_eq!(
            error,
            if change == "replacement" {
                Error::ScopeMismatch
            } else {
                Error::Unavailable
            },
            "{change}"
        );
        r.assert_not_submitted();
        assert_eq!(replacement.outgoing.len(), 0);
    }
}

#[tokio::test]
async fn changes_after_reserve_cannot_submit_or_follow_a_new_mount() {
    for change in [
        "catalog",
        "missing",
        "remount",
        "replacement",
        "contract",
        "deny",
    ] {
        let r = Read::new().await;
        let permit = r.permit().await;
        let other = ManagerFixture::from_config(r.fixture.config.clone());
        let replacement = connect(&other);
        let chat = &r.fixture.chat;
        let params = serde_json::from_value(
            json!({"message":"hi", "session_key":chat.key.to_key_string(), "expected_revision":1}),
        )
        .unwrap();
        let admission = as_owner(chat.service().send(&params, &chat.key))
            .await
            .unwrap();
        let mutate = async {
            r.observer.reserved.notified().await;
            let mount = match change {
                "missing" => {
                    r.scope.registry.unregister("checks__pr_checks").unwrap();
                    None
                }
                "catalog" => {
                    publish(&r.live, 2, "pr_checks");
                    None
                }
                "remount" => {
                    publish(&r.live, 2, "pr_checks");
                    Some(remount(&r.scope, &r.live).await)
                }
                "replacement" => Some(remount(&r.scope, &replacement).await),
                "contract" => {
                    publish(&r.live, 2, "other");
                    None
                }
                _ => {
                    r.scope
                        .config
                        .write()
                        .await
                        .policies
                        .tool_permissions
                        .overrides
                        .insert(
                            "checks__pr_checks".into(),
                            crate::extension::PermissionAction::Deny,
                        );
                    None
                }
            };
            drop(admission);
            mount
        };
        let (result, _mount) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(r.observer.read(&r.attempt, permit), mutate)
        })
        .await
        .unwrap();
        let expected = match change {
            "catalog" | "missing" | "remount" => Error::Unavailable,
            _ => Error::ScopeMismatch,
        };
        assert_eq!(result.unwrap_err(), expected, "{change}");
        r.assert_not_submitted();
        assert_eq!(replacement.outgoing.len(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn reserve_timeout_is_not_an_authorization_refusal() {
    let r = Read::new().await;
    let permit = r.permit().await;
    let _gate = r.live.hold_dispatch().await;
    assert_eq!(
        r.observer.read(&r.attempt, permit).await.unwrap_err(),
        Error::Unavailable
    );
    assert!(r.journal().contains("\"settlement\":\"failed\""));
    r.assert_not_submitted();
}

#[tokio::test]
async fn remote_failure_backs_off_but_permission_and_contract_failures_do_not() {
    for (diagnosis, reason) in [
        (Diagnosis::RemoteError, Reason::Unavailable),
        (Diagnosis::Unauthorized, Reason::Forbidden),
        (Diagnosis::ProtocolError, Reason::InvalidSnapshot),
    ] {
        let mut r = Read::new().await;
        assert_eq!(
            r.reply(Err(WireFailure::Definitive { diagnosis }))
                .await
                .unwrap_err(),
            Error::ReadFailed {
                reason,
                retry_at: None,
                not_dispatched: false
            }
        );
    }
}

#[tokio::test]
async fn official_tool_error_does_not_retry_based_on_untrusted_diagnostics() {
    let mut r = Read::new().await;
    let diagnostic = ToolDiagnostic::from_text(["transient remote error"], &[]);
    assert_eq!(
        r.reply(Err(WireFailure::ToolError { diagnostic }))
            .await
            .unwrap_err(),
        Error::ReadFailed {
            reason: Reason::InvalidSnapshot,
            retry_at: None,
            not_dispatched: false
        }
    );
}

#[tokio::test]
async fn nested_read_is_refused_before_opening_another_operation() {
    use crate::tools::execution_journal::ExecutionJournal;
    let r = Read::new().await;
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let sessions = Arc::new(InProcessActorSessionService::new(Arc::new(
        SqliteEventStore::new(conn),
    )));
    let outer = ExecutionJournal::start_tracked_operation(
        sessions,
        "parent",
        Some("alice".into()),
        "outer".into(),
    )
    .await
    .unwrap();
    let result = ExecutionJournal::scope(
        Some(outer.clone()),
        r.observer.read(&r.attempt, r.permit().await),
    )
    .await
    .unwrap();
    assert_eq!(result.unwrap_err(), Error::ScopeMismatch);
    outer.finish_operation(false).await.unwrap();
    assert!(r.journal().is_empty());
    r.assert_not_submitted();
}
