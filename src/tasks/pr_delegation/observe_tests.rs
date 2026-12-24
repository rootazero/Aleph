use super::{
    domain::DelegationError as Error,
    identity::{Action, Authority, Permit},
    identity_tests::{connect, publish, Fixture},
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
    CallbackRequest, CoreFrame, Diagnosis, Request, Response, WireFailure,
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
            registry,
            facade,
            config: Arc::new(tokio::sync::RwLock::new(config)),
        };
        let observer = Observer::new(sessions, scope.clone(), move || now.load(Ordering::SeqCst));
        let events = rusqlite::Connection::open(path).unwrap();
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

fn report() -> Value {
    json!({"account":"A", "repository":"example/app", "pr":412, "head":"h2", "run":"r2", "status":"failed", "failed_step":"unit-test"})
}

fn text(value: Value) -> Result<Response, WireFailure> {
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
async fn revoked_at_handoff() {
    for change in ["revoke", "catalog", "replace", "unmount", "ask", "deny"] {
        let mut r = Read::new().await;
        let permit = r.permit().await;
        let gate = r.live.hold_dispatch().await;
        let change = async {
            while !r.journal().contains(&r.attempt.id.0) {
                tokio::task::yield_now().await;
            }
            match change {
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
            tokio::join!(r.observer.read(&r.attempt, permit), change)
        })
        .await
        .unwrap();
        assert!(result.is_err());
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
    let mut r = Read::new().await;
    assert!(matches!(
        r.reply(Err(WireFailure::NotDispatched {
            diagnosis: Diagnosis::Capacity
        }))
        .await,
        Err(Error::ReadFailed {
            not_dispatched: true,
            ..
        })
    ));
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
