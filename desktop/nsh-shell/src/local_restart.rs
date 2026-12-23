//! Native restart admission and state, retained across Panel surface remounts.

use std::sync::{Arc, Mutex};

use serde::Serialize;
use tokio::sync::watch;

use crate::local_service::LocalService;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Idle,
    Restarting,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Status {
    available: bool,
    state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

#[derive(Clone)]
pub(crate) struct LocalRestart {
    service: LocalService,
    status: Arc<Mutex<Status>>,
    changed: Arc<watch::Sender<()>>,
}

impl LocalRestart {
    pub(crate) fn new(service: LocalService) -> Self {
        Self {
            service,
            status: Arc::new(Mutex::new(Status {
                available: false,
                state: State::Idle,
                message: None,
            })),
            changed: Arc::new(watch::Sender::new(())),
        }
    }

    pub(crate) fn status(&self) -> Status {
        let mut status = self
            .status
            .lock()
            .expect("local restart status lock")
            .clone();
        status.available = self.service.owns_child() && status.state != State::Restarting;
        status
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    #[cfg_attr(
        all(test, not(feature = "tsx-panel")),
        expect(dead_code, reason = "Only the TSX panel subscribes to restart progress")
    )]
    pub(crate) fn service_phase(&self) -> watch::Receiver<crate::local_service::ServerPhase> {
        self.service.subscribe()
    }

    /// Confirmation belongs to the Panel; ownership and admission belong here.
    pub(crate) fn request(&self) -> Result<Status, String> {
        {
            let mut status = self.status.lock().expect("local restart status lock");
            if status.state == State::Restarting {
                return Err("The local service is already restarting".into());
            }
            if !self.service.owns_child() {
                return Err("This host does not own the local service".into());
            }
            status.state = State::Restarting;
            status.message = None;
            self.changed.send_replace(());
        }
        let restart = self.clone();
        let pending = self.status();
        if let Err(error) = std::thread::Builder::new()
            .name("aleph-local-restart".into())
            .spawn(move || {
                // The stopper checks the child handle again while holding its lock.
                let outcome = restart.service.restart_owned().and_then(|stopped| {
                    stopped
                        .then_some(())
                        .ok_or_else(|| "This host no longer owns the local service".to_owned())
                });
                restart.finish(outcome);
            })
        {
            self.finish(Err(format!("Could not start local restart: {error}")));
            return Ok(self.status());
        }
        Ok(pending)
    }

    fn finish(&self, outcome: Result<(), String>) {
        let mut status = self.status.lock().expect("local restart status lock");
        status.state = if outcome.is_ok() {
            State::Idle
        } else {
            State::Failed
        };
        status.message = outcome.err();
        self.changed.send_replace(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    fn wait(restart: &LocalRestart) -> Status {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let status = restart.status();
            if status.state != State::Restarting {
                return status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "restart did not settle"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn reused_service_cannot_restart_or_stop() {
        let service = LocalService::new(
            Box::new(|| panic!("must not launch")),
            Box::new(|| panic!("must not stop reused listener")),
        );
        let restart = LocalRestart::new(service);
        assert!(!restart.status().available);
        assert!(restart.request().unwrap_err().contains("does not own"));
        assert_eq!(restart.status().state, State::Idle);
    }

    #[test]
    fn owned_service_restarts_once_and_state_survives_cloning() {
        let stops = Arc::new(AtomicUsize::new(0));
        let launches = Arc::new(AtomicUsize::new(0));
        let (release, gate) = mpsc::channel();
        let gate = Mutex::new(gate);
        let counted_launches = launches.clone();
        let counted_stops = stops.clone();
        let service = LocalService::new(
            Box::new(move || {
                counted_launches.fetch_add(1, Ordering::SeqCst);
                gate.lock().unwrap().recv().unwrap();
                Ok(true)
            }),
            Box::new(move || {
                counted_stops.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }),
        )
        .with_ownership(|| true);
        let restart = LocalRestart::new(service);
        assert!(restart.status().available);
        assert_eq!(restart.request().unwrap().state, State::Restarting);
        let remounted = restart.clone();
        assert!(!remounted.status().available);
        assert!(remounted
            .request()
            .unwrap_err()
            .contains("already restarting"));
        release.send(()).unwrap();
        assert_eq!(wait(&restart).state, State::Idle);
        assert!(remounted.status().available);
        assert_eq!(stops.load(Ordering::SeqCst), 1);
        assert_eq!(launches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ownership_is_rechecked_when_requested_and_by_stopper() {
        let owned = Arc::new(AtomicBool::new(true));
        let checked = owned.clone();
        let service = LocalService::new(
            Box::new(|| panic!("must not restart after losing ownership")),
            Box::new(|| Ok(false)),
        )
        .with_ownership(move || checked.load(Ordering::SeqCst));
        let restart = LocalRestart::new(service);
        assert!(restart.status().available);
        owned.store(false, Ordering::SeqCst);
        assert!(restart.request().is_err());
        owned.store(true, Ordering::SeqCst);
        restart.request().unwrap();
        let status = wait(&restart);
        assert_eq!(status.state, State::Failed);
        assert!(status.message.unwrap().contains("no longer owns"));
    }

    #[test]
    fn stop_failure_does_not_launch_and_can_be_retried() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let launches = Arc::new(AtomicUsize::new(0));
        let launched = launches.clone();
        let stopped = attempts.clone();
        let service = LocalService::new(
            Box::new(move || {
                launched.fetch_add(1, Ordering::SeqCst);
                Ok(true)
            }),
            Box::new(move || {
                if stopped.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err("shutdown failed".into())
                } else {
                    Ok(true)
                }
            }),
        )
        .with_ownership(|| true);
        let restart = LocalRestart::new(service);
        restart.request().unwrap();
        assert_eq!(wait(&restart).message.as_deref(), Some("shutdown failed"));
        assert_eq!(launches.load(Ordering::SeqCst), 0);
        restart.request().unwrap();
        let status = wait(&restart);
        assert_eq!(status.state, State::Idle);
        assert_eq!(status.message, None);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(launches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn restart_cannot_succeed_when_another_listener_becomes_ready() {
        let service = LocalService::new(Box::new(|| Ok(false)), Box::new(|| Ok(true)))
            .with_ownership(|| true);
        let restart = LocalRestart::new(service.clone());
        restart.request().unwrap();
        let status = wait(&restart);
        assert_eq!(status.state, State::Failed);
        assert_eq!(
            status.message.as_deref(),
            Some("The ready Gateway is owned by another process")
        );
        assert_eq!(service.phase(), crate::local_service::ServerPhase::Ready);
    }

    #[test]
    fn restart_failure_is_retained_for_status_and_subscribers() {
        let service = LocalService::new(
            Box::new(|| Err("readiness failed".into())),
            Box::new(|| Ok(true)),
        )
        .with_ownership(|| true);
        let restart = LocalRestart::new(service);
        let changed = restart.subscribe();
        restart.request().unwrap();
        let status = wait(&restart);
        assert_eq!(status.state, State::Failed);
        assert_eq!(status.message.as_deref(), Some("readiness failed"));
        assert!(changed.has_changed().unwrap());
        assert_eq!(restart.clone().status(), status);
    }
}
