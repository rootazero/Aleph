use super::{desktop_key, history, AdmittedTurn, TransferAccess, TransferDecision, TransferRow};
use crate::session::{
    events::{
        HandoffInput, MessageContent, RunEnvelopeSnapshot, RunHandoff, SessionEvent,
        SessionEventRecord,
    },
    projection::parse_source_seq,
    service::RawStoreAccess,
    store::{RunObservation, RunObservationCut},
    RawSnapshot, SessionError, SessionId, SessionService,
};
use anyhow::{ensure, Context};
use std::collections::HashSet;

pub(crate) struct ModelPrefix {
    pub(crate) first_live_seq: u64,
    pub(crate) rows: Vec<SessionEventRecord>,
}

#[derive(Clone, Copy)]
struct Seed<'a> {
    run: &'a str,
    proof: &'a RunHandoff,
    seq: u64,
}

impl<'a> Seed<'a> {
    fn read(events: &'a [SessionEventRecord], originals: &[SessionEventRecord]) -> Option<Self> {
        let SessionEvent::SeedProvenance {
            turn_id,
            source_run_id: Some(run),
            handoff: Some(proof),
            loop_wakeup,
            ..
        } = &events.first()?.event
        else {
            return None;
        };
        if run.is_empty()
            || proof.seed_turn_id != Some(*turn_id)
            || (loop_wakeup.is_some() && proof.input != HandoffInput::Unverified)
        {
            return None;
        }
        let input = events[1..].iter().find(|event| {
            matches!(
                event.event,
                SessionEvent::UserMessage { .. }
                    | SessionEvent::AssistantMessage { .. }
                    | SessionEvent::SeedProvenance { .. }
                    | SessionEvent::RunStarted { .. }
                    | SessionEvent::RunFinished { .. }
            )
        })?;
        let index = originals
            .binary_search_by_key(&input.seq, |row| row.seq)
            .ok()?;
        let owned = |row: &SessionEventRecord| {
            matches!(&row.event,
            SessionEvent::UserMessage { turn_id: id, synthetic: false, author_user_id, .. }
            if id == turn_id && author_user_id.as_ref().is_none_or(|owner| owner == &proof.owner_user_id))
        };
        (owned(input) && owned(&originals[index])).then_some(Self {
            run,
            proof,
            seq: input.seq,
        })
    }

    fn matches_start(&self, run: &str, env: &RunEnvelopeSnapshot, steering: &[Self]) -> bool {
        let Some(proof) = env.handoff.as_ref() else {
            return false;
        };
        if run.is_empty() {
            return false;
        }
        if self.proof.input == HandoffInput::FastCommand
            && !steering.is_empty()
            && (run == self.run || env.human_turn_id.is_some())
        {
            return false;
        }
        match env.human_turn_id {
            Some(id) => {
                self.run == run && proof == self.proof && Some(id) == self.proof.seed_turn_id
            }
            None => proof == self.proof || steering.iter().any(|s| s.proof == proof),
        }
    }

    fn steers(&self, parent: Self, run: &str) -> bool {
        self.proof.input == HandoffInput::Steering
            && self.run == run
            && self.proof.owner_user_id == parent.proof.owner_user_id
            && self.proof.agent_id == parent.proof.agent_id
            && self.proof.revision == parent.proof.revision
            && self.proof.seed_turn_id != parent.proof.seed_turn_id
    }
}

fn is_steering(event: &SessionEvent) -> bool {
    matches!(event, SessionEvent::SeedProvenance { handoff: Some(proof), .. } if proof.input == HandoffInput::Steering)
}

/// Steering has its own receipt but normally leaves the original live boundary intact.
pub(crate) fn live_boundary(
    turn: &AdmittedTurn,
    run: &str,
    events: &[SessionEventRecord],
    originals: &[SessionEventRecord],
) -> anyhow::Result<u64> {
    let marker = events
        .iter()
        .rposition(|row| {
            matches!(row.event, SessionEvent::SeedProvenance { .. }) && !is_steering(&row.event)
        })
        .context("missing handoff seed")?;
    let seed = Seed::read(&events[marker..], originals).context("unverified handoff seed")?;
    let proof = seed.proof;
    ensure!(
        proof.owner_user_id == turn.owner_user_id
            && proof.agent_id == turn.binding.agent_id
            && proof.revision == turn.binding.revision,
        "handoff seed mismatch"
    );
    let fast = proof.input == HandoffInput::FastCommand;
    let mut parent = None;
    let mut closed = false;
    let mut steering = Vec::new();
    for (index, row) in events.iter().enumerate().skip(marker + 1) {
        match &row.event {
            SessionEvent::RunStarted {
                run_id, envelope, ..
            } => {
                let env = envelope.as_ref().context("missing handoff envelope")?;
                ensure!(
                    row.seq > seed.seq && seed.matches_start(run_id, env, &steering),
                    "foreign run in handoff tail"
                );
                if fast && steering.is_empty() {
                    ensure!(
                        run_id == seed.run && parent.is_none(),
                        "invalid fast command replay"
                    );
                }
                parent = Some(run_id.as_str());
                closed = false;
            }
            SessionEvent::RunFinished { run_id, .. } => {
                ensure!(parent == Some(run_id.as_str()), "foreign run completion");
                closed = true;
            }
            SessionEvent::SeedProvenance { .. } => {
                let next =
                    Seed::read(&events[index..], originals).context("missing steering input")?;
                ensure!(
                    parent.is_some_and(|id| next.steers(seed, id)),
                    "foreign steering input"
                );
                if fast && steering.is_empty() {
                    ensure!(closed, "unfinished fast command");
                }
                steering.push(next);
            }
            _ => {}
        }
    }
    let first = match turn.seed_turn_id {
        Some(id) if Some(id) != proof.seed_turn_id => {
            steering
                .iter()
                .find(|s| s.proof.seed_turn_id == Some(id))
                .context("missing restored steering input")?
                .seq
        }
        _ => {
            ensure!(
                turn.seed_turn_id.is_some() || seed.run == run,
                "handoff seed mismatch"
            );
            if fast {
                steering
                    .first()
                    .context("fast command has no independent steering input")?
                    .seq
            } else {
                seed.seq
            }
        }
    };
    for row in &originals[originals.partition_point(|row| row.seq <= seed.seq)..] {
        if let SessionEvent::UserMessage {
            turn_id,
            author_user_id,
            synthetic: false,
            ..
        } = &row.event
        {
            ensure!(
                author_user_id
                    .as_ref()
                    .is_none_or(|owner| owner == &turn.owner_user_id)
                    && Some(*turn_id) != proof.seed_turn_id,
                "foreign or duplicate handoff input"
            );
        }
    }
    Ok(first)
}

fn proven_segments<'a>(
    turn: &AdmittedTurn,
    events: &'a [SessionEventRecord],
    originals: &[SessionEventRecord],
) -> anyhow::Result<history::Segments<'a>> {
    #[cfg(feature = "handoff-bench")]
    let mut projection = Some(super::bench::projection());
    let mut segments = history::Segments::default();
    let mut record = |seq, proof: &'a RunHandoff| -> anyhow::Result<()> {
        #[cfg(feature = "handoff-bench")]
        drop(projection.take());
        #[cfg(feature = "handoff-bench")]
        let storage = super::bench::storage();
        segments.push(seq, proof)?;
        #[cfg(feature = "handoff-bench")]
        {
            drop(storage);
            projection = Some(super::bench::projection());
        }
        Ok(())
    };
    let mut seed: Option<Seed<'_>> = None;
    let mut parent = None;
    let mut closed = false;
    let mut steering = Vec::new();
    let mut active = None;
    for (index, row) in events.iter().enumerate() {
        match &row.event {
            event if is_steering(event) => {
                let (Some(origin), Some(run)) = (seed, parent) else {
                    continue;
                };
                if let Some(next) =
                    Seed::read(&events[index..], originals).filter(|s| s.steers(origin, run))
                {
                    if closed
                        || !steering.is_empty()
                        || origin.proof.input != HandoffInput::FastCommand
                    {
                        record(next.seq, next.proof)?;
                        steering.push(next);
                    }
                } else {
                    active = None;
                }
            }
            SessionEvent::SeedProvenance { .. } => {
                active = None;
                parent = None;
                steering.clear();
                seed = Seed::read(&events[index..], originals).filter(|s| {
                    let proof = s.proof;
                    proof.owner_user_id == turn.owner_user_id
                        && proof.revision <= turn.binding.revision
                        && (proof.revision != turn.binding.revision
                            || proof.agent_id == turn.binding.agent_id)
                        && (proof.revision != 0 || proof.agent_id == turn.chat_key.agent_id())
                });
                if let Some(s) = seed.filter(|s| s.proof.input == HandoffInput::Human) {
                    record(s.seq, s.proof)?;
                }
            }
            SessionEvent::RunStarted {
                run_id, envelope, ..
            } => {
                parent = None;
                active = None;
                closed = false;
                let (Some(origin), Some(env)) = (seed, envelope) else {
                    continue;
                };
                if origin.matches_start(run_id, env, &steering) {
                    parent = Some(run_id.as_str());
                    let rescue =
                        !steering.is_empty() && env.human_turn_id.is_none() && run_id != origin.run;
                    if origin.proof.input == HandoffInput::Human || rescue {
                        active = env.handoff.as_ref();
                    }
                }
            }
            SessionEvent::RunFinished { run_id, .. } => {
                active = None;
                closed = parent == Some(run_id.as_str());
                if !closed {
                    parent = None;
                }
            }
            SessionEvent::AssistantMessage { .. } => {
                if let Some(proof) = active {
                    record(row.seq, proof)?;
                }
            }
            _ => {}
        }
    }
    Ok(segments)
}

fn plain_row(row: TransferRow, source: &SessionEventRecord) -> anyhow::Result<SessionEventRecord> {
    let content = MessageContent {
        text: row.text,
        blocks: Vec::new(),
        thinking: None,
        thinking_signature: None,
    };
    let event = match &source.event {
        SessionEvent::UserMessage { turn_id, at, .. } => SessionEvent::UserMessage {
            turn_id: *turn_id,
            content,
            at: *at,
            synthetic: false,
            author_user_id: None,
        },
        SessionEvent::AssistantMessage { turn_id, at, .. } => SessionEvent::AssistantMessage {
            turn_id: *turn_id,
            content,
            at: *at,
            usage: None,
            model: None,
            model_provider: None,
            model_generation: None,
        },
        _ => anyhow::bail!("invalid handoff role"),
    };
    Ok(SessionEventRecord {
        seq: source.seq,
        event,
        created_at_ms: source.created_at_ms,
    })
}

/// Return the complete authorized prefix. RequestHistory budgets and summarizes
/// these rows with the actual model window, including on retries.
pub(crate) async fn model_prefix(
    service: &dyn SessionService,
    id: &SessionId,
    snapshot: &RawSnapshot,
    events: &[SessionEventRecord],
) -> anyhow::Result<Option<ModelPrefix>> {
    if !desktop_key(id) {
        return Ok(None);
    }
    let (run, turn) = AdmittedTurn::current(id).context("missing desktop handoff admission")?;
    let agents = turn
        .revalidate(None)
        .await
        .map_err(|err| anyhow::anyhow!("handoff admission refused: {err:?}"))?;
    if turn.binding.revision == 0 {
        return Ok(None);
    }
    let key = id.to_key_string();
    ensure!(snapshot.revision.branch == key, "foreign handoff snapshot");
    #[cfg(feature = "handoff-bench")]
    let proof = super::bench::projection();
    let first_live_seq = live_boundary(&turn, &run, events, &snapshot.events)?;
    let originals = &snapshot.events[..snapshot
        .events
        .partition_point(|row| row.seq < first_live_seq)];
    let past = &events[..events.partition_point(|row| row.seq < first_live_seq)];
    #[cfg(feature = "handoff-bench")]
    drop(proof);
    let segments = proven_segments(&turn, past, originals)?;
    #[cfg(feature = "handoff-bench")]
    let storage = super::bench::storage();
    let source_agents = segments.agents();
    #[cfg(feature = "handoff-bench")]
    drop(storage);
    let mut allowed = HashSet::new();
    for agent in source_agents {
        if agents.get_allowed_users(agent).await.is_some_and(|users| {
            crate::config::types::agent_admits_user(users.as_deref(), Some(&turn.owner_user_id))
        }) {
            allowed.insert(agent);
        }
    }
    let cut = RunObservationCut {
        head: snapshot.revision.head,
        retire_generation: snapshot.revision.generation,
    };
    let store = service
        .raw_store(RawStoreAccess(()))
        .context("missing handoff store")?;
    #[cfg(feature = "handoff-bench")]
    let storage = super::bench::storage();
    if !matches!(store.read_run_observation(id, Some(cut)).await?, RunObservation::Changes { cut: now, .. } if now == cut)
    {
        return Err(SessionError::FoldChanged.into());
    }
    #[cfg(feature = "handoff-bench")]
    drop(storage);
    let mut rows = Vec::new();
    let mut pages = segments.pages(originals);
    loop {
        #[cfg(feature = "handoff-bench")]
        let storage = super::bench::storage();
        let Some((agent, page)) = pages.next() else {
            break;
        };
        #[cfg(feature = "handoff-bench")]
        drop(storage);
        #[cfg(feature = "handoff-bench")]
        let _projection = super::bench::projection();
        let source = |_: &str, seq| {
            page.binary_search_by_key(&seq, |row| row.seq)
                .ok()
                .map(|i| page[i])
        };
        let access = TransferAccess {
            session_key: &key,
            target_agent: &turn.binding.agent_id,
            source: &source,
            decide: &|_, row| match &row.event {
                SessionEvent::UserMessage { content, .. } if !content.blocks.is_empty() => {
                    TransferDecision::Restricted(&turn.owner_user_id)
                }
                SessionEvent::UserMessage { .. } => TransferDecision::Share(&turn.owner_user_id),
                SessionEvent::AssistantMessage { .. } if allowed.contains(agent) => {
                    TransferDecision::Share(agent)
                }
                SessionEvent::AssistantMessage { .. } => TransferDecision::Restricted(agent),
                _ => TransferDecision::Omit,
            },
        };
        for row in history::prepare_history(&page, &access) {
            let original = parse_source_seq(&row.id, &key)
                .and_then(|seq| source(&key, seq))
                .context("missing handoff source")?;
            #[cfg(feature = "handoff-bench")]
            super::bench::projected(
                original.seq,
                matches!(original.event, SessionEvent::AssistantMessage { .. })
                    .then_some(row.author.as_str()),
                &row.text,
            );
            rows.push(plain_row(row, original)?);
        }
    }
    Ok(Some(ModelPrefix {
        first_live_seq,
        rows,
    }))
}
