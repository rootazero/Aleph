use super::*;
use crate::approval::{guardian_requester::GuardianApprovalRequester, OperatorApprovalRequester};
use crate::exec::{ApprovalDecisionType, ExecApprovalManager};
use crate::gateway::{event_bus::GatewayEventBus, events::GatewayEventFrame};
use crate::providers::MockProvider;
use crate::sandbox::exec_approval::denial_ledger::{self, DenialReason};
use crate::sandbox::hooks::{SandboxBeforeHook, SandboxHookContext, SandboxHookResult};
use tokio::sync::broadcast::{error::TryRecvError, Receiver};

const AUTO: &str = r#"{"risk":"low","allow":true,"rationale":"read-only"}"#;
const HUMAN: &str = r#"{"risk":"high","allow":false,"rationale":"needs review"}"#;

async fn advance(seconds: u64) {
    // Timing out during advance drops the hook before it resumes.
    struct Resume;
    impl Drop for Resume {
        fn drop(&mut self) {
            tokio::time::resume();
        }
    }
    tokio::time::pause();
    let _resume = Resume;
    tokio::time::advance(Duration::from_secs(seconds)).await;
}

#[derive(Default)]
struct Confirm {
    calls: AtomicUsize,
    preparation_secs: u64,
    block_second_call: bool,
    elevation_only: bool,
}

#[async_trait::async_trait]
impl SandboxBeforeHook for Confirm {
    async fn before(&self, _: SandboxHookContext<'_>) -> SandboxHookResult {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.block_second_call && call == 1 {
            // Cross the deadline in one poll, before a cached session can ask for approval.
            std::thread::sleep(Duration::from_millis(400));
        }
        if self.preparation_secs > 0 {
            advance(self.preparation_secs).await;
        }
        if self.elevation_only {
            return SandboxHookResult::Allow;
        }
        SandboxHookResult::Confirm {
            reason: "confirm".into(),
        }
    }
}

struct Chain {
    f: Fixture,
    sandbox: WorkspaceSandbox,
    provider: Arc<SandboxProvider>,
    manager: Arc<ExecApprovalManager>,
    confirm: Arc<Confirm>,
    native: Arc<Native>,
}

impl Chain {
    fn new(verdict: &str, delay_ms: u64, confirm: Confirm) -> (Self, Receiver<GatewayEventFrame>) {
        Self::with_fixture(peer("ok"), verdict, delay_ms, confirm)
    }

    fn with_fixture(
        f: Fixture,
        verdict: &str,
        delay_ms: u64,
        confirm: Confirm,
    ) -> (Self, Receiver<GatewayEventFrame>) {
        f.register();
        f.select();
        let manager = Arc::new(ExecApprovalManager::new());
        let bus = Arc::new(GatewayEventBus::new());
        let events = bus.subscribe_typed();
        let operator = OperatorApprovalRequester::new(manager.clone(), bus);
        let mut model = MockProvider::new(verdict);
        if delay_ms > 0 {
            model = model.with_delay(Duration::from_millis(delay_ms));
        }
        let guardian = GuardianApprovalRequester::new(Arc::new(model), Arc::new(operator));
        let provider = SandboxProvider::new(Default::default());
        let native = Arc::new(Native::default());
        let confirm = Arc::new(confirm);
        let sandbox = WorkspaceSandbox::new(
            f._temp.path().join("sessions"),
            native.clone(),
            Arc::new(ApprovalGate::new(Some(Arc::new(guardian)))),
            SandboxHooks::new().with_before(confirm.clone()),
        )
        .with_registry(f.store.clone())
        .with_community(SandboxConfig::default(), provider.clone());
        (
            Self {
                f,
                sandbox,
                provider,
                manager,
                confirm,
                native,
            },
            events,
        )
    }

    async fn execute(
        &self,
        command: SandboxCommand,
        budget: Duration,
    ) -> Result<SandboxOutput, SandboxError> {
        let mut command = command;
        // Confirmation is summary-only. Only a fully parsed elevation reaches the judge.
        if self.confirm.elevation_only || command.capabilities.network == NetworkPolicy::AllowAll {
            command.program = "echo".into();
            command.args = vec!["sample".into()];
            command.capabilities.network = NetworkPolicy::AllowAll;
        }
        command.timeout = Some(budget);
        with_exec_workspace(
            Some(self.f.workspace.clone()),
            self.sandbox
                .execute_foreground(crate::sandbox::ForegroundCommand {
                    command,
                    mode: Mode::Bash,
                    pass_env: &[],
                }),
        )
        .await
        .output
    }

    fn remaining_ms(&self) -> u64 {
        let CoreFrame::Execute(sent) =
            serde_json::from_slice(&fs::read(self.f._temp.path().join("request")).unwrap())
                .unwrap()
        else {
            panic!()
        };
        sent.remaining_ms.get()
    }

    fn assert_no_dispatch(&self) {
        assert_eq!(self.native.0.load(Ordering::SeqCst), 0);
        assert!(!self.f._temp.path().join("pid").exists());
        assert!(!self.f._temp.path().join("request").exists());
        assert!(self.manager.list_pending().is_empty());
    }
}

async fn requested(events: &mut Receiver<GatewayEventFrame>) -> String {
    let GatewayEventFrame::ApprovalRequested { approval_id, .. } = events.recv().await.unwrap()
    else {
        panic!("expected a new operator request");
    };
    approval_id
}

async fn answer(
    chain: &Chain,
    events: &mut Receiver<GatewayEventFrame>,
    decision: ApprovalDecisionType,
    wait_secs: u64,
) {
    let id = requested(events).await;
    assert_eq!(chain.manager.list_pending().len(), 1);
    if wait_secs > 0 {
        advance(wait_secs).await;
    }
    assert!(chain.manager.resolve(&id, decision, None));
    assert!(
        matches!(events.recv().await.unwrap(), GatewayEventFrame::ApprovalResolved { approval_id, decision: actual, .. } if approval_id == id && actual == decision)
    );
}

#[tokio::test]
async fn approval_budget_unrepresentable_or_empty_cannot_start_work() {
    let (chain, mut events) = Chain::new(AUTO, 0, Confirm::default());
    for duration in [Duration::ZERO, Duration::from_nanos(1), Duration::MAX] {
        let error = chain
            .execute(request(&chain.f).command, duration)
            .await
            .unwrap_err();
        if duration == Duration::MAX {
            assert!(
                matches!(&error, SandboxError::UnsupportedPolicy { feature, .. } if feature == "deadline"),
                "{error:?}"
            );
        } else {
            assert!(matches!(error, SandboxError::Timeout { .. }), "{error:?}");
        }
        assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
        chain.assert_no_dispatch();
    }
}

#[tokio::test]
async fn approval_budget_slow_auto_review_expires_before_dispatch() {
    let (chain, mut events) = Chain::new(
        AUTO,
        5_000,
        Confirm {
            elevation_only: true,
            ..Default::default()
        },
    );
    let error = timeout(
        Duration::from_secs(3),
        chain.execute(request(&chain.f).command, Duration::from_millis(500)),
    )
    .await
    .expect("must interrupt the model")
    .unwrap_err();
    assert!(
        matches!(error, SandboxError::Timeout { elapsed_ms, .. } if elapsed_ms >= 500),
        "{error:?}"
    );
    assert_eq!(chain.confirm.calls.load(Ordering::SeqCst), 1);
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    chain.assert_no_dispatch();
}

#[tokio::test]
async fn approval_budget_fast_auto_review_reduces_adapter_deadline() {
    fast_auto_review_reduces_adapter_deadline(peer("ok")).await;
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[tokio::test]
async fn windows_approval_budget_fast_auto_review_reduces_adapter_deadline() {
    fast_auto_review_reduces_adapter_deadline(windows_qa_peer()).await;
}

async fn fast_auto_review_reduces_adapter_deadline(f: Fixture) {
    let (chain, mut events) = Chain::with_fixture(
        f,
        AUTO,
        200,
        Confirm {
            elevation_only: true,
            ..Default::default()
        },
    );
    let output = timeout(
        Duration::from_secs(8),
        chain.execute(request(&chain.f).command, Duration::from_secs(5)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!((200..5_000).contains(&output.duration_ms), "{output:?}");
    assert!(chain.remaining_ms() <= 4_800);
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    assert!(chain.manager.list_pending().is_empty());
}

#[tokio::test]
async fn approval_budget_human_confirmation_and_elevation_pause_only_the_execution_clock() {
    human_confirmation_and_elevation_pause_only_the_execution_clock(peer("ok")).await;
}

#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
#[tokio::test]
async fn windows_approval_budget_human_confirmation_and_elevation_pause_only_the_execution_clock() {
    human_confirmation_and_elevation_pause_only_the_execution_clock(windows_qa_peer()).await;
}

async fn human_confirmation_and_elevation_pause_only_the_execution_clock(f: Fixture) {
    let (chain, mut events) = Chain::with_fixture(
        f,
        HUMAN,
        200,
        Confirm {
            preparation_secs: 2,
            ..Default::default()
        },
    );
    let elevated = || {
        let mut command = request(&chain.f).command;
        command.capabilities.network = NetworkPolicy::AllowAll;
        command
    };
    let error = chain
        .execute(elevated(), Duration::from_secs(1))
        .await
        .unwrap_err();
    assert!(
        matches!(error, SandboxError::Timeout { elapsed_ms, .. } if elapsed_ms >= 2_000),
        "{error:?}"
    );
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    chain.assert_no_dispatch();
    let (result, ()) = timeout(Duration::from_secs(55), async {
        tokio::join!(chain.execute(elevated(), Duration::from_secs(10)), async {
            for _ in 0..2 {
                answer(&chain, &mut events, ApprovalDecisionType::AllowOnce, 20).await;
            }
        })
    })
    .await
    .unwrap();
    let output = result.unwrap();
    assert!((2_200..10_000).contains(&output.duration_ms), "{output:?}");
    assert!(chain.remaining_ms() <= 7_800);
    assert!(chain.manager.list_pending().is_empty());
}

#[tokio::test]
async fn approval_budget_cached_session_cannot_publish_after_non_yielding_preparation() {
    let (chain, mut events) = Chain::new(
        HUMAN,
        0,
        Confirm {
            block_second_call: true,
            ..Default::default()
        },
    );
    let first = request(&chain.f).command;
    let mut second = request(&chain.f).command;
    second.session_id = first.session_id.clone();
    assert!(second.cwd.is_none());
    // Warm the session without granting anything or starting the adapter.
    let (denied, ()) = timeout(Duration::from_secs(5), async {
        tokio::join!(
            chain.execute(first, Duration::from_secs(4)),
            answer(&chain, &mut events, ApprovalDecisionType::Deny, 0)
        )
    })
    .await
    .unwrap();
    assert!(denied.is_err());
    chain.assert_no_dispatch();
    // Keep the receiver open but never answer a second request.
    let error = timeout(
        Duration::from_secs(2),
        chain.execute(second, Duration::from_millis(200)),
    )
    .await
    .expect("expired preparation must not park on operator input")
    .unwrap_err();
    assert!(
        matches!(error, SandboxError::Timeout { elapsed_ms, .. } if elapsed_ms >= 400),
        "{error:?}"
    );
    assert_eq!(chain.confirm.calls.load(Ordering::SeqCst), 2);
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    chain.assert_no_dispatch();
}

fn seed_two_refusals(command: &SandboxCommand) -> String {
    let key = denial_ledger::ledger_key(&command.session_id);
    for fingerprint in ["first", "second"] {
        assert!(!denial_ledger::global().record_denial(
            &key,
            fingerprint,
            DenialReason::UserRejected
        ));
    }
    key
}

#[tokio::test]
async fn approval_budget_does_not_exempt_scheduling_after_a_queued_answer() {
    for decision in [ApprovalDecisionType::AllowOnce, ApprovalDecisionType::Deny] {
        let (chain, mut events) = Chain::new(
            HUMAN,
            0,
            Confirm {
                elevation_only: true,
                ..Default::default()
            },
        );
        let command = request(&chain.f).command;
        let key =
            (decision == ApprovalDecisionType::AllowOnce).then(|| seed_two_refusals(&command));
        let run = chain.execute(command.clone(), Duration::from_secs(3));
        tokio::pin!(run);
        let id = tokio::select! {
            id = requested(&mut events) => id,
            output = &mut run => panic!("finished before approval: {output:?}"),
        };
        advance(10).await;
        assert!(chain.manager.resolve_with_reason(
            &id,
            decision,
            None,
            Some("operator refusal".into())
        ));
        // Do not poll the command until well after the reply was delivered.
        advance(4).await;
        let error = run.await.unwrap_err();
        assert!(
            matches!(
                error,
                SandboxError::Timeout {
                    elapsed_ms: 4000..7000,
                    ..
                }
            ),
            "{error:?}"
        );
        assert!(
            matches!(events.try_recv(), Ok(GatewayEventFrame::ApprovalResolved { approval_id, decision: actual, .. }) if approval_id == id && actual == decision)
        );
        if let Some(key) = key {
            assert!(!denial_ledger::global().record_denial(
                &key,
                "next",
                DenialReason::UserRejected
            ));
            assert_eq!(
                denial_ledger::global().is_blocked(&key, "first"),
                Some(DenialReason::RepeatedSameIntent)
            );
        }
        if decision == ApprovalDecisionType::Deny {
            let retry = timeout(
                Duration::from_secs(3),
                chain.execute(command, Duration::from_secs(5)),
            )
            .await
            .unwrap();
            assert!(
                matches!(retry, Err(SandboxError::CapabilityDenied { ref reason }) if reason.contains("previously denied")),
                "{retry:?}"
            );
        }
        assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
        chain.assert_no_dispatch();
    }
}

#[test]
fn approval_budget_purges_on_third_refusal_despite_audit_backpressure() {
    use crate::gateway::security::{shared_token::SharedTokenManager, store::SecurityStore};
    use crate::identity;
    use crate::sandbox::exec_approval::gate::record_gate_decision;
    use crate::tools::result_store::{set_global_tool_result_store, ToolResultStore};
    use futures::FutureExt;

    // Both stores are process-wide, install-once slots. Keep the stalled writer local to this test.
    const CHILD: &str = "ALEPH_TEST_STALLED_APPROVAL_AUDIT";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    "sandbox::community::tests::process::workspace_dispatch::approval_budget::",
                    "approval_budget_purges_on_third_refusal_despite_audit_backpressure"
                ),
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{child:?}"
        );
        return;
    }

    // Never drive the writer's runtime. Fill its bounded queue before starting the command.
    let writer = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (chain, mut events) = Chain::new(
            HUMAN,
            0,
            Confirm {
                elevation_only: true,
                ..Default::default()
            },
        );
        let command = request(&chain.f).command;
        let key = seed_two_refusals(&command);
        let root = chain.f._temp.path();
        let store = Arc::new(ToolResultStore::with_dir_for_tests(root.join("cache")));
        let cache = ToolResultStore::for_session(&store, key.as_str());
        set_global_tool_result_store(store);
        let content = "cached result ".repeat(200);
        cache.persist("call", "bash", &content).unwrap();
        let blob = cache.blob_path("call", "bash");
        assert!(blob.is_file());
        cache.index_output("call", "bash", &content).unwrap();
        assert!(cache.indexed_sections() > 0);
        let security = Arc::new(SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            security.clone(),
            root.join("test.vault"),
        ));
        {
            let _entered = writer.enter();
            let _writer = identity::install_from(security, vault).unwrap();
        }
        let action = ApprovalAction::for_command("echo", &[], None, "fill queue");
        let response = ApprovalOutcome::Approved.into();
        assert!((0..4096).any(|_| {
            tokio::task::unconstrained(identity::as_actor(
                "test",
                record_gate_decision(&action, &response),
            ))
            .now_or_never()
            .is_none()
        }));
        let run = identity::as_actor("test", chain.execute(command, Duration::from_secs(3)));
        tokio::pin!(run);
        let id = tokio::select! {
            id = requested(&mut events) => id,
            output = &mut run => panic!("finished before approval: {output:?}"),
        };
        assert!(chain
            .manager
            .resolve_with_reason(&id, ApprovalDecisionType::Deny, None, None));
        assert!(futures::poll!(&mut run).is_pending());
        assert_eq!(
            denial_ledger::global().is_blocked(&key, "other"),
            Some(DenialReason::ThresholdExceeded)
        );
        advance(4).await;
        assert!(matches!(run.await, Err(SandboxError::Timeout { .. })));
        chain.assert_no_dispatch();
        timeout(Duration::from_secs(3), async {
            while blob.exists() || cache.indexed_sections() != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cache purge must outlive the interrupted audit");
    });
}

#[tokio::test]
async fn approval_budget_final_source_check_cannot_cache_an_expired_elevation() {
    use crate::sandbox::context::{ShellSubmission, SHELL_SUBMISSION};
    struct SlowCommit(AtomicUsize);
    impl ShellSubmission for SlowCommit {
        fn submit(&self, send: Box<dyn FnOnce() + '_>) {
            if self.0.fetch_add(1, Ordering::SeqCst) == 2 {
                std::thread::sleep(Duration::from_millis(800));
            }
            send();
        }
    }
    let (chain, mut events) = Chain::new(
        AUTO,
        0,
        Confirm {
            elevation_only: true,
            ..Default::default()
        },
    );
    let command = request(&chain.f).command;
    let source = Arc::new(SlowCommit(AtomicUsize::new(0)));
    let error = SHELL_SUBMISSION
        .scope(
            Some(source.clone()),
            chain.execute(command.clone(), Duration::from_millis(500)),
        )
        .await
        .unwrap_err();
    assert_eq!(source.0.load(Ordering::SeqCst), 3);
    assert!(
        matches!(
            error,
            SandboxError::Timeout {
                elapsed_ms: 800..,
                ..
            }
        ),
        "{error:?}"
    );
    // A cached elevation would bypass the approval gate on the retry.
    chain.assert_no_dispatch();
    let retry = Arc::new(SlowCommit(AtomicUsize::new(0)));
    let error = SHELL_SUBMISSION
        .scope(
            Some(retry.clone()),
            chain.execute(command, Duration::from_millis(500)),
        )
        .await
        .unwrap_err();
    assert_eq!(retry.0.load(Ordering::SeqCst), 3);
    assert!(
        matches!(
            error,
            SandboxError::Timeout {
                elapsed_ms: 800..,
                ..
            }
        ),
        "{error:?}"
    );
    assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    chain.assert_no_dispatch();
}

#[tokio::test]
async fn approval_budget_accepted_denial_survives_immediate_shutdown_or_drop() {
    for shutdown in [false, true] {
        let (chain, mut events) = Chain::new(HUMAN, 0, Confirm::default());
        let id = timeout(Duration::from_secs(5), async {
            let run = chain.execute(request(&chain.f).command, Duration::from_secs(10));
            tokio::pin!(run);
            let id = tokio::select! {
                id = requested(&mut events) => id,
                result = &mut run => panic!("finished before operator input: {result:?}"),
            };
            assert!(chain.manager.resolve(&id, ApprovalDecisionType::Deny, None));
            if shutdown {
                chain.provider.seal_admission();
                assert!(matches!(run.await, Err(SandboxError::Disabled)));
            }
            id
        })
        .await
        .unwrap();
        chain.assert_no_dispatch();
        assert!(matches!(
            events.try_recv(),
            Ok(GatewayEventFrame::ApprovalResolved {
                approval_id, decision: ApprovalDecisionType::Deny, ..
            }) if approval_id == id
        ));
        assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
    }
}

#[tokio::test]
async fn approval_budget_drop_and_shutdown_retire_operator_requests_and_reject_late_replies() {
    for shutdown in [false, true] {
        let (chain, mut events) = Chain::new(HUMAN, 0, Confirm::default());
        let id = timeout(Duration::from_secs(5), async {
            let run = chain.execute(request(&chain.f).command, Duration::from_secs(10));
            tokio::pin!(run);
            let id = tokio::select! {
                id = requested(&mut events) => id,
                result = &mut run => panic!("finished before operator input: {result:?}"),
            };
            assert_eq!(chain.manager.list_pending().len(), 1);
            if shutdown {
                chain.provider.seal_admission();
                assert!(matches!(run.await, Err(SandboxError::Disabled)));
            }
            id
        })
        .await
        .unwrap();
        chain.assert_no_dispatch();
        assert!(
            matches!(events.try_recv(), Ok(GatewayEventFrame::ApprovalExpired { approval_id, .. }) if approval_id == id)
        );
        assert!(matches!(events.try_recv(), Err(TryRecvError::Empty)));
        assert!(!chain
            .manager
            .resolve(&id, ApprovalDecisionType::AllowOnce, None));
        chain.assert_no_dispatch();
    }
}
