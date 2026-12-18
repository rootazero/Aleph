use std::path::Path;

use crate::gateway::session_store::{error::SessionStoreError, SessionStore};
use crate::memory::store::raw_memory::{RawMemory, RawMemorySource, SessionEndReason};
use crate::routing::session_key::SessionKey;
use crate::session::events::{EventSeq, SessionEvent, SessionEventRecord, WorkspaceEvidence};

fn session_end(session: &str, agent: &str) -> RawMemory {
    RawMemory::new(
        String::new(),
        RawMemorySource::SessionEnd {
            reason: SessionEndReason::Disconnect,
        },
    )
    .with_agent(agent)
    .with_session(session)
}

/// Only the existing transcript text is eligible. Check its projected identity
/// against the live event, never resolve archive references or fill missing rows.
pub(crate) async fn session_end_projection(
    key: &SessionKey,
    rows: impl IntoIterator<Item = (String, String, String)>,
    bracketed: bool,
    switched: bool,
) -> RawMemory {
    let service = crate::session::service::global_session_service();
    verified_tail(key, rows, bracketed, switched, service.as_deref()).await
}

async fn verified_tail(
    key: &SessionKey,
    rows: impl IntoIterator<Item = (String, String, String)>,
    bracketed: bool,
    switched: bool,
    service: Option<&dyn crate::session::service::SessionService>,
) -> RawMemory {
    let session = key.to_key_string();
    let mut raw = session_end(&session, key.agent_id());
    if switched {
        // The capture site rebuilds each partition from verified run evidence.
        return raw;
    }
    for (id, role, text) in rows {
        if !matches!(role.as_str(), "user" | "assistant") {
            continue;
        }
        let seq = match crate::session::projection::parse_source_seq(&id, &session) {
            Some(seq) => {
                if seq == 0
                    || seq >= i64::MAX as u64
                    || crate::session::projection::row_id(&session, seq) != id
                {
                    continue;
                }
                let Some(service) = service else { continue };
                let Ok(records) = service.get_events(key, Some(seq), Some(seq + 1)).await else {
                    continue;
                };
                let [record] = records.as_slice() else {
                    continue;
                };
                if record.seq != seq || !matches_projection(&record.event, &role, &text) {
                    continue;
                }
                Some(seq)
            }
            // A foreign or malformed projector id cannot become a legacy row.
            None if id.starts_with("agent:") => continue,
            None => None,
        };
        let line = if bracketed {
            format!("[{role}] {text}")
        } else {
            format!("{role}: {text}")
        };
        raw.push_session_line(&line, seq);
    }
    raw
}

fn matches_projection(event: &SessionEvent, role: &str, text: &str) -> bool {
    match event {
        SessionEvent::UserMessage {
            content,
            synthetic: false,
            ..
        } => role == "user" && content.text == text,
        SessionEvent::AssistantMessage { content, .. } => {
            role == "assistant" && content.text == text
        }
        _ => false,
    }
}

/// A reset also leaves a revision. Its earlier project turns stay private.
pub(crate) fn switched(
    meta: Option<&crate::gateway::session_manager::SessionIdentityMeta>,
) -> bool {
    meta.is_some_and(|m| m.custom.contains_key(crate::projects::DIRECTORY_KEY))
}

pub(crate) async fn recorded(key: &SessionKey, owner: Option<&str>) -> Vec<Segment> {
    let Some(service) = crate::session::service::global_session_service() else {
        return Vec::new();
    };
    let records = match service.get_events(key, None, None).await {
        Ok(records) => records,
        Err(error) => {
            tracing::warn!(%error, "cannot verify project memory origins, skipping capture");
            return Vec::new();
        }
    };
    segment_records(
        records,
        key.agent_id(),
        owner.unwrap_or(super::OWNER_USER_ID),
    )
}

/// Read any legacy projection before checking the revision. A concurrent first
/// switch can then discard that projection, never append new project text to it.
pub(crate) async fn pairs(
    store: &(impl SessionStore + ?Sized),
    key: &SessionKey,
    partition: &str,
    limit: Option<usize>,
) -> Result<Vec<(String, String)>, SessionStoreError> {
    let legacy = if super::directory_owner(partition).is_none() {
        store.get_history(key, limit).await?
    } else {
        Vec::new()
    };
    match window(store, key, partition).await? {
        Some(mut pairs) => {
            if let Some(limit) = limit {
                pairs.drain(..pairs.len().saturating_sub(limit));
            }
            Ok(pairs)
        }
        None => Ok(legacy.into_iter().map(|m| (m.role, m.content)).collect()),
    }
}

/// None is reserved for legacy sessions. Missing evidence in a switched
/// session must yield an empty window rather than the unfiltered transcript.
pub(crate) async fn window(
    store: &(impl SessionStore + ?Sized),
    key: &SessionKey,
    partition: &str,
) -> Result<Option<Vec<(String, String)>>, SessionStoreError> {
    let metadata = store.get_metadata(key).await?;
    let identity = metadata.as_ref().and_then(|m| m.identity_meta.as_ref());
    if !switched(identity) && super::directory_owner(partition).is_none() {
        return Ok(None);
    }
    let owner = metadata.as_ref().and_then(|m| m.owner_user_id.as_deref());
    Ok(Some(
        recorded(key, owner)
            .await
            .into_iter()
            .rev()
            .find(|s| s.partition == partition)
            .map(|s| s.pairs)
            .unwrap_or_default(),
    ))
}

#[derive(Debug)]
pub(crate) struct Segment {
    pub partition: String,
    pub pairs: Vec<(String, String)>,
    seqs: Vec<EventSeq>,
}

impl Segment {
    pub(crate) fn session_end_tail(&self, session: &str, limit: usize) -> RawMemory {
        let mut raw = session_end(session, &self.partition);
        for ((role, text), seq) in self
            .pairs
            .iter()
            .zip(&self.seqs)
            .skip(self.pairs.len().saturating_sub(limit))
        {
            raw.push_session_line(&format!("{role}: {text}"), Some(*seq));
        }
        raw
    }

    #[cfg(test)]
    fn tail(&self, limit: usize) -> String {
        self.session_end_tail("agent:main:main", limit).content
    }
}

enum Phase {
    Seeded,
    Continued,
    AwaitingResume,
    AwaitingRetry,
}

/// A switch keeps the run id and advances the revision. A crash resume
/// keeps the exact workspace and names the open marker by its persisted seq.
struct HumanRun {
    id: String,
    anchor: EventSeq,
    workspace: WorkspaceEvidence,
    phase: Phase,
}

impl HumanRun {
    fn can_continue(&self, id: &str, workspace: &WorkspaceEvidence) -> bool {
        if id.trim().is_empty() {
            return false;
        }
        match self.phase {
            Phase::Seeded => {
                let WorkspaceEvidence::SessionDirectory { revision: next, .. } = workspace else {
                    return false;
                };
                self.id == id
                    && matches!(
                        self.workspace,
                        WorkspaceEvidence::SessionDirectory { revision, .. }
                        | WorkspaceEvidence::SessionDefault { revision, .. }
                            if revision.checked_add(1) == Some(*next)
                    )
            }
            Phase::Continued => false,
            Phase::AwaitingResume => self.id != id && &self.workspace == workspace,
            Phase::AwaitingRetry => self.id == id && &self.workspace == workspace,
        }
    }
}

/// Associate each seed by turn id, never by its position relative to a marker.
/// Only the matching run's bracket can contribute assistant output.
fn segment_records(
    records: impl IntoIterator<Item = SessionEventRecord>,
    base: &str,
    owner: &str,
) -> Vec<Segment> {
    use sha2::{Digest, Sha256};
    use std::collections::{hash_map::Entry, HashMap, HashSet};

    let mut seeds = HashMap::new();
    let mut replies = HashSet::new();
    let mut groups: Vec<Segment> = Vec::new();
    let mut active: Option<HumanRun> = None;
    let mut boundary = true;
    let personal = super::scoped_agent_id(base, owner);
    for SessionEventRecord { seq, event, .. } in records {
        match event {
            SessionEvent::UserMessage {
                turn_id,
                content,
                synthetic: false,
                ..
            } => {
                if let Entry::Vacant(slot) = seeds.entry(turn_id) {
                    active = None;
                    slot.insert(Some((seq, content.text)));
                }
            }
            SessionEvent::ResumeAttempted { target, attempt } => {
                // An intent alone cannot vouch for any new output. Repeated
                // attempts may target the same opener after another crash.
                active = active.filter(|run| {
                    attempt > 0
                        && run.anchor == target
                        && !run.id.trim().is_empty()
                        && !matches!(run.phase, Phase::AwaitingRetry)
                });
                if let Some(run) = &mut active {
                    run.phase = Phase::AwaitingResume;
                }
            }
            SessionEvent::RunStarted {
                run_id,
                envelope,
                workspace_evidence,
                ..
            } => {
                let split = boundary;
                boundary = true;
                let previous = active.take();
                let Some(env) = envelope else { continue };
                let seed = match env.human_turn_id {
                    Some(id) => match seeds.get_mut(&id).and_then(Option::take) {
                        Some(text) => Some(text),
                        None => continue,
                    },
                    None => None,
                };
                let Some(partition) = env.memory_partition else {
                    continue;
                };
                let Some(workspace) = workspace_evidence else {
                    continue;
                };
                let expected = match &workspace {
                    WorkspaceEvidence::SessionDirectory {
                        project_root,
                        cwd,
                        revision,
                    } if *revision > 0
                        && Path::new(project_root).has_root()
                        && Path::new(cwd).starts_with(project_root) =>
                    {
                        if seed.is_none()
                            && !previous.is_some_and(|run| run.can_continue(&run_id, &workspace))
                        {
                            continue;
                        }
                        super::project_memory_id(base, Some(owner), Path::new(project_root))
                    }
                    WorkspaceEvidence::SessionDefault { .. }
                    | WorkspaceEvidence::Verified { .. }
                    | WorkspaceEvidence::NoWorkspace
                        if seed.is_some() =>
                    {
                        personal.clone()
                    }
                    _ => continue,
                };
                if partition != expected {
                    continue;
                }
                if split || groups.last().is_none_or(|s| s.partition != partition) {
                    groups.push(Segment {
                        partition,
                        pairs: Vec::new(),
                        seqs: Vec::new(),
                    });
                }
                active = Some(HumanRun {
                    id: run_id,
                    anchor: seq,
                    workspace,
                    phase: if seed.is_some() {
                        Phase::Seeded
                    } else {
                        Phase::Continued
                    },
                });
                if let Some((seed_seq, seed)) = seed {
                    let group = groups.last_mut().expect("new or matching segment");
                    group.pairs.push(("user".into(), seed));
                    group.seqs.push(seed_seq);
                }
                boundary = false;
            }
            SessionEvent::AssistantMessage {
                turn_id,
                at,
                content,
                ..
            } => {
                // A tool loop may emit multiple answers in one turn. Ignore exact
                // replays, including ones crossing the switch, without retaining
                // another copy of the transcript.
                if replies.insert((turn_id, at, Sha256::digest(content.text.as_bytes())))
                    && active
                        .as_ref()
                        .is_some_and(|run| matches!(run.phase, Phase::Seeded | Phase::Continued))
                {
                    let group = groups.last_mut().expect("verified run has a segment");
                    group.pairs.push(("assistant".into(), content.text));
                    group.seqs.push(seq);
                }
            }
            SessionEvent::RunFinished {
                run_id, outcome, ..
            } => {
                let Some(run) = active.as_mut().filter(|run| run.id == run_id) else {
                    continue;
                };
                // A provider fallback retries the continuation without a seed.
                if matches!(run.phase, Phase::Continued)
                    && matches!(outcome, crate::session::events::RunOutcome::Errored)
                {
                    run.phase = Phase::AwaitingRetry;
                } else {
                    active = None;
                }
            }
            _ => {}
        }
    }
    groups
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::session::events::{MessageContent, RunEnvelopeSnapshot, RunOutcome, TurnId};
    pub(crate) async fn project_tail(
        key: &SessionKey,
        rows: Vec<(String, String, String)>,
        journal: &dyn crate::session::service::SessionService,
    ) -> RawMemory {
        verified_tail(key, rows, false, false, Some(journal)).await
    }

    pub(crate) fn run(
        partition: &str,
        text: &str,
        workspace: WorkspaceEvidence,
    ) -> Vec<SessionEvent> {
        let id = TurnId::new_v4();
        let mut events = SessionEvent::user_turn(
            id,
            MessageContent {
                text: text.into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            None,
            0,
        )
        .to_vec();
        events.push(SessionEvent::RunStarted {
            run_id: id.to_string(),
            at: 1,
            project_root: None,
            workspace_evidence: Some(workspace),
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Legacy,
            envelope: Some(RunEnvelopeSnapshot {
                human_turn_id: Some(id),
                memory_partition: Some(partition.into()),
                ..Default::default()
            }),
        });
        events.push(SessionEvent::RunFinished {
            run_id: id.to_string(),
            at: 2,
            outcome: RunOutcome::Cancelled,
        });
        events
    }

    fn segments(
        events: impl IntoIterator<Item = SessionEvent>,
        base: &str,
        owner: &str,
    ) -> Vec<Segment> {
        let records = (41..).zip(events).map(|(seq, event)| SessionEventRecord {
            seq,
            event,
            created_at_ms: 0,
        });
        segment_records(records, base, owner)
    }

    fn marker(id: &str, partition: &str, evidence: Option<WorkspaceEvidence>) -> SessionEvent {
        SessionEvent::RunStarted {
            run_id: id.to_owned(),
            at: 2,
            project_root: None,
            workspace_evidence: evidence,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Legacy,
            envelope: Some(RunEnvelopeSnapshot {
                memory_partition: Some(partition.into()),
                ..Default::default()
            }),
        }
    }

    #[tokio::test]
    async fn view_memory_sources_verify_epoch_role_content_and_preserve_legacy() {
        use crate::session::service::SessionService;
        let service = crate::session::in_process::new_test_session_service();
        let key = SessionKey::parse("agent:main:main:s2").unwrap();
        let seq = service.emit_event(&key, reply("答复\n🙂")).await.unwrap();
        let id = crate::session::projection::row_id(&key.to_key_string(), seq);
        let rows = vec![
            ("legacy".to_owned(), "user".to_owned(), "old".to_owned()),
            (
                format!("agent:main:main:s1:{seq}"),
                "assistant".into(),
                "答复\n🙂".into(),
            ),
            (id.clone(), "user".into(), "答复\n🙂".into()),
            (id.clone(), "assistant".into(), "changed".into()),
            (id, "assistant".into(), "答复\n🙂".into()),
            ("tool-id".into(), "tool".into(), "private".into()),
            ("system-id".into(), "system".into(), "fold".into()),
        ];
        let raw = verified_tail(&key, rows.clone(), true, false, Some(service.as_ref())).await;
        assert_eq!(raw.content, "[user] old\n[assistant] 答复\n🙂");
        assert_eq!(raw.source_keys.len(), 1);
        assert_eq!(raw.source_keys[0].seq, seq);
        assert_eq!(raw.source_keys[0].session, key.to_key_string());
        assert!(raw.valid_source_spans());
        let (start, end) = raw.source_spans[0];
        assert_eq!(&raw.content[start..end], "[assistant] 答复\n🙂");
        let switched = verified_tail(&key, rows.clone(), false, true, Some(service.as_ref())).await;
        assert!(switched.content.is_empty());
        assert!(switched.source_keys.is_empty());
        let unavailable = verified_tail(&key, rows, false, false, None).await;
        assert_eq!(unavailable.content, "user: old");
    }

    fn reply(text: &str) -> SessionEvent {
        SessionEvent::AssistantMessage {
            turn_id: TurnId::new_v4(),
            content: MessageContent {
                text: text.into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: 1,
            model: None,
            model_provider: None,
            model_generation: None,
        }
    }

    #[test]
    fn directory_memory_continuation_requires_an_open_human_run_and_the_next_revision() {
        let a = super::super::project_memory_id("main", Some("u-alice"), Path::new("/a"));
        let b = super::super::project_memory_id("main", Some("u-alice"), Path::new("/b"));
        let mut events = run(
            &a,
            "question in A",
            WorkspaceEvidence::SessionDirectory {
                revision: 1,
                cwd: "/a".into(),
                project_root: "/a".into(),
            },
        );
        let finish = events.pop().unwrap();
        let SessionEvent::RunFinished { ref run_id, .. } = finish else {
            unreachable!()
        };
        let original = reply("answer in A");
        events.push(original.clone());
        let resume = |id: &str, revision: u64| {
            marker(
                id,
                &b,
                Some(WorkspaceEvidence::SessionDirectory {
                    revision,
                    cwd: "/b".into(),
                    project_root: "/b".into(),
                }),
            )
        };
        let mut missing = events.clone();
        for event in &mut missing {
            if let SessionEvent::RunStarted { run_id, .. } = event {
                run_id.clear();
            }
        }
        missing.extend([resume("", 2), reply("no run identity")]);
        assert_eq!(segments(missing, "main", "u-alice").len(), 1);
        let mut wrong_owner = resume(run_id, 2);
        if let SessionEvent::RunStarted {
            envelope: Some(ref mut envelope),
            ..
        } = wrong_owner
        {
            envelope.memory_partition = Some(super::super::project_memory_id(
                "main",
                Some("u-bob"),
                Path::new("/b"),
            ));
        }
        for rejected in [
            vec![wrong_owner],
            vec![resume("another", 2)],
            vec![resume(run_id, 1)],
            vec![resume(run_id, 3)],
            vec![finish.clone(), resume(run_id, 2)],
        ] {
            let groups = segments(
                events
                    .clone()
                    .into_iter()
                    .chain(rejected)
                    .chain([reply("unverified")]),
                "main",
                "u-alice",
            );
            assert_eq!(groups.len(), 1);
            assert_eq!(
                groups[0].tail(64),
                "user: question in A\nassistant: answer in A"
            );
        }
        events.push(resume(run_id, 2));
        events.push(original);
        let answer = reply("answer in B");
        events.extend([answer.clone(), answer]);
        events.push(finish);
        events.push(reply("outside"));
        let groups = segments(events, "main", "u-alice");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].partition, a);
        assert_eq!(
            groups[0].tail(64),
            "user: question in A\nassistant: answer in A"
        );
        assert_eq!(groups[1].partition, b);
        assert_eq!(groups[1].tail(64), "assistant: answer in B");
        let first = groups[0].session_end_tail("agent:main:main:s2", 1);
        let second = groups[1].session_end_tail("agent:main:main:s2", 64);
        assert_eq!(first.content, "assistant: answer in A");
        assert_eq!(first.source_keys.len(), 1);
        assert_eq!(second.source_keys.len(), 1);
        assert!(first.source_keys[0].seq < second.source_keys[0].seq);
        assert_eq!(second.agent_id, b);
        assert!(second.valid_source_spans());
    }

    #[test]
    fn directory_memory_resume_requires_the_open_project_anchor_and_unchanged_binding() {
        let project = |owner, root: &str| {
            super::super::project_memory_id("main", Some(owner), Path::new(root))
        };
        let a = project("u-alice", "/a");
        let b = project("u-alice", "/b");
        let workspace = |root: &str, cwd: &str, revision| WorkspaceEvidence::SessionDirectory {
            revision,
            cwd: cwd.into(),
            project_root: root.into(),
        };
        let mut events = run(&a, "question in A", workspace("/a", "/a", 1));
        let finish = events.pop().unwrap();
        let SessionEvent::RunFinished { ref run_id, .. } = finish else {
            unreachable!()
        };
        let binding = Some(workspace("/b", "/b/sub", 2));
        events.push(marker(run_id, &b, binding.clone()));
        events.push(reply("before crash"));
        let resume = marker("restart", &b, binding.clone());
        let attempt = |target| SessionEvent::ResumeAttempted { target, attempt: 1 };
        let project_tail = |tail: Vec<SessionEvent>| {
            segments(
                events
                    .clone()
                    .into_iter()
                    .chain(tail)
                    .chain([reply("after restart")]),
                "main",
                "u-alice",
            )
        };
        // The retained log starts at seq 41. A opened at 43, B at 44.
        let stamp = attempt(44);
        let groups = project_tail(vec![stamp.clone(), resume.clone()]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].partition, a);
        assert_eq!(groups[0].tail(64), "user: question in A");
        assert_eq!(groups[1].partition, b);
        assert_eq!(
            groups[1].tail(64),
            "assistant: before crash\nassistant: after restart"
        );

        // A second interruption targets the new opener at 47.
        let again = marker("second restart", &b, binding.clone());
        let twice = project_tail(vec![
            stamp.clone(),
            resume.clone(),
            attempt(47),
            again.clone(),
        ]);
        assert_eq!(twice[1].tail(64), groups[1].tail(64));
        let interrupted_attempt = project_tail(vec![
            stamp.clone(),
            SessionEvent::ResumeAttempted {
                target: 44,
                attempt: 2,
            },
            resume.clone(),
        ]);
        assert_eq!(interrupted_attempt[1].tail(64), groups[1].tail(64));

        let bob = project("u-bob", "/b");
        let changed = |partition, root, cwd, revision| {
            marker("restart", partition, Some(workspace(root, cwd, revision)))
        };
        let user = run(&a, "new question", workspace("/a", "/a", 3)).remove(1);
        let mut unowned = resume.clone();
        if let SessionEvent::RunStarted { envelope, .. } = &mut unowned {
            *envelope = Some(RunEnvelopeSnapshot::default());
        }
        for tail in [
            vec![stamp.clone()],
            vec![stamp.clone(), unowned],
            vec![stamp.clone(), finish.clone(), resume.clone()],
            vec![resume.clone()],
            vec![attempt(43), resume.clone()],
            vec![stamp.clone(), attempt(43), resume.clone()],
            vec![stamp.clone(), resume.clone(), stamp.clone(), again],
            vec![finish.clone(), stamp.clone(), resume.clone()],
            vec![stamp.clone(), marker("", &b, binding.clone())],
            vec![stamp.clone(), marker(run_id, &b, binding.clone())],
            vec![stamp.clone(), marker("restart", &bob, binding.clone())],
            vec![stamp.clone(), marker("restart", &b, None)],
            vec![stamp.clone(), changed(&a, "/a", "/a", 2)],
            vec![
                stamp.clone(),
                changed(&project("u-alice", "/"), "/", "/b/sub", 2),
            ],
            vec![stamp.clone(), changed(&b, "/b", "/b/other", 2)],
            vec![stamp.clone(), changed(&b, "/b", "/b/sub", 3)],
            vec![stamp.clone(), user, resume.clone()],
            vec![
                stamp.clone(),
                resume.clone(),
                marker("unrelated", &b, binding.clone()),
            ],
        ] {
            let groups = project_tail(tail);
            assert_eq!(groups.len(), 2);
            assert_eq!(groups[0].tail(64), "user: question in A");
            assert_eq!(groups[1].tail(64), "assistant: before crash");
        }
    }

    #[test]
    fn directory_memory_first_switch_preserves_distinct_messages_in_one_turn() {
        let mut events = run(
            "main__u-alice",
            "switch to B",
            WorkspaceEvidence::SessionDefault {
                revision: 0,
                path: None,
            },
        );
        let finish = events.pop().unwrap();
        let SessionEvent::RunFinished { ref run_id, .. } = finish else {
            unreachable!()
        };
        let b = super::super::project_memory_id("main", Some("u-alice"), Path::new("/b"));
        let marker = SessionEvent::RunStarted {
            run_id: run_id.clone(),
            at: 2,
            project_root: Some("/b".into()),
            workspace_evidence: Some(WorkspaceEvidence::SessionDirectory {
                revision: 1,
                cwd: "/b".into(),
                project_root: "/b".into(),
            }),
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Legacy,
            envelope: Some(RunEnvelopeSnapshot {
                memory_partition: Some(b.clone()),
                ..Default::default()
            }),
        };
        let first = reply("one");
        let mut second = first.clone();
        if let SessionEvent::AssistantMessage {
            ref mut content,
            ref mut at,
            ..
        } = second
        {
            content.text = "two".into();
            *at += 1;
        }
        events.extend([
            marker.clone(),
            first,
            SessionEvent::RunFinished {
                run_id: run_id.clone(),
                at: 3,
                outcome: RunOutcome::Errored,
            },
            marker,
            second,
            finish,
        ]);
        let groups = segments(events, "main", "u-alice");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].tail(64), "user: switch to B");
        assert_eq!(groups[1].partition, b);
        assert_eq!(groups[1].tail(64), "assistant: one\nassistant: two");
    }

    #[test]
    fn directory_memory_reset_never_relabels_old_assistant_text() {
        let id = super::super::project_memory_id("main", Some("u-alice"), Path::new("/a"));
        let evidence = |cwd: &str| WorkspaceEvidence::SessionDirectory {
            revision: 1,
            cwd: cwd.into(),
            project_root: "/a".into(),
        };
        let mut events = run(&id, "private", evidence("/a/work"));
        events.insert(3, reply("private answer"));
        events.push(reply("unbracketed"));
        events.extend(run(&id, "invalid cwd", evidence("/b")));
        events.extend(run(
            "main__u-alice",
            "reset",
            WorkspaceEvidence::SessionDefault {
                revision: 2,
                path: None,
            },
        ));
        let groups = segments(events, "main", "u-alice");
        assert_eq!(groups.len(), 2);
        assert_eq!(
            groups[0].tail(64),
            "user: private\nassistant: private answer"
        );
        assert_eq!(groups[1].tail(64), "user: reset");
    }

    #[test]
    fn directory_memory_segments_only_verified_runs_owned_by_this_user() {
        let project = |owner, root: &str| {
            super::super::project_memory_id("main", Some(owner), Path::new(root))
        };
        let a = project("u-alice", "/a");
        let b = project("u-alice", "/b");
        let verified = |path: &str| WorkspaceEvidence::SessionDirectory {
            revision: 1,
            cwd: path.into(),
            project_root: if path.starts_with("/a") { "/a" } else { "/b" }.into(),
        };
        let mut events = run(&a, "first", verified("/a/front"));
        events.extend(run(&a, "second", verified("/a/back")));
        events.extend(run(&b, "missing", WorkspaceEvidence::Unverified));
        events.extend(run(&project("u-bob", "/b"), "bob", verified("/b")));
        events.extend(run(&format!("other{}", &b[4..]), "other", verified("/b")));
        events.extend(run(&b, "wrong root", verified("/a")));
        events.extend(run(
            &b,
            "legacy",
            WorkspaceEvidence::Verified { path: "/b".into() },
        ));
        events.extend(run(&b, "third", verified("/b")));
        events.extend(run(&a, "fourth", verified("/a")));
        events.extend(run(&a, "pending", verified("/a")).into_iter().take(2));
        let groups = segments(events, "main", "u-alice");
        let texts: Vec<_> = groups
            .iter()
            .map(|s| {
                (
                    s.partition.as_str(),
                    s.pairs.iter().map(|p| p.1.as_str()).collect::<Vec<_>>(),
                )
            })
            .collect();
        assert_eq!(
            texts,
            [
                (a.as_str(), vec!["first", "second"]),
                (b.as_str(), vec!["third"]),
                (a.as_str(), vec!["fourth"])
            ]
        );
        assert_eq!(groups[1].tail(64), "user: third");
        assert_eq!(groups[0].tail(1), "user: second");
    }
}
