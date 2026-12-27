//! Incremental, non-authorizing projections from the original journals.
use super::{Position, ScopeKey, Source};
use crate::session::{
    events::{RunOutcome, SessionEvent, ToolResultSource},
    SessionError, ToolExecutionSettlement,
};
use async_trait::async_trait;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryRecord {
    pub scope: ScopeKey,
    pub at: Position,
    pub version: u16,
    pub native_id: String,
    pub dependencies: Vec<String>,
    pub payload: PublicFact,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublicFact {
    Message {
        turn: Uuid,
        role: String,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
    },
    Run {
        run: String,
        outcome: Option<RunOutcome>,
    },
    Turn {
        turn: Uuid,
        run: Option<String>,
    },
    Fork {
        parent: String,
    },
    Summary {
        from: u64,
        to: u64,
        reference: String,
        fold: Option<String>,
    },
    ViewFold {
        reference: String,
    },
    Tool {
        turn: Uuid,
        call: String,
        stage: String,
        parent: Option<String>,
        attempt: Option<Uuid>,
        settlement: Option<ToolExecutionSettlement>,
        artifacts: Vec<ArtifactRef>,
    },
    Child {
        turn: Uuid,
        child: String,
        returned: bool,
    },
    Receipt {
        request: String,
        stage: String,
    },
    Boundary {
        event: String,
    },
    Retired,
    Task {
        revision: u64,
        status: String,
        owner: Option<String>,
        run: Option<String>,
        step: Option<String>,
        deleted: bool,
    },
    Dependency {
        revision: u64,
        parent: String,
        deleted: bool,
    },
    Artifacts {
        revision: u64,
        references: Vec<String>,
        deleted: bool,
    },
    TaskRun {
        revision: u64,
        run: String,
        status: String,
        deleted: bool,
    },
    Comment {
        revision: u64,
        comment: String,
        deleted: bool,
    },
    Pause {
        revision: u64,
        run: String,
        deleted: bool,
    },
    Queue {
        phase: String,
        reason: Option<crate::gateway::busy_queue::durable::SettleReason>,
        attachments: Vec<String>,
    },
    ChildRun {
        phase: crate::agents::background_persistence::RunPhase,
        agent: String,
    },
    Process {
        phase: crate::builtin_tools::process_journal::JobPhase,
        exit_code: Option<i32>,
    },
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRef {
    pub call: String,
    pub digest: String,
    pub bytes: u64,
}

#[async_trait]
pub trait RecoverySource: Send + Sync {
    /// `limit` counts whole source transactions, never individual records.
    async fn read_page(
        &self,
        scope: &ScopeKey,
        after: Position,
        limit: u32,
    ) -> Result<Vec<RecoveryRecord>, SessionError>;
}

// Keep generation zero byte-compatible with legacy source keys. Every subsequent
// generation has a distinct native sequence and cannot inherit a retired row.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SourceScope {
    #[serde(flatten)]
    pub scope: ScopeKey,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub visibility: u64,
}
fn is_zero(value: &u64) -> bool {
    *value == 0
}

pub(crate) fn source_key(scope: &ScopeKey, visibility: u64) -> serde_json::Result<String> {
    serde_json::to_string(&SourceScope {
        scope: scope.clone(),
        visibility,
    })
}

pub(in crate::session) fn current_visibility(
    db: &Connection,
    cursor: i64,
) -> Result<u64, SessionError> {
    db.query_row("SELECT visibility FROM session_continuity_batches WHERE scope_cursor=?1 ORDER BY commit_id DESC LIMIT 1",[cursor],|r|r.get(0)).map_err(storage)
}

tokio::task_local! {
    static WRITE_SCOPE: Option<SourceScope>;
    static SOURCE_DATABASE: Option<(PathBuf, std::cell::Cell<u8>)>;
}

pub(in crate::session) async fn in_scope<F: std::future::Future>(
    scope: SourceScope,
    source: Option<(PathBuf, u8)>,
    write: F,
) -> F::Output {
    SOURCE_DATABASE
        .scope(
            source.map(|(path, mask)| (path, std::cell::Cell::new(mask))),
            WRITE_SCOPE.scope(Some(scope), write),
        )
        .await
}

/// Capture before spawning. The actual writer is polled inside the verified
/// scope in the child task. A stale stamp cannot attach to a reused key.
pub fn carry_scope<F: std::future::Future>(
    future: F,
) -> impl std::future::Future<Output = F::Output> {
    let scope = WRITE_SCOPE.try_with(Clone::clone).ok().flatten();
    async move { run_scoped(scope, future).await }
}

async fn run_scoped<F: std::future::Future>(scope: Option<SourceScope>, future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    if let Some(scope) = scope {
        if let Some(store) = crate::session::store::global_session_event_store() {
            if let Some(db) = store.recovery_store() {
                if let Ok(value) = db
                    .with_source_scope(&scope.scope, Some(scope.visibility), future.as_mut())
                    .await
                {
                    return value;
                }
                tracing::warn!("recovery stamp expired before source write");
            }
        }
    }
    // A nested run without a valid stamp must not inherit the parent stamp.
    WRITE_SCOPE.scope(None, future).await
}

pub async fn with_run<F: std::future::Future>(
    id: &crate::session::SessionId,
    seq: Option<crate::session::EventSeq>,
    run: Option<&str>,
    future: F,
) -> F::Output {
    let scope = match (crate::session::store::global_session_event_store(), run) {
        (Some(store), Some(run)) => match store.recovery_store() {
            Some(db) => db.scope_for_run(id, seq, run).await,
            None => None,
        },
        _ => None,
    };
    run_scoped(scope, future).await
}

pub(crate) fn bound_scope(session: &str) -> Option<SourceScope> {
    WRITE_SCOPE
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .filter(|s| s.scope.session.to_key_string() == session)
}

/// Record first use before taking the native writer lock. A crash after this
/// commit can leave an unproven source, never a false claim of non-use.
pub(crate) fn mark_source(session: &str, source: Source) -> Result<(), SessionError> {
    let Some(scope) = bound_scope(session) else {
        return Ok(());
    };
    let bit = source.bit();
    // The bits only grow within an incarnation. Reuse positive evidence
    // captured under the original store lock without reopening its writer.
    let Some(path) = SOURCE_DATABASE.with(|db| {
        db.as_ref()
            .and_then(|(path, mask)| (mask.get() & bit == 0).then(|| path.clone()))
    }) else {
        return Ok(());
    };
    let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(storage)?;
    #[cfg(unix)]
    super::catchup::install_writer(&db).map_err(storage)?;
    db.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;")
        .map_err(storage)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(storage)?;
    let cursor = verify_scope(&tx, &scope.scope)?;
    if current_visibility(&tx, cursor)? != scope.visibility {
        return Err(invalid());
    }
    // Older incarnations with unknown usage stay unknown. A repeated mark
    // changes no row and causes no additional durable write.
    tx.execute(
        "UPDATE session_continuity_scopes SET source_mask=source_mask | ?1
        WHERE cursor=?2 AND (source_mask & ?1)=0",
        params![bit, cursor],
    )
    .map_err(storage)?;
    tx.commit().map_err(storage)?;
    SOURCE_DATABASE.with(|db| {
        if let Some((_, mask)) = db {
            mask.set(mask.get() | bit)
        }
    });
    Ok(())
}

pub(crate) fn storage(error: impl std::fmt::Display) -> SessionError {
    SessionError::Storage(error.to_string())
}
pub(crate) fn invalid() -> SessionError {
    storage("invalid recovery scope, position, batch or reference")
}

pub(crate) fn check_start(source: Source, after: Position, limit: u32) -> Result<(), SessionError> {
    if limit == 0
        || after.source != source
        || after.commit > i64::MAX as u64
        || (source == Source::Session && after.commit == 0 && after.visibility != 0)
    {
        return Err(invalid());
    }
    Ok(())
}

impl RecoveryRecord {
    pub(crate) fn new(
        scope: &ScopeKey,
        at: Position,
        native_id: String,
        payload: PublicFact,
    ) -> Result<Self, SessionError> {
        use PublicFact::*;
        let mut dependencies = Vec::new();
        let source = match &payload {
            Fork { parent } => {
                dependencies.push(parent.clone());
                Source::Session
            }
            Summary {
                from,
                to,
                reference,
                ..
            } => {
                if *from == 0
                    || from > to
                    || *to >= native_id.parse::<u64>().map_err(|_| invalid())?
                {
                    return Err(invalid());
                }
                dependencies.push(reference.clone());
                Source::Session
            }
            ViewFold { reference } => {
                dependencies.push(reference.clone());
                Source::Session
            }
            Child { child, .. } => {
                dependencies.push(child.clone());
                Source::Session
            }
            Turn { run, .. } => {
                dependencies.extend(run.iter().cloned());
                Source::Session
            }
            Tool {
                call,
                parent,
                artifacts,
                ..
            } => {
                if call.trim().is_empty() {
                    return Err(invalid());
                }
                dependencies.extend(parent.iter().cloned());
                for reference in artifacts {
                    if reference.call.trim().is_empty() || reference.digest.trim().is_empty() {
                        return Err(invalid());
                    }
                    dependencies.push(reference.digest.clone());
                }
                Source::Session
            }
            Run { run, .. } | Receipt { request: run, .. } => {
                if run.trim().is_empty() {
                    return Err(invalid());
                }
                Source::Session
            }
            Message { attachments, .. } => {
                dependencies.extend(attachments.iter().cloned());
                Source::Session
            }
            Boundary { .. } | Retired => Source::Session,
            Task { run, step, .. } => {
                dependencies.extend(run.iter().chain(step).cloned());
                Source::Task
            }
            Dependency { parent, .. } => {
                if parent == &native_id {
                    return Err(invalid());
                }
                dependencies.push(parent.clone());
                Source::Task
            }
            // Missing artifact slots are not evidence of a dependency.
            Artifacts { .. } => Source::Task,
            TaskRun { run, .. } | Pause { run, .. } => {
                dependencies.push(run.clone());
                Source::Task
            }
            Comment { comment, .. } => {
                dependencies.push(comment.clone());
                Source::Task
            }
            Queue { attachments, .. } => {
                dependencies.extend(attachments.iter().cloned());
                Source::Queue
            }
            ChildRun { .. } => Source::Child,
            Process { .. } => Source::Process,
            Removed if matches!(at.source, Source::Queue | Source::Child | Source::Process) => {
                at.source
            }
            Removed => return Err(invalid()),
        };
        if at.source != source
            || native_id.trim().is_empty()
            || dependencies.iter().any(|id| {
                id.trim().is_empty() || id.contains(['\n', '\r', '\0']) || id.contains("://")
            })
        {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        dependencies.retain(|id| seen.insert(id.clone()));
        Ok(Self {
            scope: scope.clone(),
            at,
            version: 1,
            native_id,
            dependencies,
            payload,
        })
    }
}

// Match Markdown's explicit attachment markers first, then legacy images.
// Only the address of the decoded content is public, never the block itself.
fn attachment_addresses(blocks: &[serde_json::Value]) -> Vec<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    let mut addresses = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for path in ["/Json/value/aleph_attachment", "/Image"] {
        for block in blocks.iter().filter_map(|block| block.pointer(path)) {
            let (Some(data), Some(_)) = (block["data"].as_str(), block["mime_type"].as_str())
            else {
                continue;
            };
            if let Ok(bytes) = STANDARD.decode(data) {
                let hash = Sha256::digest(bytes);
                if seen.insert(hash) {
                    addresses.push(hex::encode(hash));
                }
            }
        }
        if !addresses.is_empty() {
            break;
        }
    }
    addresses
}

// Summaries may embed request logs or even JSON inside a JSON string. Decode
// escaped strings before matching headers, preserving unaffected bytes.
pub(super) fn mask_message(text: &str) -> Cow<'_, str> {
    fn mask_text(text: &str, depth: usize) -> Cow<'_, str> {
        let masker = crate::exec::masker::SecretMasker::new();
        if !text.contains('\\') || !text.contains('"') {
            return masker.mask_cow(text);
        }
        if depth >= 16 {
            return Cow::Owned("***REDACTED***".into());
        }
        // Prose may contain unmatched quotes (e.g. a 13" display). Treat each
        // unescaped quote as a possible JSON string start, including a quote
        // that just closed a candidate. A stray quote cannot shift later fields.
        let mut opening = None;
        let mut escaped = false;
        let mut edited = String::new();
        let mut start = 0;
        for (end, byte) in text.bytes().enumerate() {
            if byte == b'\\' {
                escaped = !escaped;
                continue;
            }
            let delimiter = byte == b'"' && !escaped;
            escaped = false;
            if !delimiter {
                continue;
            }
            let Some(begin) = opening.replace(end) else {
                continue;
            };
            let token = &text[begin..=end];
            if !token.contains('\\') {
                continue;
            }
            let Ok(decoded) = serde_json::from_str::<String>(token) else {
                continue;
            };
            let masked = mask_text(&decoded, depth + 1);
            if masked != decoded {
                let encoded = serde_json::to_string(masked.as_ref()).expect("JSON string");
                edited.push_str(&text[start..=begin]);
                edited.push_str(&encoded[1..encoded.len() - 1]);
                start = end;
            }
        }
        if start == 0 {
            return masker.mask_cow(text);
        }
        edited.push_str(&text[start..]);
        Cow::Owned(masker.mask(&edited))
    }
    mask_text(text, 0)
}

pub(in crate::session) fn project(event: SessionEvent) -> PublicFact {
    use SessionEvent::*;
    let boundary = |name: &str| PublicFact::Boundary {
        event: name.to_owned(),
    };
    let message = |turn, role: &str, text: &str, attachments| PublicFact::Message {
        turn,
        role: role.to_owned(),
        text: mask_message(text).into_owned(),
        attachments,
    };
    let tool = |turn, call, stage: &str, parent, attempt, settlement, artifacts| PublicFact::Tool {
        turn,
        call,
        stage: stage.to_owned(),
        parent,
        attempt,
        settlement,
        artifacts,
    };
    let receipt = |request, stage: &str| PublicFact::Receipt {
        request,
        stage: stage.to_owned(),
    };
    match event {
        UserMessage {
            turn_id,
            content,
            synthetic: false,
            ..
        } => message(
            turn_id,
            "user",
            &content.text,
            attachment_addresses(&content.blocks),
        ),
        UserMessage {
            synthetic: true, ..
        } => boundary("synthetic"),
        AssistantMessage {
            turn_id, content, ..
        } => message(turn_id, "assistant", &content.text, Vec::new()),
        SystemMessage {
            turn_id, content, ..
        } if crate::context::compact::is_summary_text(&content) => {
            message(turn_id, "summary", &content, Vec::new())
        }
        ScratchpadReconcile { .. } => boundary("scratchpad_reconcile"),
        SystemMessage { .. } => boundary("system"),
        SessionWoken { .. } => boundary("wake"),
        RunStarted { run_id, .. } => PublicFact::Run {
            run: run_id,
            outcome: None,
        },
        RunFinished {
            run_id, outcome, ..
        } => PublicFact::Run {
            run: run_id,
            outcome: Some(outcome),
        },
        RunModelBound { .. } => boundary("run_model_bound"),
        ResumeAttempted { .. } => boundary("resume"),
        SeedProvenance {
            turn_id,
            source_run_id,
            ..
        } => PublicFact::Turn {
            turn: turn_id,
            run: source_run_id,
        },
        TurnStarted { turn_id, .. } => PublicFact::Turn {
            turn: turn_id,
            run: None,
        },
        AssistantRunMeta {
            turn_id, run_id, ..
        } => PublicFact::Turn {
            turn: turn_id,
            run: Some(run_id),
        },
        SessionForked {
            parent_session_id, ..
        } => PublicFact::Fork {
            parent: parent_session_id,
        },
        CompactionPerformed {
            from_seq,
            to_seq,
            summary_ref,
            ..
        } => PublicFact::Summary {
            from: from_seq,
            to: to_seq,
            reference: summary_ref,
            fold: None,
        },
        FoldRecorded {
            from_seq,
            to_seq,
            summary_ref,
            fold_id,
            ..
        } => PublicFact::Summary {
            from: from_seq,
            to: to_seq,
            reference: summary_ref,
            fold: Some(fold_id),
        },
        ViewFoldsCommitted { reference } => PublicFact::ViewFold { reference },
        ToolCallRequested {
            turn_id, call_id, ..
        } => tool(turn_id, call_id, "requested", None, None, None, vec![]),
        ToolExecutionTracked { key, parent, .. } => tool(
            key.turn_id,
            key.call_id,
            "tracked",
            parent.map(|p| format!("{}:{}", p.turn_id, p.call_id)),
            None,
            None,
            vec![],
        ),
        ToolExecutionAdmitted { key, attempt, .. } => tool(
            key.turn_id,
            key.call_id,
            "admitted",
            None,
            Some(attempt.attempt_id),
            None,
            vec![],
        ),
        ToolExecutionSettled {
            key,
            attempt_id,
            settlement,
            ..
        } => tool(
            key.turn_id,
            key.call_id,
            "settled",
            None,
            Some(attempt_id),
            Some(settlement),
            vec![],
        ),
        ToolCallEffectiveInput {
            turn_id, call_id, ..
        } => tool(turn_id, call_id, "input_recorded", None, None, None, vec![]),
        ToolCallApproved {
            turn_id, call_id, ..
        } => tool(turn_id, call_id, "approved", None, None, None, vec![]),
        ToolCallDenied {
            turn_id, call_id, ..
        } => tool(turn_id, call_id, "denied", None, None, None, vec![]),
        ToolCallParked {
            turn_id, call_id, ..
        } => tool(turn_id, call_id, "parked", None, None, None, vec![]),
        ToolResult {
            turn_id,
            call_id,
            output,
            ..
        } => {
            let mut refs = output.metadata.linked_sources;
            if let Some(ToolResultSource::Archived(raw)) = output.metadata.source {
                refs.push(raw);
            }
            let artifacts = refs
                .into_iter()
                .map(|r| ArtifactRef {
                    call: r.call_id,
                    digest: r.digest,
                    bytes: r.bytes,
                })
                .collect();
            tool(turn_id, call_id, "result", None, None, None, artifacts)
        }
        ToolError {
            turn_id, call_id, ..
        } => tool(turn_id, call_id, "error", None, None, None, vec![]),
        SubagentSpawned {
            turn_id, child_id, ..
        } => PublicFact::Child {
            turn: turn_id,
            child: child_id.to_key_string(),
            returned: false,
        },
        SubagentReturned {
            turn_id, child_id, ..
        } => PublicFact::Child {
            turn: turn_id,
            child: child_id.to_key_string(),
            returned: true,
        },
        Error { .. } => boundary("error"),
        EffectClaimPrepared { request_id, .. } => receipt(request_id, "prepared"),
        EffectClaimClaimed { request_id, .. } => receipt(request_id, "claimed"),
        EffectClaimInvoking { request_id, .. } => receipt(request_id, "invoking"),
        EffectClaimTerminal { request_id, .. } => receipt(request_id, "terminal"),
        ApprovalMemo { request_id, .. } => receipt(request_id, "approval"),
        HookMemo { request_id, .. } => receipt(request_id, "hook"),
    }
}

pub(in crate::session) fn verify_scope(
    conn: &Connection,
    scope: &ScopeKey,
) -> Result<i64, SessionError> {
    let raw = serde_json::to_string(&scope.session)?;
    let (row, attr) = super::binding(conn, &raw)
        .map_err(storage)?
        .ok_or_else(invalid)?;
    if attr.owner_user_id != scope.owner || attr.scope.render() != scope.workspace {
        return Err(invalid());
    }
    conn.query_row("SELECT c.cursor FROM session_continuity_scopes c JOIN session_continuity_instance i ON i.singleton=1
        WHERE c.session_id=?1 AND c.session_row=?2 AND c.owner=?3 AND c.workspace=?4 AND c.incarnation=?5 AND i.instance=?6
          AND EXISTS (SELECT 1 FROM session_continuity_batches b WHERE b.scope_cursor=c.cursor)",
        params![raw,row,scope.owner,scope.workspace,scope.incarnation.to_string(),scope.instance.to_string()],|r|r.get(0)).map_err(storage)
}

pub(in crate::session) fn session_page(
    conn: &Connection,
    scope: &ScopeKey,
    after: Position,
    limit: u32,
) -> Result<Vec<RecoveryRecord>, SessionError> {
    check_start(Source::Session, after, limit)?;
    let cursor = verify_scope(conn, scope)?;
    let raw = serde_json::to_string(&scope.session)?;
    let visible: u64 = conn.query_row(
        "SELECT COALESCE((SELECT generation FROM session_retire_generations WHERE session_id=?1),0)",
        [&raw], |r|r.get(0),
    ).map_err(storage)?;
    let head: u64 = conn
        .query_row(
            "SELECT visibility FROM session_continuity_batches
         WHERE scope_cursor=?1 ORDER BY commit_id DESC LIMIT 1",
            [cursor],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let valid_cursor = after.commit == 0
        || conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_continuity_batches
         WHERE scope_cursor=?1 AND commit_id=?2 AND visibility=?3)",
                params![cursor, after.commit, after.visibility],
                |r| r.get::<_, bool>(0),
            )
            .map_err(storage)?;
    if head != visible || !valid_cursor {
        return Err(invalid());
    }
    use crate::session::store::{decode_row, DecodedRow};
    let mut page = Vec::new();
    visit_batches(conn, cursor, &raw, after, limit, visible, |at, record| {
        match record {
            None => page.push(RecoveryRecord::new(
                scope,
                at,
                format!("retire:{}", at.commit),
                PublicFact::Retired,
            )?),
            Some((seq, row)) => {
                let payload = match row.get::<_, Option<String>>(2).map_err(storage)? {
                    None => PublicFact::Retired,
                    Some(data) => match decode_row(seq, row.get(1).map_err(storage)?, &data) {
                        DecodedRow::Event(record) => project(record.event),
                        DecodedRow::Skipped { .. } => PublicFact::Boundary {
                            event: "skipped".to_owned(),
                        },
                        DecodedRow::Undecodable(error) => {
                            return Err(SessionError::UndecodableRecord(error))
                        }
                    },
                };
                page.push(RecoveryRecord::new(scope, at, seq.to_string(), payload)?);
            }
        }
        Ok(())
    })?;
    Ok(page)
}

/// Validate native positions before reduction. Retired rows still occupy
/// their committed sequence. Their payload is never replayed.
pub(in crate::session) fn history_complete(
    conn: &Connection,
    raw: &str,
    head: u64,
    visible: u64,
) -> Result<bool, SessionError> {
    let cursor: Option<i64> = conn
        .query_row(
            "SELECT cursor FROM session_continuity_scopes WHERE session_id=?1",
            [raw],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    let Some(cursor) = cursor else {
        return Ok(head == 0);
    };
    let start = Position {
        source: Source::Session,
        commit: 0,
        visibility: 0,
    };
    let mut last = start;
    let end = visit_batches(conn, cursor, raw, start, u32::MAX, visible, |at, _| {
        last = at;
        Ok(())
    })?;
    Ok(end == head && last.visibility == visible)
}

fn visit_batches(
    conn: &Connection,
    cursor: i64,
    raw: &str,
    after: Position,
    limit: u32,
    visible: u64,
    mut visit: impl FnMut(Position, Option<(u64, &rusqlite::Row<'_>)>) -> Result<(), SessionError>,
) -> Result<u64, SessionError> {
    let mut previous:u64=conn.query_row("SELECT COALESCE((SELECT last_seq FROM session_continuity_batches
        WHERE scope_cursor=?1 AND commit_id<=?2 AND last_seq IS NOT NULL ORDER BY commit_id DESC LIMIT 1),
        (SELECT through_seq FROM session_raw_resets WHERE session_id=?3),0)",params![cursor,after.commit,raw],|r|r.get(0)).map_err(storage)?;
    let mut batches = conn
        .prepare(
            "SELECT commit_id,first_seq,last_seq,visibility FROM session_continuity_batches
        WHERE scope_cursor=?1 AND commit_id>?2 ORDER BY commit_id LIMIT ?3",
        )
        .map_err(storage)?;
    let mut events=conn.prepare("SELECT seq,created_at,CASE WHEN retired_at IS NULL THEN payload_json END FROM session_events
        WHERE session_id=?1 AND seq BETWEEN ?2 AND ?3 ORDER BY seq").map_err(storage)?;
    let mut rows = batches
        .query(params![cursor, after.commit, limit])
        .map_err(storage)?;
    let mut position = after;
    while let Some(batch) = rows.next().map_err(storage)? {
        let at = Position {
            source: Source::Session,
            commit: batch.get(0).map_err(storage)?,
            visibility: batch.get(3).map_err(storage)?,
        };
        if at.commit <= position.commit
            || at.visibility < position.visibility
            || at.visibility > visible
        {
            return Err(invalid());
        }
        let first: Option<u64> = batch.get(1).map_err(storage)?;
        let last: Option<u64> = batch.get(2).map_err(storage)?;
        match (first, last) {
            (None, None) => visit(at, None)?,
            (Some(first), Some(last))
                if previous.checked_add(1) == Some(first) && first <= last =>
            {
                let mut records = events.query(params![raw, first, last]).map_err(storage)?;
                while let Some(row) = records.next().map_err(storage)? {
                    let seq: u64 = row.get(0).map_err(storage)?;
                    if previous.checked_add(1) != Some(seq) {
                        return Err(invalid());
                    }
                    visit(at, Some((seq, row)))?;
                    previous = seq;
                }
                if previous != last {
                    return Err(invalid());
                }
            }
            _ => return Err(invalid()),
        }
        position = at;
    }
    Ok(previous)
}

/// The source journal stores a bounded intent before the native state rename.
/// The token inside state.json is the commit point. The next operation resolves
/// at most one intent, including after a crash on either side of the rename.
#[derive(Debug)]
pub struct FileRecoverySource {
    root: PathBuf,
    source: Source,
}

pub(super) const FILE_LOG: &str = ".continuity.sqlite";
pub(super) const TOKEN: &str = "continuity_write_id";

impl FileRecoverySource {
    pub fn new(root: PathBuf, source: Source) -> Result<Self, SessionError> {
        if !matches!(source, Source::Queue | Source::Child | Source::Process) {
            return Err(invalid());
        }
        Ok(Self { root, source })
    }
}

fn file_log(root: &Path) -> io::Result<Connection> {
    let path = root.join(FILE_LOG);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&path)?;
    let conn = Connection::open(path).map_err(io::Error::other)?;
    conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;
        CREATE TABLE IF NOT EXISTS changes (
            scope TEXT NOT NULL, source TEXT NOT NULL, commit_id INTEGER NOT NULL, version INTEGER NOT NULL,
            native_id TEXT NOT NULL, entry TEXT NOT NULL, token TEXT NOT NULL UNIQUE,
            previous TEXT, payload TEXT NOT NULL, pending INTEGER NOT NULL, removed INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(scope,source,commit_id)
        );
        CREATE UNIQUE INDEX IF NOT EXISTS one_intent ON changes(pending) WHERE pending=1;")
        .map_err(io::Error::other)?;
    let pending = conn
        .query_row(
            "SELECT token,entry,previous,removed FROM changes WHERE pending=1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            },
        )
        .optional()
        .map_err(io::Error::other)?;
    if let Some((token, entry, previous, removed)) = pending {
        if Path::new(&entry).file_name().and_then(|s| s.to_str()) != Some(&entry) {
            return Err(io::Error::other("invalid journal entry"));
        }
        let dir = root.join(entry);
        let current = state_token(&dir)?;
        let sql = if (!removed && current.as_deref() == Some(&token))
            || (removed && !dir.join("state.json").try_exists()?)
        {
            if !removed {
                crate::utils::atomic_io::sync_directory(&dir)?;
            }
            crate::utils::atomic_io::sync_directory(root)?;
            "UPDATE changes SET pending=0 WHERE pending=1"
        } else if current == previous {
            "DELETE FROM changes WHERE pending=1"
        } else {
            return Err(io::Error::other("uncertain journal write"));
        };
        conn.execute(sql, []).map_err(io::Error::other)?;
    }
    Ok(conn)
}

fn state_token(dir: &Path) -> io::Result<Option<String>> {
    match std::fs::read(dir.join("state.json")) {
        Ok(bytes) => Ok(serde_json::from_slice::<serde_json::Value>(&bytes)?
            .get(TOKEN)
            .and_then(|t| t.as_str())
            .map(str::to_owned)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) struct FileChange<'a> {
    pub source: Source,
    pub native_id: &'a str,
    pub session: &'a str,
    pub creating: bool,
    pub payload: PublicFact,
}

impl FileChange<'_> {
    pub(crate) fn write(
        self,
        dir: &Path,
        bytes: &[u8],
        publish: impl FnOnce(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let root = dir
            .parent()
            .ok_or_else(|| io::Error::other("missing journal root"))?;
        let bound = bound_scope(self.session);
        if self.creating && bound.is_some() {
            mark_source(self.session, self.source).map_err(io::Error::other)?;
        }
        if bound.is_none() && !root.join(FILE_LOG).try_exists()? {
            return publish(bytes);
        }
        let entry = dir
            .file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(|| io::Error::other("invalid journal entry"))?;
        let source = serde_json::to_string(&self.source)?;
        crate::utils::atomic_io::with_file_lock(&root.join(".continuity.lock"), |_| {
            let previous = state_token(dir)?;
            let existing_unbound = previous.is_none() && dir.join("state.json").try_exists()?;
            // A legacy cancellation must remain durable even when another
            // entry's recovery intent is damaged. Never bind the old row.
            if !self.creating && existing_unbound {
                return publish(bytes);
            }
            // Resolve any pending removal before publishing into a reused
            // directory, even when this new writer has no binding.
            let conn = file_log(root)?;
            if previous.is_none() && (!self.creating || bound.is_none() || existing_unbound) {
                return publish(bytes);
            }
            let scope = if let Some(prior) = &previous {
                if self.creating {
                    return Err(io::Error::other("duplicate journal identity"));
                }
                let key: String = conn
                    .query_row(
                        "SELECT scope FROM changes WHERE token=?1 AND source=?2
                     AND entry=?3 AND native_id=?4 AND pending=0",
                        params![prior, source, entry, self.native_id],
                        |r| r.get(0),
                    )
                    .map_err(io::Error::other)?;
                let stamped: SourceScope = serde_json::from_str(&key)?;
                if stamped.scope.session.to_key_string() != self.session
                    || bound.as_ref().is_some_and(|b| b != &stamped)
                {
                    return Err(io::Error::other("journal binding changed"));
                }
                key
            } else {
                serde_json::to_string(&bound)?
            };
            let token = Uuid::new_v4().to_string();
            let mut state: serde_json::Value = serde_json::from_slice(bytes)?;
            state[TOKEN] = serde_json::Value::String(token.clone());
            let bytes = serde_json::to_vec_pretty(&state)?;
            conn.execute("INSERT INTO changes(scope,source,commit_id,version,native_id,entry,token,previous,payload,pending)
                SELECT ?1,?2,COALESCE(MAX(commit_id),0)+1,1,?3,?4,?5,?6,?7,1 FROM changes WHERE scope=?1 AND source=?2",
                params![scope,source,self.native_id,entry,token,previous,serde_json::to_string(&self.payload)?]).map_err(io::Error::other)?;
            crate::utils::atomic_io::sync_directory(root)?;
            publish(&bytes)?;
            #[cfg(unix)]
            if let Ok(stamp) = serde_json::from_str::<ScopeKey>(&scope) {
                super::catchup::notify(&stamp.session);
            }
            Ok(())
        })
    }
}

#[async_trait]
impl RecoverySource for FileRecoverySource {
    async fn read_page(
        &self,
        scope: &ScopeKey,
        after: Position,
        limit: u32,
    ) -> Result<Vec<RecoveryRecord>, SessionError> {
        check_start(self.source, after, limit)?;
        let root = self.root.clone();
        let scope = scope.clone();
        tokio::task::spawn_blocking(move || {
            if !root.join(FILE_LOG).try_exists().map_err(storage)? {
                return if after.commit==0 {Ok(Vec::new())} else {Err(invalid())};
            }
            let _lock=crate::utils::atomic_io::try_file_lock(&root.join(".continuity.lock")).map_err(storage)?;
            let conn=file_log(&root).map_err(storage)?;
            let source=serde_json::to_string(&after.source)?;
            let key=source_key(&scope, after.visibility)?;
            if after.commit>0 && !conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM changes WHERE scope=?1 AND source=?2
                 AND commit_id=?3 AND pending=0)",params![key,source,after.commit],|r|r.get::<_,bool>(0),
            ).map_err(storage)? { return Err(invalid()); }
            let mut stmt=conn.prepare(
                "SELECT commit_id,version,native_id,payload FROM changes
                 WHERE scope=?1 AND source=?2 AND commit_id>?3 AND pending=0 ORDER BY commit_id LIMIT ?4",
            ).map_err(storage)?;
            let mut rows=stmt.query(params![key,source,after.commit,limit]).map_err(storage)?;
            let mut page=Vec::new();
            while let Some(row)=rows.next().map_err(storage)? {
                let at=Position{commit:row.get(0).map_err(storage)?,..after};
                if at.commit!=after.commit+page.len() as u64+1 || row.get::<_,u16>(1).map_err(storage)?!=1 {return Err(invalid());}
                let payload:PublicFact=serde_json::from_str(&row.get::<_,String>(3).map_err(storage)?)?;
                page.push(RecoveryRecord::new(&scope,at,row.get(2).map_err(storage)?,payload)?);
            }
            Ok(page)
        }).await.map_err(storage)?
    }
}

/// Retention is a source mutation too. Serialize it with any unfinished rename
/// so an entry cannot disappear before the corresponding intent is resolved.
pub(crate) fn remove_journal_entry(dir: &Path) -> io::Result<()> {
    let root = dir
        .parent()
        .ok_or_else(|| io::Error::other("missing journal root"))?;
    if !root.join(FILE_LOG).try_exists()? {
        return std::fs::remove_dir_all(dir);
    }
    crate::utils::atomic_io::with_file_lock(&root.join(".continuity.lock"), |_| {
        let conn = file_log(root)?;
        if let Some(token) = state_token(dir)? {
            let entry = dir
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| io::Error::other("invalid journal entry"))?;
            let updated=conn.execute("INSERT INTO changes(scope,source,commit_id,version,native_id,entry,token,previous,payload,pending,removed)
                SELECT c.scope,c.source,(SELECT MAX(commit_id)+1 FROM changes WHERE scope=c.scope AND source=c.source),1,c.native_id,c.entry,?1,?2,?3,1,1
                FROM changes c WHERE c.token=?2 AND c.entry=?4 AND c.pending=0",params![Uuid::new_v4().to_string(),token,serde_json::to_string(&PublicFact::Removed)?,entry]).map_err(io::Error::other)?;
            if updated != 1 {
                return Err(io::Error::other("unknown journal entry"));
            }
        }
        std::fs::remove_dir_all(dir)?;
        crate::utils::atomic_io::sync_directory(root)
    })
}
