use super::{
    domain::{DelegationError, Grant, Result},
    identity::{Action, Authority, Permit},
    registration::{Manifest, Registration},
    store::Store,
    transition::{Change, Command, Outcome, Row},
};
use crate::{
    gateway::{caller_identity::with_verified_caller_identity, handoff::HandoffFixture},
    mcp::manager::{
        test_support::{BindingFixture, ManagerFixture},
        McpManagerConfig, McpPersistentConfig,
    },
};
use aleph_protocol::{
    chat_handoff::SwitchAgent,
    pr_delegation::{Draft, OperationId, Reason},
};
use serde_json::json;
use std::{future::Future, time::Duration};
use uuid::Uuid;

pub(super) async fn as_owner<T>(f: impl Future<Output = T>) -> T {
    with_verified_caller_identity(
        Some("member".into()),
        Some("alice".into()),
        true,
        None,
        Some("alice".into()),
        f,
    )
    .await
}

pub(super) struct Fixture {
    root: tempfile::TempDir,
    pub(super) store: Store,
    pub(super) chat: HandoffFixture,
    pub(super) grant: Grant,
    pub(super) config: McpPersistentConfig,
    pub(super) manifest: Manifest,
}

pub(super) fn connect(mcp: &ManagerFixture) -> BindingFixture {
    let live = mcp.connect("checks", Duration::from_secs(5));
    publish(&live, 1, "pr_checks");
    live
}

pub(super) fn publish(live: &BindingFixture, revision: u64, name: &str) {
    let mut catalog = live.empty_snapshot(revision);
    catalog.tools.push(crate::mcp::types::McpTool {
        name: format!("{}:{name}", live.binding.key().server_id),
        description: "Read pull request checks for a repository".into(),
        input_schema: json!({"type":"object","properties":{"repository":{"type":"string"},"pr":{"type":"integer"}},"required":["repository","pr"]}),
        requires_confirmation: false,
        read_only: false,
        idempotent: false,
    });
    live.commit(catalog);
}

impl Fixture {
    pub(super) async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(&root.path().join("tasks.db")).unwrap();
        let (chat, _) = HandoffFixture::switched().await;
        let grant = Grant::validate(
            Draft {
                session: chat.key.to_key_string(),
                source: "checks".into(),
                account: "A".into(),
                repository: "example/app".into(),
                pr: 412,
                step: "unit-test".into(),
                destination: "inbox".into(),
                deadline: 720000,
                read_limit: 3,
            },
            0,
        )
        .unwrap();
        let command = root.path().join("reader");
        let receiver = root.path().join("receiver");
        std::fs::write(&command, b"fixture reader").unwrap();
        std::fs::write(&receiver, b"fixture receiver").unwrap();
        let definition = McpManagerConfig::stdio("checks", "checks", command.to_str().unwrap())
            .with_auto_start(false);
        let mut config = McpPersistentConfig::default();
        config.upsert_server(definition.clone());
        let manifest = Manifest {
            root: root.path().into(),
            definition,
            definition_instance: config.definition_instances["checks"],
            source_instance: Uuid::new_v4(),
            source_version: 1,
            provider_revision: "fixture".into(),
            account: "A".into(),
            recipient: "alice".into(),
            receiver,
            destination_instance: Uuid::new_v4(),
            destination_version: 1,
            locations: ["inbox".to_owned()].into(),
        };
        Self {
            root,
            store,
            chat,
            grant,
            config,
            manifest,
        }
    }

    pub(super) async fn authority(&self, mcp: &ManagerFixture) -> Result<Authority> {
        Authority::new(
            Registration::install(&self.store, &self.manifest)?,
            &mcp.handle,
            self.chat.service(),
        )
        .await
    }

    pub(super) async fn confirm(&self, authority: &Authority) -> Row {
        let binding = as_owner(authority.bind("alice", &self.grant))
            .await
            .unwrap();
        let Outcome::Projection(row) = self
            .store
            .apply(
                Change::Confirm {
                    op: OperationId("confirm".into()),
                    grant: self.grant.clone(),
                    binding,
                },
                0,
            )
            .unwrap()
        else {
            panic!()
        };
        *row
    }
}

#[tokio::test]
async fn startup_catalog_waits_for_the_initial_refresh_and_checks_its_result() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();

    for (revision, name, expected) in [
        (2, "pr_checks", Ok(())),
        (3, "other", Err(DelegationError::ScopeMismatch)),
    ] {
        let refresh = live.hold_dispatch().await;
        let mut startup = std::pin::pin!(authority.check_catalog());
        let first = futures::poll!(&mut startup);
        assert!(first.is_pending(), "startup during refresh: {first:?}");
        publish(&live, revision, name);
        drop(refresh);
        assert_eq!(startup.await, expected);
    }
}

#[tokio::test]
async fn startup_catalog_waits_for_an_announced_revision_before_the_writer_starts() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    live.announce(2);
    let mut startup = std::pin::pin!(authority.check_catalog());
    assert!(futures::poll!(&mut startup).is_pending());
    publish(&live, 2, "pr_checks");
    assert_eq!(startup.await, Ok(()));
}

#[tokio::test]
async fn startup_catalog_rechecks_registration_after_refresh() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let refresh = live.hold_dispatch().await;
    let mut startup = std::pin::pin!(authority.check_catalog());
    assert!(futures::poll!(&mut startup).is_pending());
    std::fs::write(&f.manifest.receiver, b"replacement").unwrap();
    drop(refresh);
    assert_eq!(startup.await, Err(DelegationError::ScopeMismatch));
}

#[tokio::test]
async fn startup_catalog_rejects_a_replacement_connection_during_refresh() {
    use aleph_mcp_provider_ipc::{CoreFrame, Request, Response};
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let mut live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    live.announce(2);
    let mut startup = std::pin::pin!(authority.check_catalog());
    assert!(futures::poll!(&mut startup).is_pending());
    let (stop, ()) = tokio::join!(mcp.handle.stop_server("checks"), async {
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
    let _replacement = connect(&mcp);
    assert_eq!(startup.await, Err(DelegationError::Unavailable));
}

#[tokio::test]
async fn startup_catalog_bounds_refresh_and_rejects_failed_or_missing_connections() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let authority = f.authority(&mcp).await.unwrap();
    assert_eq!(
        authority.check_catalog().await,
        Err(DelegationError::Unavailable)
    );
    let live = connect(&mcp);
    tokio::time::pause();
    let mut refresh = live.hold_dispatch().await;
    let mut startup = std::pin::pin!(authority.check_catalog());
    assert!(futures::poll!(&mut startup).is_pending());
    tokio::time::advance(Duration::from_secs(11)).await;
    assert_eq!(
        futures::poll!(&mut startup),
        std::task::Poll::Ready(Err(DelegationError::Unavailable))
    );
    *refresh = false;
    drop(refresh);
    let mut failed = std::pin::pin!(authority.check_catalog());
    assert_eq!(
        futures::poll!(&mut failed),
        std::task::Poll::Ready(Err(DelegationError::Unavailable))
    );
}

#[tokio::test]
async fn same_name_new_instance() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let old_permit = authority.authorize(&row, Action::Read).await.unwrap();
    old_permit.validate().unwrap();
    let mut live = live;
    let (removed, ()) = tokio::join!(mcp.handle.remove_server("checks"), async {
        use aleph_mcp_provider_ipc::{CoreFrame, Request, Response};
        let Some(CoreFrame::Request {
            id,
            request: Request::Disconnect { .. },
        }) = live.outgoing.recv().await
        else {
            panic!()
        };
        live.session().reply_for_test(id, Ok(Response::Disconnect));
    });
    removed.unwrap();
    mcp.handle
        .add_server(f.manifest.definition.clone())
        .await
        .unwrap();
    let _replacement = connect(&mcp);
    assert_eq!(old_permit.validate(), Err(DelegationError::ScopeMismatch));
    assert_eq!(
        authority.authorize(&row, Action::Read).await.err(),
        Some(DelegationError::ScopeMismatch)
    );
    assert!(Registration::install(&f.store, &f.manifest).is_err());
}

#[tokio::test]
async fn restart_recovers_only_the_same_durable_definition() {
    let f = Fixture::new().await;
    let path = f.root.path().join("config.json");
    f.config.save(&path).await.unwrap();
    let row = {
        let mcp = ManagerFixture::from_config(f.config.clone());
        let _live = connect(&mcp);
        let authority = f.authority(&mcp).await.unwrap();
        f.confirm(&authority).await
    };
    let store = Store::open(&f.root.path().join("tasks.db")).unwrap();
    let mut config = McpPersistentConfig::load(&path).await.unwrap();
    let mcp = ManagerFixture::from_config(config.clone());
    let authority = Authority::new(
        Registration::install(&store, &f.manifest).unwrap(),
        &mcp.handle,
        f.chat.service(),
    )
    .await
    .unwrap();
    let error = authority.authorize(&row, Action::Read).await.err().unwrap();
    assert_eq!(error, DelegationError::Unavailable);
    let _live = connect(&mcp);
    authority
        .authorize(&row, Action::Read)
        .await
        .unwrap()
        .validate()
        .unwrap();
    config.remove_server("checks");
    config.upsert_server(f.manifest.definition.clone());
    assert_ne!(
        config.definition_instances["checks"],
        f.manifest.definition_instance
    );
    let replacement = ManagerFixture::from_config(config);
    assert!(f.authority(&replacement).await.is_err());
}

#[tokio::test]
async fn legacy_configuration_and_manifest_conflicts_fail_closed() {
    let f = Fixture::new().await;
    let legacy: McpPersistentConfig =
        serde_json::from_value(json!({"servers":f.config.servers})).unwrap();
    let manager = ManagerFixture::from_config(legacy);
    let live = connect(&manager);
    assert!(live.binding.is_ready());
    assert!(f.authority(&manager).await.is_err());
    let mut invalid = f.manifest.clone();
    invalid.source_instance = Uuid::nil();
    assert!(Registration::install(&f.store, &invalid).is_err());
    let mut outside = f.manifest.clone();
    outside.receiver = f.root.path().join("../receiver");
    assert!(Registration::install(&f.store, &outside).is_err());
}

#[tokio::test]
async fn failed_definition_save_cannot_reactivate_an_old_registration() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let permit = authority.authorize(&row, Action::Read).await.unwrap();
    mcp.block_config_writes();
    assert!(mcp
        .handle
        .add_server(f.manifest.definition.clone())
        .await
        .is_err());
    assert!(live.binding.is_ready());
    assert!(permit.validate().is_err());
    assert!(Registration::install(&f.store, &f.manifest).is_err());
}

#[tokio::test]
async fn agent_round_trip() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let old_permit = authority.authorize(&row, Action::Read).await.unwrap();
    for (revision, target) in [(1, "main"), (2, "second")] {
        as_owner(f.chat.service().switch_agent(SwitchAgent {
            session_key: f.chat.key.to_key_string(),
            agent_id: target.into(),
            expected_revision: revision,
            request_id: format!("switch-{}", revision + 1),
        }))
        .await
        .unwrap();
        assert!(old_permit.validate().is_err());
        for action in [Action::Read, Action::Send] {
            assert_eq!(
                authority.authorize(&row, action).await.err(),
                Some(DelegationError::BindingChanged)
            );
        }
        // The verified owner retains read access to both agents. A chat turn does not.
        as_owner(authority.authorize(&row, Action::View("alice")))
            .await
            .unwrap();
        let turn = as_owner(f.chat.service().admit_turn(&f.chat.key, Some(revision + 1)))
            .await
            .unwrap();
        assert!(as_owner(crate::gateway::handoff::AdmittedTurn::scope(
            Some(turn),
            "model".into(),
            authority.authorize(&row, Action::View("alice"))
        ))
        .await
        .is_err());
    }
    let fresh = as_owner(authority.authorize(&row, Action::Resume("alice")))
        .await
        .unwrap();
    let after = fresh.binding().unwrap();
    assert_ne!(
        row.binding.record().handoff.revision,
        after.record().handoff.revision
    );
    assert!(row.binding.can_resume_with(after));
}

#[tokio::test]
async fn disabled_source_and_wrong_receiver() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let permit = authority.authorize(&row, Action::Send).await.unwrap();
    for field in ["account", "destination", "source", "session"] {
        let mut draft = serde_json::to_value(f.grant.draft()).unwrap();
        draft[field] = json!("wrong");
        let other = Grant::validate(serde_json::from_value(draft).unwrap(), 0).unwrap();
        assert!(as_owner(authority.bind("alice", &other)).await.is_err());
    }
    mcp.handle
        .apply_server_activation(&[("checks".into(), false)].into());
    assert_eq!(permit.validate(), Err(DelegationError::ScopeMismatch));
    assert_eq!(
        authority.authorize(&row, Action::Send).await.err(),
        Some(DelegationError::ScopeMismatch)
    );
    assert!(as_owner(authority.authorize(&row, Action::View("alice")))
        .await
        .is_err());
    as_owner(async { Permit::control(&f.store, &row, "alice") })
        .await
        .unwrap();
    let mut other = f.manifest.clone();
    other.recipient = "bob".into();
    assert!(Registration::install(&f.store, &other).is_err());
}

#[tokio::test]
async fn administrator_and_revoked_owner_have_no_business_access() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    assert!(authority.bind("alice", &f.grant).await.is_err());
    as_owner(crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution {
            owner_user_id: "alice".into(),
            scope: crate::scope::ScopeId::Project("other".into()),
        }),
        async {
            assert!(authority.bind("alice", &f.grant).await.is_err());
            assert!(Permit::control(&f.store, &row, "alice").is_err());
        },
    ))
    .await;
    with_verified_caller_identity(
        Some("operator".into()),
        Some("bob".into()),
        true,
        None,
        Some("bob".into()),
        async {
            assert!(authority.bind("alice", &f.grant).await.is_err());
            assert!(authority.bind("bob", &f.grant).await.is_err());
            assert!(Permit::control(&f.store, &row, "alice").is_err());
            assert!(authority
                .authorize(&row, Action::View("bob"))
                .await
                .is_err());
        },
    )
    .await;
    let permit = authority.authorize(&row, Action::Read).await.unwrap();
    assert!(
        f.chat
            .agents
            .set_allowed_users("second", Some(vec!["bob".into()]))
            .await
    );
    assert!(permit.validate().is_err());
    assert!(authority.authorize(&row, Action::Read).await.is_err());
    assert!(as_owner(authority.authorize(&row, Action::View("alice")))
        .await
        .is_err());
    as_owner(async { Permit::control(&f.store, &row, "alice") })
        .await
        .unwrap()
        .validate()
        .unwrap();
}

#[tokio::test]
async fn dispatch_requires_the_exact_live_catalog_attempt_and_control_version() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let initial = f.confirm(&authority).await;
    let Outcome::Attempt(attempt) = f.store.apply(Change::ClaimRead(initial.due()), 0).unwrap()
    else {
        panic!()
    };
    let row = f.store.get(&initial.id).unwrap();
    let permit = authority.authorize(&row, Action::Read).await.unwrap();
    publish(&live, 2, "pr_checks");
    assert_eq!(permit.validate(), Err(DelegationError::Unavailable));
    assert!(permit
        .dispatch(&attempt, || 1, |_, _| panic!())
        .await
        .is_err());
    let permit = authority.authorize(&row, Action::Read).await.unwrap();

    let mut wrong = attempt.clone();
    wrong.target = "other".into();
    assert!(permit
        .dispatch(&wrong, || 2, |_, _| panic!())
        .await
        .is_err());
    let permit = authority
        .authorize(&f.store.get(&row.id).unwrap(), Action::Read)
        .await
        .unwrap();
    assert_eq!(
        permit
            .dispatch(
                &attempt,
                || 2,
                |binding, grant| {
                    assert_eq!(binding.key(), live.binding.key());
                    assert_eq!(grant, &f.grant);
                    1
                }
            )
            .await
            .unwrap(),
        1
    );
    let permit = authority
        .authorize(&f.store.get(&row.id).unwrap(), Action::Read)
        .await
        .unwrap();
    assert!(permit
        .dispatch(&attempt, || 2, |_, _| panic!())
        .await
        .is_err());
    assert!(authority.authorize(&row, Action::Read).await.is_err());
    publish(&live, 3, "other");
    assert_eq!(
        as_owner(authority.bind("alice", &f.grant)).await.err(),
        Some(DelegationError::ScopeMismatch)
    );
}

#[tokio::test]
async fn lost_registration_never_issues_evidence_for_an_existing_grant() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let pending = authority.authorize(&row, Action::Read).await.unwrap();
    f.store
        .connect()
        .unwrap()
        .execute("DELETE FROM pr_registrations WHERE role='source'", [])
        .unwrap();
    assert_eq!(pending.validate(), Err(DelegationError::ScopeMismatch));
    assert!(as_owner(authority.authorize(&row, Action::View("alice")))
        .await
        .is_err());
    assert!(Registration::install(&f.store, &f.manifest).is_err());
}

#[tokio::test]
async fn revocation_between_claim_and_dispatch_prevents_executor_handoff() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let stop = as_owner(async { Permit::control(&f.store, &row, "alice") })
        .await
        .unwrap();
    let Outcome::Attempt(attempt) = f.store.apply(Change::ClaimRead(row.due()), 0).unwrap() else {
        panic!()
    };
    stop.validate().expect("progress cannot invalidate a stop");
    as_owner(async { Permit::control(&f.store, &row, "alice") })
        .await
        .unwrap();
    assert!(authority.authorize(&row, Action::Read).await.is_err());
    let row = f.store.get(&row.id).unwrap();
    let permit = authority.authorize(&row, Action::Read).await.unwrap();
    f.store
        .apply(
            Change::Control {
                principal: "alice".into(),
                op: OperationId("stop".into()),
                id: row.id,
                version: row.control_version,
                command: Command::Revoke,
            },
            1,
        )
        .unwrap();
    assert_eq!(stop.validate(), Err(DelegationError::Conflict));
    assert!(permit
        .dispatch(&attempt, || 2, |_, _| panic!())
        .await
        .is_err());
}

#[tokio::test]
async fn independent_accounts_keep_separate_registrations_and_retirement() {
    let mut f = Fixture::new().await;
    let mut other = f.manifest.clone();
    other.definition.id = "checks-b".into();
    other.account = "B".into();
    other.source_instance = Uuid::new_v4();
    other.receiver = f.root.path().join("receiver-b");
    std::fs::write(&other.receiver, b"fixture receiver B").unwrap();
    other.destination_instance = Uuid::new_v4();
    f.config.upsert_server(other.definition.clone());
    other.definition_instance = f.config.definition_instances["checks-b"];
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = connect(&mcp);
    let a = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&a).await;
    let read = a.authorize(&row, Action::Read).await.unwrap();
    let live_b = mcp.connect("checks-b", Duration::from_secs(5));
    publish(&live_b, 1, "pr_checks");
    let b = Authority::new(
        Registration::install(&f.store, &other).unwrap(),
        &mcp.handle,
        f.chat.service(),
    )
    .await
    .unwrap();
    let mut draft = f.grant.draft().clone();
    draft.source = "checks-b".into();
    draft.account = "B".into();
    let grant_b = Grant::validate(draft, 0).unwrap();
    as_owner(b.bind("alice", &grant_b)).await.unwrap();
    assert!(b.authorize(&row, Action::Read).await.is_err());
    assert!(as_owner(a.bind("alice", &grant_b)).await.is_err());
    read.validate().expect("registering B must not retire A");
    mcp.block_config_writes();
    assert!(mcp
        .handle
        .add_server(f.manifest.definition.clone())
        .await
        .is_err());
    assert!(live.binding.is_ready());
    assert!(read.validate().is_err());
    as_owner(b.bind("alice", &grant_b)).await.unwrap();
}

#[tokio::test]
async fn rebinding_the_same_definition_retires_the_old_account() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let read = authority.authorize(&row, Action::Read).await.unwrap();
    let mut rebound = f.manifest.clone();
    rebound.account = "B".into();
    rebound.source_instance = Uuid::new_v4();
    let b = Authority::new(
        Registration::install(&f.store, &rebound).unwrap(),
        &mcp.handle,
        f.chat.service(),
    )
    .await
    .unwrap();
    assert!(read.validate().is_err());
    assert!(b.authorize(&row, Action::Read).await.is_err());
    assert!(Registration::install(&f.store, &f.manifest).is_err());
}

#[tokio::test]
async fn provider_fence_during_read_submission_can_close_the_exact_session() {
    use aleph_mcp_provider_ipc::Request;
    use tokio::time::Instant;
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let mut live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let Outcome::Attempt(attempt) = f.store.apply(Change::ClaimRead(row.due()), 0).unwrap() else {
        panic!()
    };
    assert!(authority.authorize(&row, Action::Read).await.is_err());
    let row = f.store.get(&row.id).unwrap();
    let permit = authority.authorize(&row, Action::Read).await.unwrap();
    let (source, revision, grant) = permit.read_target().unwrap();
    assert_eq!(
        (source.key(), revision, grant),
        (live.binding.key(), 1, &f.grant)
    );
    let session = live.session();
    let closed = session.clone();
    let (start, wait) = std::sync::mpsc::channel();
    let (ack, done) = std::sync::mpsc::channel();
    live.outgoing.close();
    let fence = std::thread::spawn(move || {
        wait.recv().unwrap();
        let rejected = closed
            .enqueue(Request::List, Instant::now() + Duration::from_secs(5))
            .is_err();
        ack.send(rejected && closed.is_closed()).unwrap();
    });
    let rejected = permit
        .dispatch(
            &attempt,
            || 1,
            |binding, _| {
                assert_eq!(binding.key(), live.binding.key());
                start.send(()).unwrap();
                // A status read held through provider admission would deadlock on the client's fence.
                if done.recv_timeout(Duration::from_secs(3)) != Ok(true) {
                    return false;
                }
                session
                    .enqueue(Request::List, Instant::now() + Duration::from_secs(5))
                    .is_err()
            },
        )
        .await
        .unwrap();
    fence.join().unwrap();
    assert!(
        rejected,
        "the exact session must be able to fence and refuse the read"
    );
    assert!(authority
        .authorize(&f.store.get(&row.id).unwrap(), Action::Read)
        .await
        .is_err());
}

#[tokio::test]
async fn chat_admission_does_not_invalidate_or_block_background_authorization() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let permit = authority.authorize(&row, Action::Read).await.unwrap();
    let params = serde_json::from_value(
        json!({"message":"hi", "session_key":f.chat.key.to_key_string(), "expected_revision":1}),
    )
    .unwrap();
    let _admission = as_owner(f.chat.service().send(&params, &f.chat.key))
        .await
        .unwrap();
    permit
        .validate()
        .expect("chat admission must not revoke a read");
    tokio::time::timeout(
        Duration::from_secs(2),
        authority.authorize(&row, Action::Read),
    )
    .await
    .expect("authorization must not wait for chat submission")
    .unwrap();
}

#[tokio::test]
async fn owner_can_read_history_without_a_live_catalog_or_writable_chat() {
    let f = Fixture::new().await;
    let row = {
        let mcp = ManagerFixture::from_config(f.config.clone());
        let _live = connect(&mcp);
        let authority = f.authority(&mcp).await.unwrap();
        f.confirm(&authority).await
    };
    let mcp = ManagerFixture::from_config(f.config.clone());
    let authority = f.authority(&mcp).await.unwrap();
    let view = as_owner(authority.authorize(&row, Action::View("alice")))
        .await
        .unwrap();
    assert!(view.read_target().is_err());
    f.chat
        .sessions
        .close_session(&f.chat.key, None)
        .await
        .unwrap();
    let _live = connect(&mcp);
    assert_eq!(
        authority.authorize(&row, Action::Read).await.err(),
        Some(DelegationError::ScopeMismatch)
    );
    as_owner(authority.authorize(&row, Action::View("alice")))
        .await
        .unwrap()
        .validate()
        .unwrap();
    assert!(
        f.chat
            .agents
            .set_allowed_users("second", Some(vec!["bob".into()]))
            .await
    );
    assert!(view.validate().is_err());
    assert!(as_owner(authority.authorize(&row, Action::View("alice")))
        .await
        .is_err());
}

#[tokio::test]
async fn resume_cannot_borrow_a_new_agents_permission_for_old_history() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let control = |version, op: &str, command| {
        f.store
            .apply(
                Change::Control {
                    principal: "alice".into(),
                    op: OperationId(op.into()),
                    id: row.id.clone(),
                    version,
                    command,
                },
                1,
            )
            .unwrap()
    };
    let Outcome::Projection(paused) =
        control(row.control_version, "pause", Command::Pause(Reason::Paused))
    else {
        panic!()
    };
    as_owner(f.chat.service().switch_agent(SwitchAgent {
        session_key: f.chat.key.to_key_string(),
        agent_id: "main".into(),
        expected_revision: 1,
        request_id: "change".into(),
    }))
    .await
    .unwrap();
    let resume = as_owner(authority.authorize(&paused, Action::Resume("alice")))
        .await
        .unwrap();
    let Outcome::Projection(resumed) = control(
        paused.control_version,
        "resume",
        Command::Resume(resume.binding().unwrap().clone()),
    ) else {
        panic!()
    };
    assert!(
        f.chat
            .agents
            .set_allowed_users("second", Some(vec!["bob".into()]))
            .await
    );
    authority.authorize(&resumed, Action::Read).await.unwrap();
    assert!(
        as_owner(authority.authorize(&resumed, Action::View("alice")))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn owner_can_revoke_without_any_registration_after_rollback() {
    let f = Fixture::new().await;
    let row = {
        let mcp = ManagerFixture::from_config(f.config.clone());
        let _live = connect(&mcp);
        let authority = f.authority(&mcp).await.unwrap();
        f.confirm(&authority).await
    };
    f.store
        .connect()
        .unwrap()
        .execute("DELETE FROM pr_registrations", [])
        .unwrap();
    assert!(Registration::install(&f.store, &f.manifest).is_err());
    assert!(Permit::control(&f.store, &row, "alice").is_err());
    assert!(as_owner(async { Permit::control(&f.store, &row, "bob") })
        .await
        .is_err());
    assert!(with_verified_caller_identity(
        Some("operator".into()),
        Some("bob".into()),
        true,
        None,
        Some("bob".into()),
        async { Permit::control(&f.store, &row, "bob") }
    )
    .await
    .is_err());
    let stop = as_owner(async { Permit::control(&f.store, &row, "alice") })
        .await
        .unwrap();
    assert!(stop.binding().is_none());
    stop.validate().unwrap();
    assert!(stop.read_target().is_err());
    let Outcome::Projection(revoked) = f
        .store
        .apply(
            Change::Control {
                principal: "alice".into(),
                op: OperationId("rollback-stop".into()),
                id: row.id,
                version: row.control_version,
                command: Command::Revoke,
            },
            1,
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(
        revoked.phase(),
        aleph_protocol::pr_delegation::Phase::Revoked
    );
}

#[tokio::test]
async fn replaced_receiver_and_valid_non_desktop_key_are_rejected() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let _live = connect(&mcp);
    let authority = f.authority(&mcp).await.unwrap();
    let row = f.confirm(&authority).await;
    let mut draft = f.grant.draft().clone();
    draft.session = f.chat.key.with_next_epoch().to_key_string();
    assert_eq!(
        as_owner(authority.bind("alice", &Grant::validate(draft, 0).unwrap()))
            .await
            .err(),
        Some(DelegationError::ScopeMismatch)
    );
    let permit = authority.authorize(&row, Action::Send).await.unwrap();
    std::fs::write(&f.manifest.receiver, b"replaced").unwrap();
    assert_eq!(permit.validate(), Err(DelegationError::ScopeMismatch));
    assert!(authority.authorize(&row, Action::Send).await.is_err());
}

#[tokio::test]
async fn missing_agent_loses_scope_but_lazy_load_failure_is_temporary() {
    let f = Fixture::new().await;
    let mcp = ManagerFixture::from_config(f.config.clone());
    let live = mcp.connect("checks", Duration::from_secs(5));
    let authority = f.authority(&mcp).await.unwrap();
    let error = as_owner(authority.bind("alice", &f.grant))
        .await
        .err()
        .unwrap();
    assert_eq!(error, DelegationError::Unavailable);
    publish(&live, 1, "pr_checks");
    let row = f.confirm(&authority).await;
    f.chat.agents.remove("second").await;
    let error = authority.authorize(&row, Action::Read).await.err().unwrap();
    assert_eq!(error, DelegationError::ScopeMismatch);
    f.chat
        .agents
        .register_config(
            crate::gateway::agent_instance::AgentInstanceConfig {
                agent_id: "second".into(),
                workspace: f.root.path().join("reader"),
                agent_dir: f.root.path().join("lazy-agent"),
                ..Default::default()
            },
            f.chat.sessions.clone(),
        )
        .await;
    let error = authority.authorize(&row, Action::Read).await.err().unwrap();
    assert_eq!(error, DelegationError::Unavailable);
    assert!(f.chat.agents.list().await.contains(&"second".to_string()));
}
