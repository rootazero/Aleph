//! Request-local history. Execution and follow-up detection always use the live log.
use super::{
    commit::{read_model_folds, CommittedFolds},
    compactor::{CompactorConfig, ContextCompactor},
    event_snap::{child_calls, replies_for},
    folds::FoldTrigger,
    manual::{compact_ranges_with_trigger, view_cost, view_revision, ManualCompactOptions},
    summary_utils::SUMMARIZER_INPUT_TOKEN_BUDGET,
    view::{manual_span, project, project_screened, HydratedSnapshot, ViewBudget, ViewFold},
};
use crate::{
    context::{
        budget::{ContextBudget, ContextPressure, PromptMeasurement},
        fabric::{
            AuthenticatedCaller, ContextCapabilityMode, ContextFabric, ContextFabricError,
            ContextMode, ContextPhase, PolicySnapshot,
        },
    },
    guardrails::{GuardrailRegistry, SessionInputScreen},
    harness::agent::{latest_turn_id, prompt::build_projected_prompt, tail_start_index},
    providers::message::UnifiedMessage,
    session::{
        events::{RunOutcome, SessionEvent, SessionEventRecord},
        raw_view::{authorize, authorized_snapshot},
        service::{SessionError, SessionId, SessionService},
        store::projection_events,
    },
};
use tokio_util::sync::CancellationToken;

/// Estimate the token cost of the tool schema sent to the provider.
///
/// Mirrors the wire shape — name + description + JSON-serialized parameters —
/// so the context-budget sensor accounts for the per-request overhead the tool
/// definitions add on top of the conversation messages. Pure arithmetic
/// scaffolding (R10): no reasoning, no decision.
pub(crate) fn estimate_tool_schema_tokens(
    tools: &[crate::tool_metadata::ToolDefinition],
    ratio: f64,
) -> usize {
    use crate::memory::session_compactor::context_window::estimate_tokens;
    tools
        .iter()
        .map(|t| {
            estimate_tokens(&t.name, ratio)
                + estimate_tokens(&t.description, ratio)
                + estimate_tokens(&t.parameters.to_string(), ratio)
        })
        .sum()
}

struct Durable {
    policy: Option<PolicySnapshot>,
    native_lease: Option<std::sync::Arc<CancellationToken>>,
    token: Option<String>,
    raw: HydratedSnapshot,
    live: Vec<SessionEventRecord>,
    folds: Vec<ViewFold>,
}

impl Durable {
    fn budget<'a>(
        &'a self,
        available: u64,
        cost: &'a (dyn Fn(&[SessionEventRecord]) -> u64 + Sync),
    ) -> ViewBudget<'a> {
        ViewBudget {
            available,
            pinned: self.raw.manual_pins(),
            live_events: &self.live,
            cost,
        }
    }
}

async fn policy_current(
    fabric: Option<&ContextFabric>,
    caller: &AuthenticatedCaller,
    policy: Option<&PolicySnapshot>,
) -> anyhow::Result<bool> {
    match (fabric, policy) {
        (Some(f), Some(p)) => Ok(&f.policy_for(caller).await? == p),
        (None, None) => Ok(true),
        _ => Ok(false),
    }
}

fn enabled(policy: &PolicySnapshot, phase: ContextPhase) -> bool {
    match policy.mode {
        ContextMode::Off => false,
        ContextMode::BuiltinAllowed => true,
        ContextMode::PluginOnly => policy.owners.iter().any(|(_, mode, phases)| {
            !matches!(
                mode,
                ContextCapabilityMode::Observer | ContextCapabilityMode::Builtin
            ) && phases.contains(&phase)
        }),
    }
}

pub(crate) enum Preflight {
    Ready(Option<PromptMeasurement>),
    Reload,
}

/// Keep the ranges with the exact payload through retries and revalidation.
pub(crate) struct FittedRequest {
    pub(crate) messages: Vec<UnifiedMessage>,
    pub(crate) omitted: Vec<(u64, u64)>,
}

impl From<Vec<UnifiedMessage>> for FittedRequest {
    fn from(messages: Vec<UnifiedMessage>) -> Self {
        Self {
            messages,
            omitted: vec![],
        }
    }
}

impl FittedRequest {
    pub(crate) fn responded(self, id: &SessionId, cancel: &CancellationToken) {
        if !cancel.is_cancelled() {
            super::progress::responded(&id.to_key_string(), self.omitted);
        }
    }
}

pub(crate) struct RequestHistory<'a> {
    pub(crate) events: Vec<SessionEventRecord>,
    rows: Vec<SessionEventRecord>,
    fabric: Option<&'a ContextFabric>,
    caller: AuthenticatedCaller,
    durable: Option<Durable>,
    rewritten: bool,
}

// Run markers are not original message bodies. Rejoin only cancellation
// evidence from the same live revision, including after window selection.
fn restore_interruptions(rows: &mut Vec<SessionEventRecord>, live: &[SessionEventRecord]) {
    let original = rows.len();
    for record in live {
        if matches!(
            record.event,
            SessionEvent::RunFinished {
                outcome: RunOutcome::Cancelled,
                ..
            }
        ) && rows[..original]
            .binary_search_by_key(&record.seq, |r| r.seq)
            .is_err()
        {
            rows.push(record.clone());
        }
    }
    if rows.len() != original {
        rows.sort_unstable_by_key(|r| r.seq);
    }
}

impl<'a> RequestHistory<'a> {
    pub(crate) async fn load(
        service: &dyn SessionService,
        fabric: Option<&'a ContextFabric>,
        id: &SessionId,
    ) -> anyhow::Result<Self> {
        Self::load_for_request(service, fabric, id, false).await
    }

    pub(crate) async fn load_for_request(
        service: &dyn SessionService,
        fabric: Option<&'a ContextFabric>,
        id: &SessionId,
        originals_only: bool,
    ) -> anyhow::Result<Self> {
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string())?;
        authorize(&caller, id)?;
        let Some(store) = service.raw_store(crate::session::service::RawStoreAccess(())) else {
            #[cfg(not(test))]
            anyhow::bail!("session store unavailable");
            // Only test doubles without a backing event store use the mock log.
            #[cfg(test)]
            {
                let events = service.get_events(id, None, None).await?;
                return Ok(Self {
                    rows: events.clone(),
                    events,
                    fabric,
                    caller,
                    durable: None,
                    rewritten: false,
                });
            }
        };
        let policy = match fabric {
            Some(f) => {
                anyhow::ensure!(
                    f.session_store()
                        .is_some_and(|other| std::sync::Arc::ptr_eq(&store, &other)),
                    "context policy and session stores differ"
                );
                Some(f.policy_for(&caller).await?)
            }
            None => None,
        };
        let snapshot = authorized_snapshot(service, &caller, id).await?;
        let revision = snapshot.revision.clone();
        let needs_native = || {
            snapshot.events.iter().any(|row| {
                let SessionEvent::ToolResult { output, .. } = &row.event else {
                    return false;
                };
                output
                    .metadata
                    .model_delivery
                    .as_ref()
                    .is_some_and(|d| d.admission.is_some())
            })
        };
        let native = if !originals_only && fabric.is_none() && needs_native() {
            use crate::context::fabric::tool_admission::native_policy;
            store
                .context_policy_lease(&caller)
                .await
                .ok()
                .map(|(settings, lease)| (native_policy(&caller, settings), lease))
        } else {
            None
        };
        let read = async {
            let (committed, token) = match (fabric, policy.as_ref()) {
                (Some(f), Some(p)) if enabled(p, ContextPhase::Compaction) => {
                    let mut committed = read_model_folds(f, &caller, id, p, &revision).await?;
                    if originals_only {
                        // Keep verified tool receipts, but hydrate every original and
                        // disable further folding for this request and its retries.
                        committed.folds.clear();
                        (committed, None)
                    } else {
                        let token = view_revision(p, &snapshot, &committed.folds, revision.head)?;
                        (committed, Some(token))
                    }
                }
                _ => (CommittedFolds::default(), None),
            };
            drop(snapshot);
            let raw = HydratedSnapshot::hydrate_model(
                store.as_ref(),
                &caller,
                id,
                &revision,
                &committed.folds,
                &committed.model_receipts,
                if originals_only {
                    None
                } else {
                    policy
                        .as_ref()
                        .or_else(|| native.as_ref().map(|(policy, _)| policy))
                },
            )
            .await?;
            let live = projection_events(store.as_ref(), id, &revision).await?;
            let events = service.get_events(id, None, None).await?;
            anyhow::Ok((raw, live, events, committed.folds, token))
        }
        .await;
        // A concurrent append may surface as an unavailable body or fold. Retry
        // only a proven revision change, never an authorization/storage failure.
        if authorized_snapshot(service, &caller, id).await?.revision != revision
            || native
                .as_ref()
                .is_some_and(|(_, lease)| lease.is_cancelled())
            || !policy_current(fabric, &caller, policy.as_ref()).await?
        {
            return Err(SessionError::FoldChanged.into());
        }
        let (raw, live, events, folds, token) = read?;
        let source = Durable {
            native_lease: native.map(|(_, lease)| lease),
            policy,
            token,
            raw,
            live,
            folds,
        };
        let mut rows = project(&source.raw, &source.folds, &source.budget(u64::MAX, &|_| 0))?.rows;
        restore_interruptions(&mut rows, &events);
        Ok(Self {
            events,
            rows,
            fabric,
            caller,
            durable: Some(source),
            rewritten: false,
        })
    }

    pub(crate) async fn current(
        &self,
        service: &dyn SessionService,
        id: &SessionId,
    ) -> anyhow::Result<bool> {
        let Some(source) = &self.durable else {
            return Ok(true);
        };
        let snapshot = authorized_snapshot(service, &self.caller, id).await?;
        Ok(&snapshot.revision == source.raw.revision()
            && !source
                .native_lease
                .as_ref()
                .is_some_and(|lease| lease.is_cancelled())
            && policy_current(self.fabric, &self.caller, source.policy.as_ref()).await?)
    }

    fn tail(&self) -> usize {
        let live_tail = tail_start_index(&self.events);
        if live_tail == 0 {
            return 0;
        }
        self.rows
            .partition_point(|r| r.seq <= self.events[live_tail - 1].seq)
    }

    pub(crate) async fn screen(&mut self, registry: &GuardrailRegistry) -> Result<(), String> {
        self.screen_from(registry, self.tail()).await
    }

    // The boundary turn is terminal. Redact every blocked input, including
    // the latest one, by leaving no new input in the blocking suffix.
    pub(crate) async fn screen_grace(
        &mut self,
        registry: &GuardrailRegistry,
    ) -> Result<(), String> {
        self.screen_from(registry, self.rows.len()).await
    }

    async fn screen_from(
        &mut self,
        registry: &GuardrailRegistry,
        tail: usize,
    ) -> Result<(), String> {
        if !registry.is_enabled() {
            return Ok(());
        }
        // Screen summaries like historical user data, restoring the assistant
        // role before rendering. A summary must never become an instruction.
        let mut summaries = Vec::new();
        if let Some(source) = &self.durable {
            for fold in &source.folds {
                if let Ok(i) = self
                    .rows
                    .binary_search_by_key(&fold.record.from_seq, |r| r.seq)
                {
                    let SessionEvent::AssistantMessage {
                        content,
                        turn_id,
                        at,
                        ..
                    } = &self.rows[i].event
                    else {
                        continue;
                    };
                    let history = SessionEvent::SystemMessage {
                        content: content.text.clone(),
                        turn_id: *turn_id,
                        at: *at,
                    };
                    summaries.push((i, std::mem::replace(&mut self.rows[i].event, history)));
                }
            }
        }
        let texts = self
            .rows
            .iter()
            .filter_map(|r| match &r.event {
                SessionEvent::UserMessage { content, .. } => {
                    Some((r.seq, content.text.clone(), content.blocks.len()))
                }
                SessionEvent::SystemMessage { content, .. } => Some((r.seq, content.clone(), 0)),
                _ => None,
            })
            .collect::<Vec<_>>();
        self.rows = match registry
            .screen_session_input(std::mem::take(&mut self.rows), tail)
            .await
        {
            SessionInputScreen::Pass(rows) => rows,
            SessionInputScreen::Blocked(reason) => return Err(reason),
        };
        // The side-channel summarizer reopens originals. Never send it a row
        // that the input registry required us to redact.
        self.rewritten = texts.iter().any(|(seq, text, blocks)| {
            let i = self
                .rows
                .binary_search_by_key(seq, |r| r.seq)
                .expect("screening preserves order");
            match &self.rows[i].event {
                SessionEvent::UserMessage { content, .. } => {
                    content.text != *text || content.blocks.len() != *blocks
                }
                SessionEvent::SystemMessage { content, .. } => content != text,
                _ => true,
            }
        });
        for (i, mut original) in summaries {
            if let (
                SessionEvent::AssistantMessage { content, .. },
                SessionEvent::SystemMessage {
                    content: screened, ..
                },
            ) = (&mut original, &self.rows[i].event)
            {
                content.text.clone_from(screened);
            }
            self.rows[i].event = original;
        }
        Ok(())
    }

    /// Run only on the screened model view. A policy race invalidates the
    /// whole projection, including any folds loaded under the old grants.
    pub(crate) async fn preflight(
        &self,
        messages: &mut Vec<UnifiedMessage>,
        transient: usize,
        budget: Option<&tokio::sync::Mutex<ContextBudget>>,
        system: &str,
        tools: usize,
        cancel: &CancellationToken,
    ) -> anyhow::Result<Preflight> {
        let Some(fabric) = self.fabric else {
            return Ok(Preflight::Ready(None));
        };
        let policy = self.durable.as_ref().and_then(|s| s.policy.as_ref());
        if policy.is_some_and(|p| !enabled(p, ContextPhase::Preflight)) {
            return Ok(Preflight::Ready(None));
        }
        // Release the budget before invoking any plugin. Only reuse the
        // measurement if Fabric guarantees the original payload survived.
        let (pressure, fresh, measurement) = if let Some(budget) = budget {
            let guard = budget.lock().await;
            let measured = guard.measure_prompt(messages, system, tools);
            (
                guard.pressure_from(&measured),
                guard.fresh_tail_count(),
                Some(measured),
            )
        } else {
            (
                ContextPressure {
                    used_tokens: 0,
                    budget_tokens: 0,
                    ratio: 1.0,
                    overhead_tokens: 0,
                    available_for_messages: 0,
                },
                CompactorConfig::default().fresh_tail,
                None,
            )
        };
        let protected = transient + fresh.max(self.latest_exchange_len(messages.len() - transient));
        match fabric
            .preflight_for_policy(
                messages,
                &pressure,
                protected,
                &self.caller,
                Some(cancel),
                policy,
            )
            .await
        {
            Ok(outcome) => Ok(Preflight::Ready(if outcome.prompt_unchanged {
                measurement
            } else {
                None
            })),
            Err(ContextFabricError::PolicyChanged) => Ok(Preflight::Reload),
            Err(error) => Err(error.into()),
        }
    }

    // A steering message can land between parallel replies. Preserve the
    // entire owning exchange even though rendering moves replies ahead of it.
    fn latest_exchange_len(&self, persisted: usize) -> usize {
        let Some(mut start) = self.rows.iter().rposition(|row| {
            matches!(
                row.event,
                SessionEvent::UserMessage {
                    synthetic: false,
                    ..
                }
            )
        }) else {
            return persisted;
        };
        if let Some((idx, turn_id)) =
            self.rows[..start]
                .iter()
                .enumerate()
                .rev()
                .find_map(|(idx, row)| match row.event {
                    SessionEvent::AssistantMessage { turn_id, .. } => Some((idx, turn_id)),
                    _ => None,
                })
        {
            if replies_for(&self.rows, idx, turn_id, &child_calls(&self.rows))
                .values()
                .any(|(reply, _)| *reply >= start)
            {
                start = idx;
            }
        }
        if start == 0 {
            return persisted;
        }
        let rows = &self.rows[start..];
        let (exchange, notices) =
            build_projected_prompt(rows, rows.len(), &self.events, latest_turn_id(&self.events));
        exchange.len() - notices
    }

    pub(crate) fn render(&self) -> (Vec<UnifiedMessage>, usize) {
        build_projected_prompt(
            &self.rows,
            self.tail(),
            &self.events,
            latest_turn_id(&self.events),
        )
    }

    pub(crate) fn can_fold(&self) -> bool {
        !self.rewritten && self.durable.as_ref().is_some_and(|s| s.token.is_some())
    }

    /// Reload after a commit or producer failure. A skipped fold leaves the
    /// current view intact. Only cancellation terminates the request here.
    pub(crate) async fn fold_or_reload(
        &self,
        service: &dyn SessionService,
        id: &SessionId,
        compactor: Option<&ContextCompactor>,
        cancel: &CancellationToken,
        originals_only: &mut bool,
    ) -> Result<bool, ContextFabricError> {
        let result = self.compact(service, id, compactor, cancel).await;
        if cancel.is_cancelled()
            || matches!(
                result.as_ref().err().and_then(|e| e.downcast_ref()),
                Some(ContextFabricError::Cancelled)
            )
        {
            return Err(ContextFabricError::Cancelled);
        }
        match result {
            Ok(committed) => Ok(committed),
            // A concurrent change during the authorized read is a skipped
            // proposal. The caller rechecks the snapshot before using it.
            Err(e) if matches!(e.downcast_ref(), Some(SessionError::FoldChanged)) => Ok(false),
            Err(_) => {
                tracing::warn!("context fold unavailable; reloading authorized originals");
                *originals_only = true;
                Ok(true)
            }
        }
    }

    pub(crate) async fn compact(
        &self,
        service: &dyn SessionService,
        id: &SessionId,
        compactor: Option<&ContextCompactor>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<bool> {
        let Some(s) = self.durable.as_ref().filter(|_| self.can_fold()) else {
            return Ok(false);
        };
        let limit = compactor.map_or(
            SUMMARIZER_INPUT_TOKEN_BUDGET,
            ContextCompactor::summarizer_input_budget,
        );
        let Some(span) = manual_span(
            &s.raw,
            &s.folds,
            &s.budget(u64::MAX, &view_cost),
            s.raw.revision().head,
            limit as u64,
        )?
        else {
            return Ok(false);
        };
        let outcome = compact_ranges_with_trigger(
            &self.caller,
            service,
            compactor,
            self.fabric,
            id,
            &ManualCompactOptions::default(),
            Some(&[span]),
            s.token.as_deref(),
            cancel,
            FoldTrigger::PressureEscalation,
        )
        .await?;
        Ok(outcome.compacted)
    }

    pub(crate) async fn prepare_grace(
        &self,
        service: &dyn SessionService,
        id: &SessionId,
        nudge: &str,
        budget: Option<&tokio::sync::Mutex<ContextBudget>>,
        system: &str,
        schema: &[crate::tool_metadata::ToolDefinition],
        cancel: &CancellationToken,
    ) -> anyhow::Result<Option<FittedRequest>> {
        let (mut messages, tail) = self.render();
        messages.push(UnifiedMessage::user(nudge));
        let tools = match budget {
            Some(b) => estimate_tool_schema_tokens(schema, b.lock().await.token_estimate_ratio()),
            None => 0,
        };
        if let Preflight::Reload = self
            .preflight(&mut messages, tail + 1, budget, system, tools, cancel)
            .await?
        {
            return Ok(None);
        }
        let candidate = if let Some(budget) = budget {
            let guard = budget.lock().await;
            let persisted = messages.len() - tail - 1;
            self.fit_retry(&guard, system, tools, messages, persisted, usize::MAX)
        } else {
            Ok(messages.into())
        };
        if !self.current(service, id).await? {
            return Ok(None);
        }
        candidate.map(Some)
    }

    /// Fit a retry or terminal grace request, preserving the entire transient suffix.
    pub(crate) fn fit_retry(
        &self,
        budget: &ContextBudget,
        system: &str,
        tools: usize,
        messages: Vec<UnifiedMessage>,
        persisted: usize,
        ceiling: usize,
    ) -> anyhow::Result<FittedRequest> {
        let pressure = budget.peek_pressure(&messages, system, tools);
        let ceiling = ceiling.min(pressure.budget_tokens);
        if pressure.used_tokens <= ceiling {
            return Ok(messages.into());
        }
        self.window(budget, system, tools, &messages[persisted..], ceiling)
    }

    /// Total input ceiling, including system, schema and the caller's entire
    /// transient suffix. Overflow recovery can lower it on the same snapshot.
    pub(crate) fn window(
        &self,
        budget: &ContextBudget,
        system: &str,
        tools: usize,
        tail: &[UnifiedMessage],
        ceiling: usize,
    ) -> anyhow::Result<FittedRequest> {
        let s = self
            .durable
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no recoverable history for a smaller window"))?;
        let fixed = budget.peek_pressure(tail, system, tools).used_tokens;
        let mut available = ceiling.saturating_sub(fixed) as u64;
        let current_turn = latest_turn_id(&self.events);
        let cost = |rows: &[SessionEventRecord]| {
            let (messages, _) =
                build_projected_prompt(rows, rows.len(), &self.events, current_turn);
            budget.peek_pressure(&messages, "", 0).used_tokens as u64
        };
        let screened = self.rewritten.then_some(self.rows.as_slice());
        let mut rejected_usage = None;
        loop {
            let limit = s.budget(available, &cost);
            let projected = project_screened(&s.raw, &s.folds, &limit, screened);
            // Dropping a group can also drop its wrapper. Retry the cheapest
            // projection if the measured excess overshot that lower bound.
            if let Err(super::view::ViewError::RequiredOverCapacity { required, .. }) = &projected {
                if rejected_usage.is_some_and(|last| *required < last) {
                    available = *required;
                    continue;
                }
            }
            let mut view = projected.map_err(|e| {
                anyhow::anyhow!(
                    "{e}. Recover originals with session_decompress or use a larger context window"
                )
            })?;
            restore_interruptions(&mut view.rows, &self.events);
            let (mut messages, _) =
                build_projected_prompt(&view.rows, view.rows.len(), &self.events, current_turn);
            messages.extend_from_slice(tail);
            let used = budget.peek_pressure(&messages, system, tools).used_tokens;
            if used <= ceiling {
                return Ok(FittedRequest {
                    messages,
                    omitted: view.omitted,
                });
            }
            // Wrapping and reasoning replay can differ for an isolated group.
            // Strictly lower the last candidate cost to make progress.
            anyhow::ensure!(view.usage > 0, "required history exceeds context capacity; use session_decompress or a larger window");
            rejected_usage = Some(view.usage);
            available = view.usage.saturating_sub((used - ceiling) as u64);
        }
    }
}
