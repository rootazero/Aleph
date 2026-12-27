use super::{
    control::{self, Control, Request, ToolOperation, MANAGEMENT_CONNECTION},
    domain::Snapshot,
    identity_tests::{connect, Fixture},
    transition::{Change, Command, Outcome, SendResult, Settlement},
};
use crate::{
    capability::{
        backend::TOOL_NAMESPACE,
        descriptor::CapabilityId,
        facade::Reference,
        ownership::{OwnerRef, OwnershipTree, VisibilityScope},
        policy_runtime::{CapabilityCallContext, ResourceUse},
        projection_host::ProjectionHost,
        special::CapabilityHandlerCall,
        special_dispatch::CapabilityInvocationOrigin,
    },
    gateway::{caller_identity::with_verified_caller_identity, handoff::AdmittedTurn},
    mcp::manager::test_support::{BindingFixture, ManagerFixture},
    tools::registry::ToolHandlerRegistry,
};
use aleph_protocol::pr_delegation::{DelegationId, OperationId, Phase, Reason};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicI64, Ordering},
    Arc,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

struct Rig {
    fixture: Fixture,
    _manager: ManagerFixture,
    live: BindingFixture,
    host: Arc<ProjectionHost>,
    now: Arc<AtomicI64>,
    connection: watch::Sender<()>,
}

impl Rig {
    async fn new() -> Self {
        let fixture = Fixture::new().await;
        let manager = ManagerFixture::from_config(fixture.config.clone());
        let live = connect(&manager);
        let host =
            ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
        assert!(host.wait_until_ready().await);
        let now = Arc::new(AtomicI64::new(0));
        let authority = fixture.authority(&manager).await.unwrap();
        let clock = now.clone();
        let control = Control::new(fixture.store.clone(), [authority], move || {
            clock.load(Ordering::SeqCst)
        })
        .unwrap();
        control::mount(&host, Arc::new(control)).unwrap();
        Self {
            connection: watch::channel(()).0,
            fixture,
            _manager: manager,
            live,
            host,
            now,
        }
    }

    fn preview(&self) -> Value {
        json!({"version":1,"action":"preview_create","operation_id":"create","draft":self.fixture.grant.draft()})
    }

    async fn call(&self, op: Value) -> Value {
        self.as_user("alice", "panel", op).await
    }

    async fn as_user(&self, user: &str, connection: &str, op: Value) -> Value {
        with_verified_caller_identity(
            Some("operator".into()),
            Some(user.into()),
            true,
            Some(connection.into()),
            Some(user.into()),
            MANAGEMENT_CONNECTION.scope(
                self.connection.subscribe(),
                self.request(Request::Manage(serde_json::from_value(op).unwrap())),
            ),
        )
        .await
    }

    async fn request(&self, request: Request) -> Value {
        let reply = control::invoke_on(&self.host, request).await.unwrap();
        serde_json::to_value(reply).unwrap()
    }

    async fn tool(&self, value: Value) -> Value {
        self.request(Request::Tool(serde_json::from_value(value).unwrap()))
            .await
    }

    async fn raw(&self, op: Value) -> Value {
        let context = CapabilityCallContext::from_trusted_parts(
            OwnerRef::Runtime,
            Some("alice".into()),
            None,
            None,
            Some("panel".into()),
            uuid::Uuid::new_v4().to_string(),
        );
        let facade = self.host.facade();
        let lease = facade
            .resolve_special_for_call(
                &Reference {
                    id: CapabilityId {
                        namespace: TOOL_NAMESPACE.into(),
                        name: "pr_delegation_control".into(),
                    },
                    visibility: VisibilityScope::default(),
                },
                &context,
            )
            .expect("the PR delegation Task must be available to its verified owner");
        facade
            .invoke_special(
                &lease,
                json!({"manage":op}),
                CapabilityHandlerCall::new(context, Vec::new()),
                CapabilityInvocationOrigin::GatewayDomain,
                ResourceUse::Existing,
                CancellationToken::new(),
            )
            .await
            .unwrap()
    }

    async fn assert_read_plan(&self, id: &Value, phase: &str, next: Option<i64>) -> Value {
        let list = self.call(json!({"version":1,"action":"list"})).await;
        let get = self
            .call(json!({"version":1,"action":"get","delegation_id":id}))
            .await;
        let lookup = self
            .call(json!({"version":1,"action":"lookup","operation_id":"create"}))
            .await;
        for view in [&list["views"][0], &get["view"], &lookup["view"]] {
            assert_eq!(view["phase"], phase);
            let details = &view["details"];
            assert_eq!(details.get("next_read"), Some(&json!(next)), "{phase}");
            if next.is_none() {
                assert_eq!(
                    details["terms"]["last_planned_read"],
                    Value::Null,
                    "{phase}"
                );
            }
            assert_eq!(details["gap"], get["view"]["details"]["gap"]);
        }
        get["view"]["details"].clone()
    }

    async fn confirmation(&self) -> Value {
        let preview = self.call(self.preview()).await;
        assert_eq!(preview["result"], "preview");
        json!({"version":1,"action":"confirm_create","operation_id":"create","handle":preview["handle"]})
    }

    async fn create(&self) -> Value {
        let result = self.call(self.confirmation().await).await;
        assert_eq!(result["result"], "detail");
        result["view"]["delegation_id"].clone()
    }
}

#[tokio::test]
async fn preview_is_not_a_grant() {
    let r = Rig::new().await;
    let preview = r.call(r.preview()).await;
    assert_eq!(preview["expires_at"], 300_000);
    assert_eq!(
        preview["terms"]["agent"],
        json!({"agent_id":"second","revision":1})
    );
    assert_eq!(preview["terms"]["last_planned_read"], 480_000);
    assert_eq!(
        r.call(json!({"version":1,"action":"list"})).await["views"],
        json!([])
    );
    assert!(r.fixture.store.due(720_000, 1).unwrap().is_empty());
    let reads_before_confirmation = r.live.outgoing.len();
    assert_eq!(reads_before_confirmation, 0);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn bound_confirmation() {
    let r = Rig::new().await;
    let mut invalid = r.preview();
    invalid["draft"]["account"] = json!("B");
    assert_eq!(r.call(invalid).await["result"], "error");
    let confirm = r.confirmation().await;
    for (user, conn) in [("bob", "panel"), ("alice", "other")] {
        assert_eq!(
            r.as_user(user, conn, confirm.clone()).await["result"],
            "error"
        );
    }
    for key in ["operation_id", "handle"] {
        let mut wrong = confirm.clone();
        wrong[key] = json!("other");
        assert_eq!(r.call(wrong).await["result"], "error");
    }
    let mut changed = r.preview();
    changed["draft"]["pr"] = json!(413);
    assert_eq!(r.call(changed).await["reason"], "conflict");
    r.now.store(300_000, Ordering::SeqCst);
    assert_eq!(r.call(confirm).await["reason"], "invalid_confirmation");
    assert!(r.fixture.store.list("alice").unwrap().is_empty());
    r.host.close_and_await().await;
}

#[tokio::test]
async fn duplicate_commit_after_disconnect() {
    let mut r = Rig::new().await;
    let confirm = r.confirmation().await;
    let (first, replay) = tokio::join!(r.call(confirm.clone()), r.call(confirm.clone()));
    let first_id = first["view"]["delegation_id"].as_str().unwrap();
    let replay_id = replay["view"]["delegation_id"].as_str().unwrap();
    assert_eq!(first_id, replay_id);
    r.connection = watch::channel(()).0;
    assert_eq!(
        r.call(confirm.clone()).await["reason"],
        "invalid_confirmation"
    );
    let lookup = json!({"version":1,"action":"lookup","operation_id":"create"});
    assert_eq!(
        r.as_user("alice", "next", lookup.clone()).await["view"]["delegation_id"],
        first_id
    );
    assert_eq!(r.as_user("bob", "next", lookup).await["result"], "error");
    let mut forged = confirm;
    forged["handle"] = json!("other");
    assert_eq!(r.call(forged).await["result"], "error");
    assert_eq!(r.fixture.store.list("alice").unwrap().len(), 1);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn control_after_loss_of_access() {
    let r = Rig::new().await;
    let id = r.create().await;
    let get = json!({"version":1,"action":"get","delegation_id":id});
    assert!(r.call(get.clone()).await["view"]["details"].is_object());
    r.fixture.chat.agents.remove("second").await;
    let redacted = r.call(get.clone()).await;
    assert_eq!(redacted["view"]["phase"], "waiting");
    assert!(redacted["view"]["details"].is_null());
    assert_eq!(r.as_user("bob", "panel", get).await["result"], "error");
    let revoke = json!({"version":1,"action":"revoke","delegation_id":id,"control_version":1,"operation_id":"stop"});
    assert_eq!(
        r.as_user("bob", "panel", revoke.clone()).await["result"],
        "error"
    );
    assert_eq!(r.call(revoke).await["view"]["phase"], "revoked");
    assert_eq!(r.live.outgoing.len(), 0);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn read_plan_only_returns_after_candidate_recovery_and_stops_on_send() {
    let r = Rig::new().await;
    let id = r.create().await;
    let key = DelegationId(id.as_str().unwrap().into());
    let store = &r.fixture.store;
    for now in [0, 240_000] {
        r.now.store(now, Ordering::SeqCst);
        r.assert_read_plan(&id, "waiting", Some(now)).await;
        let row = store.get(&key).unwrap();
        let Outcome::Attempt(read) = store.apply(Change::ClaimRead(row.due()), now).unwrap() else {
            panic!()
        };
        store.apply(Change::Dispatched(read.clone()), now).unwrap();
        r.assert_read_plan(&id, "reading", None).await;
        let hit = Snapshot::parse(
            &row.grant,
            json!({
                "account":"A", "repository":"example/app", "pr":412, "head":"h2",
                "run":"r2", "status":"failed", "failed_step":"unit-test"
            }),
        )
        .unwrap();
        store
            .apply(
                Change::Settle {
                    id: key.clone(),
                    attempt: read.id,
                    result: Settlement::Observed(hit),
                },
                now + 1,
            )
            .unwrap();
        r.now.store(now + 1, Ordering::SeqCst);
        r.assert_read_plan(&id, "candidate", None).await;
        if now == 0 {
            store
                .apply(Change::Recover(store.get(&key).unwrap().due()), 10)
                .unwrap();
            r.now.store(10, Ordering::SeqCst);
            let restored = r.assert_read_plan(&id, "waiting", Some(240_000)).await;
            assert_eq!(restored["observation"]["observed_at"], 1);
            assert_eq!(restored["gap"]["end"], Value::Null);
        }
    }
    let Outcome::Attempt(send) = store
        .apply(Change::ClaimSend(store.get(&key).unwrap().due()), 240_002)
        .unwrap()
    else {
        panic!()
    };
    store
        .apply(Change::Dispatched(send.clone()), 240_002)
        .unwrap();
    r.now.store(240_002, Ordering::SeqCst);
    r.assert_read_plan(&id, "sending", None).await;
    store
        .apply(
            Change::Settle {
                id: key.clone(),
                attempt: send.id,
                result: Settlement::Send(SendResult::Unknown),
            },
            240_003,
        )
        .unwrap();
    r.now.store(240_003, Ordering::SeqCst);
    let done = r.assert_read_plan(&id, "completed", None).await;
    assert_eq!(
        done["gap"],
        json!({"start":10,"end":240_001,"reason":"restarted"})
    );
    assert_eq!(done["observation"]["observed_at"], 240_001);
    assert_eq!(done["terms"]["reads_remaining"], 1);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn restart_across_deadline_shows_missed_first_read_without_inventing_an_observation() {
    let r = Rig::new().await;
    let id = r.create().await;
    let key = DelegationId(id.as_str().unwrap().into());
    let store = &r.fixture.store;
    for now in [800_000, 810_000] {
        store
            .apply(Change::Recover(store.get(&key).unwrap().due()), now)
            .unwrap();
        r.now.store(now, Ordering::SeqCst);
        let expired = r.assert_read_plan(&id, "expired", None).await;
        assert_eq!(
            expired["gap"],
            json!({"start":0,"end":720_000,"reason":"restarted"})
        );
        assert_eq!(expired["observation"], Value::Null);
        assert_eq!(expired["attempts"], json!([]));
        assert_eq!(expired["terms"]["reads_remaining"], 3);
    }
    r.host.close_and_await().await;
}

#[tokio::test]
async fn read_plan_expires_before_retirement_and_bounds_the_gap_at_the_deadline() {
    let r = Rig::new().await;
    let id = r.create().await;
    let key = DelegationId(id.as_str().unwrap().into());
    let store = &r.fixture.store;
    store
        .apply(
            Change::Blocked(store.get(&key).unwrap().due(), Reason::RateLimited),
            10,
        )
        .unwrap();
    r.now.store(10, Ordering::SeqCst);
    r.assert_read_plan(&id, "waiting", Some(480_010)).await;
    r.now.store(720_000, Ordering::SeqCst);
    let due = r.assert_read_plan(&id, "waiting", None).await;
    assert_eq!(
        due["gap"],
        json!({"start":10,"end":720_000,"reason":"rate_limited"})
    );
    store
        .apply(Change::Retire(store.get(&key).unwrap().due()), 800_000)
        .unwrap();
    r.now.store(810_000, Ordering::SeqCst);
    let expired = r.assert_read_plan(&id, "expired", None).await;
    assert_eq!(expired["gap"], due["gap"]);
    assert_eq!(expired["observation"], Value::Null);
    assert_eq!(store.get(&key).unwrap().progress.gap.unwrap().end, None);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn read_plan_ends_an_open_gap_at_revocation_without_an_observation() {
    let r = Rig::new().await;
    let id = r.create().await;
    r.now.store(20, Ordering::SeqCst);
    r.call(json!({
        "version":1, "action":"pause", "delegation_id":id, "control_version":1, "operation_id":"pause"
    })).await;
    r.now.store(30, Ordering::SeqCst);
    r.call(json!({
        "version":1, "action":"revoke", "delegation_id":id, "control_version":2, "operation_id":"stop"
    })).await;
    r.now.store(40, Ordering::SeqCst);
    let stopped = r.assert_read_plan(&id, "revoked", None).await;
    assert_eq!(
        stopped["gap"],
        json!({"start":20,"end":30,"reason":"paused"})
    );
    assert_eq!(stopped["observation"], Value::Null);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn progress_does_not_conflict_with_owner_revoke() {
    let r = Rig::new().await;
    let id = r.create().await;
    let store = &r.fixture.store;
    let key = DelegationId(id.as_str().unwrap().into());
    let row = store.get(&key).unwrap();
    let Outcome::Attempt(read) = store.apply(Change::ClaimRead(row.due()), 0).unwrap() else {
        panic!()
    };
    store.apply(Change::Dispatched(read.clone()), 0).unwrap();
    let revoke = json!({"version":1,"action":"revoke","delegation_id":id,"control_version":1,"operation_id":"stop"});
    let writer = store.clone();
    let settling = key.clone();
    let settlement = tokio::task::spawn_blocking(move || {
        writer
            .apply(
                Change::Settle {
                    id: settling,
                    attempt: read.id,
                    result: Settlement::Retry {
                        reason: Reason::RateLimited,
                        retry_at: Some(610_000),
                    },
                },
                1,
            )
            .unwrap();
    });
    let stop = r.call(revoke).await;
    settlement.await.unwrap();
    assert_eq!(stop["view"]["phase"], "revoked");
    assert_eq!(store.get(&key).unwrap().phase(), Phase::Revoked);
    assert!(store.due(720_000, 1).unwrap().is_empty());
    r.host.close_and_await().await;
}

#[tokio::test]
async fn budget_pause_and_revoke_are_stable_under_repeated_controls() {
    let r = Rig::new().await;
    let id = r.create().await;
    let f = &r.fixture;
    let mut row = f
        .store
        .get(&DelegationId(id.as_str().unwrap().into()))
        .unwrap();
    for now in [0, 240_000, 480_000] {
        let Outcome::Attempt(read) = f.store.apply(Change::ClaimRead(row.due()), now).unwrap()
        else {
            panic!()
        };
        f.store
            .apply(
                Change::Settle {
                    id: row.id.clone(),
                    attempt: read.id,
                    result: Settlement::NotDispatched(Reason::Disconnected),
                },
                now,
            )
            .unwrap();
        row = f.store.get(&row.id).unwrap();
    }
    assert_eq!(row.reason(), Some(Reason::BudgetExhausted));
    r.now.store(480_000, Ordering::SeqCst);
    let paused = r.assert_read_plan(&id, "paused", None).await;
    assert_eq!(paused["terms"]["reads_remaining"], 0);
    for (op, command, reason) in [
        (
            "pause",
            Command::Pause(Reason::Paused),
            Reason::BudgetExhausted,
        ),
        ("revoke", Command::Revoke, Reason::Revoked),
        ("again", Command::Revoke, Reason::Revoked),
    ] {
        f.store
            .apply(
                Change::Control {
                    principal: "alice".into(),
                    op: OperationId(op.into()),
                    id: row.id.clone(),
                    version: row.control_version,
                    command,
                },
                500_000,
            )
            .unwrap();
        row = f.store.get(&row.id).unwrap();
        assert_eq!(row.reason(), Some(reason));
    }
    r.host.close_and_await().await;
}

async fn owner<T>(future: impl std::future::Future<Output = T>) -> T {
    with_verified_caller_identity(
        Some("member".into()),
        Some("alice".into()),
        true,
        Some("panel".into()),
        Some("alice".into()),
        Box::pin(future),
    )
    .await
}

async fn switch(f: &Fixture, revision: u64, agent: &str) {
    owner(
        f.chat
            .service()
            .switch_agent(aleph_protocol::chat_handoff::SwitchAgent {
                session_key: f.chat.key.to_key_string(),
                agent_id: agent.into(),
                expected_revision: revision,
                request_id: format!("switch-{}", revision + 1),
            }),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn reconnect_and_agent_round_trip_invalidate_uncommitted_confirmation() {
    let mut r = Rig::new().await;
    let old = r.confirmation().await;
    r.connection = watch::channel(()).0;
    assert_eq!(r.call(old.clone()).await["reason"], "invalid_confirmation");
    let current = r.confirmation().await;
    assert_ne!(old["handle"], current["handle"]);
    switch(&r.fixture, 1, "main").await;
    switch(&r.fixture, 2, "second").await;
    assert_eq!(r.call(current).await["reason"], "binding_changed");
    assert!(r.fixture.store.list("alice").unwrap().is_empty());
    r.host.close_and_await().await;
}

#[tokio::test]
async fn resume_keeps_budget_deadline_and_rate_limit_and_cannot_undo_newer_stop() {
    let r = Rig::new().await;
    let id = r.create().await;
    let key = DelegationId(id.as_str().unwrap().into());
    let store = &r.fixture.store;
    let row = store.get(&key).unwrap();
    let Outcome::Attempt(read) = store.apply(Change::ClaimRead(row.due()), 0).unwrap() else {
        panic!()
    };
    store.apply(Change::Dispatched(read.clone()), 0).unwrap();
    store
        .apply(
            Change::Settle {
                id: key.clone(),
                attempt: read.id,
                result: Settlement::Retry {
                    reason: Reason::RateLimited,
                    retry_at: Some(610_000),
                },
            },
            1,
        )
        .unwrap();
    r.now.store(10, Ordering::SeqCst);
    let pause = json!({"version":1,"action":"pause","delegation_id":id,"control_version":1,"operation_id":"pause"});
    let paused = r.call(pause).await;
    assert_eq!(paused["view"]["control_version"], 2);
    let details = r.assert_read_plan(&id, "paused", None).await;
    assert_eq!(details["gap"]["end"], Value::Null);
    assert_eq!(
        paused["view"]["details"]["attempts"][0]["reason"],
        "rate_limited"
    );
    switch(&r.fixture, 1, "main").await;
    let preview = json!({"version":1,"action":"preview_resume","delegation_id":id,"control_version":2,"operation_id":"resume"});
    let reply = r.call(preview.clone()).await;
    assert_eq!(reply["previous_agent"]["agent_id"], "second");
    assert_eq!(
        reply["terms"]["agent"],
        json!({"agent_id":"main","revision":2})
    );
    assert_eq!(reply["terms"]["reads_remaining"], 2);
    assert_eq!(reply["terms"]["last_planned_read"], 610_000);
    let resume = json!({"version":1,"action":"confirm_resume","delegation_id":id,"control_version":2,"operation_id":"resume","handle":reply["handle"]});
    for field in ["delegation_id", "control_version"] {
        let mut forged = resume.clone();
        forged[field] = if field == "control_version" {
            json!(1)
        } else {
            json!("elsewhere")
        };
        assert_eq!(r.call(forged).await["reason"], "invalid_confirmation");
    }
    let resumed = r.call(resume.clone()).await;
    assert_eq!(resumed["view"]["phase"], "waiting");
    assert_eq!(
        resumed["view"]["details"]["terms"]["draft"]["deadline"],
        720_000
    );
    assert_eq!(resumed["view"]["details"]["next_read"], 610_000);
    assert!(store.due(609_999, 1).unwrap().is_empty());
    let pause_again = json!({"version":1,"action":"pause","delegation_id":id,"control_version":3,"operation_id":"pause2"});
    assert_eq!(r.call(pause_again).await["view"]["phase"], "paused");
    assert_eq!(r.call(resume).await["view"]["phase"], "paused");
    let mut pending = preview;
    pending["operation_id"] = json!("new");
    assert_eq!(r.call(pending.clone()).await["reason"], "conflict");
    pending["control_version"] = json!(4);
    let reply = r.call(pending.clone()).await;
    assert_eq!(reply["result"], "preview");
    pending["action"] = json!("confirm_resume");
    pending["handle"] = reply["handle"].clone();
    let stop = json!({"version":1,"action":"revoke","delegation_id":id,"control_version":4,"operation_id":"stop"});
    assert_eq!(r.call(stop).await["view"]["phase"], "revoked");
    assert_eq!(r.call(pending).await["reason"], "conflict");
    assert_eq!(store.get(&key).unwrap().phase(), Phase::Revoked);
    assert_eq!(r.live.outgoing.len(), 0);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn model_cannot_borrow_management_even_with_verified_caller_and_raw_capability() {
    use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
    let r = Rig::new().await;
    let confirm = r.confirmation().await;
    let tool_cannot_confirm = serde_json::from_value::<ToolOperation>(confirm.clone()).is_err();
    assert!(tool_cannot_confirm);
    assert!(serde_json::from_value::<ToolOperation>(
        json!({"action":"get","delegation_id":"id","confirmed":true})
    )
    .is_err());
    let proof = owner(
        r.fixture
            .chat
            .service()
            .admit_turn(&r.fixture.chat.key, Some(1)),
    )
    .await
    .unwrap();
    let turn = TurnContext {
        session_key: proof.execution_key.clone(),
        run_id: "model".into(),
        channel_id: String::new(),
        conversation_id: String::new(),
        caller_role: Some("member".into()),
        channel_tool_permissions: None,
        unattended: false,
        plan_gate: None,
        side_question: false,
        telecom_authority: None,
    };
    let mut draft = json!({"action":"draft","draft":r.fixture.grant.draft()});
    draft["draft"]["session"] = json!("another");
    let raw =
        owner(MANAGEMENT_CONNECTION.scope(r.connection.subscribe(), r.raw(confirm.clone()))).await;
    assert_eq!(raw["reason"], "forbidden");
    assert_eq!(owner(r.tool(draft.clone())).await["reason"], "forbidden");
    owner(AdmittedTurn::scope(
        Some(proof.clone()),
        "model".into(),
        async {
            assert_eq!(r.call(confirm.clone()).await["reason"], "forbidden");
            TURN_CONTEXT
                .scope(turn.clone(), async {
                    let navigation = r.tool(draft).await;
                    assert_eq!(navigation["result"], "draft");
                    assert_eq!(
                        navigation["draft"]["session"],
                        r.fixture.chat.key.to_key_string()
                    );
                    assert!(navigation.get("handle").is_none());
                    assert!(navigation["panel"].is_string());
                    assert_eq!(r.call(confirm.clone()).await["reason"], "forbidden");
                })
                .await;
        },
    ))
    .await;
    assert!(r.fixture.store.list("alice").unwrap().is_empty());
    let id = r.call(confirm).await["view"]["delegation_id"].clone();
    let get = json!({"action":"get","delegation_id":id});
    let result = owner(AdmittedTurn::scope(
        Some(proof),
        "model".into(),
        TURN_CONTEXT.scope(turn, r.tool(get.clone())),
    ))
    .await;
    assert_eq!(result["view"]["phase"], "waiting");
    assert!(result["view"]["details"].is_null());
    assert_eq!(result["view"]["available_actions"], json!([]));
    switch(&r.fixture, 1, "main").await;
    let proof = owner(
        r.fixture
            .chat
            .service()
            .admit_turn(&r.fixture.chat.key, Some(2)),
    )
    .await
    .unwrap();
    let turn = TurnContext {
        session_key: proof.execution_key.clone(),
        run_id: "other".into(),
        channel_id: String::new(),
        conversation_id: String::new(),
        caller_role: Some("member".into()),
        channel_tool_permissions: None,
        unattended: false,
        plan_gate: None,
        side_question: false,
        telecom_authority: None,
    };
    let denied = owner(AdmittedTurn::scope(
        Some(proof),
        "other".into(),
        TURN_CONTEXT.scope(turn, r.tool(get)),
    ))
    .await;
    assert_eq!(denied["reason"], "forbidden");
    assert_eq!(r.live.outgoing.len(), 0);
    r.host.close_and_await().await;
}

#[tokio::test]
async fn wrong_scope_and_unpaired_loopback_cannot_preview_or_confirm() {
    use crate::scope::{with_scope, ScopeAttribution, ScopeId};
    let r = Rig::new().await;
    let confirm = r.confirmation().await;
    for op in [r.preview(), confirm] {
        let request = || r.request(Request::Manage(serde_json::from_value(op.clone()).unwrap()));
        let scope = ScopeAttribution {
            owner_user_id: "alice".into(),
            scope: ScopeId::Project("other".into()),
        };
        let wrong = owner(
            MANAGEMENT_CONNECTION
                .scope(r.connection.subscribe(), with_scope(Some(scope), request())),
        )
        .await;
        assert_eq!(wrong["reason"], "forbidden");
        let unpaired = with_verified_caller_identity(
            Some("operator".into()),
            Some("alice".into()),
            true,
            Some("panel".into()),
            None,
            MANAGEMENT_CONNECTION.scope(r.connection.subscribe(), request()),
        )
        .await;
        assert_eq!(unpaired["reason"], "forbidden");
    }
    assert!(r.fixture.store.list("alice").unwrap().is_empty());
    r.host.close_and_await().await;
}

#[tokio::test]
async fn independent_sources_share_only_the_service_store_and_expiry_is_rechecked_at_commit() {
    use super::{identity::Authority, identity_tests::publish, registration::Registration};
    use std::time::Duration;
    let f = Fixture::new().await;
    let mut second = f.manifest.clone();
    second.definition.id = "other".into();
    second.account = "B".into();
    second.source_instance = uuid::Uuid::new_v4();
    let mut config = f.config.clone();
    config.upsert_server(second.definition.clone());
    second.definition_instance = config.definition_instances["other"];
    let manager = ManagerFixture::from_config(config);
    let first_live = connect(&manager);
    let second_live = manager.connect("other", Duration::from_secs(5));
    publish(&second_live, 1, "pr_checks");
    let a = f.authority(&manager).await.unwrap();
    let b = Authority::new(
        Registration::install(&f.store, &second).unwrap(),
        &manager.handle,
        f.chat.service(),
    )
    .await
    .unwrap();
    let other = Fixture::new().await;
    assert!(Control::new(other.store.clone(), [a.clone()], || 0).is_err());
    let clock = Arc::new(AtomicI64::new(0));
    let ticks = clock.clone();
    let control = Control::new(f.store.clone(), [a, b], move || {
        ticks.fetch_add(1, Ordering::SeqCst)
    })
    .unwrap();
    let host = ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
    assert!(host.wait_until_ready().await);
    let control = Arc::new(control);
    control::mount(&host, control.clone()).unwrap();
    let (tx, rx) = watch::channel(());
    let call = |request: Value| {
        control::invoke_on(
            &host,
            Request::Manage(serde_json::from_value(request).unwrap()),
        )
    };
    owner(MANAGEMENT_CONNECTION.scope(rx,async {
        let list = json!({"version":1,"action":"list","include_presets":true});
        let presets = |reply| serde_json::to_value(reply).unwrap()["presets"].clone();
        assert_eq!(presets(call(list.clone()).await.unwrap()),json!([
            {"source":"checks","account":"A","destination":"inbox"},
            {"source":"other","account":"B","destination":"inbox"}
        ]));
        for (source,account) in [("checks","A"),("other","B")] {
            let mut draft=f.grant.draft().clone();
            draft.source=source.into();
            draft.account=account.into();
            let preview=call(json!({"version":1,"action":"preview_create","operation_id":source,"draft":draft})).await.unwrap();
            let aleph_protocol::pr_delegation::Reply::Preview{handle,expires_at,..}=preview else {panic!()};
            if source=="other" {clock.store(expires_at-1,Ordering::SeqCst);}
            let result=call(json!({"version":1,"action":"confirm_create","operation_id":source,"handle":handle})).await.unwrap();
            let reply=serde_json::to_value(result).unwrap();
            if source=="other" {
                assert_eq!(reply["reason"],"invalid_confirmation");
            } else {
                assert_eq!(reply["result"],"detail");
            }
        }
        publish(&first_live,2,"replaced");
        assert_eq!(presets(call(list.clone()).await.unwrap()),json!([{"source":"other","account":"B","destination":"inbox"}]));
        control.restrict();
        assert_eq!(presets(call(list).await.unwrap()),json!([]));
    })).await;
    drop(tx);
    assert_eq!(f.store.list("alice").unwrap().len(), 1);
    assert_eq!(
        (first_live.outgoing.len(), second_live.outgoing.len()),
        (0, 0)
    );
    host.close_and_await().await;
}

#[tokio::test]
async fn pr_delegation_list_presets_are_opt_in_and_owner_only() {
    let r = Rig::new().await;
    let list = json!({"version":1,"action":"list","include_presets":true});
    let samples: Value = serde_json::from_str(include_str!(
        "../../../shared/protocol/tests/fixtures/pr_delegation.json"
    ))
    .unwrap();
    let replies: Vec<aleph_protocol::pr_delegation::Reply> =
        serde_json::from_value(samples.clone()).unwrap();
    assert_eq!(serde_json::to_value(replies).unwrap(), samples);
    let legacy = json!({"version":1,"action":"list"});
    let legacy_op: aleph_protocol::pr_delegation::Operation =
        serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(legacy_op).unwrap(), legacy);
    assert_eq!(r.call(legacy).await, samples[0]);
    assert!(samples[0].get("presets").is_none());
    assert_eq!(r.call(list.clone()).await, samples[1]);
    assert_eq!(
        samples[1]["presets"],
        json!([{"source":"checks","account":"A","destination":"inbox"}])
    );
    assert_eq!(
        r.as_user("bob", "panel", list.clone()).await["presets"],
        json!([])
    );
    assert!(serde_json::from_value::<ToolOperation>(list).is_err());
    assert_eq!(r.live.outgoing.len(), 0);
    assert!(r.fixture.store.list("alice").unwrap().is_empty());
    r.host.close_and_await().await;
}

#[tokio::test]
async fn pr_delegation_list_keeps_stop_controls_after_preset_loss() {
    let r = Rig::new().await;
    let id = r.create().await;
    let list = json!({"version":1,"action":"list","include_presets":true});
    super::identity_tests::publish(&r.live, 2, "replaced");
    assert_eq!(r.call(list.clone()).await["presets"], json!([]));
    super::identity_tests::publish(&r.live, 3, "pr_checks");
    assert_eq!(
        r.call(list.clone()).await["presets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    std::fs::write(&r.fixture.manifest.receiver, b"replaced").unwrap();
    let degraded = r.call(list).await;
    assert_eq!(degraded["presets"], json!([]));
    let view = &degraded["views"][0];
    assert_eq!(view["delegation_id"], id);
    assert!(view["details"].is_null());
    assert_eq!(view["available_actions"], json!(["pause", "revoke"]));
    assert_eq!(r.call(json!({"version":1,"action":"revoke","delegation_id":id,"control_version":1,"operation_id":"stop"})).await["view"]["phase"],"revoked");
    assert_eq!(r.live.outgoing.len(), 0);
    r.host.close_and_await().await;
}
