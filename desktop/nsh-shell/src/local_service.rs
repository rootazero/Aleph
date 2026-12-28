//! The bundled local server, started in the background so the window can
//! show progress, and a failure the user can retry instead of an exit.

use std::sync::{Arc, Condvar, Mutex};
use tokio::sync::watch;

#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    feature = "tsx-panel"
))]
mod shell_enrollment;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ServerPhase {
    Starting,
    Ready,
    Failed(String),
}

/// Brings the local server up and reports whether the ready listener is owned.
pub(crate) type Launcher = Box<dyn Fn() -> Result<bool, String> + Send + Sync>;

/// Stops the owned child and reports whether there was one.
pub(crate) type Stopper = Box<dyn Fn() -> Result<bool, String> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct LocalService {
    launcher: Arc<Launcher>,
    stopper: Arc<Stopper>,
    ownership: Arc<dyn Fn(bool) -> Option<bool> + Send + Sync>,
    phase: Arc<watch::Sender<ServerPhase>>,
    /// Whether an attempt is in flight. Held while the phase changes, so an
    /// attempt that settles cannot overwrite the start of a newer one.
    running: Arc<(Mutex<bool>, Condvar)>,
}

pub(crate) enum BundledMode {
    Http,
    #[cfg(all(any(unix, windows), feature = "tsx-panel"))]
    DesktopIpc(aleph_protocol::system_hello::HelloParams),
}

impl LocalService {
    pub(crate) fn new(launcher: Launcher, stopper: Stopper) -> Self {
        Self {
            launcher: Arc::new(launcher),
            stopper: Arc::new(stopper),
            ownership: Arc::new(|_| Some(false)),
            phase: Arc::new(watch::Sender::new(ServerPhase::Starting)),
            running: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    /// The `aleph-server` next to this executable, as the packaged app
    /// ships it; a compatible server already listening is used as it is.
    pub(crate) fn bundled(
        mode: BundledMode,
        #[cfg(all(
            feature = "embedded-core",
            feature = "tsx-panel",
            any(target_os = "linux", target_os = "macos", windows)
        ))]
        menu: Option<
            tokio::sync::mpsc::Sender<Vec<crate::shell_operator::NativeEnrollmentSelection>>,
        >,
    ) -> Self {
        use aleph_desktop_host::local_server::BundledServer;

        #[derive(Default)]
        struct Bundled {
            child: Option<BundledServer>,
            owns_listener: bool,
            #[cfg(all(
                any(target_os = "linux", target_os = "macos", windows),
                feature = "tsx-panel"
            ))]
            enrollment: Option<tokio_util::sync::DropGuard>,
        }

        let owned = Arc::new(Mutex::new(Bundled::default()));
        let child = owned.clone();
        let ownership = owned.clone();
        let mut service = Self::new(
            Box::new(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| "could not initialize the local service runtime".to_owned())?;
                // The attempt guard serializes launch and stop. Publish ownership only after readiness.
                let mut bundled = std::mem::take(&mut *child.lock().unwrap());
                let outcome = runtime.block_on(async {
                        // A failed Hello does not replace a previously confirmed child.
                        #[cfg(all(any(target_os = "linux", target_os = "macos", windows), feature = "tsx-panel"))]
                        let mut prepared = None;
                        #[cfg(all(any(target_os = "linux", target_os = "macos", windows), feature = "tsx-panel"))]
                        let Bundled { child, enrollment, owns_listener } = &mut bundled;
                        #[cfg(all(any(target_os = "linux", target_os = "macos", windows), feature = "tsx-panel"))]
                        let prepare = || {
                            enrollment.take();
                            *owns_listener = false;
                            prepared = menu.as_ref().and_then(|_| shell_enrollment::EnrollmentLaunch::prepare());
                            prepared.as_ref().map(|launch| launch.endpoint())
                        };
                        let listener_pid: Option<u32> = match &mode {
                            BundledMode::Http => {
                                #[cfg(all(any(target_os = "linux", target_os = "macos", windows), feature = "tsx-panel"))]
                                aleph_desktop_host::local_server::ensure_compatible_ready_with_enrollment(child, prepare).await?;
                                #[cfg(not(all(any(target_os = "linux", target_os = "macos", windows), feature = "tsx-panel")))]
                                aleph_desktop_host::local_server::ensure_compatible_ready(&mut bundled.child).await?;
                                None
                            }
                            #[cfg(all(any(unix, windows), feature = "tsx-panel"))]
                            BundledMode::DesktopIpc(hello) => {
                                #[cfg(any(target_os = "linux", target_os = "macos", windows))]
                                {
                                    Some(
                                        aleph_desktop_host::local_server::ensure_desktop_ready_with_enrollment(
                                            child, hello, prepare,
                                        )
                                        .await?,
                                    )
                                }
                                #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
                                {
                                    Some(
                                        aleph_desktop_host::local_server::ensure_desktop_ready(
                                            &mut bundled.child,
                                            hello,
                                        )
                                        .await?,
                                    )
                                }
                            }
                        };
                        let child_pid = match bundled.child.as_mut() {
                            Some(server) => server.running_pid()?,
                            None => None,
                        };
                        bundled.owns_listener = child_pid
                            .is_some_and(|pid| listener_pid.is_none_or(|listener| listener == pid));
                        #[cfg(all(any(target_os = "linux", target_os = "macos", windows), feature = "tsx-panel"))]
                        if let (Some(launch), Some(pid)) = (prepared, listener_pid.or(child_pid)) {
                            if let Some(menu) = menu.as_ref().filter(|_| Some(pid) == child_pid) {
                                bundled.enrollment = launch.start(pid, menu.clone());
                            }
                        }
                        Ok(bundled.owns_listener)
                    });
                *child.lock().unwrap() = bundled;
                outcome
            }),
            Box::new(move || {
                let mut bundled = owned.lock().unwrap();
                #[cfg(all(
                    any(target_os = "linux", target_os = "macos", windows),
                    feature = "tsx-panel"
                ))]
                bundled.enrollment.take();
                let Some(server) = bundled.child.as_mut() else {
                    return Ok(false);
                };
                let running = server.running_pid()?.is_some();
                if running {
                    server.stop()?;
                }
                bundled.child = None;
                bundled.owns_listener = false;
                Ok(running)
            }),
        );
        // Only a worker restarting the child may wait behind a status reader.
        service.ownership = Arc::new(move |wait| {
            let mut bundled = match ownership.try_lock() {
                Err(std::sync::TryLockError::WouldBlock) if wait => ownership.lock().ok()?,
                Ok(bundled) => bundled,
                Err(std::sync::TryLockError::WouldBlock) => return None,
                Err(std::sync::TryLockError::Poisoned(_)) => return Some(false),
            };
            Some(
                bundled.owns_listener
                    && bundled
                        .child
                        .as_mut()
                        .is_some_and(|server| server.running_pid().is_ok_and(|pid| pid.is_some())),
            )
        });
        service
    }

    #[cfg(test)]
    pub(crate) fn with_ownership<T: Into<Option<bool>>>(
        mut self,
        ownership: impl Fn() -> T + Send + Sync + 'static,
    ) -> Self {
        self.ownership = Arc::new(move |_| ownership().into());
        self
    }

    #[cfg(all(
        any(test, feature = "tsx-panel"),
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    pub(crate) async fn watch_launch(&self, owner: tokio_util::sync::CancellationToken) {
        while self.running.0.try_lock().map_or(true, |starting| {
            *starting || (self.ownership)(false) != Some(false)
        }) {
            tokio::select! {
                _ = owner.cancelled() => return,
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
        }
        owner.cancel();
    }

    #[cfg(all(
        any(test, feature = "tsx-panel"),
        any(target_os = "linux", target_os = "macos", windows)
    ))]
    pub(crate) fn owns_child(&self) -> bool {
        self.check_child(false)
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    fn check_child(&self, wait: bool) -> bool {
        !matches!(self.phase(), ServerPhase::Failed(_)) && (self.ownership)(wait) == Some(true)
    }

    /// Waits for any in-flight startup before stopping the child. Call off the
    /// UI thread. A reused listener has no child handle and is left running.
    pub(crate) fn stop(&self) -> Result<bool, String> {
        self.stop_or_restart(false)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn restart_owned(&self) -> Result<bool, String> {
        self.stop_or_restart(true)
    }

    fn stop_or_restart(&self, restart: bool) -> Result<bool, String> {
        let (attempt, settled) = &*self.running;
        let active = attempt.lock().unwrap();
        let _active = settled.wait_while(active, |active| *active).unwrap();
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if restart && !self.check_child(true) {
            return Ok(false);
        }
        let stopped = (self.stopper)()?;
        if stopped && restart {
            self.phase.send_replace(ServerPhase::Starting);
            let result = (self.launcher)();
            self.publish_outcome(&result);
            if !result? {
                return Err("The ready Gateway is owned by another process".to_owned());
            }
        }
        Ok(stopped)
    }

    /// Starts an attempt in the background, unless one is in flight.
    pub(crate) fn start(&self) {
        let Ok(mut running) = self.running.0.try_lock() else {
            return;
        };
        if *running {
            return;
        }
        *running = true;
        self.phase.send_replace(ServerPhase::Starting);
        let service = self.clone();
        let attempt = std::thread::Builder::new()
            .name("aleph-local-service".into())
            .spawn(move || {
                let outcome = (service.launcher)();
                let (attempt, settled) = &*service.running;
                let mut active = attempt.lock().unwrap();
                service.publish_outcome(&outcome);
                *active = false;
                settled.notify_all();
            });
        if attempt.is_err() {
            *running = false;
            self.phase.send_replace(ServerPhase::Failed(
                "could not start the local service thread".into(),
            ));
        }
    }

    fn publish_outcome(&self, outcome: &Result<bool, String>) {
        self.phase.send_replace(match outcome {
            Ok(_) => ServerPhase::Ready,
            Err(error) => ServerPhase::Failed(error.clone()),
        });
    }

    pub(crate) fn phase(&self) -> ServerPhase {
        self.phase.borrow().clone()
    }

    /// Every phase change from now on, starting with the current phase.
    pub(crate) fn subscribe(&self) -> watch::Receiver<ServerPhase> {
        self.phase.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::{LocalService, ServerPhase};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};

    /// Waits until the attempt in flight settles.
    fn settled(service: &LocalService) -> ServerPhase {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let phase = service.phase();
            if phase != ServerPhase::Starting || Instant::now() > deadline {
                return phase;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A launcher that blocks until the test releases it, counting calls.
    fn gated(result: Result<bool, String>) -> (LocalService, mpsc::Sender<()>, Arc<AtomicUsize>) {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let service = LocalService::new(
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                let _ = gate.lock().unwrap().recv();
                result.clone()
            }),
            Box::new(|| Ok(false)),
        );
        (service, release, calls)
    }

    #[test]
    fn phase_moves_starting_to_ready() {
        let (service, release, _) = gated(Ok(true));
        service.start();
        assert_eq!(service.phase(), ServerPhase::Starting);
        release.send(()).unwrap();
        assert_eq!(settled(&service), ServerPhase::Ready);
    }

    #[test]
    fn failure_is_reported_not_exited() {
        let service = LocalService::new(
            Box::new(|| Err("port 18790 busy".into())),
            Box::new(|| Ok(false)),
        );
        service.start();
        assert_eq!(
            settled(&service),
            ServerPhase::Failed("port 18790 busy".into())
        );
    }

    #[test]
    fn retry_calls_launcher_again() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let service = LocalService::new(
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Err("port 18790 busy".into())
            }),
            Box::new(|| Ok(false)),
        );
        service.start();
        assert!(matches!(settled(&service), ServerPhase::Failed(_)));
        service.start();
        assert!(matches!(settled(&service), ServerPhase::Failed(_)));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn concurrent_start_runs_launcher_once() {
        let (service, release, calls) = gated(Ok(true));
        service.start();
        service.start();
        service.clone().start();
        release.send(()).unwrap();
        assert_eq!(settled(&service), ServerPhase::Ready);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn reused_ready_listener_does_not_grant_stop() {
        let (service, release, _) = gated(Ok(false));
        service.start();
        release.send(()).unwrap();
        assert_eq!(settled(&service), ServerPhase::Ready);
        assert!(!service.stop().unwrap());
    }

    #[test]
    fn stop_waits_for_startup_and_propagates_stop_failure() {
        let (release, gate) = mpsc::channel();
        let gate = Mutex::new(gate);
        let service = LocalService::new(
            Box::new(move || {
                gate.lock()
                    .unwrap()
                    .recv()
                    .map(|()| true)
                    .map_err(|error| error.to_string())
            }),
            Box::new(|| Err("shutdown failed".into())),
        );
        service.start();
        let (done, outcome) = mpsc::channel();
        std::thread::spawn(move || done.send(service.stop()).unwrap());
        assert!(outcome.recv_timeout(Duration::from_millis(30)).is_err());
        release.send(()).unwrap();
        assert_eq!(
            outcome.recv_timeout(Duration::from_secs(5)).unwrap(),
            Err("shutdown failed".into())
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_queued_restart_waits_for_the_status_reader_after_hello() {
        let (entered, waiting) = mpsc::channel();
        let owned = Arc::new(Mutex::new(true));
        let reader = owned.lock().unwrap();
        let check = owned.clone();
        let mut service = LocalService::new(Box::new(|| Ok(true)), Box::new(|| Ok(true)));
        service.ownership = Arc::new(move |wait| {
            let result = check.try_lock().ok().map(|guard| *guard);
            entered.send(()).unwrap();
            result.or_else(|| wait.then(|| *check.lock().unwrap()))
        });
        service.publish_outcome(&Ok(true));
        let restart = std::thread::spawn(move || service.restart_owned());
        waiting.recv_timeout(Duration::from_secs(2)).unwrap();
        drop(reader);
        assert_eq!(restart.join().unwrap(), Ok(true));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_failed_probe_disables_restart_but_does_not_retire_the_same_live_child() {
        let owner = tokio_util::sync::CancellationToken::new();
        let service = LocalService::new(
            Box::new(|| Err("hello timed out".into())),
            Box::new(|| Ok(true)),
        )
        .with_ownership(|| true);
        service.start();
        assert!(matches!(settled(&service), ServerPhase::Failed(_)));
        assert!(!service.owns_child());
        assert_eq!(service.restart_owned(), Ok(false));
        assert!(matches!(service.phase(), ServerPhase::Failed(_)));
        let watching = service.watch_launch(owner.clone());
        assert!(tokio::time::timeout(Duration::from_millis(25), watching)
            .await
            .is_err());
        assert!(!owner.is_cancelled());
        service.publish_outcome(&Ok(true));
        assert!(service.owns_child());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn losing_an_owned_core_retires_the_parked_menu_without_a_click() {
        use std::time::Duration;
        use tokio_util::sync::CancellationToken;
        let owner = CancellationToken::new();
        let service = LocalService::new(Box::new(|| Ok(true)), Box::new(|| Ok(true)))
            .with_ownership(|| false);
        tokio::time::timeout(Duration::from_secs(2), service.watch_launch(owner.clone()))
            .await
            .expect("dead child left an idle menu");
        assert!(owner.is_cancelled());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_pending_readiness_check_does_not_retire_the_live_launch() {
        let (service, finish, _) = gated(Ok(true));
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let owned = ready.clone();
        let service = service.with_ownership(move || owned.load(Ordering::Acquire));
        service.start();
        let owner = tokio_util::sync::CancellationToken::new();
        let observation = service.watch_launch(owner.clone());
        tokio::pin!(observation);
        let during = tokio::time::timeout(Duration::from_millis(30), &mut observation).await;
        ready.store(true, Ordering::Release);
        finish.send(()).unwrap();
        assert_eq!(settled(&service), ServerPhase::Ready);
        assert!(during.is_err() && !owner.is_cancelled());
        owner.cancel();
        observation.await;
    }

    #[test]
    fn stop_runs_the_stopper_and_start_brings_it_back() {
        let stops = Arc::new(AtomicUsize::new(0));
        let counted = stops.clone();
        let service = LocalService::new(
            Box::new(|| Ok(true)),
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }),
        );
        service.start();
        assert_eq!(settled(&service), ServerPhase::Ready);
        assert!(service.stop().unwrap());
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        service.start();
        assert_eq!(settled(&service), ServerPhase::Ready);
    }
}
