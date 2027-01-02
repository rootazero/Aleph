//! Authorized, request-local projection. Never feed projected records to execution or storage.
use super::{
    commit::ModelReceipts,
    event_snap::{child_calls, replies_for},
    folds::FoldRecord,
};
use crate::{
    context::fabric::{AuthenticatedCaller, PolicySnapshot},
    harness::agent::prompt::parse_tool_use_block,
    providers::message::ContentBlock,
    session::{
        events::{MessageContent, SessionEvent, SessionEventRecord},
        raw_view::{read_bodies, verify_bodies, RawBody},
        service::{SessionError, SessionId},
        store::SessionEventStore,
        tool_execution::call_key,
        RawRevision, RawSnapshot,
    },
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(crate) type Span = (u64, u64);

pub(super) enum HydrationSource<'a> {
    Store(&'a dyn SessionEventStore, &'a RawRevision),
    Handoff(RawSnapshot),
}

pub(crate) struct HydratedSnapshot {
    raw: RawSnapshot,
    // Bind the durable event (including every verified source digest), not a rendering.
    result_hashes: BTreeMap<u64, [u8; 32]>,
    withheld: BTreeSet<u64>,
}

fn row_hash(row: &SessionEventRecord) -> Result<[u8; 32], SessionError> {
    let bytes = serde_json::to_vec(row)
        .map_err(|_| SessionError::Storage("unavailable original".into()))?;
    Ok(Sha256::digest(bytes).into())
}

fn model_receipt(
    row: &SessionEventRecord,
    receipts: &ModelReceipts,
) -> Result<Option<serde_json::Value>, SessionError> {
    // Invocation capture clears all tool-supplied source metadata. Only Core's
    // fork boundary issues this gap, and only a model request may render it.
    use crate::session::events::{ToolResultSource, ToolSourceGap};
    let SessionEvent::ToolResult {
        turn_id,
        call_id,
        output,
        at,
    } = &row.event
    else {
        return Ok(None);
    };
    if output.metadata.source == Some(ToolResultSource::Gap(ToolSourceGap::ForkPreview))
        && output.metadata.linked_sources.is_empty()
    {
        let visible = crate::providers::message::value_as_model_text(&output.value);
        return Ok(Some(serde_json::Value::String(format!(
            "[Fork preview only. Original unavailable. Do not repeat the action.]\n{visible}"
        ))));
    }
    // Rebuild public compaction counters only for an exact delivered event.
    let Some((key, metrics)) = receipts.get(&row.seq) else {
        return Ok(None);
    };
    if *turn_id != key.turn_id || call_id != &key.call_id {
        return Ok(None);
    }
    let SessionEvent::ToolResult {
        output: expected, ..
    } = crate::session::boundary_repair::compact_result(key, *metrics, *at)?
    else {
        return Ok(None);
    };
    Ok((output == &expected).then_some(expected.value))
}

impl HydratedSnapshot {
    /// The revision is an optimistic read fence, never a grant.
    pub(crate) async fn hydrate(
        store: &dyn SessionEventStore,
        caller: &AuthenticatedCaller,
        id: &SessionId,
        revision: &RawRevision,
        folds: &[ViewFold],
    ) -> Result<Self, SessionError> {
        Self::hydrate_inner(
            HydrationSource::Store(store, revision),
            caller,
            id,
            folds,
            None,
        )
        .await
    }

    pub(super) async fn hydrate_model(
        source: HydrationSource<'_>,
        caller: &AuthenticatedCaller,
        id: &SessionId,
        folds: &[ViewFold],
        receipts: &ModelReceipts,
        policy: Option<&PolicySnapshot>,
    ) -> Result<Self, SessionError> {
        Self::hydrate_inner(source, caller, id, folds, Some((receipts, policy))).await
    }

    async fn hydrate_inner(
        source: HydrationSource<'_>,
        caller: &AuthenticatedCaller,
        id: &SessionId,
        folds: &[ViewFold],
        model: Option<(&ModelReceipts, Option<&PolicySnapshot>)>,
    ) -> Result<Self, SessionError> {
        let mut result_hashes = BTreeMap::new();
        let mut withheld = BTreeSet::new();
        let mut spans = folds.iter().map(|f| f.record.span()).collect::<Vec<_>>();
        spans.sort_unstable();
        let mut spans = spans.into_iter().peekable();
        let mut covered = None;
        let bind = |row: &mut SessionEventRecord, body: Option<RawBody>, tool: Option<&str>| {
            // Recheck even folded objects: existence alone cannot detect corruption.
            result_hashes.insert(row.seq, row_hash(row)?);
            while let Some((_, end)) = spans.next_if(|&(start, _)| start <= row.seq) {
                covered = covered.max(Some(end));
            }
            let receipt = match model {
                Some((receipts, _)) if body.is_none() => model_receipt(row, receipts)?,
                _ => None,
            };
            let SessionEvent::ToolResult {
                output, call_id, ..
            } = &mut row.event
            else {
                unreachable!()
            };
            let render = |output: &crate::session::events::ToolOutput,
                          original: Option<&serde_json::Value>| {
                let (_, policy) = model?;
                crate::tools::result_processing::delivery::render(
                    caller.session_id(),
                    call_id,
                    tool?,
                    output,
                    original,
                    policy,
                )
            };
            output.metadata.code_check = None;
            output.value = match body {
                None => {
                    output.metadata.images.clear();
                    output.metadata.presentation = None;
                    const UNAVAILABLE: &str =
                        "[Execution receipt only. Original unavailable. Do not repeat the action.]";
                    receipt
                        .or_else(|| render(output, None))
                        .unwrap_or_else(|| serde_json::Value::String(UNAVAILABLE.into()))
                }
                Some(_) if covered.is_some_and(|end| row.seq <= end) => {
                    withheld.insert(row.seq);
                    serde_json::Value::Null
                }
                Some(body) => {
                    let original = if body.linked.is_empty() {
                        serde_json::Value::String(body.primary)
                    } else {
                        serde_json::json!({"primary":body.primary,"linked":body.linked})
                    };
                    render(output, Some(&original)).unwrap_or(original)
                }
            };
            Ok(())
        };
        let raw = match source {
            HydrationSource::Store(store, revision) => {
                read_bodies(store, caller, id, revision, None, bind).await?
            }
            HydrationSource::Handoff(mut view) => {
                verify_bodies(&mut view, caller, id, None, bind)?;
                view
            }
        };
        Ok(Self {
            raw,
            result_hashes,
            withheld,
        })
    }
    pub(super) fn summarize_prefix(&mut self, end: usize, summary: &SessionEventRecord) {
        self.raw.events.splice(1..end, [summary.clone()]);
    }

    pub(crate) fn revision(&self) -> &RawRevision {
        &self.raw.revision
    }
    #[cfg(test)]
    pub(super) fn durable_for_test(raw: RawSnapshot) -> Self {
        Self::durable(raw)
    }
    fn durable(raw: RawSnapshot) -> Self {
        Self {
            raw,
            result_hashes: BTreeMap::new(),
            withheld: BTreeSet::new(),
        }
    }
    /// Without an active attachment inventory, keep every rich user turn.
    /// The exchange builder extends this pin to the complete interaction.
    pub(super) fn manual_pins(&self) -> BTreeSet<u64> {
        self.originals()
            .iter()
            .filter_map(|row| match &row.event {
                SessionEvent::UserMessage { content, .. } if !content.blocks.is_empty() => {
                    Some(row.seq)
                }
                _ => None,
            })
            .collect()
    }
    /// Validate the entire pre-pin tree before deciding whether its attachment
    /// coverage makes it obsolete. A malformed source or tree remains an error.
    pub(crate) fn legacy_attachment_conflict(
        raw: RawSnapshot,
        live_events: &[SessionEventRecord],
        folds: &[ViewFold],
    ) -> Result<bool, SessionError> {
        let snapshot = Self::durable(raw);
        snapshot.validate_tree(live_events, folds, BTreeSet::new())?;
        let pins = snapshot.manual_pins();
        Ok(folds.iter().any(|fold| {
            fold.record.strategy == super::folds::FoldStrategy::Manual
                && pins
                    .range(fold.record.from_seq..=fold.record.to_seq)
                    .next()
                    .is_some()
        }))
    }
    /// Validate durable rows without rendering or retaining any archived body.
    pub(crate) fn validate_committed(
        raw: RawSnapshot,
        live_events: &[SessionEventRecord],
        folds: &[ViewFold],
        pinned: BTreeSet<u64>,
    ) -> Result<(), SessionError> {
        let snapshot = Self::durable(raw);
        let mut pinned = pinned;
        if folds
            .iter()
            .any(|fold| fold.record.strategy == super::folds::FoldStrategy::Manual)
        {
            pinned.extend(snapshot.manual_pins());
        }
        snapshot.validate_tree(live_events, folds, pinned)
    }
    fn validate_tree(
        &self,
        live_events: &[SessionEventRecord],
        folds: &[ViewFold],
        pinned: BTreeSet<u64>,
    ) -> Result<(), SessionError> {
        let budget = ViewBudget {
            available: u64::MAX,
            pinned,
            live_events,
            cost: &|_| 0,
        };
        exchanges(&self.raw, &budget)
            .and_then(|groups| apply_folds(self, groups, folds))
            .map(|_| ())
            .map_err(|_| SessionError::Other("stale or invalid fold range".into()))
    }
    pub(super) fn originals(&self) -> &[SessionEventRecord] {
        &self.raw.events
    }
    pub(crate) fn source_digest(&self, span: Span) -> Result<String, ViewError> {
        let events = self.originals();
        if span.0 > span.1
            || self
                .raw
                .gaps
                .iter()
                .any(|&(a, b)| a <= span.1 && span.0 <= b)
        {
            return Err(ViewError::InvalidFold);
        }
        let start = events
            .binary_search_by_key(&span.0, |r| r.seq)
            .map_err(|_| ViewError::InvalidFold)?;
        let end = events
            .binary_search_by_key(&span.1, |r| r.seq)
            .map_err(|_| ViewError::InvalidFold)?;
        let revision = self.revision();
        let mut hash = Sha256::new();
        hash.update(
            serde_json::to_vec(&("view-v1", &revision.branch, revision.generation, span))
                .map_err(|_| ViewError::InvalidFold)?,
        );
        for row in &events[start..=end] {
            let digest = match self.result_hashes.get(&row.seq) {
                Some(d) => *d,
                None => row_hash(row).map_err(|_| ViewError::InvalidFold)?,
            };
            hash.update(digest);
        }
        Ok(hex::encode(hash.finalize()))
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct ViewFold {
    pub record: FoldRecord,
    pub branch: String,
    pub producer_version: String,
    pub source_digest: String,
    pub children: Vec<String>,
    pub summary: String,
}

pub(crate) struct ViewBudget<'a> {
    pub available: u64,
    /// Active goals, steering, attachment references and any additional required originals.
    pub pinned: BTreeSet<u64>,
    /// Current Core execution facts, never derived from summaries.
    pub live_events: &'a [SessionEventRecord],
    /// Additive provider cost of one complete exchange or one historical notice.
    pub cost: &'a (dyn Fn(&[SessionEventRecord]) -> u64 + Sync),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ViewError {
    #[error("invalid or stale history fold")]
    InvalidFold,
    #[error("unpaired tool exchange at row {seq}")]
    InvalidExchange { seq: u64 },
    #[error("required row {0} is unavailable")]
    MissingPin(u64),
    #[error("required history needs {required} tokens, {available} available")]
    RequiredOverCapacity { required: u64, available: u64 },
}

#[derive(Debug)]
pub(crate) struct ProjectedView {
    pub rows: Vec<SessionEventRecord>,
    pub omitted: Vec<Span>,
    pub gaps: Vec<Span>,
    pub usage: u64,
    /// Whole selectable units. Adjacent units may be combined, never split.
    pub eligible: Vec<Span>,
    pub excluded: Vec<(Span, &'static str)>,
    pub visible_ids: Vec<u64>,
}

/// Historical text can neither supply tool calls nor become a system instruction.
pub(super) fn historical(seq: u64, text: String) -> SessionEventRecord {
    SessionEventRecord {
        seq,
        created_at_ms: 0,
        event: SessionEvent::AssistantMessage {
            turn_id: uuid::Uuid::nil(),
            content: MessageContent {
                text,
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: 0,
            model: None,
            model_provider: None,
            model_generation: None,
        },
    }
}
fn pointer((start, end): Span) -> SessionEventRecord {
    let notice = format!("[History omitted: original rows {start}–{end}. Request authorized pages with session_decompress.]");
    historical(start, notice)
}

pub(crate) fn utf8_page(body: &str, offset: usize, limit: usize) -> Option<&str> {
    let tail = body.get(offset..)?;
    let n = tail.floor_char_boundary(limit.min(tail.len()));
    (n != 0 || tail.is_empty()).then(|| &tail[..n])
}

struct Group<'a> {
    span: Span,
    rows: std::borrow::Cow<'a, [SessionEventRecord]>,
    required: bool,
    foldable: bool,
    folded: bool,
    // One protocol unit may need several references around hidden child rows.
    pages: Vec<Span>,
    break_before: bool,
}

fn exchanges<'a>(raw: &'a RawSnapshot, budget: &ViewBudget) -> Result<Vec<Group<'a>>, ViewError> {
    let events = &raw.events;
    let children = child_calls(budget.live_events);
    let mut pins = budget.pinned.clone();
    for &seq in &pins {
        if events.binary_search_by_key(&seq, |r| r.seq).is_err() {
            return Err(ViewError::MissingPin(seq));
        }
    }
    let mut users = events.iter().filter(|r| {
        matches!(
            r.event,
            SessionEvent::UserMessage {
                synthetic: false,
                ..
            }
        )
    });
    if let Some(first) = users.next() {
        pins.insert(first.seq);
    }
    if let Some(last) = users.next_back() {
        pins.insert(last.seq);
    }
    let mut pending = HashSet::new();
    for row in budget.live_events {
        if let Some(key) = call_key(&row.event) {
            match row.event {
                SessionEvent::ToolCallParked { .. } => {
                    pending.insert(key);
                }
                SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. } => {
                    pending.remove(&key);
                }
                _ => {}
            }
        }
    }
    let mut ends: Vec<_> = (0..events.len()).collect();
    let mut open = BTreeSet::new();
    let mut hidden = BTreeSet::new();
    let mut paired = HashSet::new();
    let mut requests = HashMap::new();
    let mut settled = HashMap::new();
    let mut active = HashMap::new();
    for (idx, row) in events.iter().enumerate() {
        if let SessionEvent::AssistantMessage {
            turn_id, content, ..
        } = &row.event
        {
            active.clear();
            settled.clear();
            let replies = replies_for(events, idx, *turn_id, &children);
            for block in content.blocks.iter().filter_map(parse_tool_use_block) {
                let ContentBlock::ToolCall { id, .. } = block else {
                    continue;
                };
                if active.insert((*turn_id, id.clone()), idx).is_some() {
                    return Err(ViewError::InvalidExchange { seq: row.seq });
                }
                if let Some(&(reply, _)) = replies.get(id.as_str()) {
                    ends[idx] = ends[idx].max(reply);
                    paired.insert(reply);
                } else {
                    open.insert(row.seq);
                }
                if pending.contains(&(*turn_id, id.as_str())) {
                    open.insert(row.seq);
                }
            }
        }
        let Some(key) = call_key(&row.event) else {
            continue;
        };
        if children.contains(&key) {
            hidden.insert(row.seq);
            continue;
        }
        let assistant = active.get(&(key.0, key.1.to_owned())).copied();
        match row.event {
            SessionEvent::ToolCallRequested { .. } => {
                let start = assistant.unwrap_or(idx);
                ends[start] = ends[start].max(idx);
                if requests.insert(key, start).is_some() {
                    return Err(ViewError::InvalidExchange { seq: row.seq });
                }
            }
            SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. } => {
                let requested = requests.remove(&key);
                let start = if paired.contains(&idx) {
                    assistant
                } else {
                    requested.or_else(|| settled.get(&key).copied())
                };
                if let Some(start) = start {
                    if requested.is_some_and(|r| r != start) {
                        return Err(ViewError::InvalidExchange { seq: row.seq });
                    }
                    ends[start] = ends[start].max(idx);
                    settled.insert(key, start);
                } else {
                    return Err(ViewError::InvalidExchange { seq: row.seq });
                }
            }
            SessionEvent::ToolCallDenied { .. } => {
                if let Some(start) = assistant {
                    ends[start] = ends[start].max(idx);
                }
            }
            _ => {}
        }
    }
    for start in requests.into_values() {
        open.insert(events[start].seq);
    }
    let mut groups = Vec::new();
    let mut latest_closed = None;
    let mut previous = None;
    let mut start = 0;
    while start < events.len() {
        let mut end = ends[start];
        let mut i = start;
        while i <= end {
            end = end.max(ends[i]);
            i += 1;
        }
        let slice = &events[start..=end];
        start = end + 1;
        let mut parts = slice
            .split(|r| hidden.contains(&r.seq))
            .filter(|part| !part.is_empty());
        let Some(first) = parts.next() else { continue };
        let mut pages = vec![(first[0].seq, first[first.len() - 1].seq)];
        let mut rows = std::borrow::Cow::Borrowed(first);
        for part in parts {
            pages.push((part[0].seq, part[part.len() - 1].seq));
            rows.to_mut().extend_from_slice(part);
        }
        let span = (rows[0].seq, rows[rows.len() - 1].seq);
        let has_gap = pages.iter().any(|&(start, end)| {
            let gap = raw.gaps.partition_point(|&(a, _)| a <= end);
            gap > 0 && raw.gaps[gap - 1].1 >= start
        });
        let break_before = previous.is_some_and(|prev| {
            let boundary = raw.gaps.partition_point(|&(a, _)| a < span.0);
            (boundary > 0 && raw.gaps[boundary - 1].1 > prev)
                || hidden.range(prev..span.0).next().is_some()
        });
        previous = Some(span.1);
        let pending = open.range(span.0..=span.1).next().is_some();
        if !pending {
            latest_closed = Some(groups.len());
        }
        let required = pending || has_gap || pins.range(span.0..=span.1).next().is_some();
        groups.push(Group {
            span,
            rows,
            required,
            foldable: !required && pages.len() == 1,
            folded: false,
            pages,
            break_before,
        });
    }
    if let Some(idx) = latest_closed {
        groups[idx].foldable = false;
    }
    Ok(groups)
}

pub(crate) fn manual_view(
    raw: &HydratedSnapshot,
    folds: &[ViewFold],
    live_events: &[SessionEventRecord],
) -> Result<ProjectedView, ViewError> {
    let mut view = project(
        raw,
        folds,
        &ViewBudget {
            available: u64::MAX,
            pinned: raw.manual_pins(),
            live_events,
            cost: &|rows| {
                rows.iter()
                    .filter_map(|r| super::session_split::event_to_message(&r.event))
                    .map(|m| {
                        crate::context::budget::pressure::estimate_tokens_smart(
                            &m.transcript_text(),
                        ) as u64
                    })
                    .sum()
            },
        },
    )?;
    // Existing roots are valid only inside a larger parent proposal.
    view.eligible
        .retain(|span| !folds.iter().any(|f| f.record.span() == *span));
    let children = child_calls(live_events);
    view.gaps.retain(|&(a, b)| {
        !raw.raw.events.iter().any(|r| {
            r.seq >= a && r.seq <= b && call_key(&r.event).is_some_and(|k| children.contains(&k))
        })
    });
    Ok(view)
}

/// Validate every replacement against the same exchange graph before generation.
pub(super) fn manual_ranges(
    raw: &HydratedSnapshot,
    folds: &[ViewFold],
    budget: &ViewBudget,
    ranges: &[Span],
    limit: u64,
) -> Result<Vec<(Span, Vec<String>)>, ViewError> {
    let groups = apply_folds(raw, exchanges(&raw.raw, budget)?, folds)?;
    if ranges.is_empty() || ranges.windows(2).any(|w| w[0].1 >= w[1].0) {
        return Err(ViewError::InvalidFold);
    }
    ranges
        .iter()
        .map(|&span| {
            let start = groups
                .binary_search_by_key(&span.0, |g| g.span.0)
                .map_err(|_| ViewError::InvalidFold)?;
            let end = groups
                .binary_search_by_key(&span.1, |g| g.span.1)
                .map_err(|_| ViewError::InvalidFold)?;
            if start > end || (start == end && groups[start].folded) {
                return Err(ViewError::InvalidFold);
            }
            let mut remaining = limit;
            let mut children = Vec::new();
            for (i, g) in groups[start..=end].iter().enumerate() {
                if !g.foldable || (i != 0 && g.break_before) {
                    return Err(ViewError::InvalidFold);
                }
                remaining = remaining
                    .checked_sub((budget.cost)(&g.rows))
                    .ok_or(ViewError::InvalidFold)?;
                if g.folded {
                    children.push(
                        folds
                            .iter()
                            .find(|f| f.record.span() == g.span)
                            .ok_or(ViewError::InvalidFold)?
                            .record
                            .fold_id
                            .clone(),
                    );
                }
            }
            Ok((span, children))
        })
        .collect()
}

/// Choose a contiguous run of eligible originals. A prior root or hidden
/// boundary ends this run even when projected rows look adjacent.
pub(super) fn manual_span(
    raw: &HydratedSnapshot,
    folds: &[ViewFold],
    budget: &ViewBudget,
    through: u64,
    mut remaining: u64,
) -> Result<Option<Span>, ViewError> {
    let groups = apply_folds(raw, exchanges(&raw.raw, budget)?, folds)?;
    let mut span = None;
    for group in groups {
        if group.span.1 > through {
            break;
        }
        if span.is_some() && (group.break_before || !group.foldable || group.folded) {
            break;
        }
        if group.foldable && !group.folded {
            let cost = (budget.cost)(&group.rows);
            if cost > remaining {
                break;
            }
            remaining -= cost;
            span.get_or_insert(group.span).1 = group.span.1;
        }
    }
    Ok(span)
}

/// Preorder makes the nearest enclosing interval the only possible parent.
/// Match the declared immediate children exactly, without recursive traversal.
fn apply_folds<'a>(
    raw: &HydratedSnapshot,
    groups: Vec<Group<'a>>,
    folds: &[ViewFold],
) -> Result<Vec<Group<'a>>, ViewError> {
    if folds.is_empty() {
        return Ok(groups);
    }
    let mut sorted = folds.iter().collect::<Vec<_>>();
    sorted.sort_by_key(|f| (f.record.from_seq, std::cmp::Reverse(f.record.to_seq)));
    let mut ids = HashSet::new();
    let mut stack: Vec<(&ViewFold, usize)> = Vec::new();
    let mut roots = Vec::new();
    let first = sorted[0];
    for f in sorted {
        let span = f.record.span();
        if f.record.fold_id.trim().is_empty()
            || !ids.insert(&f.record.fold_id)
            || f.summary.trim().is_empty()
            || f.branch != raw.revision().branch
            || f.producer_version.trim().is_empty()
            || f.producer_version != first.producer_version
            || f.record.recovery_route() != first.record.recovery_route()
            || f.record
                .owner
                .as_deref()
                .is_some_and(|o| o.trim().is_empty())
            || span.0 > span.1
        {
            return Err(ViewError::InvalidFold);
        }
        let a = groups
            .binary_search_by_key(&span.0, |g| g.span.0)
            .map_err(|_| ViewError::InvalidFold)?;
        let b = groups
            .binary_search_by_key(&span.1, |g| g.span.1)
            .map_err(|_| ViewError::InvalidFold)?;
        if groups[a..=b].iter().any(|g| !g.foldable)
            || groups[a..=b].iter().skip(1).any(|g| g.break_before)
            || raw.source_digest(span)? != f.source_digest
        {
            return Err(ViewError::InvalidFold);
        }
        while stack.last().is_some_and(|(p, _)| p.record.to_seq < span.0) {
            let (parent, n) = stack.pop().unwrap();
            if n != parent.children.len() {
                return Err(ViewError::InvalidFold);
            }
        }
        if let Some((parent, n)) = stack.last_mut() {
            if parent.record.to_seq < span.1
                || parent.record.span() == span
                || parent.children.get(*n) != Some(&f.record.fold_id)
            {
                return Err(ViewError::InvalidFold);
            }
            *n += 1;
        } else {
            roots.push(f);
        }
        stack.push((f, 0));
    }
    if stack.iter().any(|(p, n)| *n != p.children.len()) {
        return Err(ViewError::InvalidFold);
    }
    let mut out = Vec::new();
    let mut groups = groups.into_iter().peekable();
    for root in roots {
        let span = root.record.span();
        while let Some(group) = groups.next_if(|g| g.span.1 < span.0) {
            out.push(group);
        }
        let break_before = groups.peek().ok_or(ViewError::InvalidFold)?.break_before;
        while groups.next_if(|g| g.span.1 <= span.1).is_some() {}
        out.push(Group {
            span,
            required: false,
            foldable: true,
            folded: true,
            pages: vec![span],
            break_before,
            rows: std::borrow::Cow::Owned(vec![historical(
                span.0,
                format!("[Historical summary]\n{}", root.summary),
            )]),
        });
    }
    out.extend(groups);
    Ok(out)
}

/// Both counting and rendering use these exact segment boundaries.
fn page_segments<'a>(group: &'a Group<'_>) -> impl Iterator<Item = (bool, Span)> + 'a {
    let break_before = group.break_before;
    group
        .pages
        .iter()
        .enumerate()
        .map(move |(i, &span)| (i > 0 || break_before, span))
}

/// Charge each candidate prefix's coalesced paging notices as well as its pinned
/// islands. A longer omission need not be cheaper, even with additive costs.
fn window(groups: &[Group], budget: &ViewBudget) -> Result<(usize, u64), ViewError> {
    let costs = groups
        .iter()
        .map(|g| (budget.cost)(&g.rows) as u128)
        .collect::<Vec<_>>();
    let mut suffix = costs.iter().sum::<u128>();
    let mut closed = 0;
    let mut prefix = 0;
    let mut start = None;
    let mut least = suffix;
    for (idx, (group, cost)) in groups.iter().zip(costs).enumerate() {
        let total = prefix + suffix;
        if total <= budget.available as u128 {
            return Ok((idx, total as u64));
        }
        least = least.min(total);
        suffix -= cost;
        if group.required {
            closed = prefix + cost;
            prefix = closed;
            start = None;
        } else {
            for (split, (a, b)) in page_segments(group) {
                if split {
                    closed = prefix;
                    start = None;
                }
                let span = (*start.get_or_insert(a), b);
                prefix = closed + (budget.cost)(&[pointer(span)]) as u128;
            }
        }
    }
    if prefix <= budget.available as u128 {
        return Ok((groups.len(), prefix as u64));
    }
    Err(ViewError::RequiredOverCapacity {
        required: least.min(prefix).min(u64::MAX as u128) as u64,
        available: budget.available,
    })
}

pub(crate) fn project(
    raw: &HydratedSnapshot,
    folds: &[ViewFold],
    budget: &ViewBudget,
) -> Result<ProjectedView, ViewError> {
    project_screened(raw, folds, budget, None)
}

pub(super) fn project_screened(
    raw: &HydratedSnapshot,
    folds: &[ViewFold],
    budget: &ViewBudget,
    screened: Option<&[SessionEventRecord]>,
) -> Result<ProjectedView, ViewError> {
    let mut groups = apply_folds(raw, exchanges(&raw.raw, budget)?, folds)?;
    if groups
        .iter()
        .any(|g| !g.folded && raw.withheld.range(g.span.0..=g.span.1).next().is_some())
    {
        return Err(ViewError::InvalidFold);
    }
    // Validate sources and pins against originals, then charge and render the
    // same screened groups. Paging notices reuse a source seq but are created
    // only after this step, so they can never be replaced by that source.
    if let Some(screened) = screened {
        use SessionEvent::{SystemMessage, UserMessage};
        for group in &mut groups {
            for i in 0..group.rows.len() {
                let row = &group.rows[i];
                let input = matches!(row.event, UserMessage { .. } | SystemMessage { .. });
                if group.folded || input {
                    let index = screened
                        .binary_search_by_key(&row.seq, |r| r.seq)
                        .map_err(|_| ViewError::MissingPin(row.seq))?;
                    if group.rows.len() == 1 {
                        group.rows = std::borrow::Cow::Borrowed(&screened[index..=index]);
                    } else {
                        group.rows.to_mut()[i].clone_from(&screened[index]);
                    }
                }
            }
        }
    }
    let (cut, usage) = window(&groups, budget)?;
    let mut view = ProjectedView {
        rows: vec![],
        omitted: vec![],
        gaps: raw.raw.gaps.clone(),
        usage,
        eligible: vec![],
        excluded: vec![],
        visible_ids: vec![],
    };
    let mut omitted: Option<Span> = None;
    for (i, group) in groups.into_iter().enumerate() {
        if group.foldable {
            view.eligible.push(group.span);
        } else {
            for (_, span) in page_segments(&group) {
                let gap = raw
                    .raw
                    .gaps
                    .iter()
                    .any(|&(a, b)| a <= span.1 && b >= span.0);
                let reason = if gap {
                    "missing original"
                } else if group.required {
                    "pinned or pending exchange"
                } else if group.pages.len() > 1 {
                    "segmented exchange"
                } else {
                    "latest closed exchange"
                };
                view.excluded.push((span, reason));
            }
        }
        if !group.required && i < cut {
            for (split, page) in page_segments(&group) {
                if split {
                    if let Some(span) = omitted.take() {
                        view.omitted.push(span);
                        view.rows.push(pointer(span));
                    }
                }
                omitted.get_or_insert(page).1 = page.1;
            }
            continue;
        }
        if let Some(span) = omitted.take() {
            view.omitted.push(span);
            view.rows.push(pointer(span));
        }
        if !group.folded {
            view.visible_ids.extend(group.rows.iter().map(|r| r.seq));
        }
        view.rows.extend(group.rows.into_owned());
    }
    if let Some(span) = omitted {
        view.omitted.push(span);
        view.rows.push(pointer(span));
    }
    Ok(view)
}
#[cfg(test)]
mod tests {
    use super::super::folds::{FoldStrategy, FoldTrigger};
    use super::*;
    use crate::session::events::{MessageContent, ParkReason, ToolOutput};

    fn row(seq: u64, event: SessionEvent) -> SessionEventRecord {
        SessionEventRecord {
            seq,
            event,
            created_at_ms: seq as _,
        }
    }
    fn content(text: &str) -> MessageContent {
        MessageContent {
            text: text.into(),
            blocks: vec![],
            thinking: None,
            thinking_signature: None,
        }
    }
    fn user(seq: u64) -> SessionEventRecord {
        row(
            seq,
            SessionEvent::UserMessage {
                turn_id: uuid::Uuid::nil(),
                content: content("goal"),
                synthetic: false,
                author_user_id: None,
                at: 0,
            },
        )
    }
    fn pair(seq: u64) -> [SessionEventRecord; 2] {
        let turn_id = uuid::Uuid::from_u128(seq.into());
        let mut request = content("");
        request
            .blocks
            .push(serde_json::json!({"type":"tool_use","name":"read","id":"c","input":{}}));
        [
            row(
                seq,
                SessionEvent::AssistantMessage {
                    turn_id,
                    content: request,
                    usage: None,
                    at: 0,
                    model: None,
                    model_provider: None,
                    model_generation: None,
                },
            ),
            row(
                seq + 1,
                SessionEvent::ToolResult {
                    turn_id,
                    call_id: "c".into(),
                    output: ToolOutput {
                        value: serde_json::json!("雪🙂".repeat(10)),
                        metadata: Default::default(),
                    },
                    at: 0,
                },
            ),
        ]
    }
    fn snapshot(events: Vec<SessionEventRecord>) -> HydratedSnapshot {
        HydratedSnapshot {
            raw: RawSnapshot {
                revision: RawRevision {
                    head: events.last().unwrap().seq,
                    generation: 0,
                    branch: "a".into(),
                },
                events,
                gaps: vec![],
            },
            result_hashes: BTreeMap::new(),
            withheld: BTreeSet::new(),
        }
    }
    fn fold(raw: &HydratedSnapshot, id: &str, span: Span, children: &[&str]) -> ViewFold {
        ViewFold {
            record: FoldRecord {
                fold_id: id.into(),
                from_seq: span.0,
                to_seq: span.1,
                summary_ref: id.into(),
                strategy: FoldStrategy::Manual,
                trigger: FoldTrigger::ModelTool,
                folded_tokens: 50,
                summary_tokens: 1,
                owner: None,
                at: 0,
            },
            branch: "a".into(),
            producer_version: "1".into(),
            source_digest: raw.source_digest(span).unwrap(),
            children: children.iter().map(|s| s.to_string()).collect(),
            summary: "historical".into(),
        }
    }
    #[test]
    fn view_projection_boundaries() {
        let mut raw =
            snapshot([vec![user(1), user(2)], pair(3).to_vec(), pair(5).to_vec()].concat());
        let mut budget = ViewBudget {
            available: 5,
            pinned: [1, 2, 5].into(),
            live_events: &[],
            cost: &|rows| {
                if rows.len() == 2 && rows[0].seq == 3 {
                    100
                } else {
                    rows.len() as u64
                }
            },
        };
        let view = project(&raw, &[], &budget).unwrap();
        let visible_ids = view.visible_ids;
        let omitted = view.omitted;
        assert_eq!(visible_ids, [1, 2, 5, 6]);
        assert_eq!(omitted, [(3, 4)]);
        assert_eq!(view.usage, 5);
        assert_eq!(view.eligible, [(3, 4)]);
        budget.available = 4;
        assert!(matches!(
            project(&raw, &[], &budget),
            Err(ViewError::RequiredOverCapacity {
                required: 5,
                available: 4
            })
        ));
        budget.available = 104;
        let original = serde_json::to_value(&raw.raw.events).unwrap();
        let expanded = serde_json::to_value(project(&raw, &[], &budget).unwrap().rows).unwrap();
        assert_eq!(expanded, original);
        raw.raw.events.push(user(7));
        raw.raw.revision.head = 7;
        let child = fold(&raw, "inner", (3, 4), &[]);
        budget.pinned.clear();
        let parent = fold(&raw, "outer", (2, 4), &["inner"]);
        let nested = project(&raw, &[child.clone(), parent.clone()], &budget).unwrap();
        assert_eq!(nested.visible_ids, [1, 5, 6, 7]);
        assert!(
            matches!(&nested.rows[1].event,SessionEvent::AssistantMessage{content,..} if content.text.contains("historical") && content.blocks.is_empty())
        );
        assert_eq!(
            project(&raw, std::slice::from_ref(&child), &budget)
                .unwrap()
                .visible_ids,
            [1, 2, 5, 6, 7]
        );
        let crossing = project(
            &raw,
            &[fold(&raw, "x", (3, 6), &[]), parent.clone()],
            &budget,
        );
        assert!(crossing.is_err());
        let mut bad = child.clone();
        bad.children.push("outer".into());
        assert!(project(&raw, &[bad, parent.clone()], &budget).is_err());
        let mut bad = child.clone();
        bad.record.owner = Some("foreign".into());
        assert!(project(&raw, &[parent, bad], &budget).is_err());
        assert!(project(
            &raw,
            &[child.clone(), fold(&raw, "inner", (2, 2), &[])],
            &budget
        )
        .is_err());
        assert!(project(&raw, &[fold(&raw, "split", (3, 3), &[])], &budget).is_err());
        let mut bad = child.clone();
        bad.branch = "b".into();
        assert!(project(&raw, &[bad], &budget).is_err());
        raw.withheld.insert(4);
        assert!(matches!(
            project(&raw, &[], &budget),
            Err(ViewError::InvalidFold)
        ));
        assert!(project(&raw, std::slice::from_ref(&child), &budget).is_ok());
        raw.withheld.clear();
        raw.raw.revision.generation += 1;
        assert!(project(&raw, &[child], &budget).is_err());
        let text = "雪🙂abc".repeat(40);
        let mut offset = 0;
        let mut recovered = String::new();
        while offset < text.len() {
            let page = utf8_page(&text, offset, 5).unwrap();
            recovered.push_str(page);
            offset += page.len();
        }
        assert_eq!(recovered.as_bytes(), text.as_bytes());
        assert!(utf8_page(&text, 1, 4).is_none());
        assert!(utf8_page(&text, 0, 2).is_none());
    }
    #[test]
    fn view_projection_boundaries_protect_open_and_orphan() {
        let [open, orphan] = pair(3);
        let mut attachment = user(2);
        if let SessionEvent::UserMessage { content, .. } = &mut attachment.event {
            content.blocks.push(serde_json::json!({"type":"image"}));
        }
        let raw = snapshot(vec![user(1), attachment, open, user(5)]);
        let live = [row(
            4,
            SessionEvent::ToolCallParked {
                turn_id: uuid::Uuid::from_u128(3),
                call_id: "c".into(),
                reason: ParkReason::Approval,
            },
        )];
        let mut budget = ViewBudget {
            available: 100,
            pinned: raw.manual_pins(),
            live_events: &live,
            cost: &|rows| rows.len() as u64,
        };
        let view = project(&raw, &[], &budget).unwrap();
        assert!(view.eligible.is_empty());
        assert!(project(&raw, &[fold(&raw, "attachment", (2, 2), &[])], &budget).is_err());
        assert!(project(&raw, &[fold(&raw, "approval", (3, 3), &[])], &budget).is_err());
        budget.pinned.clear();
        assert_eq!(project(&raw, &[], &budget).unwrap().eligible, [(2, 2)]);
        let orphaned = snapshot(vec![orphan, user(5)]);
        assert!(matches!(
            project(&orphaned, &[], &budget),
            Err(ViewError::InvalidExchange { seq: 4 })
        ));
    }

    #[test]
    fn view_projection_boundaries_closed_inside_open_run() {
        let [open, _] = pair(7);
        let mut raw = snapshot(
            [
                vec![user(2)],
                pair(3).to_vec(),
                pair(5).to_vec(),
                vec![open],
            ]
            .concat(),
        );
        let live = [row(
            1,
            SessionEvent::RunStarted {
                run_id: "r".into(),
                at: 0,
                project_root: None,
                envelope: None,
                workspace_evidence: None,
                telecom_provenance:
                    crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
            },
        )];
        let budget = ViewBudget {
            available: 6,
            pinned: BTreeSet::new(),
            live_events: &live,
            cost: &|rows| rows.len() as u64,
        };
        assert_eq!(super::super::event_snap::snap_out_of_open_run(&live, 1), 0);
        assert_eq!(project(&raw, &[], &budget).unwrap().eligible, [(3, 4)]);
        assert!(matches!(
            project(&raw, &[fold(&raw, "latest", (5, 6), &[])], &budget),
            Err(ViewError::InvalidFold)
        ));
        let prior = fold(&raw, "closed", (3, 4), &[]);
        assert_eq!(
            project(&raw, std::slice::from_ref(&prior), &budget)
                .unwrap()
                .visible_ids,
            [2, 5, 6, 7]
        );
        if let SessionEvent::ToolResult { output, .. } = &mut raw.raw.events[2].event {
            output.value = serde_json::json!("replacement");
        }
        assert!(matches!(
            project(&raw, &[prior], &budget),
            Err(ViewError::InvalidFold)
        ));
    }

    #[test]
    fn view_projection_boundaries_latest_pages_and_pin_propagates() {
        let raw = snapshot([vec![user(1)], pair(2).to_vec()].concat());
        let mut budget = ViewBudget {
            available: 2,
            pinned: BTreeSet::new(),
            live_events: &[],
            cost: &|rows| rows.len() as u64,
        };
        let view = project(&raw, &[], &budget).unwrap();
        assert_eq!(view.visible_ids, [1]);
        assert_eq!(view.omitted, [(2, 3)]);
        assert!(view.eligible.is_empty());
        budget.pinned.insert(3);
        assert!(matches!(
            project(&raw, &[], &budget),
            Err(ViewError::RequiredOverCapacity {
                required: 3,
                available: 2
            })
        ));
        budget.pinned.clear();
        let mut gap = raw;
        gap.raw.gaps.push((3, 3));
        assert!(matches!(
            project(&gap, &[], &budget),
            Err(ViewError::RequiredOverCapacity {
                required: 3,
                available: 2
            })
        ));
    }
    #[test]
    fn view_projection_boundaries_legacy_and_duplicate_receipts() {
        let [_, result] = pair(2);
        let mut duplicate = result.clone();
        duplicate.seq = 4;
        let request = row(
            2,
            SessionEvent::ToolCallRequested {
                turn_id: uuid::Uuid::from_u128(2),
                call_id: "c".into(),
                name: "read".into(),
                input: serde_json::json!({}),
                identity: None,
                at: 0,
            },
        );
        let raw = snapshot(vec![user(1), request, result, duplicate, user(5)]);
        let budget = ViewBudget {
            available: 5,
            pinned: BTreeSet::new(),
            live_events: &[],
            cost: &|rows| rows.len() as u64,
        };
        let view = project(&raw, &[], &budget).unwrap();
        assert_eq!(view.eligible, [(2, 4)]);
        let messages = crate::harness::agent::prompt::build_prompt(&view.rows, 0);
        assert_eq!(messages.len(), 4);
        assert!(messages
            .iter()
            .all(|m| matches!(m, crate::providers::message::UnifiedMessage::User { .. })));
    }
    #[test]
    fn view_projection_boundaries_multicall_steering_is_indivisible() {
        let [mut assistant, first] = pair(2);
        if let SessionEvent::AssistantMessage { content, .. } = &mut assistant.event {
            content.blocks.push(
                serde_json::json!({"type":"tool_use","name":"read","id":"second","input":{}}),
            );
        }
        let mut second = first.clone();
        if let SessionEvent::ToolResult { call_id, .. } = &mut second.event {
            *call_id = "second".into();
        }
        let mut first = first;
        first.seq = 5;
        let raw = snapshot(vec![user(1), assistant, second, user(4), first, user(6)]);
        let mut budget = ViewBudget {
            available: 6,
            pinned: BTreeSet::new(),
            live_events: &[],
            cost: &|rows| rows.len() as u64,
        };
        assert_eq!(project(&raw, &[], &budget).unwrap().eligible, [(2, 5)]);
        budget.pinned.insert(4);
        assert!(project(&raw, &[], &budget).unwrap().eligible.is_empty());
    }

    fn answer(seq: u64) -> SessionEventRecord {
        let [mut row, _] = pair(seq);
        if let SessionEvent::AssistantMessage { content: c, .. } = &mut row.event {
            *c = content("answer");
        }
        row
    }
    #[test]
    fn view_projection_boundaries_gaps_split_paging_cost() {
        let mut raw = snapshot(vec![user(1), answer(2), answer(4), user(5)]);
        raw.raw.gaps.push((3, 3));
        let mut budget = ViewBudget {
            available: 3,
            pinned: BTreeSet::new(),
            live_events: &[],
            cost: &|rows| match &rows[0].event {
                SessionEvent::AssistantMessage { content, .. } if content.text == "answer" => 4,
                _ => 1,
            },
        };
        assert!(matches!(
            project(&raw, &[], &budget),
            Err(ViewError::RequiredOverCapacity {
                required: 4,
                available: 3
            })
        ));
        budget.available = 4;
        let view = project(&raw, &[], &budget).unwrap();
        assert_eq!(view.omitted, [(2, 2), (4, 4)]);
        assert_eq!(view.usage, 4);
        assert_eq!(view.gaps, [(3, 3)]);
        assert_eq!(view.rows.len(), 4);
    }
    #[test]
    fn view_projection_boundaries_children_never_reach_prompt_or_pages() {
        use crate::{
            harness::agent::prompt::build_prompt, session::tool_execution::ToolExecutionKey,
        };
        for inside in [false, true] {
            for error in [false, true] {
                let [assistant, mut reply] = pair(2);
                reply.seq = 8;
                let turn_id = uuid::Uuid::from_u128(2);
                let key = |id: &str| ToolExecutionKey {
                    turn_id,
                    call_id: id.into(),
                };
                let tracked = row(
                    3,
                    SessionEvent::ToolExecutionTracked {
                        key: key("nested"),
                        parent: Some(key("c")),
                        operation_owner_user_id: None,
                        at: 0,
                    },
                );
                let mut events = vec![user(1)];
                if inside {
                    events.push(assistant);
                } else {
                    events.push(answer(2));
                }
                events.push(row(
                    4,
                    SessionEvent::ToolCallRequested {
                        turn_id,
                        call_id: "nested".into(),
                        name: "read".into(),
                        input: serde_json::json!("SECRET"),
                        identity: None,
                        at: 0,
                    },
                ));
                events.push(row(
                    5,
                    SessionEvent::ToolCallDenied {
                        turn_id,
                        call_id: "nested".into(),
                        reason: "SECRET".into(),
                        at: 0,
                    },
                ));
                events.push(row(
                    6,
                    if error {
                        SessionEvent::ToolError {
                            turn_id,
                            call_id: "nested".into(),
                            error: "SECRET".into(),
                            delivery_unavailable: false,
                            at: 0,
                        }
                    } else {
                        SessionEvent::ToolResult {
                            turn_id,
                            call_id: "nested".into(),
                            output: ToolOutput {
                                value: serde_json::json!("SECRET"),
                                metadata: Default::default(),
                            },
                            at: 0,
                        }
                    },
                ));
                if error && !inside {
                    let error_row = events.last().unwrap().clone();
                    let error_only = snapshot(vec![user(1), error_row.clone()]);
                    let log = [user(1), tracked.clone(), error_row];
                    let budget = ViewBudget {
                        available: 1,
                        pinned: BTreeSet::new(),
                        live_events: &log,
                        cost: &|rows| rows.len() as u64,
                    };
                    let projected = project(&error_only, &[], &budget).unwrap();
                    assert_eq!(projected.visible_ids, [1]);
                    assert!(projected.omitted.is_empty() && projected.eligible.is_empty());
                    assert_eq!(
                        format!("{:?}", build_prompt(&projected.rows, 0)),
                        format!("{:?}", build_prompt(&log, 0))
                    );
                }
                if inside {
                    events.push(reply);
                } else {
                    events.push(answer(8));
                }
                events.push(user(9));
                let mut live = events.clone();
                live.insert(2, tracked);
                let mut raw = snapshot(events);
                if inside && !error {
                    raw.raw.gaps.push((6, 6));
                }
                let mut budget = ViewBudget {
                    available: 20,
                    pinned: BTreeSet::new(),
                    live_events: &live,
                    cost: &|rows| {
                        assert!(!format!("{rows:?}").contains("SECRET"));
                        match &rows[0].event {
                            SessionEvent::AssistantMessage { content, .. }
                                if !content.text.starts_with("[History omitted") =>
                            {
                                4
                            }
                            _ => 1,
                        }
                    },
                };
                let view = project(&raw, &[], &budget).unwrap();
                assert_eq!(view.visible_ids, [1, 2, 8, 9]);
                let rendered = format!("{:?}", build_prompt(&view.rows, 0));
                assert_eq!(rendered, format!("{:?}", build_prompt(&live, 0)));
                assert!(!rendered.contains("SECRET"));
                assert!(view.eligible.iter().all(|&(a, b)| b < 4 || a > 6));
                if raw.raw.gaps.is_empty() {
                    assert!(matches!(
                        project(&raw, &[fold(&raw, "cross", (2, 8), &[])], &budget),
                        Err(ViewError::InvalidFold)
                    ));
                }
                budget.available = 4;
                let paged = project(&raw, &[], &budget).unwrap();
                assert_eq!(paged.omitted, [(2, 2), (8, 8)]);
                assert_eq!(paged.usage, 4);
                assert_eq!(paged.visible_ids, [1, 9]);
                assert!(!format!("{:?}", build_prompt(&paged.rows, 0)).contains("SECRET"));
                budget.available = 3;
                assert!(matches!(
                    project(&raw, &[], &budget),
                    Err(ViewError::RequiredOverCapacity {
                        required: 4,
                        available: 3
                    })
                ));
            }
        }
    }
}
