use super::*;
use crate::shell_auth::{Artifact, HostBinding, PackageTrust};
use std::cell::{Cell, RefCell};
use std::thread;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Probe,
    Stage,
    Prompt,
    Consent,
    Lock,
    Resolve,
    Start,
    Settle,
    Unlock,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Absent,
    Installed,
    WrongReceipt,
    Unknown,
}

struct Fixture {
    plan: InstallPlan,
    initial_plan: InstallPlan,
    final_plan: InstallPlan,
    installed_plan: InstallPlan,
    operator: OperatorSession,
    cancelled: CancellationToken,
    generation: CancellationToken,
    peer_current: Cell<bool>,
    lock: Cell<bool>,
    guard: Cell<bool>,
    inventory: Cell<State>,
    drift_during_locked_inventory: bool,
    plan_drifted: Cell<bool>,
    final_inventory: State,
    stop_peer_at: Option<Step>,
    reject_authority_after: Option<Step>,
    retire_at: Option<Step>,
    retire_during_readback: bool,
    cancel_during_peer_check_after: Option<Step>,
    deny_consent: bool,
    busy: bool,
    loses_start_reply: bool,
    unsettled: bool,
    settled_until: Cell<Option<Instant>>,
    inventory_until: Cell<Option<Instant>>,
    steps: RefCell<Vec<Step>>,
}

impl Fixture {
    fn new() -> Self {
        let label = |value| TargetLabel::new(value).unwrap();
        let binding = HostBinding::new("workstation", "operator")
            .unwrap()
            .with_identity([1; 32], "account")
            .unwrap();
        let operator = OperatorSession::new(binding.clone(), "session").unwrap();
        let plan = InstallPlan {
            binding,
            installer: [2; 32],
            destination: label("system-packages"),
            privileges: InstallPrivileges::System,
            source: label("official"),
            trust: PackageTrust::Signed([3; 32]),
            package: Artifact {
                name: label("package"),
                version: label("1.0"),
                digest: [4; 32],
                scripts: vec![[5; 32], [6; 32]],
            },
            dependencies: vec![Artifact {
                name: label("dependency"),
                version: label("2.0"),
                digest: [7; 32],
                scripts: vec![],
            }],
        };
        Self {
            initial_plan: plan.clone(),
            final_plan: plan.clone(),
            installed_plan: plan.clone(),
            plan,
            operator,
            cancelled: CancellationToken::new(),
            generation: CancellationToken::new(),
            peer_current: Cell::new(true),
            lock: Cell::new(false),
            guard: Cell::new(false),
            inventory: Cell::new(State::Absent),
            drift_during_locked_inventory: false,
            plan_drifted: Cell::new(false),
            final_inventory: State::Installed,
            stop_peer_at: None,
            reject_authority_after: None,
            retire_at: None,
            retire_during_readback: false,
            cancel_during_peer_check_after: None,
            deny_consent: false,
            busy: false,
            loses_start_reply: false,
            unsettled: false,
            settled_until: Cell::new(None),
            inventory_until: Cell::new(None),
            steps: RefCell::new(Vec::new()),
        }
    }

    fn execution(&self) -> Execution<'_> {
        Execution {
            peer: self,
            platform: self,
            attempt: InstallAttempt {
                approved: &self.plan,
                operator: &self.operator,
                paired_requester: "paired-requester",
                deadline: Instant::now() + Duration::from_secs(2),
                cancelled: &self.cancelled,
                generation_retired: &self.generation,
            },
        }
    }

    fn step(&self, step: Step) {
        self.steps.borrow_mut().push(step);
        if self.stop_peer_at == Some(step) {
            self.peer_current.set(false);
        }
        if self.retire_at == Some(step)
            || (self.retire_during_readback && step == Step::Probe && self.count(Step::Start) > 0)
        {
            self.generation.cancel();
        }
    }

    fn count(&self, step: Step) -> usize {
        self.steps.borrow().iter().filter(|s| **s == step).count()
    }
}

impl InstallPeer for Fixture {
    fn current(&self, operator: &OperatorSession) -> bool {
        if let Some(step) = self.cancel_during_peer_check_after {
            if self.steps.borrow().last() == Some(&step) {
                self.cancelled.cancel();
            }
        }
        self.peer_current.get() && &self.operator == operator
    }
}

impl InstallPlatform for Fixture {
    fn with_live_authority(&self, attempt: InstallAttempt<'_>, action: &mut dyn FnMut()) {
        if attempt.paired_requester != "paired-requester"
            || self
                .reject_authority_after
                .is_some_and(|step| self.steps.borrow().last() == Some(&step))
        {
            return;
        }
        assert!(!self.guard.replace(true));
        action();
        self.guard.set(false);
    }

    fn inventory(
        &self,
        destination: &TargetLabel,
        privileges: InstallPrivileges,
        package: &TargetLabel,
        dependencies: &[&TargetLabel],
        deadline: Instant,
    ) -> Result<Option<InstalledInventory>, InstallFailure> {
        assert!(!self.guard.get());
        self.inventory_until.set(Some(deadline));
        let plan = &self.installed_plan;
        assert_eq!(destination, &plan.destination);
        assert_eq!(privileges, plan.privileges);
        assert_eq!(package, &plan.package.name);
        assert_eq!(dependencies, [&plan.dependencies[0].name]);
        self.step(Step::Probe);
        if self.lock.get() && self.drift_during_locked_inventory {
            self.plan_drifted.set(true);
        }
        match self.inventory.get() {
            State::Absent => Ok(None),
            State::Unknown => Err(InstallFailure::Unknown),
            State::Installed | State::WrongReceipt => {
                let mut packages = plan.dependencies.clone();
                packages.push(plan.package.clone());
                if self.inventory.get() == State::WrongReceipt {
                    packages.last_mut().unwrap().digest = [99; 32];
                }
                Ok(Some(InstalledInventory {
                    destination: plan.destination.clone(),
                    privileges: plan.privileges,
                    installer: plan.installer,
                    source: plan.source.clone(),
                    trust: plan.trust.clone(),
                    packages,
                }))
            }
        }
    }

    fn stage(&self, _: &InstallPlan) -> Result<Box<dyn StagedInstall + '_>, InstallFailure> {
        self.step(Step::Stage);
        Ok(Box::new(Stage(self)))
    }
}

struct Stage<'a>(&'a Fixture);

impl StagedInstall for Stage<'_> {
    fn plan(&self) -> &InstallPlan {
        &self.0.initial_plan
    }

    fn begin_consent(&mut self) -> Result<(), InstallFailure> {
        assert!(self.0.guard.get());
        assert!(!self.0.lock.get());
        self.0.step(Step::Prompt);
        Ok(())
    }

    fn wait_for_consent(&mut self, _: Instant) -> Result<(), InstallFailure> {
        assert!(!self.0.guard.get());
        assert!(!self.0.lock.get());
        self.0.step(Step::Consent);
        if self.0.deny_consent {
            return Err(InstallFailure::Denied);
        }
        Ok(())
    }

    fn try_lock(&mut self) -> Result<Box<dyn LockedInstall + '_>, InstallFailure> {
        assert!(!self.0.guard.get());
        self.0.step(Step::Lock);
        if self.0.busy {
            return Err(InstallFailure::Unavailable);
        }
        assert!(!self.0.lock.replace(true));
        Ok(Box::new(Lock(self.0)))
    }
}

struct Lock<'a>(&'a Fixture);

impl LockedInstall for Lock<'_> {
    fn current_plan(&self) -> Result<InstallPlan, InstallFailure> {
        assert!(self.0.lock.get());
        self.0.step(Step::Resolve);
        let mut plan = self.0.final_plan.clone();
        if self.0.plan_drifted.get() {
            plan.package.digest = [42; 32];
        }
        Ok(plan)
    }

    fn start(&mut self) -> Result<(), InstallFailure> {
        assert!(self.0.lock.get() && self.0.guard.get());
        self.0.step(Step::Start);
        if self.0.loses_start_reply {
            self.0.inventory.set(State::Unknown);
            return Err(InstallFailure::Unknown);
        }
        Ok(())
    }

    fn settle(&mut self, deadline: Instant) -> Result<(), InstallFailure> {
        self.0.settled_until.set(Some(deadline));
        assert!(self.0.lock.get() && !self.0.guard.get());
        self.0.step(Step::Settle);
        if self.0.unsettled {
            self.0.inventory.set(State::Unknown);
            return Err(InstallFailure::Unknown);
        }
        self.0.inventory.set(self.0.final_inventory);
        Ok(())
    }
}

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        assert!(self.0.lock.replace(false));
        self.0.step(Step::Unlock);
    }
}

fn run(fixture: &Fixture, before_release: impl FnOnce()) -> NativeStatus {
    match fixture.execution().prepare() {
        ControlFlow::Break(status) => status,
        ControlFlow::Continue((mut release, waiting)) => {
            assert!(!fixture.lock.get());
            before_release();
            thread::scope(|scope| {
                let releasing = scope.spawn(move || {
                    let deadline = Instant::now() + Duration::from_secs(1);
                    while !release.is_waiting() && Instant::now() < deadline {
                        thread::yield_now();
                    }
                    assert!(release.try_release_before(deadline));
                });
                let status = waiting.run();
                releasing.join().unwrap();
                status
            })
        }
    }
}

#[test]
fn retired_install_never_accepts_a_core_release() {
    for generation in [false, true] {
        let fixture = Fixture::new();
        let ControlFlow::Continue((mut release, waiting)) = fixture.execution().prepare() else {
            panic!("expected consent");
        };
        let cancel = if generation {
            &fixture.generation
        } else {
            &fixture.cancelled
        };
        thread::scope(|scope| {
            let (stopped, done) = std::sync::mpsc::channel();
            scope.spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !release.is_waiting() && Instant::now() < deadline {
                    thread::yield_now();
                }
                assert!(Instant::now() < deadline);
                cancel.cancel();
                assert!(!release.is_waiting());
                done.recv_timeout(Duration::from_secs(1))
                    .expect("installer waited for sender drop after cancellation");
                assert!(!release.try_release_before(deadline));
            });
            assert_eq!(waiting.run(), NativeStatus::Denied);
            stopped.send(()).unwrap();
        });
        assert_eq!(fixture.count(Step::Start), 0);
    }
}

#[test]
fn installation_preserves_the_earlier_core_release_deadline() {
    let fixture = Fixture::new();
    let ControlFlow::Continue((mut release, waiting)) = fixture.execution().prepare() else {
        panic!("expected consent");
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    thread::scope(|scope| {
        scope.spawn(move || {
            while !release.is_waiting() && Instant::now() < deadline {
                thread::yield_now();
            }
            assert!(release.try_release_before(deadline));
        });
        assert_eq!(waiting.run(), NativeStatus::Verified);
    });
    assert_eq!(fixture.settled_until.get(), Some(deadline));
    assert_eq!(fixture.inventory_until.get(), Some(deadline));
}

#[test]
fn complete_install_observes_under_lock_and_does_not_repeat() {
    let fixture = Fixture::new();
    assert_eq!(run(&fixture, || {}), NativeStatus::Verified);
    assert_eq!(
        *fixture.steps.borrow(),
        [
            Step::Probe,
            Step::Stage,
            Step::Prompt,
            Step::Consent,
            Step::Lock,
            Step::Probe,
            Step::Resolve,
            Step::Start,
            Step::Settle,
            Step::Probe,
            Step::Unlock
        ]
    );
    assert_eq!(
        run(&fixture, || panic!("already installed")),
        NativeStatus::Verified
    );
    assert_eq!(fixture.count(Step::Prompt), 1);
    assert_eq!(fixture.count(Step::Start), 1);
}

#[test]
fn intervening_install_never_launches_twice() {
    let fixture = Fixture::new();
    assert_eq!(
        run(&fixture, || fixture.inventory.set(State::Installed)),
        NativeStatus::Verified
    );
    assert_eq!(fixture.count(Step::Start), 0);
    assert_eq!(fixture.count(Step::Unlock), 1);
}

#[test]
fn install_rejects_drift_before_consent_or_after_release() {
    let changes: &[fn(&mut InstallPlan)] = &[
        |plan| plan.package.version = TargetLabel::new("2.0").unwrap(),
        |plan| plan.package.digest = [8; 32],
        |plan| {
            plan.package.scripts.swap(0, 1);
        },
        |plan| {
            plan.dependencies.pop();
        },
        |plan| {
            let mut unexpected = plan.dependencies[0].clone();
            unexpected.name = TargetLabel::new("unexpected").unwrap();
            plan.dependencies.push(unexpected);
        },
        |plan| plan.source = TargetLabel::new("substitute").unwrap(),
        |plan| plan.trust = PackageTrust::SystemRepository([3; 32]),
        |plan| plan.destination = TargetLabel::new("another-target").unwrap(),
        |plan| plan.privileges = InstallPrivileges::CurrentUser,
        |plan| plan.installer = [8; 32],
    ];
    for change in changes {
        let mut fixture = Fixture::new();
        change(&mut fixture.initial_plan);
        assert_eq!(run(&fixture, || panic!("stale plan")), NativeStatus::Denied);
        assert_eq!(fixture.count(Step::Prompt), 0);
        assert_eq!(fixture.count(Step::Start), 0);

        let mut fixture = Fixture::new();
        change(&mut fixture.final_plan);
        assert_eq!(run(&fixture, || {}), NativeStatus::Denied);
        assert_eq!(fixture.count(Step::Start), 0);
        assert_eq!(fixture.count(Step::Unlock), 1);
    }
}

#[test]
fn no_release_cancel_and_contention_never_start_install() {
    let mut fixture = Fixture::new();
    fixture.deny_consent = true;
    assert_eq!(
        run(&fixture, || panic!("native refusal")),
        NativeStatus::Denied
    );
    assert_eq!(fixture.count(Step::Lock), 0);

    let mut fixture = Fixture::new();
    fixture.retire_at = Some(Step::Consent);
    assert_eq!(run(&fixture, || panic!("retired")), NativeStatus::Denied);
    assert_eq!(fixture.count(Step::Lock), 0);

    let fixture = Fixture::new();
    let ControlFlow::Continue((release, waiting)) = fixture.execution().prepare() else {
        panic!("missing consent rendezvous");
    };
    drop(release);
    assert_eq!(waiting.run(), NativeStatus::Denied);
    assert_eq!(fixture.count(Step::Lock), 0);

    let mut fixture = Fixture::new();
    fixture.busy = true;
    assert_eq!(run(&fixture, || {}), NativeStatus::Unavailable);
    assert_eq!(fixture.count(Step::Start), 0);

    let mut fixture = Fixture::new();
    fixture.retire_at = Some(Step::Resolve);
    assert_eq!(run(&fixture, || {}), NativeStatus::Denied);
    assert_eq!(fixture.count(Step::Start), 0);
}

#[test]
fn lost_peer_or_retired_generation_cannot_publish_installation() {
    let mut fixture = Fixture::new();
    fixture.stop_peer_at = Some(Step::Resolve);
    assert_eq!(run(&fixture, || {}), NativeStatus::Unavailable);
    assert_eq!(fixture.count(Step::Start), 0);

    let mut fixture = Fixture::new();
    fixture.stop_peer_at = Some(Step::Settle);
    assert_eq!(run(&fixture, || {}), NativeStatus::Unknown);
    assert_eq!(fixture.count(Step::Start), 1);
    assert!(matches!(
        fixture.execution().observe(),
        Observation::Unknown
    ));
    fixture.peer_current.set(true);
    assert!(matches!(
        fixture.execution().observe(),
        Observation::Present(_)
    ));
    assert_eq!(fixture.count(Step::Start), 1);

    let mut fixture = Fixture::new();
    fixture.retire_during_readback = true;
    assert_eq!(run(&fixture, || {}), NativeStatus::Unknown);
    assert_eq!(fixture.count(Step::Start), 1);
    assert_eq!(fixture.count(Step::Probe), 3);
}

#[test]
fn install_inventory_cannot_certify_a_changed_approved_artifact() {
    let mut fixture = Fixture::new();
    fixture.inventory.set(State::Installed);
    fixture.plan.package.digest = [42; 32];
    assert_eq!(
        run(&fixture, || panic!("conflicting receipt")),
        NativeStatus::Unknown
    );
    assert_eq!(fixture.count(Step::Prompt), 0);
    assert_eq!(fixture.count(Step::Start), 0);
}

#[test]
fn install_rechecks_the_plan_after_the_locked_inventory_read() {
    let mut fixture = Fixture::new();
    fixture.drift_during_locked_inventory = true;
    assert_eq!(run(&fixture, || {}), NativeStatus::Denied);
    assert_eq!(fixture.count(Step::Start), 0);
}

#[test]
fn install_success_requires_independent_exact_readback() {
    for state in [State::Absent, State::WrongReceipt, State::Unknown] {
        let mut fixture = Fixture::new();
        fixture.final_inventory = state;
        assert_eq!(run(&fixture, || {}), NativeStatus::Unknown);
        assert_eq!(fixture.count(Step::Start), 1);
    }

    let mut fixture = Fixture::new();
    fixture.unsettled = true;
    assert_eq!(run(&fixture, || {}), NativeStatus::Unknown);
    assert_eq!(
        run(&fixture, || panic!("unsettled transaction")),
        NativeStatus::Unknown
    );
    assert_eq!(fixture.count(Step::Start), 1);

    let fixture = Fixture::new();
    fixture.inventory.set(State::WrongReceipt);
    assert_eq!(
        run(&fixture, || panic!("wrong existing artifact")),
        NativeStatus::Unknown
    );
    assert_eq!(fixture.count(Step::Start), 0);
}

#[test]
fn gone_core_authority_blocks_install_and_publication_without_peer_loss() {
    let mut fixture = Fixture::new();
    fixture.reject_authority_after = Some(Step::Resolve);
    assert_eq!(run(&fixture, || {}), NativeStatus::Denied);
    assert_eq!(fixture.count(Step::Start), 0);

    let mut fixture = Fixture::new();
    fixture.reject_authority_after = Some(Step::Settle);
    assert_eq!(run(&fixture, || {}), NativeStatus::Unknown);
    assert_eq!(fixture.count(Step::Start), 1);
}

#[test]
fn wrong_requester_or_operator_cannot_open_consent() {
    let fixture = Fixture::new();
    let mut execution = fixture.execution();
    execution.attempt.paired_requester = "other-requester";
    assert!(matches!(execution.prepare(), Break(NativeStatus::Denied)));

    let binding = HostBinding::new("other-host", "operator")
        .unwrap()
        .with_identity([1; 32], "account")
        .unwrap();
    let operator = OperatorSession::new(binding, "session").unwrap();
    let mut execution = fixture.execution();
    execution.attempt.operator = &operator;
    assert!(matches!(execution.prepare(), Break(NativeStatus::Denied)));
    assert!(fixture.steps.borrow().is_empty());
}

#[test]
fn missing_start_reply_requires_readback_and_cannot_replay() {
    let mut fixture = Fixture::new();
    fixture.loses_start_reply = true;
    assert_eq!(run(&fixture, || {}), NativeStatus::Unknown);
    assert_eq!(fixture.count(Step::Start), 1);
    assert_eq!(fixture.count(Step::Settle), 0);
    assert!(matches!(
        fixture.execution().observe(),
        Observation::Unknown
    ));
    fixture.inventory.set(State::Installed);
    assert!(matches!(
        fixture.execution().observe(),
        Observation::Present(_)
    ));
    assert_eq!(
        run(&fixture, || panic!("already installed")),
        NativeStatus::Verified
    );
    assert_eq!(fixture.count(Step::Start), 1);
}

#[test]
fn cancellation_during_peer_check_cannot_open_consent() {
    let mut fixture = Fixture::new();
    fixture.cancel_during_peer_check_after = Some(Step::Stage);
    assert_eq!(run(&fixture, || panic!("cancelled")), NativeStatus::Denied);
    assert_eq!(fixture.count(Step::Prompt), 0);
    assert_eq!(fixture.count(Step::Start), 0);
}

#[test]
fn installer_is_unavailable_without_a_signed_platform_backend() {
    assert!(matches!(signed_installer(), Err(NativeStatus::Unavailable)));
}
