//! Authorized, ordered originals. A snapshot is not a grant to open its sources.
use super::{
    events::{SessionEvent, SessionEventRecord, ToolResultSource},
    service::{SessionError, SessionId, SessionService},
    store::SessionEventStore,
};
use crate::context::fabric::AuthenticatedCaller;
use crate::tools::result_store::{global_tool_result_store, RawRef, ToolResultStore};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRevision {
    pub head: u64,
    pub generation: u64,
    pub branch: String,
}

#[derive(Debug, Clone)]
pub struct RawSnapshot {
    pub revision: RawRevision,
    pub events: Vec<SessionEventRecord>,
    pub gaps: Vec<(u64, u64)>,
}

fn unavailable() -> SessionError {
    SessionError::Storage("raw source unavailable".into())
}

pub(crate) fn authorize(caller: &AuthenticatedCaller, id: &SessionId) -> Result<(), SessionError> {
    if caller.session_id() != id.to_key_string()
        || crate::sandbox::exec_approval::denial_ledger::global().is_paused(caller.session_id())
    {
        return Err(unavailable());
    }
    Ok(())
}

pub(crate) async fn authorized_snapshot(
    service: &dyn SessionService,
    caller: &AuthenticatedCaller,
    id: &SessionId,
) -> Result<RawSnapshot, SessionError> {
    authorize(caller, id)?;
    let view = service.raw_snapshot(id).await?;
    authorize(caller, id)?;
    if view.revision.branch != caller.session_id() {
        return Err(unavailable());
    }
    Ok(view)
}

pub(crate) async fn load(
    store: &dyn SessionEventStore,
    id: &SessionId,
) -> Result<RawSnapshot, SessionError> {
    let mut view = None;
    store
        .with_fold_recovery(id, &mut |snapshot| {
            view = Some(snapshot.raw_snapshot()?);
            Ok(())
        })
        .await?;
    view.ok_or_else(unavailable)
}

pub(crate) fn scoped_store(key: &str) -> Option<Arc<ToolResultStore>> {
    global_tool_result_store().map(|root| ToolResultStore::for_session(&root, key))
}

struct Sources<'a> {
    primary: &'a RawRef,
    linked: Vec<(usize, &'a RawRef)>,
}

// A result on its own cannot designate another tool's archived body.
fn sources<'a>(event: &'a SessionEvent, tool: &str) -> Option<Sources<'a>> {
    let SessionEvent::ToolResult {
        call_id, output, ..
    } = event
    else {
        return None;
    };
    let ToolResultSource::Archived(primary) = output.metadata.source.as_ref()? else {
        return None;
    };
    if primary.call_id != *call_id || primary.tool != tool {
        return None;
    }
    let mut linked = Vec::new();
    for link in &output.metadata.linked_sources {
        if link.call_id != *call_id {
            return None;
        }
        let ordinal = if tool == "browser_exec" {
            let number = link.tool.strip_prefix("browser_exec-step-")?;
            let n = number.parse::<usize>().ok()?;
            if n == 0 || n.to_string() != number {
                return None;
            }
            n
        } else if link.tool == tool && output.metadata.linked_sources.len() == 1 {
            1
        } else {
            return None;
        };
        linked.push((ordinal, link));
    }
    linked.sort_unstable_by_key(|entry| entry.0);
    if linked.windows(2).any(|w| w[0].0 == w[1].0) {
        return None;
    }
    Some(Sources { primary, linked })
}

/// The fork boundary must already hold the live, selected request and result.
/// Verify every reference, but never transfer offloaded bodies to the child.
pub(crate) fn fork_source(
    parent: &ToolResultStore,
    child: &ToolResultStore,
    event: &SessionEvent,
    tool: &str,
) -> Option<ToolResultSource> {
    use super::events::ToolSourceGap;
    let SessionEvent::ToolResult {
        call_id, output, ..
    } = event
    else {
        return None;
    };
    let group = sources(event, tool)?;
    let body = parent.read_raw(group.primary).ok()?;
    let visible = crate::providers::message::value_as_model_text(&output.value);
    if group.linked.is_empty() && visible == body {
        return child
            .archive_raw(call_id, tool, &body)
            .ok()
            .map(ToolResultSource::Archived);
    }
    // A display value can include generated text absent from the parent model's
    // input. Only an exact, nonblank span of the verified primary may cross.
    if visible.trim().is_empty() || !body.contains(visible.as_ref()) {
        return None;
    }
    for (_, link) in group.linked {
        parent.read_raw(link).ok()?;
    }
    (!ToolResultStore::protected_body(&visible))
        .then_some(ToolResultSource::Gap(ToolSourceGap::ForkPreview))
}

impl RawSnapshot {
    pub(super) fn check_sources(&mut self) {
        let mut requests = std::collections::HashMap::new();
        let mut store = None;
        for row in &self.events {
            match &row.event {
                SessionEvent::ToolCallRequested {
                    turn_id,
                    call_id,
                    name,
                    ..
                } => {
                    requests.insert((turn_id, call_id), name);
                }
                SessionEvent::ToolResult {
                    turn_id, call_id, ..
                } => {
                    let group = requests
                        .remove(&(turn_id, call_id))
                        .and_then(|tool| sources(&row.event, tool));
                    let present = group.is_some_and(|group| {
                        let Some(blobs) =
                            store.get_or_insert_with(|| scoped_store(&self.revision.branch))
                        else {
                            return false;
                        };
                        blobs.raw_present(group.primary)
                            && group.linked.iter().all(|(_, r)| blobs.raw_present(r))
                    });
                    if !present {
                        self.gaps.push((row.seq, row.seq));
                    }
                }
                _ => {}
            }
        }
        self.gaps.sort_unstable();
        self.gaps.dedup();
    }
}

pub(crate) struct RawBody {
    pub primary: String,
    /// Numeric execution ordinals, with gaps preserved. Single offloads use 1.
    pub linked: Vec<(usize, String)>,
}

/// Re-resolve the durable binding inside the same store read as all file reads.
/// The caller supplies neither a path nor a reference or a preview to trust.
pub(crate) async fn read_body(
    store: &dyn SessionEventStore,
    caller: &AuthenticatedCaller,
    id: &SessionId,
    revision: &RawRevision,
    seq: u64,
) -> Result<RawBody, SessionError> {
    let mut result = None;
    read_bodies(store, caller, id, revision, Some(seq), |_, body, _| {
        result = body;
        Ok(())
    })
    .await?;
    result.ok_or_else(unavailable)
}

/// Verify selected sources under one revision. Only a known gap can yield None.
pub(crate) async fn read_bodies(
    store: &dyn SessionEventStore,
    caller: &AuthenticatedCaller,
    id: &SessionId,
    revision: &RawRevision,
    only: Option<u64>,
    mut bind: impl FnMut(&mut SessionEventRecord, Option<RawBody>, Option<&str>) -> Result<(), SessionError>
        + Send,
) -> Result<RawSnapshot, SessionError> {
    authorize(caller, id)?;
    let mut result = None;
    store
        .with_fold_recovery(id, &mut |snapshot| {
            let mut view = snapshot.raw_snapshot()?;
            if &view.revision != revision || revision.branch != caller.session_id() {
                return Err(unavailable());
            }
            verify_bodies(&mut view, caller, id, only, &mut bind)?;
            result = Some(view);
            Ok(())
        })
        .await?;
    authorize(caller, id)?;
    result.ok_or_else(unavailable)
}

pub(crate) fn verify_bodies(
    view: &mut RawSnapshot,
    caller: &AuthenticatedCaller,
    id: &SessionId,
    only: Option<u64>,
    mut bind: impl FnMut(
        &mut SessionEventRecord,
        Option<RawBody>,
        Option<&str>,
    ) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let mut requests = std::collections::HashMap::new();
    let mut blobs = None;
    for row in &mut view.events {
        match &row.event {
            SessionEvent::ToolCallRequested {
                turn_id,
                call_id,
                name,
                ..
            } => {
                requests.insert((*turn_id, call_id.clone()), name.clone());
            }
            SessionEvent::ToolResult {
                turn_id, call_id, ..
            } => {
                let tool = requests.remove(&(*turn_id, call_id.clone()));
                if only.is_some_and(|seq| row.seq != seq) {
                    continue;
                }
                let end = view.gaps.partition_point(|&(a, _)| a <= row.seq);
                if end > 0 && view.gaps[end - 1].1 >= row.seq {
                    bind(row, None, tool.as_deref())?;
                    continue;
                }
                authorize(caller, id)?;
                let tool = tool.ok_or_else(unavailable)?;
                let group = sources(&row.event, &tool).ok_or_else(unavailable)?;
                let store = blobs
                    .get_or_insert_with(|| scoped_store(caller.session_id()))
                    .as_ref()
                    .ok_or_else(unavailable)?;
                let primary = store.read_raw(group.primary).map_err(|_| unavailable())?;
                let mut linked = Vec::new();
                for (ordinal, link) in group.linked {
                    linked.push((ordinal, store.read_raw(link).map_err(|_| unavailable())?));
                }
                bind(row, Some(RawBody { primary, linked }), Some(&tool))?;
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        events::{Durability, Retire, ToolOutput},
        in_process::InProcessActorSessionService,
        store::{migrate_add_session_events, SqliteEventStore},
    };
    use crate::tools::result_store::install_test_tool_result_store;
    use std::sync::Arc;

    fn fixture() -> (
        Arc<SqliteEventStore>,
        InProcessActorSessionService,
        SessionId,
    ) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store = Arc::new(SqliteEventStore::new(conn));
        let service = InProcessActorSessionService::new(store.clone());
        (
            store,
            service,
            SessionId::main(uuid::Uuid::new_v4().to_string()).with_epoch(2),
        )
    }

    fn system(text: &str) -> SessionEvent {
        SessionEvent::SystemMessage {
            turn_id: uuid::Uuid::new_v4(),
            content: text.into(),
            at: 1,
        }
    }

    fn pair(blobs: &ToolResultStore) -> [SessionEvent; 2] {
        let turn_id = uuid::Uuid::new_v4();
        let call_id = "call".to_owned();
        let tool = "browser_exec";
        let primary = blobs.archive_raw(&call_id, tool, "outer").unwrap();
        let linked_sources = [12, 2]
            .map(|i| {
                blobs
                    .archive_raw(
                        &call_id,
                        &format!("browser_exec-step-{i}"),
                        &format!("step {i}"),
                    )
                    .unwrap()
            })
            .to_vec();
        [
            SessionEvent::ToolCallRequested {
                turn_id,
                call_id: call_id.clone(),
                name: tool.into(),
                input: serde_json::json!({}),
                identity: None,
                at: 1,
            },
            SessionEvent::ToolResult {
                turn_id,
                call_id,
                output: ToolOutput {
                    value: serde_json::json!("excerpt"),
                    metadata: crate::session::events::ToolOutputMetadata {
                        source: Some(ToolResultSource::Archived(primary)),
                        linked_sources,
                        ..Default::default()
                    },
                },
                at: 2,
            },
        ]
    }

    #[tokio::test]
    async fn raw_view_successive_deletions_keep_only_live_or_witnessed_sources() {
        let (store, svc, id) = fixture();
        let blobs =
            ToolResultStore::for_session(&install_test_tool_result_store(), id.to_key_string());
        let first = pair(&blobs);
        let SessionEvent::ToolResult { output, .. } = &first[1] else {
            panic!()
        };
        let Some(ToolResultSource::Archived(primary)) = &output.metadata.source else {
            panic!()
        };
        let verify = |present: bool| {
            for source in std::iter::once(primary).chain(&output.metadata.linked_sources) {
                assert_eq!(blobs.read_raw(source).is_ok(), present);
            }
        };
        svc.emit_batch(&id, first.to_vec(), None).await.unwrap();
        svc.emit_batch(&id, pair(&blobs).to_vec(), None)
            .await
            .unwrap();
        assert!(store.retire_record(&id, 2).await.unwrap());
        verify(true);
        svc.emit_batch(
            &id,
            vec![SessionEvent::CompactionPerformed {
                from_seq: 3,
                to_seq: 4,
                summary_ref: uuid::Uuid::new_v4().to_string(),
                at: 5,
            }],
            Some(Retire::Through {
                through: 4,
                live: 3,
            }),
        )
        .await
        .unwrap();
        svc.emit_batch(&id, pair(&blobs).to_vec(), None)
            .await
            .unwrap();
        assert!(store.retire_record(&id, 7).await.unwrap());
        verify(true);
        assert!(!store.retire_record(&id, 4).await.unwrap());
        verify(false);
        // Reusing the same digest after a deletion must not let the old rows
        // pin the file after the last live result is removed.
        for _ in 0..2 {
            svc.emit_batch(&id, pair(&blobs).to_vec(), None)
                .await
                .unwrap();
        }
        assert!(store.retire_record(&id, 9).await.unwrap());
        verify(true);
        assert!(store.retire_record(&id, 11).await.unwrap());
        verify(false);
    }

    #[tokio::test]
    async fn view_projection_boundaries_authorized_batch() {
        use crate::context::compact::view::{project, HydratedSnapshot, ViewBudget};
        let (store, svc, id) = fixture();
        let key = id.to_key_string();
        let caller = AuthenticatedCaller::from_host_boundary(&key).unwrap();
        let foreign =
            AuthenticatedCaller::from_host_boundary(id.with_epoch(1).to_key_string()).unwrap();
        let blobs = ToolResultStore::for_session(&install_test_tool_result_store(), &key);
        let mut events = pair(&blobs).to_vec();
        let [request, mut result] = pair(&blobs);
        if let SessionEvent::ToolResult { output, .. } = &mut result {
            output.metadata.linked_sources.clear();
        }
        events.extend([request, result]);
        svc.emit_batch(&id, events, None).await.unwrap();
        let revision = authorized_snapshot(&svc, &caller, &id)
            .await
            .unwrap()
            .revision;
        assert!(
            HydratedSnapshot::hydrate(store.as_ref(), &foreign, &id, &revision, &[])
                .await
                .is_err()
        );
        let raw = HydratedSnapshot::hydrate(store.as_ref(), &caller, &id, &revision, &[])
            .await
            .unwrap();
        let budget = ViewBudget {
            available: 4,
            pinned: Default::default(),
            live_events: &[],
            cost: &|rows| rows.len() as u64,
        };
        let view = project(&raw, &[], &budget).unwrap();
        let values = view
            .rows
            .iter()
            .filter_map(|r| match &r.event {
                SessionEvent::ToolResult { output, .. } => Some(output.value.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            values,
            [
                serde_json::json!({"primary":"outer","linked":[[2,"step 2"],[12,"step 12"]]}),
                serde_json::json!("outer")
            ]
        );
        blobs.delete_session_raw().unwrap();
        let raw = HydratedSnapshot::hydrate(store.as_ref(), &caller, &id, &revision, &[])
            .await
            .unwrap();
        let view = project(&raw, &[], &budget).unwrap();
        assert_eq!(view.gaps, [(2, 2), (4, 4)]);
        let rendered = format!("{:?}", view.rows);
        assert!(!rendered.contains("excerpt"));
        assert!(rendered.contains("Original unavailable"));
        svc.emit_event(&id, system("advanced")).await.unwrap();
        assert!(
            HydratedSnapshot::hydrate(store.as_ref(), &caller, &id, &revision, &[])
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn raw_view_legacy_and_edit() {
        let (store, svc, id) = fixture();
        let key = id.to_key_string();
        let caller = AuthenticatedCaller::from_host_boundary(&key).unwrap();
        let foreign =
            AuthenticatedCaller::from_host_boundary(id.with_epoch(1).to_key_string()).unwrap();
        let blobs = ToolResultStore::for_session(&install_test_tool_result_store(), &key);
        for e in pair(&blobs) {
            svc.emit_event(&id, e).await.unwrap();
        }
        let erased = "erased";
        let fold = SessionEvent::CompactionPerformed {
            from_seq: 1,
            to_seq: 2,
            summary_ref: uuid::Uuid::new_v4().to_string(),
            at: 3,
        };
        svc.emit_batch(
            &id,
            vec![fold, system(erased)],
            Some(Retire::Through {
                through: 2,
                live: 2,
            }),
        )
        .await
        .unwrap();
        svc.emit_batch(&id, vec![system("latest")], Some(Retire::From(3)))
            .await
            .unwrap();
        let view = authorized_snapshot(&svc, &caller, &id).await.unwrap();
        let seqs = view.events.iter().map(|e| e.seq).collect::<Vec<_>>();
        let text = format!("{:?}", view.events);
        assert_eq!(seqs, vec![1, 2, 5]);
        assert!(!text.contains(erased));
        assert!(view.gaps.is_empty());
        assert_eq!(svc.get_events(&id, None, None).await.unwrap().len(), 1);
        assert!(authorized_snapshot(&svc, &foreign, &id).await.is_err());
        assert!(read_body(store.as_ref(), &foreign, &id, &view.revision, 2)
            .await
            .is_err());
        let body = read_body(store.as_ref(), &caller, &id, &view.revision, 2)
            .await
            .unwrap();
        assert_eq!(body.primary, "outer");
        assert_eq!(
            body.linked,
            vec![(2, "step 2".to_owned()), (12, "step 12".to_owned())]
        );
        svc.detach(&id).await.unwrap();
        svc.attach(id.clone()).await.unwrap();
        assert_eq!(svc.raw_snapshot(&id).await.unwrap().revision, view.revision);
        assert!(store
            .append_batch(
                &id,
                5,
                &[(system("collision"), 6)],
                Some(Retire::From(1)),
                Durability::Normal
            )
            .await
            .is_err());
        assert_eq!(svc.raw_snapshot(&id).await.unwrap().revision, view.revision);
        assert!(read_body(store.as_ref(), &caller, &id, &view.revision, 2)
            .await
            .is_ok());
        blobs.delete_session_raw().unwrap();
        let missing = svc.raw_snapshot(&id).await.unwrap();
        assert_eq!(missing.gaps, vec![(2, 2)]);
        assert!(read_body(store.as_ref(), &caller, &id, &view.revision, 2)
            .await
            .is_err());
        let _ = pair(&blobs);
        blobs
            .index_output("call", "browser_exec", &"erasedquartz ".repeat(200))
            .unwrap();
        assert!(!blobs.search("erasedquartz", 5).is_empty());
        store.retire_from(&id, 2).await.unwrap();
        assert!(blobs.search("erasedquartz", 5).is_empty());
        let edited = svc.raw_snapshot(&id).await.unwrap();
        assert!(edited.revision.generation > view.revision.generation);
        assert_eq!(edited.events.len(), 1);
        assert!(read_body(store.as_ref(), &caller, &id, &view.revision, 2)
            .await
            .is_err());
        assert!(read_body(store.as_ref(), &caller, &id, &edited.revision, 2)
            .await
            .is_err());
        let SessionEvent::ToolResult { output, .. } = &view.events[1].event else {
            panic!()
        };
        for link in &output.metadata.linked_sources {
            assert!(blobs.read_raw(link).is_err());
        }
    }

    #[tokio::test]
    async fn raw_view_ownerless_fold_recovery_and_single_erasure() {
        let (store, svc, id) = fixture();
        let summary_id = uuid::Uuid::new_v4();
        svc.emit_event(&id, system("original")).await.unwrap();
        svc.emit_batch(
            &id,
            vec![
                SessionEvent::SystemMessage {
                    turn_id: summary_id,
                    content: "derived".into(),
                    at: 2,
                },
                SessionEvent::FoldRecorded {
                    fold_id: "legacy".into(),
                    from_seq: 1,
                    to_seq: 1,
                    summary_ref: summary_id.to_string(),
                    strategy: "manual".into(),
                    trigger: "manual-command".into(),
                    folded_tokens: 8,
                    summary_tokens: 1,
                    owner: None,
                    at: 2,
                },
            ],
            Some(Retire::Through {
                through: 1,
                live: 1,
            }),
        )
        .await
        .unwrap();
        svc.emit_event(&id, system("[Context Summary]\nlegacy split"))
            .await
            .unwrap();
        let view = svc.raw_snapshot(&id).await.unwrap();
        assert_eq!(view.events.len(), 1);
        assert_eq!(view.events[0].seq, 1);
        assert!(view.gaps.is_empty());
        // Already compressed. A genuine erase still removes the witness.
        assert!(!store.retire_record(&id, 1).await.unwrap());
        let erased = svc.raw_snapshot(&id).await.unwrap();
        assert!(erased.events.is_empty());
        assert_eq!(erased.gaps, vec![(1, 1)]);
        assert!(erased.revision.generation > view.revision.generation);
        assert!(store.is_retired(&id, 2).await.unwrap());
        assert!(!store.retire_record(&id, 1).await.unwrap());
        assert_eq!(
            svc.raw_snapshot(&id).await.unwrap().revision,
            erased.revision
        );
    }

    #[tokio::test]
    async fn raw_view_requires_fold_and_current_authority() {
        use crate::sandbox::exec_approval::denial_ledger::{global, DenialReason};
        let (store, svc, id) = fixture();
        let key = id.to_key_string();
        let caller = AuthenticatedCaller::from_host_boundary(&key).unwrap();
        let root = install_test_tool_result_store();
        let blobs = ToolResultStore::for_session(&root, &key);
        let other = ToolResultStore::for_session(&root, id.with_epoch(1).to_key_string());
        let other_ref = other.archive_raw("call", "browser_exec", "outer").unwrap();
        for event in pair(&blobs) {
            svc.emit_event(&id, event).await.unwrap();
        }
        let snap = authorized_snapshot(&svc, &caller, &id).await.unwrap();
        assert!(AuthenticatedCaller::from_host_boundary("").is_err());
        assert!(read_body(store.as_ref(), &caller, &id, &snap.revision, 1)
            .await
            .is_err());
        for i in 0..3 {
            global().record_denial(&key, &format!("intent{i}"), DenialReason::UserRejected);
        }
        assert!(authorized_snapshot(&svc, &caller, &id).await.is_err());
        assert!(read_body(store.as_ref(), &caller, &id, &snap.revision, 2)
            .await
            .is_err());
        global().record_approval(&key);
        let SessionEvent::ToolResult { output, .. } = &snap.events[1].event else {
            panic!()
        };
        blobs
            .delete_raw(&output.metadata.linked_sources[0])
            .unwrap();
        assert_eq!(svc.raw_snapshot(&id).await.unwrap().gaps, vec![(2, 2)]);
        assert!(read_body(store.as_ref(), &caller, &id, &snap.revision, 2)
            .await
            .is_err());
        let _ = pair(&blobs);
        store
            .append_batch(
                &id,
                3,
                &[],
                Some(Retire::Through {
                    through: 2,
                    live: 2,
                }),
                Durability::Normal,
            )
            .await
            .unwrap();
        let orphan = svc.raw_snapshot(&id).await.unwrap();
        assert!(orphan.events.is_empty());
        assert!(read_body(store.as_ref(), &caller, &id, &snap.revision, 2)
            .await
            .is_err());
        assert_eq!(store.retire_from(&id, 1).await.unwrap(), 0);
        assert!(
            svc.raw_snapshot(&id).await.unwrap().revision.generation > orphan.revision.generation
        );
        assert!(blobs.read_raw(&output.metadata.linked_sources[1]).is_err());
        assert_eq!(other.read_raw(&other_ref).unwrap(), "outer");
        other.delete_session_raw().unwrap();
    }

    #[test]
    fn raw_view_validates_all_linked_bindings() {
        let id = SessionId::ephemeral("raw-binding");
        let blobs =
            ToolResultStore::for_session(&install_test_tool_result_store(), id.to_key_string());
        let [_, valid] = pair(&blobs);
        for invalid in [
            "browser_exec-step-0",
            "browser_exec-step-02",
            "browser_exec-step-2",
            "other",
        ] {
            let mut result = valid.clone();
            let SessionEvent::ToolResult { output, .. } = &mut result else {
                panic!()
            };
            output.metadata.linked_sources[0].tool = invalid.into();
            assert!(sources(&result, "browser_exec").is_none());
        }
        let mut wrong = valid.clone();
        let SessionEvent::ToolResult { output, .. } = &mut wrong else {
            panic!()
        };
        output.metadata.linked_sources[0].call_id = "foreign".into();
        assert!(sources(&wrong, "browser_exec").is_none());
        assert!(sources(&valid, "other").is_none());
        let mut gap = valid.clone();
        let SessionEvent::ToolResult { output, .. } = &mut gap else {
            panic!()
        };
        output.metadata.source = Some(ToolResultSource::Gap(
            crate::session::events::ToolSourceGap::Protected,
        ));
        assert!(sources(&gap, "browser_exec").is_none());
        let mut absent = valid;
        let SessionEvent::ToolResult { output, .. } = &mut absent else {
            panic!()
        };
        output.metadata.source = None;
        assert!(sources(&absent, "browser_exec").is_none());
        blobs.delete_session_raw().unwrap();
    }
}
