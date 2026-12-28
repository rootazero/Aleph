//! Request-local history. Execution and follow-up detection always use the live log.
use super::{
    commit::{read_model_folds, CommittedFolds},
    compaction_window::select_window_end,
    compactor::{CompactorConfig, ContextCompactor},
    event_snap::{child_calls, replies_for},
    folds::FoldTrigger,
    manual::{
        compact_ranges_with_trigger, framed_summary, view_cost, view_revision, ManualCompactOptions,
    },
    session_split::event_to_message,
    summary_utils::{cap_summary_lines, MAX_SUMMARY_LINES, SUMMARIZER_INPUT_TOKEN_BUDGET},
    view::{
        historical, manual_span, project, project_screened, HydratedSnapshot, HydrationSource,
        ViewBudget, ViewFold,
    },
};
#[cfg(feature = "handoff-bench")]
use crate::gateway::handoff::bench;
use crate::{
    context::{
        budget::{pressure::tool_schema_tokens, ContextBudget, ContextPressure, PromptMeasurement},
        fabric::{
            AuthenticatedCaller, ContextCapabilityMode, ContextFabric, ContextFabricError,
            ContextMode, ContextPhase, PolicySnapshot,
        },
    },
    gateway::handoff::{model_prefix, ModelPrefix},
    guardrails::{GuardrailRegistry, SessionInputScreen},
    harness::agent::{latest_turn_id, prompt::build_projected_prompt, tail_start_index},
    media::processor::PendingMedia,
    providers::message::UnifiedMessage,
    session::{
        events::{RunOutcome, SessionEvent, SessionEventRecord},
        raw_view::{authorize, authorized_snapshot},
        service::{SessionError, SessionId, SessionService},
        store::{projection_events, SessionEventStore},
        RawSnapshot,
    },
};
use tokio_util::sync::CancellationToken;

struct RequestSnapshot {
    raw: RawSnapshot,
    events: Vec<SessionEventRecord>,
    prefix: Option<ModelPrefix>,
}

// Keep the complete grant comparable even after screening and summarization.
#[derive(PartialEq)]
struct PrefixProof {
    first_live_seq: u64,
    digest: [u8; 32],
}

impl PrefixProof {
    fn of(prefix: &ModelPrefix) -> anyhow::Result<Self> {
        use sha2::{Digest, Sha256};
        Ok(Self {
            first_live_seq: prefix.first_live_seq,
            digest: Sha256::digest(serde_json::to_vec(&prefix.rows)?).into(),
        })
    }
}

struct Durable {
    handoff: Option<PrefixProof>,
    policy: Option<PolicySnapshot>,
    native_lease: Option<std::sync::Arc<CancellationToken>>,
    token: Option<String>,
    raw: HydratedSnapshot,
    live: Vec<SessionEventRecord>,
    folds: Vec<ViewFold>,
}

impl Durable {
    fn model_log<'a>(&'a self, events: &'a [SessionEventRecord]) -> &'a [SessionEventRecord] {
        if self.handoff.is_some() {
            &self.live
        } else {
            events
        }
    }

    fn budget<'a>(
        &'a self,
        available: u64,
        cost: &'a (dyn Fn(&[SessionEventRecord]) -> u64 + Sync),
    ) -> ViewBudget<'a> {
        let mut pinned = self.raw.manual_pins();
        if let Some(proof) = &self.handoff {
            pinned.insert(proof.first_live_seq);
            if let Some(first) = self.raw.originals().first() {
                pinned.insert(first.seq);
            }
        }
        ViewBudget {
            available,
            pinned,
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

pub(crate) struct RequestAssembly<'a> {
    service: &'a dyn SessionService,
    id: &'a SessionId,
    #[cfg(feature = "handoff-bench")]
    run: Option<String>,
}

impl<'a> RequestAssembly<'a> {
    pub(crate) fn run<T, F: AsyncFnOnce(RequestAssembly<'_>) -> T>(
        service: &'a dyn SessionService,
        id: &'a SessionId,
        build: F,
    ) -> impl std::future::Future<Output = T> + use<'a, T, F> {
        #[cfg(feature = "handoff-bench")]
        let (run, timer) = crate::gateway::handoff::AdmittedTurn::take_timer(id).unzip();
        let assemble = build(Self {
            service,
            id,
            #[cfg(feature = "handoff-bench")]
            run,
        });
        #[cfg(feature = "handoff-bench")]
        let assemble = bench::scope(timer, assemble);
        assemble
    }

    pub(crate) async fn confirm(
        &self,
        history: &RequestHistory<'_>,
        _messages: &[UnifiedMessage],
        _transient_tail: usize,
    ) -> anyhow::Result<bool> {
        #[cfg(feature = "handoff-bench")]
        bench::start_prefix();
        if !history.current(self.service, self.id).await? {
            #[cfg(feature = "handoff-bench")]
            bench::discard_prefix();
            return Ok(false);
        }
        #[cfg(feature = "handoff-bench")]
        if let Some(run) = self.run.as_deref() {
            bench::ready(
                run,
                self.id,
                &_messages[.._messages.len() - _transient_tail],
            )
            .map_err(|_| anyhow::anyhow!("handoff measurement failed"))?;
        }
        Ok(true)
    }
}

pub(crate) struct RequestHistory<'a> {
    pub(crate) events: Vec<SessionEventRecord>,
    rows: Vec<SessionEventRecord>,
    fabric: Option<&'a ContextFabric>,
    caller: AuthenticatedCaller,
    durable: Option<Durable>,
    rewritten: bool,
    has_transient_blocks: bool,
    registry: Option<&'a GuardrailRegistry>,
}

pub(crate) struct HandoffCheck<'a> {
    history: &'a RequestHistory<'a>,
    service: &'a dyn SessionService,
    id: &'a SessionId,
}

impl HandoffCheck<'_> {
    pub(crate) async fn dispatch<F: std::future::Future>(
        check: Option<&Self>,
        call: F,
    ) -> Result<F::Output, ContextFabricError> {
        let Some(check) = check else {
            return Ok(call.await);
        };
        crate::providers::dispatch::scope(
            check.watch_access()?,
            ContextFabricError::PolicyChanged,
            || check.verify(),
            call,
        )
        .await
    }

    fn watch_access(&self) -> Result<tokio::sync::watch::Receiver<()>, ContextFabricError> {
        crate::gateway::handoff::AdmittedTurn::for_continuation(self.id)
            .and_then(|turn| turn.watch_access())
            .ok_or_else(|| ContextFabricError::Policy("missing handoff admission".into()))
    }

    pub(crate) async fn delivery_lease(
        &self,
    ) -> Result<tokio::sync::watch::Receiver<()>, ContextFabricError> {
        let lease = self.watch_access()?;
        self.verify().await?;
        if !matches!(lease.has_changed(), Ok(false)) {
            return Err(ContextFabricError::PolicyChanged);
        }
        Ok(lease)
    }

    async fn verify(&self) -> Result<(), ContextFabricError> {
        match self.history.current(self.service, self.id).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(ContextFabricError::PolicyChanged),
            Err(error) => Err(ContextFabricError::Policy(error.to_string())),
        }
    }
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

fn as_summary_input(row: &mut SessionEventRecord) -> Option<SessionEvent> {
    let SessionEvent::AssistantMessage {
        content,
        turn_id,
        at,
        ..
    } = &row.event
    else {
        return None;
    };
    let history = SessionEvent::SystemMessage {
        content: content.text.clone(),
        turn_id: *turn_id,
        at: *at,
    };
    Some(std::mem::replace(&mut row.event, history))
}

fn restore_summary(row: &mut SessionEventRecord, original: SessionEvent) {
    let screened = std::mem::replace(&mut row.event, original);
    let (
        SessionEvent::AssistantMessage { content, .. },
        SessionEvent::SystemMessage { content: text, .. },
    ) = (&mut row.event, screened)
    else {
        unreachable!("summary screening preserves the historical role");
    };
    content.text = text;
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
                    has_transient_blocks: false,
                    registry: None,
                });
            }
        };
        #[cfg(feature = "handoff-bench")]
        let storage = bench::storage();
        let raw = authorized_snapshot(service, &caller, id).await?;
        let events = service.get_events(id, None, None).await?;
        #[cfg(feature = "handoff-bench")]
        drop(storage);
        let prefix = model_prefix(service, id, &raw, &events).await?;
        Self::load_snapshot(
            service,
            fabric,
            id,
            originals_only,
            caller,
            store,
            RequestSnapshot {
                raw,
                events,
                prefix,
            },
        )
        .await
    }

    async fn load_snapshot(
        service: &dyn SessionService,
        fabric: Option<&'a ContextFabric>,
        id: &SessionId,
        originals_only: bool,
        caller: AuthenticatedCaller,
        store: std::sync::Arc<dyn SessionEventStore>,
        RequestSnapshot {
            raw: mut snapshot,
            events,
            prefix,
        }: RequestSnapshot,
    ) -> anyhow::Result<Self> {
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
        let revision = snapshot.revision.clone();
        let handoff = prefix.as_ref().map(PrefixProof::of).transpose()?;
        if let Some(ModelPrefix {
            first_live_seq,
            rows,
        }) = prefix
        {
            let cut = snapshot.events.partition_point(|r| r.seq < first_live_seq);
            anyhow::ensure!(
                snapshot
                    .events
                    .get(cut)
                    .is_some_and(|r| r.seq == first_live_seq
                        && matches!(r.event, SessionEvent::UserMessage { .. })),
                "missing handoff turn boundary"
            );
            anyhow::ensure!(
                rows.last().is_none_or(|r| r.seq < first_live_seq),
                "overlapping handoff prefix"
            );
            snapshot.events.splice(..cut, rows);
            snapshot.gaps.retain_mut(|(start, end)| {
                *start = (*start).max(first_live_seq);
                *end >= first_live_seq
            });
        }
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
        #[cfg(feature = "handoff-bench")]
        let storage = bench::storage();
        let read = async {
            let (committed, token) = match (fabric, policy.as_ref()) {
                (Some(f), Some(p)) if handoff.is_none() && enabled(p, ContextPhase::Compaction) => {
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
            let source = if handoff.is_some() {
                HydrationSource::Handoff(snapshot)
            } else {
                drop(snapshot);
                HydrationSource::Store(store.as_ref(), &revision)
            };
            let raw = HydratedSnapshot::hydrate_model(
                source,
                &caller,
                id,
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
            let mut live = projection_events(store.as_ref(), id, &revision).await?;
            if let Some(proof) = &handoff {
                live.retain(|row| row.seq >= proof.first_live_seq);
            }
            anyhow::Ok((raw, live, committed.folds, token))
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
        #[cfg(feature = "handoff-bench")]
        drop(storage);
        let (raw, live, folds, token) = read?;
        let source = Durable {
            handoff,
            native_lease: native.map(|(_, lease)| lease),
            policy,
            token,
            raw,
            live,
            folds,
        };
        #[cfg(feature = "handoff-bench")]
        let _projection = bench::projection();
        let mut rows = project(&source.raw, &source.folds, &source.budget(u64::MAX, &|_| 0))?.rows;
        restore_interruptions(&mut rows, source.model_log(&events));
        Ok(Self {
            events,
            rows,
            fabric,
            caller,
            durable: Some(source),
            rewritten: false,
            has_transient_blocks: false,
            registry: None,
        })
    }

    pub(crate) async fn current(
        &self,
        service: &dyn SessionService,
        id: &SessionId,
    ) -> anyhow::Result<bool> {
        match self.check_current(service, id).await {
            Err(error) if matches!(error.downcast_ref(), Some(SessionError::FoldChanged)) => {
                Ok(false)
            }
            result => result,
        }
    }

    // The fitted request has passed `current`. Keep its proof only for further attempts.
    pub(crate) async fn dispatch_model<F: std::future::Future>(
        self,
        service: &dyn SessionService,
        id: &SessionId,
        call: F,
    ) -> Result<Option<F::Output>, crate::error::AlephError> {
        if self
            .durable
            .as_ref()
            .is_none_or(|source| source.handoff.is_none())
        {
            drop(self);
            return Ok(Some(call.await));
        }
        let check = HandoffCheck {
            history: &self,
            service,
            id,
        };
        match HandoffCheck::dispatch(Some(&check), call).await {
            Ok(output) => Ok(Some(output)),
            Err(ContextFabricError::PolicyChanged) => Ok(None),
            Err(error) => Err(crate::error::AlephError::other(error.to_string())),
        }
    }

    async fn check_current(
        &self,
        service: &dyn SessionService,
        id: &SessionId,
    ) -> anyhow::Result<bool> {
        let Some(source) = &self.durable else {
            return Ok(true);
        };
        #[cfg(feature = "handoff-bench")]
        let storage = bench::storage();
        let snapshot = authorized_snapshot(service, &self.caller, id).await?;
        #[cfg(feature = "handoff-bench")]
        drop(storage);
        Ok(&snapshot.revision == source.raw.revision()
            && !source
                .native_lease
                .as_ref()
                .is_some_and(|lease| lease.is_cancelled())
            && policy_current(self.fabric, &self.caller, source.policy.as_ref()).await?
            && model_prefix(service, id, &snapshot, &self.events)
                .await?
                .as_ref()
                .map(PrefixProof::of)
                .transpose()?
                == source.handoff)
    }

    fn model_log(&self) -> &[SessionEventRecord] {
        self.durable
            .as_ref()
            .map_or(&self.events, |source| source.model_log(&self.events))
    }

    fn tail(&self) -> usize {
        let live = self.model_log();
        let tail = tail_start_index(live);
        if tail > 0 {
            return self.rows.partition_point(|r| r.seq <= live[tail - 1].seq);
        }
        self.durable
            .as_ref()
            .and_then(|s| s.handoff.as_ref())
            .map_or(0, |proof| {
                self.rows.partition_point(|r| r.seq < proof.first_live_seq)
            })
    }

    pub(crate) async fn screen(
        &mut self,
        registry: Option<&'a GuardrailRegistry>,
        media: Option<&PendingMedia>,
    ) -> Result<(), String> {
        self.screen_from(registry, media, self.tail()).await
    }

    // The boundary turn is terminal. Redact every blocked input, including
    // the latest one, by leaving no new input in the blocking suffix.
    pub(crate) async fn screen_grace(
        &mut self,
        registry: Option<&'a GuardrailRegistry>,
        media: Option<&PendingMedia>,
    ) -> Result<(), String> {
        self.screen_from(registry, media, self.rows.len()).await
    }

    async fn screen_from(
        &mut self,
        registry: Option<&'a GuardrailRegistry>,
        media: Option<&PendingMedia>,
        tail: usize,
    ) -> Result<(), String> {
        self.registry = registry;
        let attachment = media.and_then(|media| {
            let (turn, mut blocks) = media.transient_blocks()?;
            let row = self.rows.iter_mut().enumerate().find_map(|(index, row)| {
                let SessionEvent::UserMessage {
                    turn_id,
                    content,
                    synthetic: false,
                    ..
                } = &mut row.event
                else {
                    return None;
                };
                if *turn_id != turn {
                    return None;
                }
                content.blocks.append(&mut blocks);
                Some(index)
            });
            if row.is_none() {
                media.revoke_references();
            }
            row.map(|index| (index, media))
        });
        // Window projection needs the request copy even if screening changes nothing.
        // A transient attachment alone does not prevent folding the durable originals.
        self.has_transient_blocks = attachment.is_some();
        let Some(registry) = registry.filter(|registry| registry.is_enabled()) else {
            return Ok(());
        };
        // Screen summaries like historical user data, restoring the assistant
        // role before rendering. A summary must never become an instruction.
        let mut summaries = Vec::new();
        if let Some(source) = &self.durable {
            for fold in &source.folds {
                if let Ok(i) = self
                    .rows
                    .binary_search_by_key(&fold.record.from_seq, |r| r.seq)
                {
                    if let Some(original) = as_summary_input(&mut self.rows[i]) {
                        summaries.push((i, original));
                    }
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
            SessionInputScreen::Blocked(reason) => {
                if let Some((_, media)) = attachment {
                    media.revoke_references();
                }
                return Err(reason);
            }
        };
        if let Some((index, media)) = attachment {
            if !matches!(&self.rows[index].event, SessionEvent::UserMessage { content, .. } if !content.blocks.is_empty())
            {
                media.revoke_references();
            }
        }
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
        for (i, original) in summaries {
            restore_summary(&mut self.rows[i], original);
        }
        Ok(())
    }

    // Use the screened middle, never a durable summary or the unscreened log.
    async fn summarize_handoff(
        &self,
        check: &HandoffCheck<'_>,
        fabric: &ContextFabric,
        compactor: Option<&ContextCompactor>,
        end: usize,
        cancel: &CancellationToken,
    ) -> Result<(usize, SessionEventRecord), ContextFabricError> {
        let middle = self.rows[1..end]
            .iter()
            .map(|r| event_to_message(&r.event))
            .collect::<Option<Vec<_>>>()
            .ok_or(ContextFabricError::NoSummary)?;
        let limit = compactor.map_or(
            SUMMARIZER_INPUT_TOKEN_BUDGET,
            ContextCompactor::summarizer_input_budget,
        );
        let count = select_window_end(&middle, 0, middle.len(), middle.len(), limit);
        if count < 2 {
            return Err(ContextFabricError::NoSummary);
        }
        let (body, _) = fabric
            .summarize_slice_checked(
                &middle[..count],
                None,
                None,
                compactor,
                &self.caller,
                Some(cancel),
                Some(check),
            )
            .await?;
        let body = cap_summary_lines(body, MAX_SUMMARY_LINES);
        if body.trim().is_empty() {
            return Err(ContextFabricError::NoSummary);
        }
        let framed = framed_summary(FoldTrigger::PressureEscalation, &body);
        let mut summary = historical(self.rows[1].seq, format!("[Historical summary]\n{framed}"));
        if let Some(registry) = self.registry {
            let original = as_summary_input(&mut summary).expect("historical assistant");
            let mut screened = registry.redact_session_input(vec![summary]).await;
            summary = screened.pop().expect("screening preserves rows");
            restore_summary(&mut summary, original);
        }
        Ok((1 + count, summary))
    }

    /// Run only on the screened model view. A policy race invalidates the
    /// whole projection, including any folds loaded under the old grants.
    pub(crate) async fn preflight(
        &mut self,
        service: &dyn SessionService,
        id: &SessionId,
        messages: &mut Vec<UnifiedMessage>,
        transient: usize,
        budget: Option<&tokio::sync::Mutex<ContextBudget>>,
        system: &str,
        tools: usize,
        compactor: Option<&ContextCompactor>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<Preflight> {
        let Some(fabric) = self.fabric else {
            return Ok(Preflight::Ready(None));
        };
        let source = self.durable.as_ref();
        let policy = source.and_then(|s| s.policy.as_ref());
        let preflight = policy.is_none_or(|p| enabled(p, ContextPhase::Preflight));
        let handoff = source
            .and_then(|s| s.handoff.as_ref())
            .map(|p| p.first_live_seq);
        let compact =
            handoff.is_some() && policy.is_some_and(|p| enabled(p, ContextPhase::Compaction));
        if !preflight && !compact {
            return Ok(Preflight::Ready(None));
        }
        // Release the budget before invoking any plugin. Only reuse the
        // measurement if Fabric guarantees the original payload survived.
        let (pressure, fresh, measurement) = if let Some(budget) = budget {
            let guard = budget.lock().await;
            let mut measured = guard.measure_prompt(messages, system, tools);
            let mut pressure = guard.pressure_from(&measured);
            let fresh = guard.fresh_tail_count();
            if let Some(first_live_seq) = handoff {
                let prefix = self.rows.partition_point(|row| row.seq < first_live_seq);
                if prefix > 0
                    && pressure.used_tokens <= pressure.budget_tokens
                    && self.rows[..prefix]
                        .iter()
                        .filter(|r| matches!(r.event, SessionEvent::UserMessage { .. }))
                        .nth(10)
                        .is_none()
                {
                    return Ok(Preflight::Ready(Some(measured)));
                }
                let end = prefix.saturating_sub(fresh.max(1));
                if compact && end > 2 && guard.reached_warning(&pressure) {
                    drop(guard);
                    let check = HandoffCheck {
                        history: self,
                        service,
                        id,
                    };
                    match self
                        .summarize_handoff(&check, fabric, compactor, end, cancel)
                        .await
                    {
                        Err(ContextFabricError::PolicyChanged) => return Ok(Preflight::Reload),
                        Err(ContextFabricError::NoSummary) => (),
                        Err(error) => return Err(error.into()),
                        Ok((end, summary)) => {
                            let guard = budget.lock().await;
                            let replaced: Vec<_> = self.rows.splice(1..end, [summary]).collect();
                            let (mut rendered, notices) = self.render();
                            rendered.truncate(rendered.len() - notices);
                            rendered.extend_from_slice(&messages[messages.len() - transient..]);
                            let candidate = guard.measure_prompt(&rendered, system, tools);
                            let after = guard.pressure_from(&candidate);
                            pressure = guard.pressure_from(&measured);
                            if after.used_tokens < pressure.used_tokens {
                                let source = self.durable.as_mut().expect("handoff snapshot");
                                source.raw.summarize_prefix(end, &self.rows[1]);
                                *messages = rendered;
                                measured = candidate;
                                pressure = after;
                            } else {
                                self.rows.splice(1..2, replaced);
                            }
                        }
                    }
                }
            }
            (pressure, fresh, Some(measured))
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
        if !preflight {
            return Ok(Preflight::Ready(measurement));
        }
        let policy = self.durable.as_ref().and_then(|s| s.policy.as_ref());
        let check = handoff.map(|_| HandoffCheck {
            history: self,
            service,
            id,
        });
        let protected = transient + fresh.max(self.latest_exchange_len(messages.len() - transient));
        match fabric
            .preflight_for_policy(
                messages,
                &pressure,
                protected,
                &self.caller,
                Some(cancel),
                policy,
                check.as_ref(),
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
        let (exchange, notices) = build_projected_prompt(
            rows,
            rows.len(),
            self.model_log(),
            latest_turn_id(&self.events),
        );
        exchange.len() - notices
    }

    pub(crate) fn render_for_request(&self) -> (Vec<UnifiedMessage>, usize) {
        #[cfg(feature = "handoff-bench")]
        let _projection = bench::projection();
        self.render()
    }

    pub(crate) fn render(&self) -> (Vec<UnifiedMessage>, usize) {
        build_projected_prompt(
            &self.rows,
            self.tail(),
            self.model_log(),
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
        &mut self,
        service: &dyn SessionService,
        id: &SessionId,
        nudge: &str,
        budget: Option<&tokio::sync::Mutex<ContextBudget>>,
        system: &str,
        schema: &[crate::tool_metadata::ToolDefinition],
        compactor: Option<&ContextCompactor>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<Option<FittedRequest>> {
        let (mut messages, tail) = self.render();
        messages.push(UnifiedMessage::user(nudge));
        let tools = match budget {
            Some(b) => tool_schema_tokens(schema, b.lock().await.token_estimate_ratio()),
            None => 0,
        };
        if let Preflight::Reload = self
            .preflight(
                service,
                id,
                &mut messages,
                tail + 1,
                budget,
                system,
                tools,
                compactor,
                cancel,
            )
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
                build_projected_prompt(rows, rows.len(), self.model_log(), current_turn);
            budget.peek_pressure(&messages, "", 0).used_tokens as u64
        };
        let screened =
            (self.rewritten || self.has_transient_blocks).then_some(self.rows.as_slice());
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
            restore_interruptions(&mut view.rows, self.model_log());
            let (mut messages, _) =
                build_projected_prompt(&view.rows, view.rows.len(), self.model_log(), current_turn);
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

#[cfg(test)]
#[path = "request_tests.rs"]
pub(crate) mod tests;
