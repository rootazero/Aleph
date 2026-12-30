//! The [`FailoverProvider`] decorator and its [`AiProvider`] failover walk.

mod plan;

use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use crate::error::{AlephError, Result};
use crate::providers::adapter::{ProviderResponse, RequestPayload};
use crate::providers::capability_gate::{retain_capable_models, RequestRequirements};
use crate::providers::llm_retry::{backoff_delay, is_transient_overload};
use crate::providers::route_witness::FailoverReason;
use crate::providers::{
    AiProvider, DefaultProviderHandle, DeltaSink, ProviderDelta, StaticDefault,
};
use crate::sync_primitives::Arc;

use super::decision::{cooldown_window, decide, strike_for, Decision, FailureKind};
use super::health::{CircuitState, FailoverHealth, ModelCooldown, ProviderCooldown};
use super::{
    FailoverConfig, FailoverNode, CIRCUIT_OPEN_THRESHOLD, DEFAULT_MODEL_COOLDOWN, MAX_COOLDOWN,
    MAX_OVERLOAD_RETRY_DELAY, MAX_RETRY_DELAY,
};

#[cfg(test)]
mod admission_tests {
    use super::*;
    use crate::providers::failover::tests::RecordingSink;
    use crate::providers::CredentialMount;
    use crate::thinker::MultiProviderRegistry;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Recording {
        name: &'static str,
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
        calls: AtomicUsize,
    }

    impl AiProvider for Recording {
        fn name(&self) -> &str {
            self.name
        }
        fn color(&self) -> &str {
            "#123"
        }
        fn execute_streaming_dyn<'a>(
            &'a self,
            payload: RequestPayload<'a>,
            sink: &'a dyn DeltaSink,
        ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
            Box::pin(async move {
                sink.on_delta(&ProviderDelta::TextDelta("begin".into()))
                    .await;
                let result = self.process(payload).await?;
                sink.on_delta(&ProviderDelta::TextDelta("end".into())).await;
                Ok(result)
            })
        }

        fn process<'a>(
            &'a self,
            _: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
            Box::pin(async move {
                self.calls.fetch_add(1, Ordering::SeqCst);
                if self.name != "beta" {
                    self.started.notify_one();
                    self.release.notified().await;
                }
                if self.name == "primary" {
                    return Err(AlephError::provider("HTTP 401 unauthorized"));
                }
                Ok(ProviderResponse::text_only("done".into()))
            })
        }
    }

    #[tokio::test]
    async fn handoff_revocation_during_primary_stops_summary_failover() {
        use crate::context::compact::{
            compactor::ContextCompactor,
            request::{
                tests::{small_budget, switched_session},
                RequestHistory,
            },
        };
        use crate::gateway::handoff::AdmittedTurn;
        use crate::utils::paths::IsolatedAlephHome;
        let _home = IsolatedAlephHome::new();
        for revoke in [false, true] {
            let (f, turn, service, fabric) = switched_session(12).await;
            AdmittedTurn::scope(Some(turn), "live".into(), async {
                let mut history = RequestHistory::load(&service, Some(&fabric), &f.key)
                    .await
                    .unwrap();
                let primary = Arc::new(Recording {
                    name: "primary",
                    ..Default::default()
                });
                let target = Arc::new(Recording {
                    name: "beta",
                    ..Default::default()
                });
                let chain = FailoverProvider::new(
                    Arc::new(StaticDefault::new(primary.clone())),
                    vec![FailoverNode::new("beta".into(), vec![], target.clone())],
                    HashMap::new(),
                    FailoverHealth::default(),
                    FailoverConfig {
                        max_retries: 0,
                        ..Default::default()
                    },
                );
                let compactor = ContextCompactor::new(Arc::new(chain), Default::default());
                let budget = tokio::sync::Mutex::new(small_budget());
                let cancel = tokio_util::sync::CancellationToken::new();
                let prepare = history.prepare_grace(
                    &service,
                    &f.key,
                    "finish",
                    Some(&budget),
                    "system",
                    &[],
                    Some(&compactor),
                    &cancel,
                );
                let release = async {
                    primary.started.notified().await;
                    if revoke {
                        assert!(
                            f.agents
                                .set_allowed_users("main", Some(vec!["bob".into()]))
                                .await
                        );
                    }
                    primary.release.notify_one();
                };
                let (prepared, ()) =
                    tokio::time::timeout(std::time::Duration::from_secs(5), async {
                        tokio::join!(prepare, release)
                    })
                    .await
                    .unwrap();
                assert_eq!(target.calls.load(Ordering::SeqCst), usize::from(!revoke));
                if revoke {
                    assert!(prepared.unwrap().is_none());
                }
            })
            .await;
        }
    }

    #[tokio::test]
    async fn llm_failover_rechecks_target() {
        let recording = |name| {
            Arc::new(Recording {
                name,
                ..Default::default()
            })
        };
        let primary = recording("primary");
        let old = recording("chatgpt");
        let target = recording("beta");
        let registry = Arc::new(MultiProviderRegistry::new(
            "primary".into(),
            primary.clone(),
        ));
        registry.register("chatgpt".into(), old.clone());
        registry.register("beta".into(), target.clone());
        let mount = Arc::new(CredentialMount::new(
            registry.provider_by_name("chatgpt").unwrap(),
        ));
        registry.attach_credential_mount("chatgpt", &mount);
        let chain = FailoverProvider::new(
            registry.clone(),
            vec![FailoverNode {
                name: "beta".into(),
                models: vec![],
                provider: registry.provider_by_name("beta").unwrap(),
            }],
            HashMap::new(),
            FailoverHealth::default(),
            FailoverConfig {
                max_retries: 0,
                ..Default::default()
            },
        );
        let cached = mount.current();
        let rotate = async {
            old.started.notified().await;
            primary.started.notified().await;
            let revision = registry.provider_binding("chatgpt").unwrap().revision;
            let renewed = registry
                .install(
                    "chatgpt".into(),
                    recording("chatgpt"),
                    false,
                    Some(revision),
                )
                .unwrap();
            assert!(Arc::ptr_eq(&mount.current(), &renewed));
            assert!(registry
                .install(
                    "chatgpt".into(),
                    recording("chatgpt"),
                    false,
                    Some(revision),
                )
                .is_err());
            assert!(Arc::ptr_eq(&mount.current(), &renewed));
            registry.remove("beta").unwrap();
            primary.release.notify_one();
            old.release.notify_one();
        };
        let sink = RecordingSink::default();
        let (stream, fallback, ()) =
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                tokio::join!(
                    cached.execute_streaming_dyn(RequestPayload::new(&[]), &sink),
                    chain.process(RequestPayload::new(&[])),
                    rotate,
                )
            })
            .await
            .expect("both in-flight transports should reach the rotation barrier");
        let revoked_attempts = target.calls.load(Ordering::SeqCst);
        assert_eq!(revoked_attempts, 0);
        stream.unwrap();
        assert_eq!(sink.text(), "beginend");
        assert!(fallback.is_err());
        assert!(cached.process(RequestPayload::new(&[])).await.is_err());
        assert_eq!(old.calls.load(Ordering::SeqCst), 1);
    }
}

/// Which slot of the chain a candidate occupies.
///
/// The primary slot owns an explicitly pinned request model. Fallbacks always
/// use their own model catalog so a model selected for the primary is never
/// sent to a different provider by accident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlotKind {
    Primary,
    Fallback,
}

/// One request's resolved candidate chain in configured order.
struct CandidatePlan {
    policy: Option<plan::RequestPolicy>,
    candidates: Vec<(FailoverNode, SlotKind)>,
}

impl CandidatePlan {
    /// The endpoint this plan sets out for, as the route witness's anchor.
    fn anchor(&self) -> Option<crate::providers::route_witness::Dialed> {
        let (node, _) = self.candidates.first()?;
        if node.name == super::NESTED_CHAIN_NODE {
            return None;
        }
        if self.policy.is_some() {
            return Some(crate::providers::route_witness::Dialed::new(
                &node.name,
                node.models.first().cloned(),
            ));
        }
        Some(crate::providers::route_witness::Dialed::endpoint(
            &node.name,
        ))
    }
}

/// Fallback chain membership for the next request, in order.
///
/// The single description of "who is in the chain". It has exactly one
/// production caller, [`FailoverProvider::fallback_nodes`], which materialises
/// these names into nodes for the failure-only walk. Three cases, matching how
/// the chain was assembled:
///
/// * the handle exposes no live registry (tests / non-registry boot) → the
///   boot-time configured order verbatim;
/// * `derive_live` (an *auto-derived* chain, i.e. no operator
///   `[fallback_provider].chain`) → every currently-registered provider, so one
///   added or removed at runtime joins/leaves without a restart;
/// * otherwise → the operator's configured order, minus entries that no longer
///   exist in the live registry.
///
/// The primary is excluded in every case (its own slot already covers it).
pub(crate) fn effective_fallback_names(
    live_names: &[String],
    primary_name: &str,
    configured_names: &[String],
    derive_live: bool,
) -> Vec<String> {
    let configured_minus_primary = || {
        configured_names
            .iter()
            .filter(|n| n.as_str() != primary_name)
            .cloned()
            .collect::<Vec<String>>()
    };
    if live_names.is_empty() {
        return configured_minus_primary();
    }
    if derive_live {
        return live_names
            .iter()
            .filter(|n| n.as_str() != primary_name)
            .cloned()
            .collect();
    }
    let live: std::collections::HashSet<&str> = live_names.iter().map(String::as_str).collect();
    configured_names
        .iter()
        .filter(|n| n.as_str() != primary_name && live.contains(n.as_str()))
        .cloned()
        .collect()
}

/// A [`DeltaSink`] pass-through that remembers what reached the caller, on the
/// two axes the layers above ask about *separately*.
///
/// * [`has_emitted`](Self::has_emitted) — did any **content** delta pass?
///   Bookkeeping-only deltas ([`Usage`](ProviderDelta::Usage),
///   [`UsageUpdate`](ProviderDelta::UsageUpdate),
///   [`Done`](ProviderDelta::Done), [`Error`](ProviderDelta::Error)) do not
///   count. This is the **chain-terminal** predicate: once a candidate has
///   produced structural output the walk stops advancing, because a second
///   candidate would assemble a rival answer over a half-built one.
/// * [`has_shown_user_output`](Self::has_shown_user_output) — did anything reach
///   the user's **transcript** ([`ProviderDelta::is_user_visible`])? Strictly
///   narrower: a stream that emitted only tool-call deltas latches the first
///   bit and not this one.
///
/// Both forms commit the request. The marker preserves which kind of output
/// the sink received so a tool delta is not reported as visible text.
struct EmissionGuard<'a> {
    inner: &'a dyn DeltaSink,
    emitted: std::sync::atomic::AtomicBool,
    user_visible: std::sync::atomic::AtomicBool,
}

impl<'a> EmissionGuard<'a> {
    const fn new(inner: &'a dyn DeltaSink) -> Self {
        Self {
            inner,
            emitted: std::sync::atomic::AtomicBool::new(false),
            user_visible: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn has_emitted(&self) -> bool {
        self.emitted.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn has_shown_user_output(&self) -> bool {
        self.user_visible.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[async_trait::async_trait]
impl DeltaSink for EmissionGuard<'_> {
    async fn on_delta(&self, delta: &ProviderDelta) {
        if !matches!(
            delta,
            ProviderDelta::Usage(_)
                | ProviderDelta::UsageUpdate(_)
                | ProviderDelta::Done(_)
                | ProviderDelta::Error(_)
        ) {
            self.emitted
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if delta.is_user_visible() {
            self.user_visible
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.inner.on_delta(delta).await;
    }
}

/// Exact model overrides bypass the chain but have the same replay boundary.
pub(crate) async fn execute_exact_stream<'a>(
    provider: &'a dyn AiProvider,
    payload: RequestPayload<'a>,
    sink: &'a dyn DeltaSink,
) -> Result<ProviderResponse> {
    let guard = EmissionGuard::new(sink);
    provider
        .execute_streaming_dyn(payload, &guard)
        .await
        .map_err(|err| {
            if guard.has_shown_user_output() {
                super::mark_partial_output_emitted(&err)
            } else if guard.has_emitted() {
                super::mark_tool_delta_emitted(&err)
            } else {
                err
            }
        })
}

/// An `AiProvider` that fails over across an ordered provider/model chain.
#[derive(Clone)]
pub struct FailoverProvider {
    /// Live by default. A guarded turn binds this slot to its validated transport.
    primary: Arc<dyn DefaultProviderHandle>,
    /// Keep fallback membership and lookup live even when the primary is frozen.
    fallback_registry: Arc<dyn DefaultProviderHandle>,
    /// Mounted routes for handles without live registry lookup.
    fallbacks: Vec<FailoverNode>,
    /// Reuse the named route's credential mount without changing slot order.
    renewable_fallback: Option<(String, Arc<super::super::CredentialMount>)>,
    /// Provider name → model list. Boot snapshot; lets the live primary
    /// resolve its model list by name.
    model_catalog: HashMap<String, Vec<String>>,
    /// Shared circuit-breaker state.
    health: FailoverHealth,
    /// Failure-only retry and circuit-breaker tuning.
    config: FailoverConfig,
    /// Shared per-model rate-limit cooldown. `None` (tests, `new()`) disables
    /// cooldown entirely — the chain keeps every model, byte-identical to
    /// pre-cooldown failover. Shared across the global chain and every per-hint
    /// override (like [`FailoverHealth`]) so one model's throttle is visible
    /// everywhere.
    model_cooldown: Option<ModelCooldown>,
    /// Shared per-provider rate-limit cooldown gate. `None` (tests, `new()`)
    /// disables proactive pacing entirely — byte-identical to pre-gate failover.
    /// Wired only in production (`build_failover_chain`), one registry cloned
    /// across all chains like [`FailoverHealth`].
    provider_cooldown: Option<ProviderCooldown>,
    /// Derive the fallback set *live* from the registry on
    /// every request, instead of the boot-time static `fallbacks` snapshot.
    ///
    /// `false` (the default, tests, and any chain with an explicit
    /// `[fallback_provider].chain`) keeps the static snapshot — byte-identical
    /// to pre-live failover. `true` is set by `build_failover_chain` only when
    /// the chain was *auto-derived* (no operator chain), so a provider
    /// added/removed at runtime is reflected in the next turn's fallback set
    /// without a restart. Falls back to the static snapshot if the handle
    /// exposes no live providers (e.g. a non-registry boot path).
    derive_fallbacks_live: bool,
    require_publication: bool,
    strict: bool,
    delegation: Option<Arc<plan::Delegation>>,
}

impl FailoverProvider {
    pub(crate) fn with_published_policy(mut self) -> Self {
        self.require_publication = true;
        self
    }

    pub(crate) fn with_primary_handle(&self, primary: Arc<dyn DefaultProviderHandle>) -> Self {
        Self {
            primary,
            ..self.clone()
        }
    }

    pub(crate) fn selection_health(&self) -> super::health::SelectionHealth {
        super::health::SelectionHealth {
            breaker: self.health.clone(),
            providers: self.provider_cooldown.clone(),
            models: self.model_cooldown.clone(),
        }
    }

    /// Build a failover chain.
    ///
    /// * `primary` — the live primary slot; `current()` is read per call.
    /// * `fallbacks` — the static fallback chain.
    /// * `model_catalog` — provider name → model list; lets the live primary
    ///   resolve its model list by name.
    /// * `health` — shared circuit-breaker state (clone it to share across
    ///   per-agent chains).
    pub fn new(
        primary: Arc<dyn DefaultProviderHandle>,
        fallbacks: Vec<FailoverNode>,
        model_catalog: HashMap<String, Vec<String>>,
        health: FailoverHealth,
        config: FailoverConfig,
    ) -> Self {
        Self {
            fallback_registry: Arc::clone(&primary),
            primary,
            fallbacks,
            renewable_fallback: None,
            model_catalog,
            health,
            config,
            model_cooldown: None,
            provider_cooldown: None,
            derive_fallbacks_live: false,
            require_publication: false,
            strict: false,
            delegation: None,
        }
    }

    /// Freeze only the named transport. Keep the shared health and retry budget.
    pub(crate) fn strict_route(&self, name: &str) -> Option<Arc<dyn AiProvider>> {
        let mut route = self.with_frozen_primary(self.exact_transport(name)?);
        route.strict = true;
        Some(Arc::new(route))
    }

    /// Bind the exact instance checked by the mode guard without pinning a model.
    #[must_use]
    pub(crate) fn with_frozen_primary(&self, primary: Arc<dyn AiProvider>) -> Self {
        Self {
            primary: Arc::new(StaticDefault::new(primary)),
            ..self.clone()
        }
    }

    #[must_use]
    pub(crate) fn with_renewable_fallback(
        mut self,
        name: String,
        mount: Arc<super::super::CredentialMount>,
    ) -> Self {
        self.renewable_fallback = Some((name, mount));
        self
    }

    /// Derive the fallback set live from the primary handle's registry on every
    /// request, instead of the boot-time static snapshot. Set by
    /// `build_failover_chain` only for an *auto-derived* global chain (no
    /// operator `[fallback_provider].chain`), so runtime provider add/remove is
    /// reflected without a restart. See `Self::derive_fallbacks_live`.
    #[must_use]
    pub const fn with_live_fallback_derivation(mut self) -> Self {
        self.derive_fallbacks_live = true;
        self
    }

    /// Attach the shared per-model rate-limit cooldown registry. Wired only in
    /// production (`build_failover_chain`) with one registry cloned across all
    /// chains; tests omit it and keep no cooldown (byte-identical to before).
    #[must_use]
    pub fn with_model_cooldown(mut self, cooldown: ModelCooldown) -> Self {
        self.model_cooldown = Some(cooldown);
        self
    }

    /// Attach the shared per-provider rate-limit cooldown gate. Wired only in
    /// production (`build_failover_chain`) with one registry cloned across all
    /// chains; tests omit it and keep no pacing (byte-identical to before).
    #[must_use]
    pub fn with_provider_cooldown(mut self, cooldown: ProviderCooldown) -> Self {
        self.provider_cooldown = Some(cooldown);
        self
    }

    /// Drop models currently in rate-limit cooldown for `provider`, so the walk
    /// prefers a healthy sibling. Fail-open: if *every* model is cooling the
    /// original list is kept (better to re-probe a throttled model than to empty
    /// the candidate). `None` registry (tests) is a no-op.
    async fn drop_cooling_models(
        &self,
        provider: &str,
        models: Vec<Option<String>>,
    ) -> Vec<Option<String>> {
        let Some(cd) = &self.model_cooldown else {
            return models;
        };
        let mut kept = Vec::with_capacity(models.len());
        for m in &models {
            let cooling = match m {
                // An unnamed default model can't be sidelined by name.
                Some(name) => cd.is_cooling(provider, name).await,
                None => false,
            };
            if !cooling {
                // rust-doctor-disable-next-line excessive-clone
                kept.push(m.clone());
            }
        }
        if kept.is_empty() {
            models
        } else {
            kept
        }
    }

    /// Build the ordered candidate list for one request in explicit order.
    fn standalone_candidates(&self, primary: Arc<dyn AiProvider>) -> CandidatePlan {
        let primary_name = primary.name().to_string();
        let primary_models = if self.strict {
            primary
                .serving_model_hint()
                .map(Cow::into_owned)
                .into_iter()
                .collect()
        } else {
            self.model_catalog
                .get(&primary_name)
                .cloned()
                .unwrap_or_default()
        };
        let primary_node = FailoverNode {
            name: primary_name.clone(),
            models: primary_models,
            provider: primary,
        };
        let fallbacks = if self.strict {
            Vec::new()
        } else {
            self.fallback_nodes(&primary_name)
        };
        let mut candidates = Vec::with_capacity(fallbacks.len() + 1);
        candidates.push((primary_node, SlotKind::Primary));
        candidates.extend(fallbacks.into_iter().map(|node| (node, SlotKind::Fallback)));
        CandidatePlan {
            candidates,
            policy: None,
        }
    }

    /// The fallback names this chain would walk right now, in order.
    fn fallback_nodes(&self, primary_name: &str) -> Vec<FailoverNode> {
        let live_names = self.fallback_registry.provider_names();
        let configured: Vec<String> = self.fallbacks.iter().map(|n| n.name.clone()).collect();
        effective_fallback_names(
            &live_names,
            primary_name,
            &configured,
            self.derive_fallbacks_live,
        )
        .into_iter()
        .filter_map(|name| {
            // An auto-derived chain dials the *live* provider instance, so one
            // rebuilt at runtime (rotated key, edited base_url) is used without
            // a restart; its model list and tier still come from the boot
            // catalogs. An operator-configured chain uses its boot node verbatim
            // (that node already carries all three).
            if self.derive_fallbacks_live {
                if let Some(provider) = self.fallback_registry.provider_by_name(&name) {
                    return Some(FailoverNode {
                        models: self.model_catalog.get(&name).cloned().unwrap_or_default(),
                        name,
                        provider,
                    });
                }
            }
            // rust-doctor-disable-next-line excessive-clone
            let mut node = self.fallbacks.iter().find(|fb| fb.name == name).cloned()?;
            if let Some((_, mount)) = self
                .renewable_fallback
                .as_ref()
                .filter(|(key, _)| key == &name)
            {
                node.provider = mount.current();
            }
            Some(node)
        })
        .collect()
    }

    /// Whether `name` may be tried now. Transitions `Open → HalfOpen` once the
    /// cooldown has elapsed. `HalfOpen` then admits probe traffic — concurrent
    /// requests are *not* serialized to a single probe; the probe outcomes drive
    /// the circuit via [`Self::mark_healthy`] / [`Self::mark_unhealthy`].
    async fn circuit_allows(&self, name: &str) -> bool {
        let mut map = self.health.0.write().await;
        let st = map.entry(name.to_string()).or_default();
        match st.circuit {
            CircuitState::Closed | CircuitState::HalfOpen => true,
            CircuitState::Open => match st.last_failure {
                Some(at) if at.elapsed() >= st.cooldown => {
                    st.circuit = CircuitState::HalfOpen;
                    true
                }
                _ => false,
            },
        }
    }

    /// Record a successful call — close the circuit and reset the cooldown.
    async fn mark_healthy(&self, name: &str) {
        let mut map = self.health.0.write().await;
        let st = if let Some(st) = map.get_mut(name) {
            st
        } else {
            map.entry(name.to_string()).or_default()
        };
        st.circuit = CircuitState::Closed;
        st.failure_count = 0;
        st.last_error = None;
        st.cooldown = self.config.unhealthy_cooldown;
    }

    /// Record a provider-level failure and advance the circuit breaker.
    ///
    /// `kind` shapes how fast the circuit trips: a [`FailureKind::Permanent`]
    /// failure (revoked/misconfigured credential) opens the circuit on the
    /// first strike with a long cooldown so the hot path stops re-dialing a
    /// known-dead provider; a [`FailureKind::Transient`] failure keeps the
    /// 3-strike threshold so a brief blip does not evict a healthy provider.
    async fn mark_unhealthy(&self, name: &str, error: String, kind: FailureKind) {
        let mut map = self.health.0.write().await;
        let st = map.entry(name.to_string()).or_default();
        st.last_failure = Some(Instant::now());
        st.failure_count += 1;
        st.last_error = Some(error);
        match st.circuit {
            // A probe failed → re-open with a doubled cooldown.
            CircuitState::HalfOpen => {
                st.cooldown = (st.cooldown * 2).min(MAX_COOLDOWN);
                st.circuit = CircuitState::Open;
            }
            CircuitState::Closed => {
                let should_open = match kind {
                    FailureKind::Permanent => true,
                    FailureKind::Transient => st.failure_count >= CIRCUIT_OPEN_THRESHOLD,
                };
                if should_open {
                    st.circuit = CircuitState::Open;
                    // A dead credential recovers on the scale of minutes-to-hours
                    // (operator rotates the key), not seconds — probe sparingly
                    // by starting at the cooldown ceiling instead of the base.
                    if matches!(kind, FailureKind::Permanent) {
                        st.cooldown = MAX_COOLDOWN;
                    }
                }
            }
            CircuitState::Open => {}
        }
    }

    /// Bookkeeping for an attempt that failed *after* content already reached
    /// the user — the walk's two already-emitted exits:
    /// * an `Err` raised once [`EmissionGuard::has_emitted`] is true, and
    /// * an `Ok` carrying
    ///   [`ProviderResponse::provider_error`](crate::providers::adapter::ProviderResponse::provider_error)
    ///   (the provider reported an in-band fault mid-stream).
    ///
    /// Both are terminal for *routing* — a second candidate would append its
    /// answer to a half-written one — but neither is a success, so both spend
    /// the same [`strike_for`] verdict here rather than each inventing one.
    /// The strike is deliberately the *whole* effect: the request outcome
    /// (partial `Ok`, or the error) is unchanged.
    async fn record_emitted_failure(&self, provider: &str, model: Option<&str>, err: &AlephError) {
        let strike = strike_for(err);
        if let Some(dur) = strike.cooldown {
            if let (Some(cd), Some(m)) = (&self.model_cooldown, model) {
                cd.cool(provider, m, dur).await;
            }
            if let Some(pc) = &self.provider_cooldown {
                pc.cool(provider, dur).await;
            }
        }
        self.mark_unhealthy(provider, format!("{:?}", strike.kind), strike.kind)
            .await;
    }

    /// Whether `name`'s circuit is currently open.
    ///
    #[cfg(test)]
    pub async fn circuit_open(&self, name: &str) -> bool {
        self.health
            .0
            .read()
            .await
            .get(name)
            .is_some_and(|h| h.circuit == CircuitState::Open)
    }

    /// The failover walk, shared by [`AiProvider::process`] (`sink: None`) and
    /// [`AiProvider::execute_streaming_dyn`] (`sink: Some(..)`).
    ///
    /// One body, one set of retry / breaker / cooldown / route-policy rules, so
    /// the streaming path can never drift from the non-streaming one. The only
    /// difference is how a single attempt is issued — and one extra safety rule
    /// that only streaming needs: once a candidate has pushed content to the
    /// sink, the user has *seen* that text, so a later failure can no longer be
    /// papered over by advancing the chain (the next candidate's answer would be
    /// appended to a half-written one). Emission therefore makes the current
    /// error terminal. Nothing is emitted before the model starts answering, so
    /// the ordinary failure modes — connect errors, 401/403, 429, model-not-found
    /// — all still fail over exactly as they do today.
    // rust-doctor-disable-next-line high-cyclomatic-complexity
    fn walk<'a>(
        &'a self,
        payload: RequestPayload<'a>,
        sink: Option<&'a dyn DeltaSink>,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        // The big fields (conversation, system prompt, tool defs) are `&'a`
        // borrows of the caller's data — copy the references so a failover
        // request never deep-clones the whole conversation. Only the small
        // owned fields (tool_choice / model / metadata) are taken by value so
        // each per-attempt rebuild can restamp `model`; they are cloned per
        // attempt below (all tiny — an enum tag, a model name, a header map).
        let messages = payload.messages;
        let system_prompt = payload.system_prompt;
        // Preserve the prompt-cache split (`cache: true` prefix) across the
        // failover rebuild — dropping it here silently negated caching for any
        // caller behind a Failover wrapper (the Guardian judge, the main loop).
        let system_blocks = payload.system_blocks;
        let tools = payload.tools;
        let think_level = payload.think_level;
        let temperature = payload.temperature;
        let max_tokens = payload.max_tokens;
        let tool_choice = payload.tool_choice;
        let req_model = payload.model;
        let metadata = payload.metadata;
        // C floor: derive the request's structural capability requirements once
        // (image blocks → vision, tools array → tool-calling, text size →
        // context window). Prompt-blind; shapes the candidate model set below.
        let attachments = self
            .delegation
            .as_ref()
            .and_then(|binding| binding.attachments.as_ref());
        let mut reqs =
            RequestRequirements::from_request(messages, tools.is_some_and(|t| !t.is_empty()));
        reqs.needs_vision |= attachments.is_some();

        Box::pin(async move {
            crate::providers::attempt_usage::delegate_attempt();
            let local_only = crate::providers::model_policy::local_only(metadata.as_ref())
                || attachments.is_some_and(|images| images.local_only());
            let mut image_request = None;
            let mut plan = self.candidates(req_model.as_deref(), &reqs, local_only)?;
            let managed = plan.policy.is_some() || self.strict;
            let total = plan.candidates.len();
            let mut last_error: Option<AlephError> = None;
            let mut reason = None;
            // The route witness's `session_id`, read once: the same
            // `metadata["session_id"]` the metering provider and the OpenAI
            // prompt-cache key already key on. Absent on every path that builds
            // a payload without it (non-gateway callers), which simply go
            // unrecorded.
            let witness_session = metadata.as_ref().and_then(|m| m.get("session_id"));
            // Anchor the run on the endpoint this walk SET OUT FOR, before any
            // gate below can pass it over. Every cheap reason to skip a
            // candidate — open circuit, rate ceiling, 429 pacing park — is
            // settled before the first request is built, so from the second run
            // of an outage onward the first *dial* is already the fallback and
            // anchoring there would report the outage as "nothing deviated".
            //
            // Model deliberately left unresolved: which model this slot would
            // dial is only settled further down by the capability floor and the
            // cooling sideline, so naming the catalog head here could publish a
            // model the walk then filtered out. The dial below refines it.
            if let Some(session) = witness_session {
                if let Some(anchor) = plan.anchor() {
                    crate::providers::route_witness::record_attempt(session, anchor);
                }
            }
            // The first endpoint this walk actually dials. Refines the anchor
            // above with the model that endpoint was really asked for, and is
            // the run's only anchor when there is no plan-time one to refine:
            // the head was a sentinel (no seed) or its anchor was withdrawn by
            // a declined escalation.
            let mut first_attempt: Option<crate::providers::route_witness::Dialed> = None;
            // Records whether any candidate has already pushed content to the
            // caller's sink; see the note on `walk`.
            let emission = sink.map(EmissionGuard::new);

            // The chain is taken OUT of the plan rather than the plan being
            // consumed: the gates below are the plan's own methods
            // (`rate_deferred`), and a partially-moved plan cannot answer them.
            let chain = std::mem::take(&mut plan.candidates);
            let mut chain = chain.into_iter();
            while let Some((cand, slot)) = chain.next() {
                let later_sibling = managed
                    && chain
                        .as_slice()
                        .iter()
                        .any(|(node, _)| node.name == cand.name);
                // "Is there somewhere else to go?" — derived once per candidate
                // and read by every gate below plus `decide`. Four rules yield
                // to a later candidate and insist on the last one (breaker,
                // rate ceiling, 429 pacing, spent-timeout-window); each having
                // spelled out `idx + 1 < total` for itself is how one of them
                // silently ends up describing a different set.
                let has_later_candidate = chain.len() > 0;
                // The circuit breaker may skip a candidate only while a later
                // one remains; the final candidate is always attempted so a
                // transient outage cannot hard-fail every request behind an
                // open circuit. `circuit_allows` still runs for its
                // `Open → HalfOpen` bookkeeping.
                //
                // This runs BEFORE the escalation gate below: the gate can
                // block on a user prompt, and asking someone to authorise
                // spending on a cloud provider we are then going to skip for
                // being dead is a prompt that buys nothing.
                //
                // All THREE cheap, local reasons to pass over a candidate are
                // settled before that prompt, and this is the whole list:
                // breaker (here), rate ceiling (next), 429 pacing (the skip
                // half below). Order is the whole point: a pacing skip placed
                // *after* the prompt means that under `always_local +
                // allow_cloud_escalation` a cooling cloud candidate costs a
                // real human interruption and is then passed over anyway —
                // one interruption per cooling candidate.
                let circuit_ok = self.circuit_allows(&cand.name).await;
                if !circuit_ok && (managed || has_later_candidate) {
                    reason.get_or_insert(FailoverReason::CircuitOpen);
                    tracing::debug!(provider = %cand.name, "failover: circuit open, skipping");
                    continue;
                }

                // 429 pacing gate — the *skip* half only, which is the half
                // that belongs among the cheap local reasons. Its twin, the
                // last-resort wait, stays below the model resolution: hoisting
                // the wait here would block for up to two minutes BEFORE asking
                // a human to authorise a borrow, which is worse than the prompt
                // it would be trying to save.
                //
                // The skip must sit above the escalation gate for the same
                // reason the breaker and the rate ceiling do: the gate can block
                // on a user prompt, and asking someone to authorise spending on
                // a provider the very next gate passes over for cooling is a
                // prompt that buys nothing — and, with two cooling cloud
                // candidates, one prompt per candidate.
                if managed || has_later_candidate {
                    if let Some(pc) = &self.provider_cooldown {
                        if let Some(remaining) = pc.remaining(&cand.name).await {
                            reason.get_or_insert(FailoverReason::Cooling);
                            tracing::debug!(
                                provider = %cand.name,
                                remaining_ms = remaining.as_millis() as u64,
                                "failover: provider cooling from a recent 429, \
                                 deferring to a later candidate",
                            );
                            continue;
                        }
                    }
                }

                // Model-list resolution, in precedence:
                //
                // 1. An *explicitly pinned* request model on the PRIMARY slot.
                //    This is the explicit model directive — a `select_model` pick,
                //    an explicit model/request override, or a `BrainRef::Strict` model —
                //    that `ModelOverrideProvider` stamped onto `payload.model`. It
                //    targets the endpoint the caller chose, so it overrides that slot's static catalog
                //    walk (otherwise the catalog silently discarded the model
                //    the LLM/agent explicitly chose). Still passed through the C
                //    floor (fail-open) for consistency. The slot is carried
                //    explicitly ([`SlotKind`]) rather than inferred from
                //    `tier == Unknown`, which mis-fired on a *pinned* chain
                //    (real tier ⇒ the pin was discarded) and on every
                //    *live-derived* fallback (placeholder tier ⇒ the fallback
                //    was dialed with the primary's model id).
                // 2. Empty catalog → a single attempt: the caller's model on the
                //    primary slot, the provider's own default on a fallback (a
                //    cross-provider safety net cannot serve the primary's model
                //    id, so forwarding it there is a guaranteed 404).
                // 3. Otherwise the C floor drops models that structurally cannot
                //    serve this request (no vision / no tools / over context
                //    window), failing open so the chain is never emptied.
                //
                // The same match also answers "whose statement is this ladder,
                // and how many rungs did that statement have?" — the boot
                // CATALOG's, or one model the caller named. Only the catalog's
                // answer can indict the provider (see the `NextModel`
                // bookkeeping below), and deriving it here — BEFORE the two
                // request-shaped filters below narrow the list — is what keeps
                // the pin exemption and the strike describing the same set.
                //
                // `catalog_rungs == 0` is the single spelling of "not the
                // catalog's statement": the pinned-model arm and the
                // empty-catalog arm both yield it, and the catalog arm cannot
                // (its guard already proved `cand.models` non-empty). A count
                // rather than a count-plus-flag, so the two can never disagree.
                let (models, catalog_rungs): (Vec<Option<String>>, usize) = match (slot, &req_model)
                {
                    (SlotKind::Primary, Some(pinned)) => (
                        retain_capable_models(vec![pinned.clone()], &reqs)
                            .into_iter()
                            .map(Some)
                            .collect(),
                        0,
                    ),
                    _ if cand.models.is_empty() => (vec![None], 0),
                    // rust-doctor-disable-next-line excessive-clone
                    _ => (
                        retain_capable_models(cand.models.clone(), &reqs)
                            .into_iter()
                            .map(Some)
                            .collect(),
                        cand.models.len(),
                    ),
                };
                // Sideline models still cooling from an earlier 429, preferring a
                // healthy sibling (fail-open if all are cooling).
                let models = if managed {
                    models
                } else {
                    self.drop_cooling_models(&cand.name, models).await
                };
                // How many rungs answered "no such model". Counted rather than
                // latched on a flag, because the question after the loop is an
                // *equality* against `catalog_rungs` that no single boolean can
                // state honestly: an early `break 'model` leaves rungs untried,
                // and a ladder that never ran must never read as exhausted.
                let mut missing_models: usize = 0;

                // Proactive rate-limit pacing, the *wait* half: this provider
                // 429'd recently, is still inside its recorded cooldown, and is
                // the last resort.
                //
                // "Last resort" is read from the SAME `has_later_candidate` the
                // skip half read — not inferred from having survived it. The
                // two halves each re-read `pc.remaining()`, and between the
                // reads sit the escalation gate (which can block on a human
                // approval prompt for minutes) and model resolution;
                // `ProviderCooldown` is shared `Arc` state that any concurrent
                // walk parks on its own 429. So "it was not cooling at the skip
                // gate" is not still true here, and without this guard a
                // NON-last candidate could sleep out a window a concurrent turn
                // opened while the human was being asked — exactly the wait the
                // skip half exists to prevent.
                //
                // Waiting it out keeps a single paid primary (e.g. Kimi) in use
                // instead of eating a fresh 429. (LiteLLM and Bifrost both drop
                // a cooling deployment from selection outright; Aleph keeps it
                // as the terminal candidate so a single-provider setup still
                // gets its request served — the binding invariant here is that
                // the last candidate ALWAYS dials.)
                //
                // The wait is spent only when it can actually end the window.
                // `remaining.min(MAX_OVERLOAD_RETRY_DELAY)` would not be: a
                // window longer than the cap — a server `Retry-After` of 300s,
                // capped by `cooldown_window` at `MAX_COOLDOWN` = 600s — bought
                // a 120s sleep that provably could not outlast it and then
                // dialed *inside* the very window it had just waited for. Worse
                // than useless: `aleph-server` gives a turn a 120s wall-clock
                // watchdog by default (`build_stability_triple`), so the sleep
                // alone consumed the entire turn budget and the dial that
                // followed it never got to happen. When the wait cannot finish
                // the job, dial now and let the provider's own answer (a fresh
                // 429 re-parks it, a success clears it) settle the question.
                if !managed && !has_later_candidate {
                    if let Some(pc) = &self.provider_cooldown {
                        if let Some(remaining) = pc.remaining(&cand.name).await {
                            if remaining <= MAX_OVERLOAD_RETRY_DELAY {
                                tracing::warn!(
                                    provider = %cand.name,
                                    wait_ms = remaining.as_millis() as u64,
                                    "failover: last candidate is cooling from a recent 429, \
                                     pacing out the whole window before re-request",
                                );
                                tokio::time::sleep(remaining).await;
                            } else {
                                tracing::warn!(
                                    provider = %cand.name,
                                    remaining_secs = remaining.as_secs(),
                                    cap_secs = MAX_OVERLOAD_RETRY_DELAY.as_secs(),
                                    "failover: last candidate's 429 window outlasts the pacing \
                                     cap; dialing inside it rather than spending the turn \
                                     budget on a wait that cannot end it",
                                );
                            }
                        }
                    }
                }

                let mut tripped: Option<FailureKind> = None;
                'model: for model in models {
                    let mut attempt: u32 = 0;
                    loop {
                        if let (true, Some(id)) = (managed, &model) {
                            if let Some(cd) = &self.model_cooldown {
                                if cd.is_cooling(&cand.name, id).await {
                                    reason.get_or_insert(FailoverReason::Cooling);
                                    continue 'model;
                                }
                            }
                            if let Some(policy) = &plan.policy {
                                if !policy.allows(&cand, id, &reqs).await? {
                                    reason.get_or_insert(FailoverReason::ModelUnavailable);
                                    continue 'model;
                                }
                                if attachments.is_some() && image_request.is_none() {
                                    image_request = Some(policy.attach_images(messages).await?);
                                    if !policy.allows(&cand, id, &reqs).await? {
                                        reason.get_or_insert(FailoverReason::ModelUnavailable);
                                        continue 'model;
                                    }
                                }
                            }
                        }
                        let access =
                            crate::providers::dispatch::before_provider(cand.provider.as_ref())
                                .await?;
                        crate::providers::metering::check_attempt_budget()?;
                        let inner = RequestPayload {
                            messages: image_request.as_deref().unwrap_or(messages),
                            system_prompt,
                            system_blocks,
                            tools,
                            think_level,
                            temperature,
                            max_tokens,
                            // rust-doctor-disable-next-line excessive-clone
                            tool_choice: tool_choice.clone(),
                            // rust-doctor-disable-next-line excessive-clone
                            model: model.clone(),
                            // rust-doctor-disable-next-line excessive-clone
                            metadata: metadata.clone(),
                        };
                        // Same sentinel exclusion the load guard makes: it is
                        // not an endpoint, so it must not become the `original`
                        // half of a fallback notice either.
                        //
                        // This runs even when the plan already anchored the run:
                        // the two writes answer different halves of the same
                        // question. The plan-time anchor names the endpoint the
                        // walk set out for (which a gate may then pass over);
                        // this one names the model that endpoint was really
                        // asked for, and is the only anchor at all for a walk
                        // that had no seed to refine (a sentinel head, or a head
                        // whose anchor a denied escalation withdrew). The witness
                        // merges them (`RouteWitness::absorb`): the anchor's
                        // model is refined only by a dial of that same endpoint.
                        if first_attempt.is_none() && cand.name != super::NESTED_CHAIN_NODE {
                            let dialed = crate::providers::route_witness::Dialed::new(
                                &cand.name,
                                model.clone().or_else(|| {
                                    cand.provider.serving_model_hint().map(Cow::into_owned)
                                }),
                            );
                            if let Some(session) = witness_session {
                                // rust-doctor-disable-next-line excessive-clone
                                crate::providers::route_witness::record_attempt(
                                    session,
                                    dialed.clone(),
                                );
                            }
                            first_attempt = Some(dialed);
                        }
                        if cand.name != super::NESTED_CHAIN_NODE {
                            if let Some(session) = witness_session {
                                crate::session::continuity::binding::before_dial(
                                    session,
                                    &cand.name,
                                    model.clone().or_else(|| {
                                        cand.provider.serving_model_hint().map(Cow::into_owned)
                                    }),
                                )
                                .await
                                .map_err(|_| {
                                    AlephError::provider("cannot persist the run model binding")
                                })?;
                                crate::providers::dispatch::after_dial(access).await?;
                            }
                        }
                        let call = async {
                            match &emission {
                                Some(guard) => {
                                    cand.provider.execute_streaming_dyn(inner, guard).await
                                }
                                None => cand.provider.process(inner).await,
                            }
                        };
                        let attempt_result = if cand.name == super::NESTED_CHAIN_NODE {
                            call.await
                        } else {
                            crate::providers::attempt_usage::observe_candidate(
                                cand.provider.as_ref(),
                                &cand.name,
                                model.as_deref(),
                                call,
                            )
                            .await
                        };
                        match attempt_result {
                            Ok(resp) => {
                                // A provider that reported a fault mid-stream
                                // is not healthy, even though the partial answer
                                // it already streamed is returned unchanged. The
                                // collector drops the `Error` delta and
                                // `HttpProvider` only promotes it to `Err` when
                                // *nothing* came through, so without this arm a
                                // provider failing this way on every request
                                // stayed `circuit: closed, failure_count: 0`
                                // forever — and each fault also *cleared* its
                                // 429 pacing window below. Fail-closed: the
                                // fault is an answer only about the provider's
                                // health, never a success value.
                                if let Some(msg) = &resp.provider_error {
                                    tracing::warn!(
                                        provider = %cand.name, model = ?model,
                                        "failover: provider reported a fault after emitting \
                                         content; recording the strike and returning the \
                                         partial answer",
                                    );
                                    // rust-doctor-disable-next-line excessive-clone
                                    let err = AlephError::provider(msg.clone());
                                    self.record_emitted_failure(&cand.name, model.as_deref(), &err)
                                        .await;
                                    return Ok(resp);
                                }
                                self.mark_healthy(&cand.name).await;
                                // Tell the gateway which endpoint actually
                                // answered. The `ModelResolved` banner — the
                                // only user-visible fallback signal there is —
                                // used to be driven by a pre-request prediction
                                // made by a health table nothing dialed from, so
                                // a real migration lit nothing. The walk is the
                                // only honest source, so the walk reports.
                                //
                                // The sentinel is excluded for the same reason
                                // the load guard excludes it: it is not an
                                // endpoint, and the chain nested behind it
                                // records the real provider itself.
                                if cand.name != super::NESTED_CHAIN_NODE {
                                    if let Some(session) = witness_session {
                                        let served = crate::providers::route_witness::Dialed::new(
                                            &cand.name,
                                            model.clone().or_else(|| {
                                                cand.provider
                                                    .serving_model_hint()
                                                    .map(Cow::into_owned)
                                            }),
                                        );
                                        crate::providers::route_witness::record_success_with_reason(
                                            session,
                                            // rust-doctor-disable-next-line excessive-clone
                                            first_attempt.clone().unwrap_or_else(|| served.clone()),
                                            served,
                                            reason,
                                        );
                                    }
                                }
                                // A completed call also retires any pacing
                                // window parked on this provider: the window
                                // exists to avoid re-triggering a throttle, and
                                // we just went through it. Without this a
                                // *model*-scoped 429 (which parks the provider
                                // whole) kept the provider parked even though
                                // the sibling-model migration it triggered
                                // answered successfully — so the next turn
                                // deferred a demonstrably working provider.
                                if let Some(pc) = &self.provider_cooldown {
                                    if pc.clear(&cand.name).await {
                                        tracing::debug!(
                                            provider = %cand.name,
                                            "failover: request succeeded, clearing rate pacing",
                                        );
                                    }
                                }
                                return Ok(resp);
                            }
                            // A policy denial or expired binding cannot authorize a new route.
                            Err(e @ AlephError::PermissionDenied { .. }) => return Err(e),
                            // Content already reached the caller's sink: the user
                            // has seen a partial answer, and no later candidate
                            // can un-show it. Retrying or advancing would append
                            // a second answer to a half-written one, so the error
                            // is terminal here even when it would otherwise be
                            // retryable. Only reachable on the streaming path
                            // (`emission` is `None` for `process`), and only
                            // after the model has started answering — connect
                            // errors, auth failures, 429s and model-not-found all
                            // still fail over normally.
                            Err(e) if emission.as_ref().is_some_and(EmissionGuard::has_emitted) => {
                                tracing::warn!(
                                    provider = %cand.name, model = ?model,
                                    "failover: stream failed after partial output; \
                                     surfacing instead of restarting on another candidate",
                                );
                                // Terminal for *routing* only. The attempt still
                                // failed, so it earns the same strike a
                                // pre-emission failure would have — the identical
                                // derivation the in-stream-fault arm above uses.
                                self.record_emitted_failure(&cand.name, model.as_deref(), &e)
                                    .await;
                                // Prevent outer dispatch from replaying a committed stream.
                                if emission
                                    .as_ref()
                                    .is_some_and(EmissionGuard::has_shown_user_output)
                                {
                                    return Err(super::mark_partial_output_emitted(&e));
                                }
                                return Err(super::mark_tool_delta_emitted(&e));
                            }
                            Err(e) if managed && !super::decision::service_failure(&e) => {
                                return Err(e)
                            }
                            Err(e) => match decide(
                                &e,
                                attempt,
                                self.config.max_retries,
                                has_later_candidate,
                            ) {
                                Decision::RetrySame(delay) => {
                                    // Grow the wait exponentially per in-place
                                    // attempt (capped at MAX_RETRY_DELAY), then
                                    // jitter. The exponential growth comes from
                                    // `llm_retry::backoff_delay` so a stubborn
                                    // throttle is ridden out instead of hammered
                                    // at a flat interval; D3: the jitter keeps
                                    // concurrent agents hitting the same
                                    // overloaded provider from retrying in
                                    // lockstep and reigniting the spike.
                                    // A transient server overload may carry a
                                    // server `Retry-After` larger than the 30s
                                    // blip cap; honor it up to the overload
                                    // ceiling so a paid primary that asks to
                                    // wait 60s is waited out, not clamped to 30s
                                    // and abandoned. Plain network blips keep the
                                    // tighter cap.
                                    let cap =
                                        if is_transient_overload(&e.to_string().to_lowercase()) {
                                            MAX_OVERLOAD_RETRY_DELAY
                                        } else {
                                            MAX_RETRY_DELAY
                                        };
                                    let backed_off = backoff_delay(delay, attempt, cap);
                                    let jittered =
                                        crate::providers::retry::apply_jitter(backed_off, 0.25);
                                    tracing::warn!(
                                        provider = %cand.name, model = ?model, attempt,
                                        delay_ms = jittered.as_millis() as u64,
                                         "failover: transient, retrying in place",
                                    );
                                    // The attempt ended with the error; only the
                                    // wait remains. Release the in-flight count
                                    // before sleeping so the backoff does not
                                    // read as load (a fresh guard is taken when
                                    // the retry actually goes out).
                                    tokio::time::sleep(jittered).await;
                                    attempt += 1;
                                    continue;
                                }
                                Decision::NextModel => {
                                    reason.get_or_insert(FailoverReason::ModelUnavailable);
                                    tracing::warn!(
                                        provider = %cand.name, model = ?model,
                                        "failover: model unavailable, trying next model",
                                    );
                                    // Sideline the missing model the same way a
                                    // 429'd one is sidelined, so the *next*
                                    // turn prefers a sibling that exists
                                    // instead of re-paying the 404 round-trip.
                                    // `DEFAULT_MODEL_COOLDOWN` (60s), not
                                    // `MAX_COOLDOWN`: "model not found" is
                                    // routinely a deploy in flight — an
                                    // `ollama pull` finishing, a serverless
                                    // endpoint warming, a catalog entry the
                                    // operator is in the middle of adding — so
                                    // the window has to be short enough that a
                                    // model deployed a minute later is used a
                                    // minute later. `drop_cooling_models` is
                                    // fail-open, so cooling every rung never
                                    // empties the ladder.
                                    if let (Some(cd), Some(m)) = (&self.model_cooldown, &model) {
                                        cd.cool(&cand.name, m, DEFAULT_MODEL_COOLDOWN).await;
                                    }
                                    missing_models += 1;
                                    last_error = Some(e);
                                    continue 'model;
                                }
                                Decision::RateLimited(hint) => {
                                    reason.get_or_insert(FailoverReason::RateLimited);
                                    // Cool this specific model (server Retry-After
                                    // if given, else default; capped) and prefer a
                                    // sibling model before giving up on the
                                    // provider. `tripped` is set transient so the
                                    // provider's circuit still trips IF every model
                                    // ends up exhausted (single-model providers
                                    // behave exactly as before); it is discarded the
                                    // moment a sibling model succeeds.
                                    let dur = cooldown_window(hint);
                                    if let (Some(cd), Some(m)) = (&self.model_cooldown, &model) {
                                        cd.cool(&cand.name, m, dur).await;
                                    }
                                    // Also park the provider so the *next* turn
                                    // paces itself before re-dialing it (the
                                    // proactive gate above), instead of eating a
                                    // fresh 429 and bouncing to a fallback. For a
                                    // single-model primary (Kimi) this is exactly
                                    // "wait out the provider's stated cooldown";
                                    // for a multi-model provider the brief pace is
                                    // harmless and self-corrects as the window
                                    // elapses.
                                    if let Some(pc) =
                                        self.provider_cooldown.as_ref().filter(|_| !later_sibling)
                                    {
                                        pc.cool(&cand.name, dur).await;
                                    }
                                    tracing::warn!(
                                        provider = %cand.name, model = ?model,
                                        "failover: model rate-limited, cooling down; trying next model",
                                    );
                                    last_error = Some(e);
                                    tripped = Some(FailureKind::Transient);
                                    continue 'model;
                                }
                                Decision::NextProvider(kind) => {
                                    reason.get_or_insert(
                                        if matches!(e, AlephError::Timeout { .. }) {
                                            FailoverReason::Timeout
                                        } else {
                                            FailoverReason::ServiceUnavailable
                                        },
                                    );
                                    tracing::warn!(
                                        provider = %cand.name, ?kind,
                                        "failover: provider unavailable, advancing chain",
                                    );
                                    last_error = Some(e);
                                    tripped = Some(kind);
                                    break 'model;
                                }
                                Decision::Stop => {
                                    tracing::warn!(
                                        provider = %cand.name,
                                        "failover: unrecoverable error, aborting",
                                    );
                                    return Err(e);
                                }
                            },
                        }
                    }
                }

                // Every rung of a CATALOG ladder answered "no such model". That
                // is a statement about the PROVIDER, not about any one model:
                // the endpoint is up, authenticated and answering, and serves
                // nothing we know how to ask it for (a base_url pointed at the
                // wrong gateway, a proxy whose model set was renamed, a local
                // server with no models pulled). A `NextModel` exit that
                // recorded no strike would leave "in what state does this
                // breaker go red for a provider that 404s everything?" with
                // the answer *never*: circuit closed forever, `cooling` false
                // forever, LeastBusy/LatencyAware still ranking it first, and
                // every turn paying N wasted round-trips.
                // `Transient` (not `Permanent`) keeps the 3-strike threshold, so
                // a catalog that is briefly out of step with a redeploy is not
                // shed on one walk.
                //
                // Read from the ladder's own provenance (`catalog_rungs`,
                // derived where the list was chosen): a single model the CALLER
                // named — a `select_model` pick, an explicit model/request
                // override, a `BrainRef::Strict` id, or simply a typo — indicts
                // that name, never the endpoint, so it must not shed a healthy provider.
                //
                // The equality is against what the CATALOG stated, never
                // against the survivor set the request narrowed it to. Both
                // filters between the two can yield a proper subset — the
                // capability floor fails open only when *every* model is
                // dropped, `drop_cooling_models` only when *every* model is
                // cooling — so a provider whose m1 is parked by a 429 and whose
                // m2 404s would otherwise be indicted for "serving none of its
                // catalog models" while m1 was never dialed and is healthy.
                // Since the survivor set is a subset, `missing_models` can only
                // reach `catalog_rungs` when nothing was withheld AND every
                // rung answered 404 — one comparison covering both.
                if !managed && catalog_rungs > 0 && missing_models == catalog_rungs {
                    tracing::warn!(
                        provider = %cand.name,
                        models = catalog_rungs,
                        "failover: provider serves none of its catalog models; \
                         recording a strike against the provider",
                    );
                    tripped.get_or_insert(FailureKind::Transient);
                }

                if let Some(kind) = tripped.filter(|_| !later_sibling) {
                    let reason = format!("{kind:?}");
                    self.mark_unhealthy(&cand.name, reason, kind).await;
                }
            }

            if let Some(policy) = plan.policy {
                return Err(policy.exhausted(reason, last_error));
            }
            Err(last_error.unwrap_or_else(|| {
                if total == 0 {
                    // No candidate was available, so report the failure without
                    // depending on removed route-policy state.
                    AlephError::provider("no provider is configured to serve this request")
                } else {
                    AlephError::provider(format!("all {total} failover candidates failed"))
                }
            }))
        })
    }
}

impl FailoverProvider {
    /// Resolve the requested name without traversing the fallback ladder.
    pub(crate) fn initial_route(&self) -> (String, Option<String>) {
        let primary = self.primary.current();
        let provider = primary
            .serving_provider_hint()
            .unwrap_or_else(|| Cow::Borrowed(primary.name()));
        (
            provider.into_owned(),
            primary.serving_model_hint().map(Cow::into_owned),
        )
    }

    pub fn exact_transport(&self, name: &str) -> Option<Arc<dyn AiProvider>> {
        let provider = self
            .primary
            .provider_by_name(name)
            .unwrap_or_else(|| self.primary.current());
        (provider.serving_provider_hint().as_deref() == Some(name)).then_some(provider)
    }
}

impl AiProvider for FailoverProvider {
    fn as_failover_provider(&self) -> Option<&FailoverProvider> {
        Some(self)
    }

    fn process<'a>(
        &'a self,
        payload: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        self.walk(payload, None)
    }

    /// Stream through the chain: the same walk, issuing each attempt as a
    /// streaming call so live deltas reach the caller from whichever candidate
    /// ends up serving the request.
    ///
    /// Missing this override is what made live streaming unreachable in
    /// production — every real stack runs through this decorator, and without
    /// the override the trait default collapsed the call to `process`.
    fn execute_streaming_dyn<'a>(
        &'a self,
        payload: RequestPayload<'a>,
        sink: &'a dyn DeltaSink,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        self.walk(payload, Some(sink))
    }

    /// The chain streams if the slot it dials first does. A fallback that
    /// cannot stream still *delivers* (the trait default replays its response
    /// through the sink), so the answer is never lost — only batched.
    fn supports_streaming(&self) -> bool {
        self.primary.current().supports_streaming()
    }

    fn name(&self) -> &str {
        "failover"
    }

    fn color(&self) -> &str {
        "#6366f1"
    }

    // The wrapper should look like its live primary for behavior-resolution.
    fn supports_native_tools(&self) -> bool {
        self.primary.current().supports_native_tools()
    }

    // Behavior-resolution must reflect the live primary, like
    // `supports_native_tools` above. `current()` yields a temporary `Arc`,
    // so the value is copied out (`Cow::Owned`) rather than borrowed.
    fn protocol(&self) -> Cow<'_, str> {
        Cow::Owned(self.primary.current().protocol().into_owned())
    }

    fn model_behavior_override(&self) -> Option<Cow<'_, str>> {
        self.primary
            .current()
            .model_behavior_override()
            .map(|c| Cow::Owned(c.into_owned()))
    }

    fn behavior_hint(&self) -> Option<Cow<'_, str>> {
        self.primary
            .current()
            .behavior_hint()
            .map(|c| Cow::Owned(c.into_owned()))
    }

    fn thinking_target(
        &self,
        model: Option<&str>,
    ) -> Option<crate::providers::model_catalog::ThinkingTarget> {
        self.primary.current().thinking_target(model)
    }

    fn serving_model_hint(&self) -> Option<Cow<'_, str>> {
        self.primary
            .current()
            .serving_model_hint()
            .map(|c| Cow::Owned(c.into_owned()))
    }

    /// `name()` returns the literal `"failover"` (this wrapper is not a
    /// provider); the live primary is who actually serves the call and whose
    /// key pricing must be keyed on.
    fn serving_provider_hint(&self) -> Option<Cow<'_, str>> {
        self.primary
            .current()
            .serving_provider_hint()
            .map(|c| Cow::Owned(c.into_owned()))
    }

    /// This wrapper cannot prove a session target (it knows no generation);
    /// forward to the live primary, which may.
    fn last_request_target(&self) -> Option<crate::providers::ResolvedModelTarget> {
        self.primary.current().last_request_target()
    }

    /// Estimators take the live primary's policy; a failover to another target
    /// is re-projected for that target at its own wire.
    fn reasoning_replay(
        &self,
        model: Option<&str>,
    ) -> crate::providers::reasoning_replay::ReasoningReplay {
        self.primary.current().reasoning_replay(model)
    }

    /// The live primary's answer, read once per run by the preflight
    /// pipeline; a failover onto a target that does not clear keeps the local
    /// passes off for the rest of that run (a documented gap).
    fn clears_tool_results_server_side(&self) -> bool {
        self.primary.current().clears_tool_results_server_side()
    }
}
