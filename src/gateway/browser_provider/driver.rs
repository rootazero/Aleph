use std::sync::Arc;
use std::time::Duration;

use aleph_browser_provider_ipc::Request;
use tokio::sync::watch;
use tokio::time::{sleep, timeout_at, Instant};

use crate::capability::provider::ProviderState;

use super::client::Client;
use super::lifecycle::{self, Worker};
use super::{
    BrowserProviderDesired, BrowserProviderError, BrowserProviderLease, BrowserProviderRuntime,
    IDLE_BUDGET, STOP_BUDGET,
};

const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const GRACEFUL_STOP: Duration = Duration::from_secs(2);

impl BrowserProviderRuntime {
    pub(super) async fn drive(
        &self,
        id: u64,
        config_revision: u64,
        desired: BrowserProviderDesired,
        mut stop: watch::Receiver<Option<Instant>>,
    ) {
        let runtime = self.clone();
        let launch_settings = desired.clone();
        let launch_stop = stop.clone();
        let launch = tokio::task::spawn_blocking(move || {
            let installed = lifecycle::verify(&runtime.0.server_exe, &launch_settings)?;
            if launch_stop.borrow().is_some() {
                return Err(BrowserProviderError::Unavailable);
            }
            let worker = Worker::launch(
                &installed,
                &runtime.0.state_dir,
                Instant::now() + STOP_BUDGET,
            )?;
            Ok((worker, installed.revision))
        })
        .await;
        let (mut worker, revision) = match launch {
            Ok(Ok(worker)) => worker,
            Ok(Err(error)) => {
                self.start_failed(id, error);
                return;
            }
            Err(error) => {
                self.start_failed(id, BrowserProviderError::Startup(error.to_string()));
                return;
            }
        };
        let handshake = tokio::select! {
            biased;
            _ = stop.wait_for(Option::is_some) => Err(BrowserProviderError::Unavailable),
            result = worker.handshake(id, config_revision, &revision, desired, self.0.event_sink.clone()) => result,
        };
        match handshake {
            Ok(client) if self.commit_ready(id, &revision, &client) => {
                let deadline = self.wait_for_worker_stop(id, &client, &mut stop).await;
                if !client.is_closed() {
                    let grace = (Instant::now() + GRACEFUL_STOP).min(deadline);
                    if let Ok(response) = client.submit(Request::Shutdown) {
                        let _ = timeout_at(grace, response.wait()).await;
                    }
                }
                client.close();
                self.settle_worker(id, worker, &mut stop, deadline).await;
            }
            handshake => {
                let error = match handshake {
                    Ok(client) => {
                        client.close();
                        BrowserProviderError::Unavailable
                    }
                    Err(error) => error,
                };
                let deadline = self.fence_failed_start(id, error, &stop);
                self.settle_worker(id, worker, &mut stop, deadline).await;
            }
        }
    }

    fn commit_ready(&self, id: u64, revision: &str, client: &Arc<Client>) -> bool {
        let mut state = self.0.lock();
        if self.0.provider.state() != ProviderState::Starting || client.is_closed() {
            return false;
        }
        let Some(slot) = state.slot.as_mut().filter(|slot| slot.id == id) else {
            return false;
        };
        slot.client = Some(client.clone());
        slot.revision = Some(revision.to_owned());
        slot.last_activity = Instant::now();
        let lease = BrowserProviderLease {
            generation: id,
            client: client.clone(),
        };
        let result = slot.result.clone();
        state.cleanup_unconfirmed = false;
        state.accepting = true;
        self.0
            .provider
            .transition(ProviderState::Ready)
            .expect("checked browser provider Ready transition");
        self.0.publish(&state);
        result.send_replace(Some(Ok(lease)));
        true
    }

    fn start_failed(&self, id: u64, error: BrowserProviderError) {
        let mut state = self.0.lock();
        let Some(slot) = state.slot.take_if(|slot| slot.id == id) else {
            return;
        };
        slot.result.send_replace(Some(Err(error.clone())));
        state.cleanup_unconfirmed = matches!(error, BrowserProviderError::Cleanup(_));
        state.detail = Some(error.to_string());
        if self.0.provider.state() == ProviderState::Stopping && !state.cleanup_unconfirmed {
            self.0
                .provider
                .transition(ProviderState::Stopped)
                .expect("browser launch stopped before process creation");
            self.0.set_idle_state(&state);
        } else {
            self.0
                .provider
                .transition(ProviderState::Failed)
                .expect("browser launch failed before process creation");
        }
        self.0.publish(&state);
    }

    fn fence_failed_start(
        &self,
        id: u64,
        error: BrowserProviderError,
        stop: &watch::Receiver<Option<Instant>>,
    ) -> Instant {
        let mut state = self.0.lock();
        let deadline = (*stop.borrow()).unwrap_or_else(|| Instant::now() + STOP_BUDGET);
        if let Some(slot) = state.slot.as_ref().filter(|slot| slot.id == id) {
            slot.result.send_replace(Some(Err(error.clone())));
            state.detail = Some(error.to_string());
            self.0.stop(&mut state, deadline);
        }
        deadline
    }

    async fn wait_for_worker_stop(
        &self,
        id: u64,
        client: &Client,
        stop: &mut watch::Receiver<Option<Instant>>,
    ) -> Instant {
        loop {
            tokio::select! {
                biased;
                value = stop.wait_for(Option::is_some) => {
                    return value.ok().and_then(|deadline| *deadline).unwrap_or_else(|| Instant::now() + STOP_BUDGET);
                }
                _ = client.wait_closed() => {
                    let deadline = Instant::now() + STOP_BUDGET;
                    let mut state = self.0.lock();
                    if state.slot.as_ref().is_some_and(|slot| slot.id == id) {
                        state.detail = Some("browser provider IPC disconnected".into());
                        self.0.stop(&mut state, deadline);
                    }
                    return deadline;
                }
                _ = sleep(IDLE_CHECK_INTERVAL) => {
                    let mut state = self.0.lock();
                    let idle = state.accepting && state.slot.as_ref().is_some_and(|slot| {
                        slot.id == id && slot.demand == 0 && slot.last_activity.elapsed() >= IDLE_BUDGET
                    });
                    if idle {
                        // Keep the local and provider demand checks guarded through the transition.
                        if let Some(deadline) = client.when_idle(|| {
                            let deadline = Instant::now() + STOP_BUDGET;
                            self.0.stop(&mut state, deadline);
                            deadline
                        }) {
                            return deadline;
                        }
                    }
                }
            }
        }
    }

    async fn settle_worker(
        &self,
        id: u64,
        mut worker: Worker,
        stop: &mut watch::Receiver<Option<Instant>>,
        mut deadline: Instant,
    ) {
        loop {
            if let Some(latest) = *stop.borrow_and_update() {
                deadline = latest;
            }
            match worker.stop(deadline).await {
                Ok(()) => {
                    let mut state = self.0.lock();
                    if state.slot.take_if(|slot| slot.id == id).is_some() {
                        state.cleanup_unconfirmed = false;
                        self.0
                            .provider
                            .transition(ProviderState::Stopped)
                            .expect("browser worker settled");
                        self.0.set_idle_state(&state);
                        self.0.publish(&state);
                    }
                    return;
                }
                Err(error) => {
                    let mut state = self.0.lock();
                    if !state.slot.as_ref().is_some_and(|slot| slot.id == id) {
                        return;
                    }
                    state.cleanup_unconfirmed = true;
                    state.detail = Some(error.to_string());
                    self.0.publish(&state);
                }
            }
            if stop.changed().await.is_err() {
                return;
            }
        }
    }
}
