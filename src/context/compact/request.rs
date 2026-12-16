//! Request-local history. Execution and follow-up detection always use the live log.
use super::{
    commit::{read_model_folds, CommittedFolds},
    compactor::ContextCompactor,
    folds::FoldTrigger,
    manual::{compact_ranges_with_trigger, view_cost, view_revision, ManualCompactOptions},
    summary_utils::SUMMARIZER_INPUT_TOKEN_BUDGET,
    view::{manual_span, project, project_screened, HydratedSnapshot, ViewBudget, ViewFold},
};
use crate::{
    context::{
        budget::ContextBudget,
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

struct Durable<'a> {
    fabric: Option<&'a ContextFabric>,
    caller: AuthenticatedCaller,
    policy: Option<PolicySnapshot>,
    token: Option<String>,
    raw: HydratedSnapshot,
    live: Vec<SessionEventRecord>,
    folds: Vec<ViewFold>,
}

impl Durable<'_> {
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

fn enabled(policy: &PolicySnapshot) -> bool {
    match policy.mode {
        ContextMode::Off => false,
        ContextMode::BuiltinAllowed => true,
        ContextMode::PluginOnly => policy.owners.iter().any(|(_, mode, phases)| {
            !matches!(
                mode,
                ContextCapabilityMode::Observer | ContextCapabilityMode::Builtin
            ) && phases.contains(&ContextPhase::Compaction)
        }),
    }
}

pub(crate) struct RequestHistory<'a> {
    pub(crate) events: Vec<SessionEventRecord>,
    rows: Vec<SessionEventRecord>,
    durable: Option<Durable<'a>>,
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
        let read = async {
            let (committed, token) = match (fabric, policy.as_ref()) {
                (Some(f), Some(p)) if enabled(p) => {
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
            || !policy_current(fabric, &caller, policy.as_ref()).await?
        {
            return Err(SessionError::FoldChanged.into());
        }
        let (raw, live, events, folds, token) = read?;
        let source = Durable {
            fabric,
            caller,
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
        let snapshot = authorized_snapshot(service, &source.caller, id).await?;
        Ok(&snapshot.revision == source.raw.revision()
            && policy_current(source.fabric, &source.caller, source.policy.as_ref()).await?)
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

    /// Keep the read-only lifecycle hook without running mutating preflight stages.
    pub(crate) async fn notify_prepared(
        &self,
        fabric: Option<&ContextFabric>,
        id: &SessionId,
        cancel: &CancellationToken,
    ) -> anyhow::Result<()> {
        if self.durable.is_none() || self.can_fold() {
            if let Some(fabric) = fabric {
                let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string())?;
                fabric
                    .notify_lifecycle(
                        crate::context::fabric::ContextLifecycleEvent::AfterPreflight,
                        &caller,
                        Some(cancel),
                    )
                    .await;
            }
        }
        Ok(())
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
            &s.caller,
            service,
            compactor,
            s.fabric,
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

    /// Fit a retry or terminal grace request, preserving the entire transient suffix.
    pub(crate) fn fit_retry(
        &self,
        budget: &ContextBudget,
        system: &str,
        tools: usize,
        messages: Vec<UnifiedMessage>,
        persisted: usize,
        ceiling: usize,
    ) -> anyhow::Result<Vec<UnifiedMessage>> {
        let pressure = budget.peek_pressure(&messages, system, tools);
        let ceiling = ceiling.min(pressure.budget_tokens);
        if pressure.used_tokens <= ceiling {
            return Ok(messages);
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
    ) -> anyhow::Result<Vec<UnifiedMessage>> {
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
        loop {
            let limit = s.budget(available, &cost);
            let mut view = project_screened(&s.raw, &s.folds, &limit, screened).map_err(|e| {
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
                return Ok(messages);
            }
            // Wrapping and reasoning replay can differ for an isolated group.
            // Strictly lower the last candidate cost to make progress.
            available = view.usage.checked_sub((used - ceiling) as u64).ok_or_else(|| {
                anyhow::anyhow!("required history exceeds context capacity; use session_decompress or a larger window")
            })?;
        }
    }
}
