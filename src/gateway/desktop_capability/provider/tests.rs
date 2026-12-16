use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
struct Driver(AtomicUsize);
struct Runtime;
#[async_trait]
impl ComputerUseRuntime for Runtime {
    fn revision(&self) -> &str {
        "one"
    }
    async fn retire(&self, _: Instant) -> Result<(), ComputerUseResidual> {
        Ok(())
    }
}
#[async_trait]
impl ComputerUseDriver for Driver {
    async fn start(
        &self,
        _: u64,
        _: Option<&str>,
        _: CancellationToken,
    ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(Arc::new(Runtime))
    }
}
fn provider() -> (Arc<ComputerUseProvider>, Arc<Driver>) {
    let driver = Arc::new(Driver(AtomicUsize::new(0)));
    (
        Arc::new(ComputerUseProvider::new(
            driver.clone(),
            ComputerUseIntent::default(),
        )),
        driver,
    )
}
async fn call(p: Arc<ComputerUseProvider>) -> ComputerUseCall {
    p.acquire(CancellationToken::new(), Instant::now() + DRAIN)
        .await
        .unwrap()
}
#[tokio::test]
#[cfg(target_os = "macos")]
async fn shell_operator_cold_management_never_launches_or_survives_a_provider_transition() {
    struct Gated(Arc<tokio::sync::RwLock<()>>);
    #[async_trait]
    impl ComputerUseDriver for Gated {
        fn automation_gate(&self) -> Option<Arc<tokio::sync::RwLock<()>>> {
            Some(self.0.clone())
        }
        async fn start(
            &self,
            _: u64,
            _: Option<&str>,
            _: CancellationToken,
        ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
            Ok(Arc::new(Runtime))
        }
    }
    let gate = Arc::new(tokio::sync::RwLock::new(()));
    let p = Arc::new(ComputerUseProvider::new(
        Arc::new(Gated(gate.clone())),
        ComputerUseIntent::default(),
    ));
    let first = p
        .cold_management()
        .expect("cold owner can manage existing bindings");
    assert!(p.snapshot().generation.is_none());
    assert!(p.cold_management().is_none());
    let isolation = first.automation.clone().write_owned().await;
    assert!(gate.try_read().is_err());
    assert!(first.claim(&mut || true));
    p.reconcile(ComputerUseIntent::default()).await.unwrap();
    assert!(first.retired.is_cancelled());
    assert!(!first.claim(&mut || panic!("retired management")));
    let second = p.cold_management().unwrap();
    drop(first);
    assert!(second.claim(&mut || true));
    let running = call(p.clone()).await;
    assert_ne!(running.generation(), second.generation);
    assert!(second.retired.is_cancelled());
    assert!(!second.claim(&mut || panic!("old generation")));
    assert!(gate.try_read().is_err());
    drop(isolation);
    assert!(gate.try_read().is_ok());
    drop(running);
    p.shutdown().await.unwrap();
    assert!(p.cold_management().is_none());
}
#[tokio::test]
async fn native_offer_busy_before_publication_is_retryable() {
    let (provider, _) = provider();
    let guard = provider.state.lock().unwrap();
    assert_eq!(
        provider.with_native_generation(1, || panic!("unexpected publication")),
        Err::<(), _>(NativeAdmissionError::Busy)
    );
    drop(guard);
    assert_eq!(
        provider.with_native_generation(1, || panic!("cold provider")),
        Err::<(), _>(NativeAdmissionError::Stale)
    );
}
#[tokio::test]
async fn computer_use_lifecycle_concurrent_first_use() {
    let (p, d) = provider();
    let (a, b) = tokio::join!(call(p.clone()), call(p.clone()));
    assert_eq!(a.generation(), b.generation());
    assert_eq!(d.0.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn computer_use_lifecycle_cold_stop() {
    let (p, d) = provider();
    p.shutdown().await.unwrap();
    assert_eq!(d.0.load(Ordering::SeqCst), 0);
}
#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_passive_status_and_shared_pin() {
    let (p, _) = provider();
    let a = call(p.clone()).await;
    let b = a.clone();
    drop(a);
    tokio::time::advance(IDLE * 2).await;
    assert!(p.snapshot().ready);
    drop(b);
    tokio::task::yield_now().await;
    tokio::time::advance(IDLE - Duration::from_secs(1)).await;
    assert!(p.snapshot().ready);
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(!p.snapshot().ready);
}

struct ControlledDriver {
    starts: AtomicUsize,
    startup_unverified: std::sync::atomic::AtomicBool,
    startup_owned: std::sync::atomic::AtomicBool,
    verify_fails: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
    block: std::sync::atomic::AtomicBool,
    fail: std::sync::atomic::AtomicBool,
    cleanup_fails: Arc<std::sync::atomic::AtomicBool>,
    reaped: Arc<AtomicUsize>,
}
struct ControlledRuntime {
    revision: String,
    fail: Arc<std::sync::atomic::AtomicBool>,
    reaped: Arc<AtomicUsize>,
}
#[async_trait]
impl ComputerUseRuntime for ControlledRuntime {
    fn revision(&self) -> &str {
        &self.revision
    }
    async fn retire(&self, _: Instant) -> Result<(), ComputerUseResidual> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(ComputerUseResidual {
                reason: "unverified child".into(),
            });
        }
        self.reaped.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
#[async_trait]
impl ComputerUseDriver for ControlledDriver {
    async fn verify_startup_cleanup(&self) -> Result<(), ComputerUseResidual> {
        if self.verify_fails.load(Ordering::SeqCst) {
            return Err(ComputerUseResidual {
                reason: "startup child remains".into(),
            });
        }
        if self.startup_owned.swap(false, Ordering::SeqCst) {
            self.reaped.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    async fn start(
        &self,
        _: u64,
        revision: Option<&str>,
        stop: CancellationToken,
    ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        if self.startup_unverified.load(Ordering::SeqCst) {
            self.startup_owned.store(true, Ordering::SeqCst);
            return Err(ComputerUseError::Residual(ComputerUseResidual {
                reason: "startup owner retained child".into(),
            }));
        }
        self.entered.add_permits(1);
        if self.block.load(Ordering::SeqCst) {
            tokio::select! { p = self.release.acquire() => { p.unwrap().forget(); }, _ = stop.cancelled() => {} }
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(ComputerUseError::Unavailable("candidate failed".into()));
        }
        Ok(Arc::new(ControlledRuntime {
            revision: revision.unwrap_or("one").into(),
            fail: self.cleanup_fails.clone(),
            reaped: self.reaped.clone(),
        }))
    }
}
fn controlled() -> (Arc<ComputerUseProvider>, Arc<ControlledDriver>) {
    let d = Arc::new(ControlledDriver {
        starts: AtomicUsize::new(0),
        startup_unverified: false.into(),
        startup_owned: false.into(),
        verify_fails: false.into(),
        entered: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
        block: false.into(),
        fail: false.into(),
        cleanup_fails: Arc::new(false.into()),
        reaped: Arc::new(AtomicUsize::new(0)),
    });
    (
        Arc::new(ComputerUseProvider::new(
            d.clone(),
            ComputerUseIntent::default(),
        )),
        d,
    )
}
fn revision(r: &str) -> ComputerUseIntent {
    ComputerUseIntent {
        enabled: true,
        revision: Some(r.into()),
    }
}
#[tokio::test]
async fn computer_use_lifecycle_candidate_failure_keeps_incumbent() {
    let (p, d) = controlled();
    let a = call(p.clone()).await;
    d.fail.store(true, Ordering::SeqCst);
    assert!(p.reconcile(revision("two")).await.is_err());
    assert_eq!(call(p.clone()).await.generation(), a.generation());
}
#[tokio::test]
async fn computer_use_lifecycle_superseded_start_reaped_and_stop_waits() {
    let (p, d) = controlled();
    d.block.store(true, Ordering::SeqCst);
    let task = tokio::spawn({
        let p = p.clone();
        async move { call(p).await }
    });
    d.entered.acquire().await.unwrap().forget();
    p.shutdown().await.unwrap();
    assert!(task.await.is_err());
    assert_eq!(d.reaped.load(Ordering::SeqCst), 1);
    assert!(!p.snapshot().ready);
}
#[tokio::test]
async fn computer_use_lifecycle_residual_blocks_publication_and_retries() {
    let (p, d) = controlled();
    drop(call(p.clone()).await);
    d.cleanup_fails.store(true, Ordering::SeqCst);
    assert!(p.reconcile(revision("two")).await.is_err());
    assert!(!p.snapshot().ready);
    assert!(p.snapshot().residual.is_some());
    let starts = d.starts.load(Ordering::SeqCst);
    assert!(p.reconcile(revision("three")).await.is_err());
    assert_eq!(d.starts.load(Ordering::SeqCst), starts);
    d.cleanup_fails.store(false, Ordering::SeqCst);
    p.reconcile(revision("three")).await.unwrap();
    assert!(!p.snapshot().ready);
    drop(call(p.clone()).await);
    assert!(p.snapshot().ready);
    assert!(p.snapshot().residual.is_none());
}
#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_idle_boundary_and_stale_generation() {
    let (p, _) = controlled();
    let a = call(p.clone()).await;
    let generation = a.generation();
    drop(a);
    tokio::task::yield_now().await;
    tokio::time::advance(IDLE).await;
    let b = call(p.clone()).await;
    tokio::task::yield_now().await;
    assert!(p.snapshot().ready);
    drop(b);
    p.reconcile(revision("two")).await.unwrap();
    assert!(p.hold_session(generation).is_err());
}
#[tokio::test]
async fn computer_use_lifecycle_cancelled_waiter_does_not_cancel_cleanup() {
    let (p, d) = controlled();
    drop(call(p.clone()).await);
    d.block.store(true, Ordering::SeqCst);
    let task = tokio::spawn({
        let p = p.clone();
        async move { p.reconcile(revision("two")).await }
    });
    d.entered.acquire().await.unwrap().forget();
    d.entered.acquire().await.unwrap().forget();
    task.abort();
    d.release.add_permits(1);
    p.shutdown().await.unwrap();
    assert!(!p.snapshot().ready);
    assert!(d.reaped.load(Ordering::SeqCst) >= 2);
}

#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_session_hold_prevents_idle() {
    let (p, _) = provider();
    let call = call(p.clone()).await;
    let hold = p.hold_session(call.generation()).unwrap();
    let clone = hold.clone();
    drop(call);
    drop(hold);
    tokio::time::advance(IDLE * 2).await;
    assert!(p.snapshot().ready);
    drop(clone);
    tokio::task::yield_now().await;
    tokio::time::advance(IDLE).await;
    tokio::task::yield_now().await;
    assert!(!p.snapshot().ready);
}
#[tokio::test]
async fn computer_use_lifecycle_failed_generation_is_never_reused() {
    let (p, d) = controlled();
    let first = call(p.clone()).await.generation();
    d.fail.store(true, Ordering::SeqCst);
    assert!(p.reconcile(revision("two")).await.is_err());
    d.fail.store(false, Ordering::SeqCst);
    p.reconcile(revision("three")).await.unwrap();
    assert!(p.snapshot().generation.unwrap() > first + 1);
}

#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_stop_fences_claims_before_bounded_drain() {
    let (p, d) = controlled();
    let active = call(p.clone()).await;
    let stopping = tokio::spawn({
        let p = p.clone();
        async move { p.shutdown().await }
    });
    tokio::task::yield_now().await;
    assert!(matches!(
        p.clone()
            .acquire(CancellationToken::new(), Instant::now() + DRAIN)
            .await,
        Err(ComputerUseError::Disabled)
    ));
    assert_eq!(d.reaped.load(Ordering::SeqCst), 0);
    tokio::time::advance(DRAIN).await;
    stopping.await.unwrap().unwrap();
    assert_eq!(d.reaped.load(Ordering::SeqCst), 1);
    drop(active);
}

#[tokio::test]
async fn computer_use_lifecycle_cold_reconcile_and_reenable_remain_lazy() {
    let (p, d) = provider();
    assert!(ComputerUseProvider::try_acquire_ready(&p).is_none());
    p.reconcile(revision("two")).await.unwrap();
    p.shutdown().await.unwrap();
    p.reconcile(revision("three")).await.unwrap();
    assert_eq!(d.0.load(Ordering::SeqCst), 0);
    assert!(ComputerUseProvider::try_acquire_ready(&p).is_none());
    let a = call(p.clone()).await;
    let b = ComputerUseProvider::try_acquire_ready(&p).unwrap();
    assert_eq!(a.generation(), b.generation());
    assert_eq!(d.0.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn computer_use_lifecycle_startup_residual_requires_verified_receipt() {
    let (p, d) = controlled();
    drop(call(p.clone()).await);
    d.startup_unverified.store(true, Ordering::SeqCst);
    d.verify_fails.store(true, Ordering::SeqCst);
    assert!(matches!(
        p.reconcile(revision("two")).await,
        Err(ComputerUseError::Residual(_))
    ));
    assert!(!p.snapshot().ready);
    assert!(ComputerUseProvider::try_acquire_ready(&p).is_none());
    assert!(p
        .clone()
        .acquire(CancellationToken::new(), Instant::now() + DRAIN)
        .await
        .is_err());
    assert!(p.shutdown().await.is_err());
    assert!(d.startup_owned.load(Ordering::SeqCst));
    assert_eq!(d.starts.load(Ordering::SeqCst), 2);
    assert_eq!(d.reaped.load(Ordering::SeqCst), 1);
    d.startup_unverified.store(false, Ordering::SeqCst);
    d.verify_fails.store(false, Ordering::SeqCst);
    p.reconcile(revision("three")).await.unwrap();
    assert!(!d.startup_owned.load(Ordering::SeqCst));
    assert_eq!(d.reaped.load(Ordering::SeqCst), 2);
    assert!(!p.snapshot().ready);
    assert!(p.snapshot().residual.is_none());
}

#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_ordered_disable_enable_revokes_generation() {
    let (p, d) = controlled();
    let old = call(p.clone()).await;
    let generation = old.generation();
    let off = p.shutdown();
    let on = p.reconcile(ComputerUseIntent::default());
    let (off, on) = tokio::join!(off, on);
    off.unwrap();
    on.unwrap();
    assert_eq!(d.reaped.load(Ordering::SeqCst), 1);
    assert!(p.hold_session(generation).is_err());
    assert!(!p.snapshot().ready);
    assert_eq!(d.starts.load(Ordering::SeqCst), 1);
    assert_ne!(call(p.clone()).await.generation(), generation);
}

#[tokio::test]
async fn computer_use_lifecycle_last_cancelled_cold_caller_reaps_probe() {
    let (p, d) = controlled();
    d.block.store(true, Ordering::SeqCst);
    let cancel = CancellationToken::new();
    let task = tokio::spawn({
        let p = p.clone();
        let cancel = cancel.clone();
        async move { p.acquire(cancel, Instant::now() + DRAIN).await }
    });
    d.entered.acquire().await.unwrap().forget();
    cancel.cancel();
    assert!(matches!(
        task.await.unwrap(),
        Err(ComputerUseError::Cancelled)
    ));
    p.shutdown().await.unwrap();
    assert_eq!(d.reaped.load(Ordering::SeqCst), 1);
    assert!(!p.snapshot().ready);
}

#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_last_cold_deadline_reaps_probe() {
    let (p, d) = controlled();
    d.block.store(true, Ordering::SeqCst);
    let task = tokio::spawn({
        let p = p.clone();
        async move {
            p.acquire(
                CancellationToken::new(),
                Instant::now() + Duration::from_secs(1),
            )
            .await
        }
    });
    d.entered.acquire().await.unwrap().forget();
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(task.await.unwrap().is_err());
    p.shutdown().await.unwrap();
    assert_eq!(d.reaped.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn computer_use_lifecycle_one_cancelled_cold_caller_preserves_shared_probe() {
    let (p, d) = controlled();
    d.block.store(true, Ordering::SeqCst);
    let cancel = CancellationToken::new();
    let first = tokio::spawn({
        let p = p.clone();
        let cancel = cancel.clone();
        async move { p.acquire(cancel, Instant::now() + DRAIN).await }
    });
    d.entered.acquire().await.unwrap().forget();
    let second = tokio::spawn({
        let p = p.clone();
        async move { call(p).await }
    });
    while p.state.lock().unwrap().cold_waiters != 2 {
        tokio::task::yield_now().await;
    }
    cancel.cancel();
    assert!(first.await.unwrap().is_err());
    d.release.add_permits(1);
    let active = second.await.unwrap();
    assert_eq!(d.starts.load(Ordering::SeqCst), 1);
    assert_eq!(d.reaped.load(Ordering::SeqCst), 0);
    assert_eq!(p.snapshot().generation, Some(active.generation()));
}

struct ReceiptRuntime {
    receipt: tokio::sync::Semaphore,
    entered: tokio::sync::Semaphore,
}
#[async_trait]
impl ComputerUseRuntime for ReceiptRuntime {
    fn revision(&self) -> &str {
        "receipt"
    }
    async fn retire(&self, _: Instant) -> Result<(), ComputerUseResidual> {
        self.entered.add_permits(1);
        self.receipt.acquire().await.unwrap().forget();
        Ok(())
    }
}
fn with_receipt() -> (Arc<ComputerUseProvider>, Arc<ReceiptRuntime>) {
    let (p, _) = provider();
    let runtime = Arc::new(ReceiptRuntime {
        receipt: tokio::sync::Semaphore::new(0),
        entered: tokio::sync::Semaphore::new(0),
    });
    p.state.lock().unwrap().active = Some(Active {
        generation: 1,
        runtime: runtime.clone(),
        native_retired: tokio_util::sync::CancellationToken::new(),
        pins: Arc::new(AtomicUsize::new(0)),
    });
    (p, runtime)
}
#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_retained_pin_leaves_time_for_async_receipt() {
    let (p, runtime) = with_receipt();
    let _pin = ComputerUseProvider::try_acquire_ready(&p).unwrap();
    let stop = tokio::spawn({
        let p = p.clone();
        async move { p.shutdown().await }
    });
    runtime.entered.acquire().await.unwrap().forget();
    assert!(!stop.is_finished());
    runtime.receipt.add_permits(1);
    stop.await.unwrap().unwrap();
    assert!(p.state.lock().unwrap().retired.is_empty());
}
#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_async_receipt_timeout_retains_owner() {
    let (p, runtime) = with_receipt();
    let _pin = ComputerUseProvider::try_acquire_ready(&p).unwrap();
    assert!(p.shutdown().await.is_err());
    assert_eq!(p.state.lock().unwrap().retired.len(), 1);
    runtime.receipt.add_permits(1);
    p.shutdown().await.unwrap();
    assert!(p.state.lock().unwrap().retired.is_empty());
}

struct StalledDriver {
    entered: tokio::sync::Semaphore,
    release: tokio::sync::Semaphore,
    reaped: Arc<AtomicUsize>,
}
#[async_trait]
impl ComputerUseDriver for StalledDriver {
    async fn start(
        &self,
        _: u64,
        _: Option<&str>,
        _: CancellationToken,
    ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        Ok(Arc::new(ControlledRuntime {
            revision: "late".into(),
            fail: Arc::new(false.into()),
            reaped: self.reaped.clone(),
        }))
    }
}
#[tokio::test(start_paused = true)]
async fn computer_use_lifecycle_unsettled_start_does_not_block_shutdown() {
    let d = Arc::new(StalledDriver {
        entered: tokio::sync::Semaphore::new(0),
        release: tokio::sync::Semaphore::new(0),
        reaped: Arc::new(AtomicUsize::new(0)),
    });
    let p = Arc::new(ComputerUseProvider::new(
        d.clone(),
        ComputerUseIntent::default(),
    ));
    let task = tokio::spawn({
        let p = p.clone();
        async move {
            p.acquire(CancellationToken::new(), Instant::now() + IDLE)
                .await
        }
    });
    d.entered.acquire().await.unwrap().forget();
    let began = Instant::now();
    assert!(p.shutdown().await.is_err());
    assert!(Instant::now() - began <= DRAIN);
    assert!(p.snapshot().residual.is_some());
    assert!(p.state.lock().unwrap().startup_pending);
    assert!(task.await.unwrap().is_err());
    d.release.add_permits(1);
    while p.state.lock().unwrap().startup_pending {
        tokio::task::yield_now().await;
    }
    assert_eq!(d.reaped.load(Ordering::SeqCst), 1);
    assert!(!p.snapshot().ready);
}

#[tokio::test]
async fn computer_use_lifecycle_failed_owner_does_not_skip_other_cleanup() {
    let (p, _) = provider();
    let reaped = Arc::new(AtomicUsize::new(0));
    let failing = Arc::new(ControlledRuntime {
        revision: "failed".into(),
        fail: Arc::new(true.into()),
        reaped: reaped.clone(),
    });
    let healthy = Arc::new(ControlledRuntime {
        revision: "healthy".into(),
        fail: Arc::new(false.into()),
        reaped: reaped.clone(),
    });
    p.state.lock().unwrap().retired.extend([
        failing as Arc<dyn ComputerUseRuntime>,
        healthy as Arc<dyn ComputerUseRuntime>,
    ]);
    assert!(p.shutdown().await.is_err());
    assert_eq!(reaped.load(Ordering::SeqCst), 1);
    assert_eq!(p.state.lock().unwrap().retired.len(), 1);
    assert!(p.snapshot().residual.is_some());
}
