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
        if self.cleanup_fails.load(Ordering::SeqCst) {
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
    assert!(p.try_acquire_ready().is_none());
    p.reconcile(revision("two")).await.unwrap();
    p.shutdown().await.unwrap();
    p.reconcile(revision("three")).await.unwrap();
    assert_eq!(d.0.load(Ordering::SeqCst), 0);
    assert!(p.try_acquire_ready().is_none());
    let a = call(p.clone()).await;
    let b = p.try_acquire_ready().unwrap();
    assert_eq!(a.generation(), b.generation());
    assert_eq!(d.0.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn computer_use_lifecycle_startup_residual_requires_verified_receipt() {
    let (p, d) = controlled();
    drop(call(p.clone()).await);
    d.startup_unverified.store(true, Ordering::SeqCst);
    d.cleanup_fails.store(true, Ordering::SeqCst);
    assert!(matches!(
        p.reconcile(revision("two")).await,
        Err(ComputerUseError::Residual(_))
    ));
    assert!(!p.snapshot().ready);
    assert!(p.try_acquire_ready().is_none());
    assert!(p
        .clone()
        .acquire(CancellationToken::new(), Instant::now() + DRAIN)
        .await
        .is_err());
    assert!(p.shutdown().await.is_err());
    assert!(d.startup_owned.load(Ordering::SeqCst));
    assert_eq!(d.starts.load(Ordering::SeqCst), 2);
    assert_eq!(d.reaped.load(Ordering::SeqCst), 0);
    d.startup_unverified.store(false, Ordering::SeqCst);
    d.cleanup_fails.store(false, Ordering::SeqCst);
    p.reconcile(revision("three")).await.unwrap();
    assert!(!d.startup_owned.load(Ordering::SeqCst));
    assert_eq!(d.reaped.load(Ordering::SeqCst), 2);
    assert!(p.snapshot().ready);
    assert!(p.snapshot().residual.is_none());
}
