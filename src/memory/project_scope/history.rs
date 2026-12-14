use std::path::Path;

use crate::gateway::session_store::{error::SessionStoreError, SessionStore};
use crate::routing::session_key::SessionKey;
use crate::session::events::{SessionEvent, WorkspaceEvidence};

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
    segments(
        records.into_iter().map(|r| r.event),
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
}

impl Segment {
    pub(crate) fn tail(&self, limit: usize) -> String {
        self.pairs[self.pairs.len().saturating_sub(limit)..]
            .iter()
            .map(|(role, text)| format!("{role}: {text}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Associate each seed by turn id, never by its position relative to a marker.
/// Only the matching run's bracket can contribute assistant output.
pub(super) fn segments(
    events: impl IntoIterator<Item = SessionEvent>,
    base: &str,
    owner: &str,
) -> Vec<Segment> {
    let mut seeds = std::collections::HashMap::new();
    let mut groups: Vec<Segment> = Vec::new();
    let mut active = None;
    let mut boundary = true;
    let personal = super::scoped_agent_id(base, owner);
    for event in events {
        match event {
            SessionEvent::UserMessage {
                turn_id,
                content,
                synthetic: false,
                ..
            } => {
                seeds.insert(turn_id, content.text);
            }
            SessionEvent::RunStarted {
                run_id,
                envelope,
                workspace_evidence,
                ..
            } => {
                let split = boundary;
                boundary = true;
                active = None;
                let Some(env) = envelope else { continue };
                let Some(seed) = env.human_turn_id.and_then(|id| seeds.remove(&id)) else {
                    continue;
                };
                let Some(partition) = env.memory_partition else {
                    continue;
                };
                let expected = match workspace_evidence {
                    Some(WorkspaceEvidence::SessionDirectory {
                        project_root,
                        cwd,
                        revision,
                    }) if revision != 0 && Path::new(&cwd).starts_with(&project_root) => {
                        super::project_memory_id(base, Some(owner), Path::new(&project_root))
                    }
                    Some(
                        WorkspaceEvidence::SessionDefault { .. }
                        | WorkspaceEvidence::Verified { .. }
                        | WorkspaceEvidence::NoWorkspace,
                    ) => personal.clone(),
                    _ => continue,
                };
                if partition != expected {
                    continue;
                }
                if split || groups.last().is_none_or(|s| s.partition != partition) {
                    groups.push(Segment {
                        partition,
                        pairs: Vec::new(),
                    });
                }
                let group = groups.last_mut().expect("new or matching segment");
                group.pairs.push(("user".into(), seed));
                active = Some(run_id);
                boundary = false;
            }
            SessionEvent::AssistantMessage { content, .. } if active.is_some() => {
                if let Some(group) = groups.last_mut() {
                    group.pairs.push(("assistant".into(), content.text));
                }
            }
            SessionEvent::RunFinished { run_id, .. } if active.as_ref() == Some(&run_id) => {
                active = None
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
        events.push(reply("answer in A"));
        let resume = |id: &str, revision: u64| SessionEvent::RunStarted {
            run_id: id.to_owned(),
            at: 2,
            project_root: None,
            workspace_evidence: Some(WorkspaceEvidence::SessionDirectory {
                revision,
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
        for rejected in [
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
        events.push(reply("answer in B"));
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
