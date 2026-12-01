use super::{
    residual, resolve_terminal_provider, Active, Candidate, CleanupEvidence, Inner, LaunchSource,
    PrivatePreflight, ProviderState, Startup, State, TerminalConfig, TerminalProviderError,
    TerminalProviderRuntime, TerminalResidual, VerifiedRevision, CONFIG_WAIT,
};
use std::sync::Arc;
use tokio::sync::{oneshot, watch};
use tokio::time;

pub(crate) struct TerminalConfigReceipt {
    inner: Arc<Inner>,
    intent: u64,
    result: oneshot::Receiver<Result<(), TerminalResidual>>,
}

impl TerminalConfigReceipt {
    pub(crate) async fn wait(self) -> Result<(), TerminalResidual> {
        let result = time::timeout(CONFIG_WAIT, self.result).await;
        let state = self.inner.state();
        let generation = self.inner.provider.generation();
        verify_intent(&state, self.intent, generation)?;
        match result {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(residual(
                generation,
                "terminal reconciliation ended without a receipt",
            )),
            Err(_) => Err(residual(
                generation,
                "terminal reconciliation wait expired; cleanup remains owned",
            )),
        }
    }
}

impl TerminalProviderRuntime {
    pub(crate) fn config_pending(&self, terminal: &TerminalConfig) -> bool {
        let state = self.inner.state();
        state.selected_revision != terminal.provider_revision
            || state.enabled != terminal.enabled
            || if terminal.enabled {
                state.revision_pending
            } else {
                self.inner.provider.state() != ProviderState::Disabled
            }
    }

    pub(crate) fn submit_config(
        &self,
        terminal: &TerminalConfig,
        explicit_reload: bool,
    ) -> Result<TerminalConfigReceipt, TerminalResidual> {
        self.submit_intent(terminal.enabled, Some(terminal), explicit_reload)
    }

    fn submit_intent(
        &self,
        enabled: bool,
        terminal: Option<&TerminalConfig>,
        explicit_reload: bool,
    ) -> Result<TerminalConfigReceipt, TerminalResidual> {
        let mut state = self.inner.state();
        let (provider, generation) = self.inner.provider.snapshot();
        let intent = state
            .intent
            .checked_add(1)
            .ok_or_else(|| residual(generation, "terminal intent exhausted"))?;
        state.intent = intent;
        state.enabled = enabled;
        if let Some(terminal) = terminal {
            state.update_idle_timeout(terminal.idle_timeout_seconds);
            if terminal.provider_revision != state.selected_revision {
                state
                    .selected_revision
                    .clone_from(&terminal.provider_revision);
                state
                    .desired_revision
                    .clone_from(&terminal.provider_revision);
                state.revision_pending = true;
            }
        }
        state.revision_pending |= enabled && explicit_reload;
        if let Some(candidate) = &state.candidate {
            candidate.active.stop.cancel();
            candidate.active.retry.notify_one();
        }
        if !enabled {
            state.idle_stopping = false;
            if matches!(provider, ProviderState::Starting | ProviderState::Ready) {
                self.inner
                    .provider
                    .transition(ProviderState::Stopping)
                    .map_err(|error| residual(generation, error))?;
            }
            if let Some(active) = &state.active {
                active.stop.cancel();
                active.retry.notify_one();
            }
        }
        let (complete, result) = oneshot::channel();
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let result = inner.reconcile(intent, enabled).await;
            let _ = complete.send(result);
        });
        Ok(TerminalConfigReceipt {
            inner: self.inner.clone(),
            intent,
            result,
        })
    }

    pub(crate) fn submit_disable(&self) -> Result<TerminalConfigReceipt, TerminalResidual> {
        self.submit_intent(false, None, false)
    }
}

impl Inner {
    async fn reconcile(
        self: &Arc<Self>,
        intent: u64,
        enabled: bool,
    ) -> Result<(), TerminalResidual> {
        let _gate = self.reconcile_gate.lock().await;
        {
            let state = self.state();
            verify_intent(&state, intent, self.provider.generation())?;
        }
        if !enabled {
            let old = self.state().active.as_ref().map(CleanupReceipt::from);
            let (candidate, incumbent) =
                tokio::join!(self.settle_candidate(), CleanupReceipt::wait_optional(old));
            candidate?;
            incumbent?;
            let state = self.state();
            let (provider, generation) = self.provider.snapshot();
            verify_intent(&state, intent, generation)?;
            return self.disable_settled(provider, generation);
        }
        self.settle_candidate().await?;
        let (selection, prior) = {
            let state = self.state();
            let (provider, generation) = self.provider.snapshot();
            verify_intent(&state, intent, generation)?;
            if let Some(CleanupEvidence::Unconfirmed(error)) = &state.cleanup {
                return Err(error.clone());
            }
            if provider == ProviderState::Disabled {
                self.provider
                    .transition(ProviderState::Cold)
                    .map_err(|error| residual(generation, error))?;
            }
            let prior = match provider {
                ProviderState::Starting => state
                    .active
                    .as_ref()
                    .map(|active| Prior::Starting(generation, active.ready.clone())),
                ProviderState::Stopping => state
                    .active
                    .as_ref()
                    .map(|active| Prior::Stopping(CleanupReceipt::from(active))),
                _ => None,
            };
            (
                state
                    .revision_pending
                    .then(|| state.selected_revision.clone()),
                prior,
            )
        };
        match prior {
            Some(Prior::Starting(generation, ready)) => {
                let _ = wait_ready(generation, ready).await;
            }
            Some(Prior::Stopping(cleanup)) => cleanup.wait().await?,
            None => {}
        }
        let Some(selection) = selection else {
            return Ok(());
        };
        #[cfg(test)]
        self.startup_order.before_resolve.pause().await;
        let server = self.server.clone();
        let resolution = tokio::task::spawn_blocking(move || {
            resolve_terminal_provider(&server, selection.as_deref()).map(|installed| {
                VerifiedRevision {
                    revision: installed.revision,
                    digest: installed.digest,
                }
            })
        })
        .await;
        let (expected_revision, expected_digest, requires_admission, operation) = {
            let mut state = self.state();
            let (provider, generation) = self.provider.snapshot();
            verify_intent(&state, intent, generation)?;
            let installed = match resolution {
                Ok(Ok(installed)) => installed,
                Ok(Err(error)) => {
                    if state.selected_revision.is_none() {
                        state.desired_revision = error.selected_default().map(str::to_owned);
                    }
                    return Err(residual(generation, error));
                }
                Err(error) => {
                    if state.selected_revision.is_none() {
                        state.desired_revision = None;
                    }
                    return Err(residual(generation, error));
                }
            };
            let expected_revision = installed.revision.clone();
            let expected_digest = installed.digest;
            state.desired_revision = Some(expected_revision.clone());
            if let Some(CleanupEvidence::Unconfirmed(error)) = &state.cleanup {
                return Err(error.clone());
            }
            let operation = match provider {
                ProviderState::Cold => Ok(None),
                ProviderState::Starting => {
                    let active = state
                        .active
                        .as_ref()
                        .filter(|active| active.generation == generation)
                        .ok_or_else(|| residual(generation, "terminal startup owner is missing"))?;
                    Ok(Some(Replacement::JoinStartup {
                        generation,
                        identity: active.identity.clone(),
                        ready: active.ready.clone(),
                    }))
                }
                ProviderState::Failed => self
                    .start(&mut state, Some(installed))
                    .map(|(generation, ready)| Some(Replacement::Startup(generation, ready)))
                    .map_err(|error| residual(generation, error)),
                ProviderState::Ready
                    if state.active_revision.as_ref() == Some(&installed.revision)
                        && state.active_digest == Some(installed.digest) =>
                {
                    Ok(None)
                }
                ProviderState::Ready => self
                    .prepare_replacement(&mut state, generation, installed)
                    .map(Some),
                _ => Err(residual(
                    generation,
                    "terminal provider changed state during revision resolution",
                )),
            }?;
            (
                expected_revision,
                expected_digest,
                provider != ProviderState::Cold,
                operation,
            )
        };
        let mut joined = None;
        match operation {
            Some(Replacement::JoinStartup {
                generation,
                identity,
                ready,
            }) => {
                #[cfg(test)]
                self.startup_order.joined.notify_one();
                let result = wait_ready(generation, ready).await;
                let state = self.state();
                verify_intent(&state, intent, self.provider.generation())?;
                result?;
                joined = Some((generation, identity));
            }
            Some(Replacement::Startup(generation, ready)) => wait_ready(generation, ready).await?,
            Some(Replacement::Candidate {
                generation,
                identity,
                verified,
            }) => {
                if let Err(error) = self.replace(intent, generation, &identity, verified).await {
                    if let Some(candidate) = &self.state().candidate {
                        candidate.active.stop.cancel();
                    }
                    self.settle_candidate().await?;
                    return Err(error);
                }
            }
            None => {}
        }
        let mut state = self.state();
        let (provider, generation) = self.provider.snapshot();
        verify_intent(&state, intent, generation)?;
        if requires_admission
            && (provider != ProviderState::Ready
                || state.active_revision.as_deref() != Some(expected_revision.as_str())
                || state.active_digest != Some(expected_digest)
                || joined.as_ref().is_some_and(|(expected, identity)| {
                    generation != *expected
                        || !state
                            .active
                            .as_ref()
                            .is_some_and(|active| Arc::ptr_eq(&active.identity, identity))
                }))
        {
            return Err(residual(
                generation,
                "replacement stopped before terminal configuration completed",
            ));
        }
        state.revision_pending = false;
        if let Some(active) = &state.active {
            active.activity.reset();
        }
        Ok(())
    }

    fn prepare_replacement(
        self: &Arc<Self>,
        state: &mut State,
        incumbent: u64,
        installed: VerifiedRevision,
    ) -> Result<Replacement, TerminalResidual> {
        let generation = incumbent
            .checked_add(1)
            .ok_or_else(|| residual(incumbent, "terminal generation exhausted"))?;
        let (promote, promotion) = oneshot::channel();
        let (report, verified) = oneshot::channel();
        let active = self.spawn_instance(
            generation,
            LaunchSource::Verified(installed),
            Some(PrivatePreflight {
                verified: report,
                promote: promotion,
            }),
        );
        let identity = active.identity.clone();
        state.candidate = Some(Candidate { active, promote });
        Ok(Replacement::Candidate {
            generation,
            identity,
            verified,
        })
    }

    async fn replace(
        &self,
        intent: u64,
        generation: u64,
        identity: &Arc<()>,
        verified: oneshot::Receiver<Result<(), TerminalProviderError>>,
    ) -> Result<(), TerminalResidual> {
        verified
            .await
            .map_err(|_| residual(generation, "candidate ended without a hello receipt"))?
            .map_err(|error| residual(generation, error))?;
        let old = {
            let state = self.state();
            let (provider, incumbent) = self.provider.snapshot();
            verify_intent(&state, intent, incumbent)?;
            self.preflight_candidate(&state, generation, identity)?;
            let active = state
                .active
                .as_ref()
                .filter(|active| active.generation == incumbent)
                .ok_or_else(|| residual(incumbent, "incumbent ownership is missing"))?;
            if provider == ProviderState::Ready {
                self.provider
                    .transition(ProviderState::Stopping)
                    .map_err(|error| residual(incumbent, error))?;
            }
            active.stop.cancel();
            active.retry.notify_one();
            CleanupReceipt::from(active)
        };
        old.wait().await?;
        let ready = {
            let mut state = self.state();
            let incumbent = self.provider.generation();
            verify_intent(&state, intent, incumbent)?;
            self.preflight_candidate(&state, generation, identity)?;
            let transition = self
                .provider
                .transition(ProviderState::Starting)
                .map_err(|error| residual(incumbent, error))?;
            assert_eq!(transition.generation, generation);
            let Candidate { active, promote } =
                state.candidate.take().expect("validated candidate");
            let ready = active.ready.clone();
            state.active = Some(active);
            state.cleanup = None;
            // The private worker can admit calls only after becoming the public owner.
            let _ = promote.send(());
            ready
        };
        wait_ready(generation, ready).await
    }

    fn preflight_candidate(
        &self,
        state: &State,
        generation: u64,
        identity: &Arc<()>,
    ) -> Result<(), TerminalResidual> {
        let active = state
            .candidate
            .as_ref()
            .map(|candidate| &candidate.active)
            .filter(|active| {
                active.generation == generation && Arc::ptr_eq(&active.identity, identity)
            })
            .ok_or_else(|| residual(generation, "candidate ownership changed"))?;
        if let Some(Err(error)) = active.ready.borrow().as_ref() {
            return Err(residual(generation, error));
        }
        if active.stop.is_cancelled() || active.worker.is_finished() {
            return Err(residual(generation, "candidate was cancelled"));
        }
        Ok(())
    }

    async fn settle_candidate(&self) -> Result<(), TerminalResidual> {
        let receipt = self
            .state()
            .candidate
            .as_ref()
            .map(|candidate| CleanupReceipt::from(&candidate.active));
        if let Some(receipt) = receipt {
            receipt.wait().await?;
            self.state().candidate = None;
        }
        Ok(())
    }
}

fn verify_intent(state: &State, intent: u64, generation: u64) -> Result<(), TerminalResidual> {
    if state.intent != intent {
        return Err(residual(
            generation,
            "terminal configuration was superseded",
        ));
    }
    Ok(())
}

enum Prior {
    Starting(u64, watch::Receiver<Option<Startup>>),
    Stopping(CleanupReceipt),
}

enum Replacement {
    JoinStartup {
        generation: u64,
        identity: Arc<()>,
        ready: watch::Receiver<Option<Startup>>,
    },
    Startup(u64, watch::Receiver<Option<Startup>>),
    Candidate {
        generation: u64,
        identity: Arc<()>,
        verified: oneshot::Receiver<Result<(), TerminalProviderError>>,
    },
}

struct CleanupReceipt {
    generation: u64,
    finished: watch::Receiver<Option<CleanupEvidence>>,
}

impl From<&Active> for CleanupReceipt {
    fn from(active: &Active) -> Self {
        Self {
            generation: active.generation,
            finished: active.finished.clone(),
        }
    }
}

impl CleanupReceipt {
    async fn wait(mut self) -> Result<(), TerminalResidual> {
        let evidence = self
            .finished
            .wait_for(Option::is_some)
            .await
            .map_err(|_| residual(self.generation, "cleanup worker ended without a receipt"))?;
        if let Some(CleanupEvidence::Unconfirmed(error)) = evidence.as_ref() {
            return Err(error.clone());
        }
        Ok(())
    }

    async fn wait_optional(receipt: Option<Self>) -> Result<(), TerminalResidual> {
        if let Some(receipt) = receipt {
            receipt.wait().await?;
        }
        Ok(())
    }
}

async fn wait_ready(
    generation: u64,
    mut ready: watch::Receiver<Option<Startup>>,
) -> Result<(), TerminalResidual> {
    let result = ready
        .wait_for(Option::is_some)
        .await
        .map_err(|_| residual(generation, "startup worker ended without a receipt"))?;
    result
        .as_ref()
        .expect("startup receipt predicate")
        .as_ref()
        .map(|_| ())
        .map_err(|error| residual(generation, error))
}
