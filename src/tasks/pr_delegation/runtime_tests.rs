use super::{
    control::{Caller, MANAGEMENT_CONNECTION},
    domain::{DelegationError as Error, Grant},
    identity::{Action, Authority},
    identity_tests::{as_owner, connect, Fixture},
    observe::Observer,
    observe_tests::{mounted, report, text},
    runtime::{Boundary, Exclusive, Runtime, Settings},
    store::Store,
    transition::{AttemptState, Change, Command, Outcome, Row},
};
use crate::{
    gateway::caller_identity::with_verified_caller_identity,
    mcp::manager::test_support::{BindingFixture, ManagerFixture},
    tools::registration_scope::ToolRegistrationScope,
};
use aleph_mcp_provider_ipc::{CoreFrame, Diagnosis, Request, WireFailure};
use aleph_protocol::pr_delegation::{
    DelegationId, Delivery, Operation, OperationId, Phase, Reason, Reply, Version::V1,
};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const RECEIVER: &str = r#"#!/usr/bin/python3 -I
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
if (root/'mode').read_text()=='exit_later':
    while not (root/'release').exists(): time.sleep(.005)
    (root/'exiting').touch()
    sys.exit(0)
if (root/'mode').read_text()=='exit':
    sys.stdout.close()
    (root/'exiting').touch()
    sys.exit(0)
for line in sys.stdin:
    req = json.loads(line)
    with (root/'received').open('a') as log:
        log.write(line)
    mode = (root/'mode').read_text()
    ack = {k:req[k] for k in ('delegation_id','attempt_id','instance','location')}
    if mode == 'lost': break
    if mode == 'overflow':
        print('x'*8192, flush=True)
        continue
    if mode == 'late':
        while not (root/'release').exists(): time.sleep(.005)
    if mode == 'wrong': ack['location']='other'
    ack['result']='rejected' if mode == 'reject' else 'accepted'
    print(json.dumps(ack), flush=True)
    if mode == 'duplicate':
        print(json.dumps(ack), flush=True)
        ack['result']='rejected'
        print(json.dumps(ack), flush=True)
"#;

struct Rig {
    f: Fixture,
    _manager: ManagerFixture,
    _mount: ToolRegistrationScope,
    authority: Authority,
    observer: Arc<Observer>,
    clock: Arc<AtomicI64>,
    id: DelegationId,
}

impl Rig {
    async fn new(mode: &str, reads: u32) -> (Self, BindingFixture) {
        let mut f = Fixture::new().await;
        let mut draft = f.grant.draft().clone();
        draft.read_limit = reads;
        f.grant = Grant::validate(draft, 0).unwrap();
        fs::write(&f.manifest.receiver, RECEIVER).unwrap();
        fs::set_permissions(&f.manifest.receiver, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(f.manifest.root.join("mode"), mode).unwrap();
        let manager = ManagerFixture::from_config(f.config.clone());
        let authority = f.authority(&manager).await.unwrap();
        let live = connect(&manager);
        let (observer, _, mount, clock, _) = mounted(&f, &live).await;
        let id = f.confirm(&authority).await.id;
        (
            Self {
                f,
                _manager: manager,
                _mount: mount,
                authority,
                observer: Arc::new(observer),
                clock,
                id,
            },
            live,
        )
    }

    fn settings(&self) -> Settings {
        let clock = self.clock.clone();
        Settings::new(move || clock.load(Ordering::SeqCst))
    }

    fn build(&self, settings: Settings) -> Runtime {
        Runtime::new(
            Arc::new(Exclusive::acquire(&self.f.store).unwrap()),
            [self.authority.clone()],
            self.observer.clone(),
            settings,
        )
        .unwrap()
    }

    async fn start(&self) -> Runtime {
        let rt = self.build(self.settings());
        rt.recover(self.now()).await.unwrap();
        rt
    }

    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }
    fn at(&self, now: i64) {
        self.clock.store(now, Ordering::SeqCst);
    }
    fn row(&self) -> Row {
        self.f.store.get(&self.id).unwrap()
    }
    fn control(&self, command: Command) {
        let row = self.row();
        self.f
            .store
            .apply(
                Change::Control {
                    principal: "alice".into(),
                    op: OperationId(format!("op{}", row.control_version)),
                    id: self.id.clone(),
                    version: row.control_version,
                    command,
                },
                self.now(),
            )
            .unwrap();
    }
    fn calls(&self) -> Vec<Value> {
        fs::read_to_string(self.f.manifest.root.join("received"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    async fn tick(&self, rt: &Runtime, live: &mut BindingFixture, snapshot: Value) {
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(rt.tick(self.now()), reply(live, snapshot))
        })
        .await
        .unwrap();
        assert!(result.unwrap() > 0);
        assert!(live.outgoing.try_recv().is_err());
    }
}

async fn reply(live: &mut BindingFixture, snapshot: Value) {
    let Some(CoreFrame::Request {
        id,
        request: Request::CallTool { .. },
    }) = live.outgoing.recv().await
    else {
        panic!()
    };
    live.session().reply_for_test(id, text(snapshot));
}

#[tokio::test]
async fn stop_at_each_boundary() {
    use Boundary::*;
    for boundary in [
        BeforeRead,
        ReadClaimed,
        BeforeSend,
        SendClaimed,
        BeforeReceipt,
    ] {
        let (rig, mut live) = Rig::new("ok", 3).await;
        let reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let mut settings = rig.settings();
        let (hit, resume) = (reached.clone(), release.clone());
        settings.barrier = Some(Arc::new(move |stage, _| {
            let (hit, resume) = (hit.clone(), resume.clone());
            Box::pin(async move {
                if stage == boundary {
                    hit.notify_one();
                    resume.notified().await;
                }
            })
        }));
        let rt = rig.build(settings);
        rt.recover(1).await.unwrap();
        let stop = async {
            if !matches!(boundary, BeforeRead | ReadClaimed) {
                reply(&mut live, report()).await;
            }
            reached.notified().await;
            rig.control(Command::Revoke);
            let count = rig.f.store.attempts(&rig.id).unwrap().len();
            release.notify_one();
            count
        };
        let (result, count) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(rt.tick(1), stop)
        })
        .await
        .unwrap();
        result.unwrap();
        rt.tick(2).await.unwrap();
        let new_admissions_after_stop = rig.f.store.attempts(&rig.id).unwrap().len() - count;
        assert_eq!(new_admissions_after_stop, 0);
        assert_eq!(rig.row().phase(), Phase::Revoked);
        assert!(live.outgoing.try_recv().is_err());
        assert_eq!(rig.calls().len(), usize::from(boundary == BeforeReceipt));
        if matches!(boundary, ReadClaimed | SendClaimed) {
            assert_eq!(
                rig.row().latest.unwrap().state,
                AttemptState::NotDispatched(Reason::Revoked)
            );
        }
        match boundary {
            SendClaimed => assert_eq!(rig.row().delivery(), Delivery::NotSent),
            BeforeReceipt => assert_eq!(rig.row().delivery(), Delivery::Delivered),
            _ => assert_eq!(rig.row().delivery(), Delivery::Unused),
        }
        rt.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn expired_last_read() {
    for finish in [719_999, 720_000] {
        let (rig, mut live) = Rig::new("ok", 1).await;
        let rt = rig.start().await;
        let (result, ()) = tokio::join!(rt.tick(1), async {
            let Some(CoreFrame::Request { id, .. }) = live.outgoing.recv().await else {
                panic!()
            };
            rig.at(finish);
            live.session().reply_for_test(id, text(report()));
        });
        result.unwrap();
        assert_eq!(rig.row().remaining_reads(), 0);
        if finish < 720_000 {
            assert_eq!(rig.row().delivery(), Delivery::Delivered);
            let calls = rig.calls();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0]["facts"]["observed_at"], finish);
            assert_eq!(calls[0]["facts"]["head"], "h2");
            assert_eq!(calls[0]["location"], "inbox");
        } else {
            assert!(rig.calls().is_empty());
            assert_eq!(rig.row().phase(), Phase::Expired);
        }
        rt.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn unknown_survives_two_restarts() {
    for mode in ["lost", "wrong", "overflow"] {
        let (rig, mut live) = Rig::new(mode, 3).await;
        let mut settings = rig.settings();
        settings.send_timeout = Duration::from_millis(500);
        let rt = rig.build(settings);
        rt.recover(1).await.unwrap();
        rig.tick(&rt, &mut live, report()).await;
        rt.shutdown().await.unwrap();
        for _ in 0..2 {
            rig.at(720_001);
            let restarted = rig.start().await;
            restarted.tick(rig.now()).await.unwrap();
            let delivery = rig.row().delivery();
            assert_eq!(delivery, Delivery::Unknown);
            let sink_calls = rig.calls().len();
            assert!(sink_calls <= 1);
            assert_eq!(sink_calls, 1);
            restarted.shutdown().await.unwrap();
        }
    }
}

#[tokio::test]
async fn rollback_never_rearms() {
    let (rig, mut live) = Rig::new("ok", 12).await;
    let rt = rig.start().await;
    rig.at(50_000);
    rig.tick(
        &rt,
        &mut live,
        json!({"status":"rate_limited","retry_at":400_000}),
    )
    .await;
    assert_eq!(rig.row().progress.next_read, Some(400_000));
    rt.shutdown().await.unwrap();
    rig.at(49_999);
    let restarted = rig.start().await;
    assert_eq!(rig.row().reason(), Some(Reason::ClockRollback));
    rig.control(Command::Pause(Reason::Paused));
    assert_eq!(rig.row().reason(), Some(Reason::ClockRollback));
    rig.at(401_000);
    restarted.tick(rig.now()).await.unwrap();
    assert!(live.outgoing.try_recv().is_err());
    assert_eq!(rig.row().progress.reads_used, 1);
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn recovery_pages_past_future_paused_and_terminal_work() {
    let (rig, _live) = Rig::new("ok", 3).await;
    let binding = rig.row().binding;
    let mut ids = Vec::new();
    for i in 0..75 {
        let Outcome::Projection(row) = rig
            .f
            .store
            .apply(
                Change::Confirm {
                    op: OperationId(format!("confirm{i}")),
                    grant: rig.f.grant.clone(),
                    binding: binding.clone(),
                },
                0,
            )
            .unwrap()
        else {
            panic!()
        };
        rig.f.store.apply(Change::ClaimRead(row.due()), 1).unwrap();
        if i % 3 != 0 {
            rig.f
                .store
                .apply(
                    Change::Control {
                        principal: "alice".into(),
                        op: OperationId(format!("stop{i}")),
                        id: row.id.clone(),
                        version: 1,
                        command: if i % 3 == 1 {
                            Command::Revoke
                        } else {
                            Command::Pause(Reason::Paused)
                        },
                    },
                    1,
                )
                .unwrap();
        }
        ids.push(row.id.clone());
    }
    let rt = rig.start().await;
    let other = Store::open(&rig.f.manifest.root.join("tasks.db")).unwrap();
    assert!(Exclusive::acquire(&other).is_err());
    for id in ids {
        let row = other.get(&id).unwrap();
        assert_eq!(row.progress.reads_used, 1);
        assert_eq!(
            row.latest.unwrap().state,
            AttemptState::Failed(Reason::Restarted)
        );
    }
    rt.shutdown().await.unwrap();
    assert!(Exclusive::acquire(&other).is_ok());
}

#[tokio::test]
async fn same_agent_id_recreated_between_rounds_loses_old_permit() {
    let (rig, _live) = Rig::new("ok", 3).await;
    let row = rig.row();
    let agents = &rig.f.chat.agents;
    let config = agents.get("second").await.unwrap().config().clone();
    agents.remove("second").await.unwrap();
    agents
        .register_config(config, rig.f.chat.sessions.clone())
        .await;
    assert!(matches!(
        rig.authority.authorize(&row, Action::Read).await,
        Err(Error::ScopeMismatch)
    ));
    let rt = rig.start().await;
    rt.tick(1).await.unwrap();
    assert_eq!(rig.row().phase(), Phase::Paused);
    assert_eq!(rig.row().progress.reads_used, 0);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_run_stops_and_unlocks() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let rt = rig.build(rig.settings());
    let cancel = CancellationToken::new();
    let run = rt.run(cancel.clone());
    fn require_send<T: Send>(_: &T) {}
    require_send(&run);
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, async {
            live.outgoing.recv().await.unwrap();
            cancel.cancel();
        })
    })
    .await
    .unwrap();
    result.unwrap();
    assert!(Exclusive::acquire(&rig.f.store).is_ok());
    assert!(rt.tick(2).await.is_err());
    assert!(!rig.row().latest.unwrap().pending());
}

#[tokio::test]
async fn matching_late_receipt_resolves_unknown_after_stop() {
    let (rig, mut live) = Rig::new("late", 3).await;
    let mut settings = rig.settings();
    settings.send_timeout = Duration::from_millis(500);
    let rt = rig.build(settings);
    rt.recover(1).await.unwrap();
    let ((), ()) = tokio::join!(rig.tick(&rt, &mut live, report()), async {
        tokio::time::timeout(Duration::from_secs(4), async {
            while !rig.f.manifest.root.join("received").exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        rig.control(Command::Revoke);
    });
    assert_eq!(rig.row().delivery(), Delivery::Unknown);
    fs::write(rig.f.manifest.root.join("release"), []).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while rig.row().delivery() == Delivery::Unknown {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(rig.row().phase(), Phase::Revoked);
    assert_eq!(rig.row().delivery(), Delivery::Delivered);
    assert_eq!(rig.calls().len(), 1);
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn rejection_and_conflicting_duplicate_do_not_reopen() {
    for mode in ["reject", "duplicate"] {
        let (rig, mut live) = Rig::new(mode, 3).await;
        let rt = rig.start().await;
        rig.tick(&rt, &mut live, report()).await;
        if mode == "reject" {
            assert_eq!(rig.row().delivery(), Delivery::Rejected);
        } else {
            tokio::time::timeout(Duration::from_secs(3), async {
                while !rig.row().latest.unwrap().conflicting_receipt {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(rig.row().delivery(), Delivery::Delivered);
        }
        rig.at(400_000);
        rt.tick(rig.now()).await.unwrap();
        assert_eq!(rig.row().remaining_sends(), 0);
        assert_eq!(rig.calls().len(), 1);
        rt.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn actual_dispatched_status_outweighs_provider_not_dispatched() {
    let (rig, mut live) = Rig::new("ok", 12).await;
    let rt = rig.start().await;
    tokio::time::pause();
    for (at, next) in [(1, 120001), (120001, 360001)] {
        rig.at(at);
        let (result, ()) = tokio::join!(rt.tick(at), async {
            let Some(CoreFrame::Request { id, .. }) = live.outgoing.recv().await else {
                panic!()
            };
            live.session().reply_for_test(
                id,
                Err(WireFailure::NotDispatched {
                    diagnosis: Diagnosis::Capacity,
                }),
            );
        });
        result.unwrap();
        let row = rig.row();
        assert_eq!(row.progress.next_read, Some(next));
        assert_eq!(
            row.latest.unwrap().state,
            AttemptState::Failed(Reason::Unavailable)
        );
        rig.at(next);
        rt.tick(next).await.unwrap();
        assert!(live.outgoing.try_recv().is_err());
        tokio::time::advance(Duration::from_millis((next - at) as u64)).await;
    }
    let mut passed = report();
    passed["status"] = json!("passed");
    passed.as_object_mut().unwrap().remove("failed_step");
    rig.tick(&rt, &mut live, passed).await;
    assert_eq!(rig.row().progress.next_read, Some(420001));
    assert_eq!(rig.row().progress.reads_used, 3);
    assert!(rig.calls().is_empty());
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn rate_limit_survives_pause_and_new_observation_after_restart() {
    let (rig, mut live) = Rig::new("ok", 12).await;
    let rt = rig.start().await;
    let (result, ()) = tokio::join!(rt.tick(1), async {
        let Some(CoreFrame::Request { id, .. }) = live.outgoing.recv().await else {
            panic!()
        };
        rig.control(Command::Pause(Reason::Paused));
        live.session().reply_for_test(
            id,
            text(json!({"status":"rate_limited","retry_at":300_000})),
        );
    });
    result.unwrap();
    assert_eq!(rig.row().phase(), Phase::Paused);
    assert_eq!(rig.row().progress.next_read, Some(300_000));
    rig.at(220_000);
    rt.tick(rig.now()).await.unwrap();
    assert!(live.outgoing.try_recv().is_err());
    rt.shutdown().await.unwrap();
    let restarted = rig.start().await;
    rig.control(Command::Resume(rig.row().binding));
    rig.at(299_999);
    restarted.tick(rig.now()).await.unwrap();
    assert!(live.outgoing.try_recv().is_err());
    rig.at(300_000);
    let mut snapshot = report();
    snapshot["head"] = json!("fresh");
    rig.tick(&restarted, &mut live, snapshot).await;
    assert_eq!(rig.calls()[0]["facts"]["head"], "fresh");
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn zero_global_ceiling_is_separate_from_budget_exhaustion() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let mut settings = rig.settings();
    settings.read_ceiling = Some(0);
    let rt = rig.build(settings);
    rt.recover(1).await.unwrap();
    rt.tick(1).await.unwrap();
    assert_eq!(rig.row().reason(), Some(Reason::RateLimited));
    assert_eq!(rig.row().progress.reads_used, 0);
    assert!(live.outgoing.try_recv().is_err());
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn foreign_source_cannot_grant_a_read() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let mut draft = rig.f.grant.draft().clone();
    draft.source = "other-domain".into();
    let Outcome::Projection(other) = rig
        .f
        .store
        .apply(
            Change::Confirm {
                op: OperationId("other".into()),
                grant: Grant::validate(draft, 0).unwrap(),
                binding: rig.row().binding,
            },
            0,
        )
        .unwrap()
    else {
        panic!()
    };
    rig.control(Command::Pause(Reason::Paused));
    let restarted = rig.start().await;
    restarted.tick(1).await.unwrap();
    let foreign = rig.f.store.get(&other.id).unwrap();
    assert_eq!(foreign.reason(), Some(Reason::Forbidden));
    assert_eq!(foreign.progress.reads_used, 0);
    assert!(live.outgoing.try_recv().is_err());
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn read_contract_failure_pauses_instead_of_retrying() {
    let (rig, mut live) = Rig::new("ok", 12).await;
    let rt = rig.start().await;
    rig.tick(&rt, &mut live, json!({"status":"unrecognized"}))
        .await;
    assert_eq!(rig.row().phase(), Phase::Paused);
    assert_eq!(rig.row().reason(), Some(Reason::InvalidSnapshot));
    rig.control(Command::Pause(Reason::Paused));
    assert_eq!(rig.row().reason(), Some(Reason::InvalidSnapshot));
    rig.at(720000);
    rt.tick(720000).await.unwrap();
    assert_eq!(rig.row().phase(), Phase::Expired);
    assert_eq!(rig.row().progress.reads_used, 1);
    assert!(rig.calls().is_empty());
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn second_process_cannot_recover_a_live_admission() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let rt = rig.start().await;
    let try_lock = || {
        std::process::Command::new("/usr/bin/python3")
            .env_clear()
            .args([
                "-I",
                "-c",
                r#"
import fcntl,sys
with open(sys.argv[1],'r+') as f:
    try: fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)
    except BlockingIOError: sys.exit(42)
"#,
            ])
            .arg(rig.f.manifest.root.join("tasks.db.pr-delegation.lock"))
            .status()
            .unwrap()
            .code()
    };
    let (result, ()) = tokio::join!(rt.tick(1), async {
        let Some(CoreFrame::Request { id, .. }) = live.outgoing.recv().await else {
            panic!()
        };
        assert_eq!(try_lock(), Some(42));
        assert_eq!(rig.row().phase(), Phase::Reading);
        rig.control(Command::Revoke);
        live.session().reply_for_test(id, text(report()));
    });
    result.unwrap();
    assert_eq!(rig.row().phase(), Phase::Revoked);
    assert!(rig.row().progress.observation.is_none());
    assert!(rig.calls().is_empty());
    rt.shutdown().await.unwrap();
    assert_eq!(try_lock(), Some(0));
}

#[tokio::test]
async fn run_wakes_on_resume_and_skips_earlier_changes() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    rig.control(Command::Pause(Reason::Paused));
    let rt = rig.build(rig.settings());
    let cancel = CancellationToken::new();
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(rt.run(cancel.clone()), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(live.outgoing.try_recv().is_err());
            rig.at(20_000);
            rig.control(Command::Resume(rig.row().binding));
            reply(&mut live, report()).await;
            while rig.row().delivery() != Delivery::Delivered {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            cancel.cancel();
        })
    })
    .await
    .unwrap();
    result.unwrap();
    assert_eq!(rig.row().progress.reads_used, 1);
    assert_eq!(rig.calls().len(), 1);
}

#[tokio::test]
async fn a_candidate_and_unacknowledged_send_are_recovered_before_deadline() {
    use super::{domain::Snapshot, transition::Settlement};
    for pending_send in [false, true] {
        let (rig, mut live) = Rig::new("ok", 3).await;
        let store = &rig.f.store;
        let Outcome::Attempt(read) = store.apply(Change::ClaimRead(rig.row().due()), 0).unwrap()
        else {
            panic!()
        };
        let permit = rig
            .authority
            .authorize(&rig.row(), Action::Read)
            .await
            .unwrap();
        let (snapshot, ()) =
            tokio::join!(rig.observer.read(&read, permit), reply(&mut live, report()));
        assert_eq!(
            snapshot.unwrap(),
            Snapshot::parse(&rig.f.grant, report()).unwrap()
        );
        store
            .apply(
                Change::Settle {
                    id: rig.id.clone(),
                    attempt: read.id,
                    result: Settlement::Observed(Snapshot::parse(&rig.f.grant, report()).unwrap()),
                },
                1,
            )
            .unwrap();
        if pending_send {
            store.apply(Change::ClaimSend(rig.row().due()), 1).unwrap();
            let cancelled = rig.build(rig.settings());
            let cancel = CancellationToken::new();
            cancel.cancel();
            cancelled.run(cancel).await.unwrap();
            assert_ne!(rig.row().delivery(), Delivery::NotSent);
        }
        let rt = rig.start().await;
        rt.tick(1).await.unwrap();
        if pending_send {
            assert_eq!(rig.row().delivery(), Delivery::Unknown);
        } else {
            assert_eq!(rig.row().phase(), Phase::Waiting);
            assert_eq!(rig.row().progress.next_read, Some(240_000));
        }
        assert!(rig.calls().is_empty());
        rt.shutdown().await.unwrap();
        rig.at(720000);
        let restarted = rig.start().await;
        if !pending_send {
            assert_eq!(rig.row().phase(), Phase::Expired);
        }
        assert_eq!(rig.row().progress.reads_used, 1);
        restarted.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn resume_behind_a_full_page_wakes_the_next_scan() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let store = rig.f.store.clone();
    let mut first = rig.id.clone();
    for i in 0..32 {
        let Outcome::Projection(row) = store
            .apply(
                Change::Confirm {
                    op: OperationId(format!("page{i}")),
                    grant: rig.f.grant.clone(),
                    binding: rig.row().binding,
                },
                0,
            )
            .unwrap()
        else {
            panic!()
        };
        if row.id.0 < first.0 {
            first = row.id.clone()
        }
    }
    let update = move |id: DelegationId, command| {
        let version = store.get(&id).unwrap().control_version;
        store
            .apply(
                Change::Control {
                    principal: "alice".into(),
                    op: OperationId(format!("{}-{version}", id.0)),
                    id,
                    version,
                    command,
                },
                1,
            )
            .unwrap();
    };
    update(first.clone(), Command::Pause(Reason::Paused));
    let mut settings = rig.settings();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let resume = std::sync::Mutex::new(Some(rig.row().binding));
    settings.barrier = Some(Arc::new(move |stage, id| {
        assert_eq!(stage, Boundary::BeforeRead);
        if first == id {
            stop.cancel()
        } else if let Some(binding) = resume.lock().unwrap().take() {
            update(first.clone(), Command::Resume(binding))
        }
        update(id, Command::Revoke);
        Box::pin(async {})
    }));
    let rt = rig.build(settings);
    tokio::time::timeout(Duration::from_secs(4), rt.run(cancel))
        .await
        .unwrap()
        .unwrap();
    assert!(live.outgoing.try_recv().is_err());
    assert!(rig.calls().is_empty());
}

impl Rig {
    fn another(&self, op: &str) -> Row {
        let Outcome::Projection(row) = self
            .f
            .store
            .apply(
                Change::Confirm {
                    op: OperationId(op.into()),
                    grant: self.f.grant.clone(),
                    binding: self.row().binding,
                },
                0,
            )
            .unwrap()
        else {
            panic!()
        };
        *row
    }

    async fn manage(&self, rt: &Runtime, operation: Operation) -> Reply {
        let (tx, rx) = tokio::sync::watch::channel(());
        let reply = with_verified_caller_identity(
            Some("operator".into()),
            Some("alice".into()),
            true,
            Some("panel".into()),
            Some("alice".into()),
            MANAGEMENT_CONNECTION.scope(rx, async {
                rt.control()
                    .invoke(Caller::current().unwrap(), operation)
                    .await
                    .unwrap()
            }),
        )
        .await;
        drop(tx);
        reply
    }

    async fn revoke(&self, rt: &Runtime) {
        let Reply::Detail { view, .. } = self
            .manage(
                rt,
                Operation::Revoke {
                    version: V1,
                    operation_id: OperationId("revoke-runtime".into()),
                    delegation_id: self.id.clone(),
                    control_version: self.row().control_version,
                },
            )
            .await
        else {
            panic!()
        };
        assert_eq!(view.phase, Phase::Revoked);
    }
}

#[tokio::test]
async fn malformed_rows_cannot_block_recovery_pagination_delivery_or_control() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let store = &rig.f.store;
    let mut corrupt = Vec::new();
    for i in 0..68 {
        let row = rig.another(&format!("bad{i}"));
        let damage = match i % 4 {
            0 => "binding=json_remove(binding,'$.agent_stamp')",
            1 => "draft=json_set(draft,'$.read_limit',0)",
            2 => "progress='private-unknown-format'",
            _ => "control_version='private-invalid-version'",
        };
        store
            .connect()
            .unwrap()
            .execute(
                &format!("UPDATE pr_delegations SET {damage} WHERE id=?"),
                [&row.id.0],
            )
            .unwrap();
        corrupt.push(row.id);
    }
    let rt = rig.start().await;
    let Reply::List { views, .. } = rig
        .manage(
            &rt,
            Operation::List {
                version: V1,
                include_presets: false,
            },
        )
        .await
    else {
        panic!()
    };
    assert_eq!(views.len(), 1);
    for id in &corrupt {
        let error = store.get(id).unwrap_err();
        assert_eq!(error.to_string(), "invalid persisted PR delegation row");
    }
    rig.revoke(&rt).await;
    let good = rig.another("healthy");
    let run = async {
        for _ in 0..3 {
            rt.tick(1).await.unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(run, reply(&mut live, report()))
    })
    .await
    .unwrap();
    assert_eq!(store.get(&good.id).unwrap().delivery(), Delivery::Delivered);
    rt.shutdown().await.unwrap();
    let restarted = rig.start().await;
    for _ in 0..3 {
        restarted.tick(1).await.unwrap();
    }
    assert!(live.outgoing.try_recv().is_err());
    for id in corrupt {
        assert!(store.attempts(&id).unwrap().is_empty())
    }
    assert_eq!(rig.calls().len(), 1);
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn sqlite_busy_retries_without_reissuing_side_effects() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let rt = rig.start().await;
    rig.f
        .store
        .connect()
        .unwrap()
        .busy_timeout(Duration::ZERO)
        .unwrap();
    let other = Store::open(&rig.f.manifest.root.join("tasks.db")).unwrap();
    let conn = other.connect().unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let cancel = CancellationToken::new();
    let run = rt.run(cancel.clone());
    tokio::pin!(run);
    tokio::select! {result=&mut run=>panic!("stopped on busy {result:?}"),_=tokio::time::sleep(Duration::from_millis(35))=>()}
    assert!(live.outgoing.try_recv().is_err());
    conn.execute_batch("ROLLBACK").unwrap();
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(&mut run, async {
            let Some(CoreFrame::Request { id, .. }) = live.outgoing.recv().await else {
                panic!()
            };
            conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            live.session().reply_for_test(id, text(report()));
            tokio::time::sleep(Duration::from_millis(35)).await;
            conn.execute_batch("ROLLBACK").unwrap();
            while rig.row().delivery() != Delivery::Delivered {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            cancel.cancel();
        })
    })
    .await
    .unwrap();
    result.unwrap();
    assert_eq!(rig.calls().len(), 1);
    assert_eq!(rig.row().progress.reads_used, 1);
    assert!(live.outgoing.try_recv().is_err());
}

#[tokio::test]
async fn permanent_storage_error_stops_scheduling_but_keeps_view_and_revoke() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let rt = rig.start().await;
    rig.f.store.connect().unwrap().execute_batch("CREATE TEMP TRIGGER deny_attempt BEFORE INSERT ON pr_delegation_attempts BEGIN SELECT RAISE(FAIL,'storage fault'); END").unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(3), rt.run(CancellationToken::new()))
            .await
            .unwrap(),
        Err(Error::Storage(_))
    ));
    let Reply::List { views, presets, .. } = rig
        .manage(
            &rt,
            Operation::List {
                version: V1,
                include_presets: true,
            },
        )
        .await
    else {
        panic!()
    };
    assert_eq!(presets, Some(vec![]));
    assert_eq!(views.len(), 1);
    assert!(rt.tick(1).await.is_err());
    assert!(Exclusive::acquire(&rig.f.store).is_err());
    rig.revoke(&rt).await;
    assert!(live.outgoing.try_recv().is_err());
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn dead_receiver_prevents_even_the_first_read() {
    let (rig, mut live) = Rig::new("exit", 3).await;
    let mut settings = rig.settings();
    settings.read_timeout = Duration::from_millis(200);
    let rt = rig.build(settings);
    rt.recover(1).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !rig.f.manifest.root.join("exiting").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    for now in [1, 480_000] {
        rig.at(now);
        rt.tick(now).await.unwrap();
    }
    assert_eq!(rig.row().progress.reads_used, 0);
    assert_eq!(rig.row().phase(), Phase::Waiting);
    assert_eq!(rig.row().reason(), Some(Reason::Disconnected));
    assert_eq!(rig.row().progress.next_read, Some(480_001));
    assert!(live.outgoing.try_recv().is_err());
    rt.shutdown().await.unwrap();
    fs::write(rig.f.manifest.root.join("mode"), "ok").unwrap();
    let restarted = rig.start().await;
    restarted.tick(rig.now()).await.unwrap();
    assert!(live.outgoing.try_recv().is_err());
    rig.at(480_001);
    rig.tick(&restarted, &mut live, report()).await;
    assert_eq!(rig.row().delivery(), Delivery::Delivered);
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn simulation_ceiling_is_aggregate_durable_and_preserves_grant() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let peer = rig.another("peer");
    let mut settings = rig.settings();
    settings.read_ceiling = Some(1);
    settings.read_timeout = Duration::from_millis(500);
    let rt = rig.build(settings);
    rt.recover(1).await.unwrap();
    let (result, ()) = tokio::join!(rt.tick(1), reply(&mut live, report()));
    result.unwrap();
    let rows = [rig.row(), rig.f.store.get(&peer.id).unwrap()];
    assert_eq!(rows.iter().map(|r| r.progress.reads_used).sum::<u32>(), 1);
    let limited = rows.iter().find(|r| r.progress.reads_used == 0).unwrap();
    assert_eq!(limited.remaining_reads(), 3);
    assert_eq!(limited.reason(), Some(Reason::RateLimited));
    assert_eq!(limited.phase(), Phase::Paused);
    rt.shutdown().await.unwrap();
    let third = rig.another("third");
    let mut settings = rig.settings();
    settings.read_ceiling = Some(10);
    settings.read_timeout = Duration::from_millis(500);
    let restarted = rig.build(settings);
    restarted.recover(1).await.unwrap();
    restarted.tick(1).await.unwrap();
    assert_eq!(
        rig.f.store.get(&third.id).unwrap().reason(),
        Some(Reason::RateLimited)
    );
    assert!(live.outgoing.try_recv().is_err());
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn direct_shutdown_while_waiting_for_the_submission_lock_prevents_dispatch() {
    use Boundary::*;
    for stage in [ReadClaimed, SendClaimed, BeforeRead, BeforeSend] {
        let (rig, mut live) = Rig::new("ok", 3).await;
        let mut settings = rig.settings();
        settings.read_timeout = Duration::from_millis(500);
        let hit = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let (signal, resume) = (hit.clone(), release.clone());
        settings.barrier = Some(Arc::new(move |at, _| {
            let (signal, resume) = (signal.clone(), resume.clone());
            Box::pin(async move {
                if at == stage {
                    signal.notify_one();
                    resume.notified().await;
                }
            })
        }));
        let rt = rig.build(settings);
        rt.recover(1).await.unwrap();
        let shutdown = async {
            if matches!(stage, BeforeSend | SendClaimed) {
                reply(&mut live, report()).await;
            }
            hit.notified().await;
            let chat = &rig.f.chat;
            let params=serde_json::from_value(json!({"message":"hi","session_key":chat.key.to_key_string(),"expected_revision":1})).unwrap();
            let admission = as_owner(chat.service().send(&params, &chat.key))
                .await
                .unwrap();
            release.notify_one();
            if stage == ReadClaimed {
                rig.observer.reserved.notified().await;
            } else {
                tokio::task::yield_now().await;
            }
            let stopping = rt.shutdown();
            tokio::pin!(stopping);
            assert!(futures::poll!(&mut stopping).is_pending());
            drop(admission);
            stopping.await.unwrap();
        };
        let (_, ()) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(rt.tick(1), shutdown)
        })
        .await
        .unwrap();
        assert!(
            live.outgoing.try_recv().is_err(),
            "unexpected read at {stage:?}"
        );
        assert!(rig.calls().is_empty(), "unexpected send at {stage:?}");
        let attempts = rig.f.store.attempts(&rig.id).unwrap();
        assert_eq!(
            attempts.len(),
            match stage {
                BeforeRead => 0,
                ReadClaimed | BeforeSend => 1,
                SendClaimed => 2,
                _ => unreachable!(),
            }
        );
        if matches!(stage, ReadClaimed | SendClaimed) {
            assert_eq!(
                attempts.last().unwrap().state,
                AttemptState::NotDispatched(Reason::Restarted)
            );
        }
    }
}

#[tokio::test]
async fn direct_shutdown_after_service_read_blocks_send_admission() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let rt = rig.start().await;
    let stop = async {
        let Some(CoreFrame::Request { id, .. }) = live.outgoing.recv().await else {
            panic!()
        };
        let stopping = rt.shutdown();
        tokio::pin!(stopping);
        assert!(futures::poll!(&mut stopping).is_pending());
        live.session().reply_for_test(id, text(report()));
        stopping.await.unwrap();
    };
    let _ = tokio::join!(rt.tick(1), stop);
    assert_eq!(rig.f.store.attempts(&rig.id).unwrap().len(), 1);
    assert!(rig.calls().is_empty());
}

#[tokio::test]
async fn direct_shutdown_after_pipe_write_never_replays() {
    let (rig, mut live) = Rig::new("late", 3).await;
    let mut settings = rig.settings();
    settings.send_timeout = Duration::from_secs(20);
    let rt = rig.build(settings);
    rt.recover(1).await.unwrap();
    let stop = async {
        reply(&mut live, report()).await;
        while !rig.f.manifest.root.join("received").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        rt.shutdown().await.unwrap();
    };
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(rt.tick(1), stop)
    })
    .await
    .unwrap();
    assert_eq!(rig.row().delivery(), Delivery::Unknown);
    let restarted = rig.start().await;
    restarted.tick(1).await.unwrap();
    assert_eq!(rig.calls().len(), 1);
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn failed_initial_recovery_keeps_owner_stop_available() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let rt = rig.build(rig.settings());
    rig.f.store.connect().unwrap().execute_batch("CREATE TEMP TRIGGER deny_clock BEFORE INSERT ON pr_delegation_clock BEGIN SELECT RAISE(FAIL,'storage fault'); END").unwrap();
    assert!(matches!(rt.recover(1).await, Err(Error::Storage(_))));
    rig.revoke(&rt).await;
    assert!(live.outgoing.try_recv().is_err());
    assert!(matches!(rt.shutdown().await, Err(Error::Storage(_))));
}

#[tokio::test]
async fn permanent_receipt_commit_failure_is_visible_and_does_not_replay() {
    let (rig, mut live) = Rig::new("ok", 3).await;
    let rt = rig.start().await;
    rig.f.store.connect().unwrap().execute_batch("CREATE TEMP TRIGGER deny_receipt BEFORE UPDATE ON pr_delegation_attempts WHEN NEW.record LIKE '%Delivered%' BEGIN SELECT RAISE(FAIL,'storage fault'); END").unwrap();
    let (result, ()) = tokio::time::timeout(Duration::from_secs(4), async {
        tokio::join!(rt.run(CancellationToken::new()), reply(&mut live, report()))
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Storage(_))), "{result:?}");
    let Reply::List { views, .. } = rig
        .manage(
            &rt,
            Operation::List {
                version: V1,
                include_presets: false,
            },
        )
        .await
    else {
        panic!()
    };
    assert_eq!(views.len(), 1);
    assert!(matches!(rt.shutdown().await, Err(Error::Storage(_))));
    assert_eq!(rig.row().delivery(), Delivery::Unknown);
    let restart = rig.start().await;
    restart.tick(1).await.unwrap();
    restart.shutdown().await.unwrap();
    assert_eq!(rig.calls().len(), 1);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DuringLock {
    Continue,
    Expire,
    Revoke,
    RemoveAgent,
    Stop,
}

async fn busy_boundary(stage: Boundary, change: DuringLock) {
    use Boundary::*;
    let (rig, mut live) = Rig::new("ok", 1).await;
    rig.f
        .store
        .connect()
        .unwrap()
        .busy_timeout(Duration::ZERO)
        .unwrap();
    let other = Store::open(&rig.f.manifest.root.join("tasks.db")).unwrap();
    let mut settings = rig.settings();
    let hit = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (signal, resume) = (hit.clone(), release.clone());
    let first = std::sync::atomic::AtomicBool::new(true);
    settings.barrier = Some(Arc::new(move |at, _| {
        let pause = at == stage && first.swap(false, Ordering::SeqCst);
        let (signal, resume) = (signal.clone(), resume.clone());
        Box::pin(async move {
            if pause {
                signal.notify_one();
                resume.notified().await;
            }
        })
    }));
    let rt = rig.build(settings);
    let cancel = CancellationToken::new();
    let run = rt.run(cancel.clone());
    let lock = async {
        if !matches!(stage, BeforeRead | ReadClaimed) {
            reply(&mut live, report()).await;
        }
        hit.notified().await;
        let conn = other.connect().unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        release.notify_one();
        // The T5 journal can delay dispatch under load. Hold the lock until the
        // targeted transaction actually encounters SQLite contention.
        rig.f.store.write_busy.notified().await;
        assert!(live.outgoing.try_recv().is_err());
        if stage != BeforeReceipt {
            assert!(rig.calls().is_empty());
        }
        if change == DuringLock::Stop {
            cancel.cancel();
            tokio::task::yield_now().await;
        }
        conn.execute_batch("ROLLBACK").unwrap();
        match change {
            DuringLock::Revoke => rig.control(Command::Revoke),
            DuringLock::Expire => rig.at(720000),
            DuringLock::RemoveAgent => {
                rig.f.chat.agents.remove("second").await.unwrap();
            }
            DuringLock::Stop => return,
            DuringLock::Continue => {}
        }
        if stage == BeforeRead {
            reply(&mut live, report()).await;
        }
        while matches!(
            rig.row().phase(),
            Phase::Reading | Phase::Sending | Phase::Candidate | Phase::Waiting
        ) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel();
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(run, lock) })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timeout at {stage:?} during {change:?}: {:?}",
                    rig.row().phase()
                )
            });
    result.unwrap();
    let row = rig.row();
    assert_eq!(row.progress.reads_used, 1);
    assert!(live.outgoing.try_recv().is_err());
    let expect_sent =
        matches!(stage, BeforeRead | BeforeSend | BeforeReceipt) && change == DuringLock::Continue;
    assert_eq!(
        rig.calls().len(),
        usize::from(expect_sent),
        "{stage:?} {change:?} {row:?}"
    );
    if expect_sent {
        assert_eq!(row.delivery(), Delivery::Delivered);
        assert_eq!(rig.f.store.attempts(&row.id).unwrap().len(), 2);
    } else if stage == SendClaimed {
        assert_eq!(row.delivery(), Delivery::NotSent);
        assert_eq!(row.remaining_sends(), 0);
    } else {
        assert_eq!(row.delivery(), Delivery::Unused);
    }
    if matches!(stage, ReadClaimed | SendClaimed) && change == DuringLock::Continue {
        assert_eq!(
            row.latest.as_ref().unwrap().state,
            AttemptState::NotDispatched(Reason::Unavailable)
        );
        assert!(row.latest.as_ref().unwrap().dispatched_at.is_none());
    }
    match change {
        DuringLock::Revoke => assert_eq!(row.phase(), Phase::Revoked),
        DuringLock::Expire => assert_eq!(row.phase(), Phase::Expired),
        DuringLock::RemoveAgent => {
            assert_eq!(row.phase(), Phase::Paused);
            assert!(matches!(
                row.reason(),
                Some(Reason::Forbidden | Reason::BindingChanged)
            ));
        }
        _ => (),
    }
}

#[tokio::test]
async fn busy_last_candidate_survives_without_a_restart_or_a_second_read() {
    busy_boundary(Boundary::BeforeSend, DuringLock::Continue).await;
}

#[tokio::test]
async fn busy_admitted_send_is_provably_unsent() {
    busy_boundary(Boundary::SendClaimed, DuringLock::Continue).await;
}

#[tokio::test]
async fn busy_read_is_charged_only_after_claim_and_never_replayed() {
    busy_boundary(Boundary::BeforeRead, DuringLock::Continue).await;
    busy_boundary(Boundary::ReadClaimed, DuringLock::Continue).await;
}

#[tokio::test]
async fn busy_receipt_does_not_resend() {
    busy_boundary(Boundary::BeforeReceipt, DuringLock::Continue).await;
}

#[tokio::test]
async fn busy_candidate_rechecks_deadline_agent_and_control() {
    for change in [
        DuringLock::Expire,
        DuringLock::RemoveAgent,
        DuringLock::Revoke,
    ] {
        busy_boundary(Boundary::BeforeSend, change).await;
    }
    busy_boundary(Boundary::SendClaimed, DuringLock::Revoke).await;
}

#[tokio::test]
async fn stopping_during_busy_dispatch_never_writes_the_pipe() {
    busy_boundary(Boundary::SendClaimed, DuringLock::Stop).await;
}

#[tokio::test]
async fn cancellation_after_dispatch_commit_records_no_transfer() {
    use aleph_protocol::pr_delegation::AttemptKind;
    for kind in [AttemptKind::Send, AttemptKind::Read] {
        let (rig, mut live) = Rig::new("ok", 1).await;
        let rt = rig.build(rig.settings());
        rt.cancel_at_commit(kind);
        let (result, ()) = tokio::join!(rt.run(CancellationToken::new()), async {
            if kind == AttemptKind::Send {
                reply(&mut live, report()).await;
            }
        });
        result.unwrap();
        assert!(live.outgoing.try_recv().is_err());
        assert!(rig.calls().is_empty());
        let row = rig.row();
        assert_eq!(row.progress.reads_used, 1);
        if kind == AttemptKind::Send {
            assert_eq!(row.delivery(), Delivery::NotSent);
        }
        assert!(matches!(
            row.latest.unwrap().state,
            AttemptState::NotDispatched(_)
        ));
    }
}

#[tokio::test]
async fn receiver_lost_during_read_preserves_observation_without_a_send_or_pause() {
    let (rig, mut live) = Rig::new("exit_later", 12).await;
    let rt = rig.start().await;
    let lose = async {
        let Some(CoreFrame::Request { id, .. }) = live.outgoing.recv().await else {
            panic!()
        };
        fs::write(rig.f.manifest.root.join("release"), []).unwrap();
        while !rig.f.manifest.root.join("exiting").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        live.session().reply_for_test(id, text(report()));
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(rt.tick(1), lose)
    })
    .await
    .unwrap();
    result.unwrap();
    let row = rig.row();
    assert_eq!(row.phase(), Phase::Waiting);
    assert_eq!(row.reason(), Some(Reason::Disconnected));
    assert_eq!(row.progress.next_read, Some(120001));
    assert_eq!(row.remaining_sends(), 1);
    assert_eq!(row.progress.observation.unwrap().head, "h2");
    assert!(rig.calls().is_empty());
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_receiver_identity_or_protocol_pauses_instead_of_retrying() {
    for mode in ["ok", "overflow"] {
        let (rig, mut live) = Rig::new(mode, 12).await;
        let rt = rig.start().await;
        let target = if mode == "ok" {
            fs::write(&rig.f.manifest.receiver, b"invalid").unwrap();
            rig.id.clone()
        } else {
            rig.tick(&rt, &mut live, report()).await;
            assert_eq!(rig.row().delivery(), Delivery::Unknown);
            rig.another("second").id
        };
        rt.tick(1).await.unwrap();
        let row = rig.f.store.get(&target).unwrap();
        assert_eq!(row.phase(), Phase::Paused);
        assert!(matches!(
            row.reason(),
            Some(Reason::Forbidden | Reason::InvalidSnapshot)
        ));
        assert_eq!(row.progress.reads_used, 0);
        assert!(live.outgoing.try_recv().is_err());
        rt.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn shutdown_busy_limit_releases_lock_and_restart_never_replays() {
    let (rig, mut live) = Rig::new("ok", 1).await;
    let other = Store::open(&rig.f.manifest.root.join("tasks.db")).unwrap();
    rig.f
        .store
        .connect()
        .unwrap()
        .busy_timeout(Duration::ZERO)
        .unwrap();
    let mut settings = rig.settings();
    let received = Arc::new(Notify::new());
    let signal = received.clone();
    settings.barrier = Some(Arc::new(move |stage, _| {
        let signal = signal.clone();
        Box::pin(async move {
            if stage == Boundary::BeforeReceipt {
                signal.notify_one();
                std::future::pending::<()>().await;
            }
        })
    }));
    let runtime = rig.build(settings);
    runtime.recover(1).await.unwrap();
    let writer = other.connect().unwrap();
    let stop = async {
        reply(&mut live, report()).await;
        received.notified().await;
        assert_eq!(rig.row().delivery(), Delivery::Sending);
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        tokio::time::pause();
        let result = tokio::time::timeout(Duration::from_secs(1), runtime.shutdown()).await;
        tokio::time::resume();
        assert_eq!(result.unwrap(), Err(Error::StorageBusy));
        let next = Exclusive::acquire(&rig.f.store).unwrap();
        writer.execute_batch("ROLLBACK").unwrap();
        drop(next);
    };
    let (tick, ()) = tokio::join!(runtime.tick(1), stop);
    assert_eq!(tick, Err(Error::Stopping));
    assert_eq!(rig.row().delivery(), Delivery::Sending);
    let restarted = rig.start().await;
    restarted.tick(1).await.unwrap();
    assert_eq!(rig.row().delivery(), Delivery::Unknown);
    assert_eq!(rig.row().remaining_sends(), 0);
    assert_eq!(rig.calls().len(), 1);
    assert!(live.outgoing.try_recv().is_err());
    restarted.shutdown().await.unwrap();
}
