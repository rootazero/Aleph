//! Conditional L1 writes. Neither a public event reference nor a fold id conveys authority.
use super::{folds::BUILTIN_FOLD_OWNER, view::ViewFold};
use crate::{
    context::fabric::{
        AuthenticatedCaller, ContextCapabilityMode, ContextFabric, ContextMode, ContextPhase,
        PolicySnapshot, SessionContextPolicy,
    },
    extension::registry::PluginRegistry,
    session::{
        service::{SessionError, SessionId},
        RawRevision,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    sync::{Arc, OnceLock},
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

pub(crate) const BUILTIN_VERSION: &str = concat!("aleph-view-v1/", env!("CARGO_PKG_VERSION"));
pub(crate) fn rejected() -> SessionError {
    SessionError::Other("invalid, unauthorized or stale view fold".into())
}

#[derive(Clone)]
pub struct FoldAccess {
    pub(crate) caller: AuthenticatedCaller,
    pub(crate) id: SessionId,
    pub(crate) policy: PolicySnapshot,
    pub(crate) registry: Arc<RwLock<PluginRegistry>>,
    pub(crate) revision: RawRevision,
    pub(crate) for_model: bool,
}
impl FoldAccess {
    fn new(
        fabric: &ContextFabric,
        caller: &AuthenticatedCaller,
        id: &SessionId,
        policy: PolicySnapshot,
        revision: RawRevision,
    ) -> Result<Self, SessionError> {
        crate::session::raw_view::authorize(caller, id)?;
        if policy.mode == ContextMode::Off
            || policy.session_id != caller.session_id()
            || revision.branch != caller.session_id()
        {
            return Err(rejected());
        }
        Ok(Self {
            caller: caller.clone(),
            id: id.clone(),
            policy,
            registry: fabric.fold_registry(),
            revision,
            for_model: false,
        })
    }
    pub(crate) fn check(
        &self,
        registry: &PluginRegistry,
        settings: SessionContextPolicy,
    ) -> Result<(), SessionError> {
        crate::session::raw_view::authorize(&self.caller, &self.id)?;
        if ContextFabric::snapshot(registry, &self.caller, settings) != self.policy {
            return Err(SessionError::FoldChanged);
        }
        Ok(())
    }
    /// Verify immutable content before acquiring the registry pin or write lock.
    /// The transaction replays durable references, presence, gaps and digests.
    pub(crate) async fn verify_sources(
        &self,
        store: &dyn crate::session::store::SessionEventStore,
    ) -> Result<(), SessionError> {
        use crate::session::raw_view;
        raw_view::authorize(&self.caller, &self.id)?;
        let mut raw = raw_view::load(store, &self.id).await?;
        if raw.revision.branch != self.revision.branch
            || raw.revision.generation != self.revision.generation
        {
            return Err(SessionError::FoldChanged);
        }
        raw_view::verify_bodies(&mut raw, &self.caller, &self.id, None, |_, _, _| Ok(()))
    }
    pub(crate) fn policy_key(&self) -> String {
        self.policy.cache_key(&self.revision.branch, "", "view-v1")
    }
    pub(crate) fn input_digest(
        &self,
        head: u64,
        request: &str,
        folds: &[ViewFold],
        pinned: &BTreeSet<u64>,
    ) -> Result<String, SessionError> {
        let (before, after) = super::fold_ledger::proposal_totals(folds).ok_or_else(rejected)?;
        let input = serde_json::to_vec(&(
            self.policy_key(),
            head,
            self.revision.generation,
            request,
            folds,
            before,
            after,
            pinned,
        ))?;
        Ok(hex::encode(Sha256::digest(input)))
    }
    /// Bind the producer namespace and serialized payload to this witness.
    pub(crate) fn storage_key(
        &self,
        owner: &str,
        version: &str,
        reference: &str,
        input: &str,
        payload: &str,
    ) -> String {
        let namespace = self.policy.cache_key(&self.revision.branch, owner, version);
        let mut hash = Sha256::new();
        hash.update(namespace);
        hash.update(reference);
        hash.update(input);
        hash.update(payload);
        format!("{}|{}", self.policy_key(), hex::encode(hash.finalize()))
    }
    pub(crate) fn current_owner(
        &self,
        registry: &PluginRegistry,
        fold: &ViewFold,
    ) -> Result<bool, SessionError> {
        let owner = fold.record.owner.as_deref().ok_or_else(rejected)?;
        let version = if owner == BUILTIN_FOLD_OWNER {
            if self.policy.mode != ContextMode::BuiltinAllowed {
                return Err(rejected());
            }
            BUILTIN_VERSION
        } else {
            if !self.policy.owners.iter().any(|(key, mode, phases)| {
                key == owner
                    && !matches!(
                        mode,
                        ContextCapabilityMode::Observer | ContextCapabilityMode::Builtin
                    )
                    && phases.contains(&ContextPhase::Compaction)
            }) {
                return Err(rejected());
            }
            registry
                .resolve_context(owner)
                .ok_or_else(rejected)?
                .descriptor
                .implementation_version
                .as_str()
        };
        if fold.producer_version.trim().is_empty() {
            return Err(rejected());
        }
        Ok(fold.producer_version == version)
    }
}

/// A tool invocation has one durable request, even if a caller tries to
/// submit a different fold proposal for it after a lost acknowledgement.
pub(crate) fn tool_request_id(
    session: &str,
    epoch: u64,
    dispatch: &crate::session::replay::ReplayDispatch,
) -> String {
    crate::context::fabric::canonical_fingerprint(&serde_json::json!([
        "session_compact/v1",
        session,
        epoch,
        dispatch.key,
        dispatch.request_seq
    ]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ToolFoldMetrics {
    pub compacted: usize,
    pub kept: usize,
    pub saved: u64,
}

impl ToolFoldMetrics {
    // The live marker authenticates the body-free receipt independently of
    // the producer's private summary. Never reopen a summary during repair.
    pub(crate) fn reference(
        &self,
        request: &str,
        attempt: uuid::Uuid,
        version: u64,
        digest: &str,
    ) -> String {
        crate::context::fabric::canonical_fingerprint(&serde_json::json!([
            "session_compact/receipt-v1",
            request,
            attempt,
            version,
            digest,
            self
        ]))
    }
}

#[derive(Clone)]
pub(crate) struct ToolFold {
    pub dispatch: crate::session::replay::ReplayDispatch,
    pub attempt: uuid::Uuid,
    pub metrics: ToolFoldMetrics,
}

#[derive(Clone)]
pub struct FoldProposal {
    pub(crate) access: FoldAccess,
    pub(crate) request_id: String,
    pub(crate) tool: Option<ToolFold>,
    pub(crate) folds: Vec<ViewFold>,
    pub(crate) before: u64,
    pub(crate) after: u64,
    pub(crate) pinned: BTreeSet<u64>,
    pub(crate) cancel: CancellationToken,
}
impl FoldProposal {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        fabric: &ContextFabric,
        caller: &AuthenticatedCaller,
        id: &SessionId,
        policy: PolicySnapshot,
        revision: RawRevision,
        request_id: String,
        folds: Vec<ViewFold>,
        pinned: BTreeSet<u64>,
        cancel: CancellationToken,
    ) -> Result<Self, SessionError> {
        let access = FoldAccess::new(fabric, caller, id, policy, revision)?;
        let (before, after) = super::fold_ledger::proposal_totals(&folds).ok_or_else(rejected)?;
        Ok(Self {
            access,
            request_id,
            tool: None,
            folds,
            before,
            after,
            pinned,
            cancel,
        })
    }
    pub(crate) fn prepare(self) -> Result<Arc<FoldWrite>, SessionError> {
        if self.cancel.is_cancelled()
            || self.request_id.trim().is_empty()
            || self.before <= self.after
            || super::fold_ledger::proposal_totals(&self.folds) != Some((self.before, self.after))
        {
            return Err(rejected());
        }
        let revision = &self.access.revision;
        let seq = revision.head.checked_add(1).ok_or_else(rejected)?;
        let input_digest =
            self.access
                .input_digest(revision.head, &self.request_id, &self.folds, &self.pinned)?;
        let reference = match &self.tool {
            Some(tool) => {
                tool.metrics
                    .reference(&self.request_id, tool.attempt, seq, &input_digest)
            }
            None => uuid::Uuid::new_v4().to_string(),
        };
        Ok(Arc::new(FoldWrite {
            proposal: self,
            input_digest,
            reference,
            version: seq,
            outcome: OnceLock::new(),
        }))
    }
}

/// Constructed only by the trusted service, consumed once by the actor.
pub struct FoldWrite {
    pub(crate) proposal: FoldProposal,
    pub(crate) reference: String,
    pub(crate) input_digest: String,
    pub(crate) version: u64,
    pub(crate) outcome: OnceLock<FoldOutcome>,
}
pub(crate) struct FoldOutcome {
    pub(crate) receipt: FoldReceipt,
    pub(crate) replayed: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldReceipt {
    pub request_id: String,
    pub version: u64,
    pub ranges: Vec<(u64, u64)>,
    /// Incremental savings relative to the preceding projection. Count once per request.
    pub saved: u64,
}
pub(crate) type ModelReceipts =
    std::collections::HashMap<u64, (crate::session::ToolExecutionKey, ToolFoldMetrics)>;

#[derive(Default)]
pub struct CommittedFolds {
    pub(crate) folds: Vec<ViewFold>,
    pub(crate) receipts: Vec<FoldReceipt>,
    // Ephemeral projection witnesses. Never serialize these as original bodies.
    pub(crate) model_receipts: ModelReceipts,
}

pub(super) async fn read_model_folds(
    fabric: &ContextFabric,
    caller: &AuthenticatedCaller,
    id: &SessionId,
    policy: &PolicySnapshot,
    revision: &RawRevision,
) -> Result<CommittedFolds, SessionError> {
    let mut access = FoldAccess::new(fabric, caller, id, policy.clone(), revision.clone())?;
    access.for_model = true;
    fabric
        .session_store()
        .ok_or_else(rejected)?
        .committed_folds(&access)
        .await
}

/// Recover only the current producer set, bound to this precise authorized snapshot.
pub(crate) async fn read_folds(
    fabric: &ContextFabric,
    caller: &AuthenticatedCaller,
    id: &SessionId,
    policy: &PolicySnapshot,
    revision: &RawRevision,
) -> Result<CommittedFolds, SessionError> {
    let access = FoldAccess::new(fabric, caller, id, policy.clone(), revision.clone())?;
    fabric
        .session_store()
        .ok_or_else(rejected)?
        .committed_folds(&access)
        .await
}
#[cfg(test)]
mod tests {
    use super::super::folds::{FoldRecord, FoldStrategy, FoldTrigger};
    use super::super::view::HydratedSnapshot;
    use super::*;
    use crate::session::{
        events::SessionEvent,
        in_process::InProcessActorSessionService,
        service::SessionService,
        store::{migrate_add_session_events, SessionEventStore, SqliteEventStore},
    };
    #[test]
    fn view_continue_same_run_tool_receipt_is_bound_to_the_dispatch() {
        let mut dispatch = crate::session::replay::ReplayDispatch {
            key: crate::session::ToolExecutionKey {
                turn_id: uuid::Uuid::new_v4(),
                call_id: "control".into(),
            },
            request_seq: 9,
        };
        let original = tool_request_id("session", 1, &dispatch);
        assert_eq!(original, tool_request_id("session", 1, &dispatch));
        assert_ne!(original, tool_request_id("other", 1, &dispatch));
        assert_ne!(original, tool_request_id("session", 2, &dispatch));
        dispatch.request_seq += 1;
        assert_ne!(original, tool_request_id("session", 1, &dispatch));
        dispatch.request_seq -= 1;
        dispatch.key.call_id.push('2');
        assert_ne!(original, tool_request_id("session", 1, &dispatch));
        dispatch.key.call_id.pop();
        dispatch.key.turn_id = uuid::Uuid::new_v4();
        assert_ne!(original, tool_request_id("session", 1, &dispatch));
        let metrics = ToolFoldMetrics {
            compacted: 1,
            kept: 3,
            saved: 7,
        };
        let attempt = uuid::Uuid::new_v4();
        let marker = metrics.reference(&original, attempt, 12, "digest");
        assert_ne!(
            marker,
            metrics.reference(&original, uuid::Uuid::new_v4(), 12, "digest")
        );
        assert_ne!(marker, metrics.reference(&original, attempt, 13, "digest"));
        assert_ne!(marker, metrics.reference(&original, attempt, 12, "changed"));
    }

    fn open(
        path: &std::path::Path,
    ) -> (
        Arc<SqliteEventStore>,
        InProcessActorSessionService,
        ContextFabric,
    ) {
        let conn = rusqlite::Connection::open(path).unwrap();
        migrate_add_session_events(&conn).unwrap();
        let store = Arc::new(SqliteEventStore::new(conn));
        let fabric =
            ContextFabric::builder(Arc::new(tokio::sync::RwLock::new(PluginRegistry::new())))
                .policy_store(store.clone())
                .build();
        (
            store.clone(),
            InProcessActorSessionService::new(store),
            fabric,
        )
    }
    fn message(text: &str) -> SessionEvent {
        SessionEvent::SystemMessage {
            turn_id: uuid::Uuid::new_v4(),
            content: text.into(),
            at: 1,
        }
    }
    async fn seed(service: &dyn SessionService, fabric: &ContextFabric) -> FoldProposal {
        let id = SessionId::main(uuid::Uuid::new_v4().to_string());
        for text in ["one", "two", "latest"] {
            service.emit_event(&id, message(text)).await.unwrap();
        }
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        let policy = fabric.policy_for(&caller).await.unwrap();
        let revision = service.raw_snapshot(&id).await.unwrap().revision;
        let raw = HydratedSnapshot::hydrate(
            fabric.session_store().unwrap().as_ref(),
            &caller,
            &id,
            &revision,
            &[],
        )
        .await
        .unwrap();
        let fold = ViewFold {
            record: FoldRecord {
                fold_id: "f".into(),
                from_seq: 1,
                to_seq: 1,
                summary_ref: "f".into(),
                strategy: FoldStrategy::Manual,
                trigger: FoldTrigger::ManualCommand,
                folded_tokens: 100,
                summary_tokens: 10,
                owner: Some(BUILTIN_FOLD_OWNER.into()),
                at: 1,
            },
            branch: id.to_key_string(),
            producer_version: BUILTIN_VERSION.into(),
            source_digest: raw.source_digest((1, 1)).unwrap(),
            children: vec![],
            summary: "private summary".into(),
        };
        FoldProposal::new(
            fabric,
            &caller,
            &id,
            policy,
            revision,
            "request".into(),
            vec![fold],
            BTreeSet::new(),
            CancellationToken::new(),
        )
        .unwrap()
    }
    #[tokio::test]
    async fn view_commit_atomic_writers_restart_and_private_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let (store, a, fabric) = open(&path);
        let (_, b, _) = open(&path);
        let p = seed(&a, &fabric).await;
        let id = &p.access.id;
        let mut broadcasts = a.subscribe(id).await.unwrap();
        let mut other_broadcasts = b.subscribe(id).await.unwrap();
        let (x, y) = tokio::join!(a.commit_folds(p.clone()), b.commit_folds(p.clone()));
        let first = x.unwrap();
        assert_eq!(first, y.unwrap());
        assert_eq!(first.saved, 90);
        let live = a.get_events(id, None, None).await.unwrap();
        assert_eq!(live.len(), 4);
        assert!(!serde_json::to_string(&live)
            .unwrap()
            .contains("private summary"));
        let witnesses = [broadcasts.try_recv().ok(), other_broadcasts.try_recv().ok()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        assert_eq!(witnesses.len(), 1);
        assert!(!serde_json::to_string(&witnesses)
            .unwrap()
            .contains("private summary"));
        assert!(broadcasts.try_recv().is_err());
        assert!(other_broadcasts.try_recv().is_err());
        assert!(a
            .emit_event(id, live.last().unwrap().event.clone())
            .await
            .is_err());
        let new_retirements = a.raw_snapshot(id).await.unwrap().revision.generation;
        assert_eq!(new_retirements, 0);
        let (_, restart, again) = open(&path);
        let retry = restart.commit_folds(p.clone()).await.unwrap();
        assert_eq!(retry, first);
        let revision = restart.raw_snapshot(id).await.unwrap().revision;
        let read = read_folds(&again, &p.access.caller, id, &p.access.policy, &revision)
            .await
            .unwrap();
        assert_eq!(read.folds.len(), 1);
        assert_eq!(read.receipts, vec![first]);
        let other =
            AuthenticatedCaller::from_host_boundary(SessionId::main("other").to_key_string())
                .unwrap();
        assert!(read_folds(&again, &other, id, &p.access.policy, &revision)
            .await
            .is_err());
        let mut mismatch = p.clone();
        mismatch.folds[0].summary.push('!');
        assert!(restart.commit_folds(mismatch).await.is_err());
        store.retire_from(id, 1).await.unwrap();
        assert!(restart.commit_folds(p.clone()).await.is_err());
    }
    #[tokio::test]
    async fn view_commit_atomic_restart_after_commit_before_acknowledgement() {
        use crate::session::{events::Durability, store::BatchEffect};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let mut proposal = {
            let (store, service, fabric) = open(&path);
            let p = seed(&service, &fabric).await;
            service.detach(&p.access.id).await.unwrap();
            let write = p.clone().prepare().unwrap();
            let marker = SessionEvent::ViewFoldsCommitted {
                reference: write.reference.clone(),
            };
            // Stop at the durable boundary. No actor receives this acknowledgement.
            store
                .append_batch_with_effect(
                    &p.access.id,
                    write.version,
                    &[(marker, 1)],
                    Some(BatchEffect::CommitFolds(write)),
                    Durability::Barrier,
                )
                .await
                .unwrap();
            p
        };
        let (_, restart, fabric) = open(&path);
        proposal.access.registry = fabric.fold_registry();
        let access = &proposal.access;
        let revision = restart.raw_snapshot(&access.id).await.unwrap().revision;
        let recovered = read_folds(
            &fabric,
            &access.caller,
            &access.id,
            &access.policy,
            &revision,
        )
        .await
        .unwrap();
        let mut broadcasts = restart.subscribe(&access.id).await.unwrap();
        let retry = restart.commit_folds(proposal.clone()).await.unwrap();
        assert_eq!(recovered.receipts, vec![retry]);
        assert!(broadcasts.try_recv().is_err());
        assert_eq!(
            restart.raw_snapshot(&access.id).await.unwrap().revision,
            revision
        );
    }

    #[tokio::test]
    async fn view_commit_atomic_plugin_revocation_blocks_replay_and_read() {
        use crate::context::fabric::runtime_task3_tests::{descriptor, registry_for};
        let dir = tempfile::tempdir().unwrap();
        let (store, service, base) = open(&dir.path().join("log"));
        let mut proposal = seed(&service, &base).await;
        let caller = proposal.access.caller.clone();
        let id = proposal.access.id.clone();
        let registry = registry_for(
            &caller,
            vec![(
                "p",
                descriptor(
                    "replace",
                    ContextPhase::Compaction,
                    ContextCapabilityMode::Replace,
                ),
            )],
        );
        let fabric = ContextFabric::builder(registry.clone())
            .policy_store(store)
            .build();
        let policy = fabric.policy_for(&caller).await.unwrap();
        proposal.access = FoldAccess::new(
            &fabric,
            &caller,
            &id,
            policy.clone(),
            proposal.access.revision.clone(),
        )
        .unwrap();
        // Switching actual producers under the same grants must not combine
        // overlapping ranges, even when both implementations remain authorized.
        service.commit_folds(proposal.clone()).await.unwrap();
        proposal = next_fold(&service, &proposal, "plugin", (1, 1), 100, 8, &[]).await;
        proposal.folds[0].record.owner = Some("p:replace".into());
        proposal.folds[0].producer_version = "1.0.0".into();
        service.commit_folds(proposal.clone()).await.unwrap();
        let revision = service.raw_snapshot(&id).await.unwrap().revision;
        let active = read_folds(&fabric, &caller, &id, &policy, &revision)
            .await
            .unwrap();
        assert_eq!(active.folds.len(), 1);
        assert_eq!(active.folds[0].record.owner.as_deref(), Some("p:replace"));
        assert_eq!(
            registry
                .write()
                .await
                .revoke_context_grants("p", caller.session_id()),
            1
        );
        assert!(service.commit_folds(proposal).await.is_err());
        assert!(read_folds(&fabric, &caller, &id, &policy, &revision)
            .await
            .is_err());
        let now = fabric.policy_for(&caller).await.unwrap();
        assert!(read_folds(&fabric, &caller, &id, &now, &revision)
            .await
            .unwrap()
            .folds
            .is_empty());
    }

    #[tokio::test]
    async fn view_commit_atomic_conflicts_and_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let (store, a, fabric) = open(&path);
        let p = seed(&a, &fabric).await;
        let id = &p.access.id;
        let before = a.raw_snapshot(id).await.unwrap().revision;
        let mut invalid = p.clone();
        let mut bad = p.folds[0].clone();
        bad.record.fold_id = "bad".into();
        bad.record.from_seq = 3;
        bad.record.to_seq = 3;
        invalid.folds.push(bad);
        invalid.before += 100;
        invalid.after += 10;
        assert!(a.commit_folds(invalid).await.is_err());
        let mut zero = p.clone();
        zero.after = zero.before;
        assert!(a.commit_folds(zero).await.is_err());
        let mut cancelled = p.clone();
        cancelled.cancel = CancellationToken::new();
        cancelled.cancel.cancel();
        assert!(a.commit_folds(cancelled).await.is_err());
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON session_view_folds BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
        assert!(a.commit_folds(p.clone()).await.is_err());
        db.execute_batch("DROP TRIGGER refuse").unwrap();
        let after_conflict = a.raw_snapshot(id).await.unwrap().revision;
        assert_eq!(after_conflict, before);
        a.emit_event(id, message("correction")).await.unwrap();
        assert!(a.commit_folds(p.clone()).await.is_err());
        let fresh = seed(&a, &fabric).await;
        store
            .set_context_mode(&fresh.access.caller, ContextMode::Off)
            .await
            .unwrap();
        assert!(a.commit_folds(fresh).await.is_err());
        let revoked_commits: i64 = db
            .query_row("SELECT COUNT(*) FROM session_view_folds", [], |r| r.get(0))
            .unwrap();
        assert_eq!(revoked_commits, 0);
    }
    async fn next_fold(
        service: &dyn SessionService,
        base: &FoldProposal,
        name: &str,
        span: (u64, u64),
        before: u64,
        after: u64,
        children: &[&str],
    ) -> FoldProposal {
        let mut p = base.clone();
        let raw = service.raw_snapshot(&p.access.id).await.unwrap();
        p.access.revision = raw.revision.clone();
        p.request_id = name.into();
        p.before = before;
        p.after = after;
        let f = &mut p.folds[0];
        f.record.fold_id = name.into();
        f.record.summary_ref = name.into();
        f.record.from_seq = span.0;
        f.record.to_seq = span.1;
        f.record.folded_tokens = before;
        f.record.summary_tokens = after;
        f.children = children.iter().map(|s| s.to_string()).collect();
        f.source_digest = HydratedSnapshot::durable_for_test(raw)
            .source_digest(span)
            .unwrap();
        p
    }
    #[tokio::test]
    async fn view_commit_atomic_nested_incremental_savings_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let (_, service, fabric) = open(&path);
        let base = seed(&service, &fabric).await;
        let id = &base.access.id;
        assert_eq!(service.commit_folds(base.clone()).await.unwrap().saved, 90);
        for (name, before, after) in [("loss", 120, 30), ("invalid", 95, 1)] {
            let invalid = next_fold(&service, &base, name, (1, 2), before, after, &["f"]).await;
            assert!(service.commit_folds(invalid).await.is_err());
        }
        let parent = next_fold(&service, &base, "parent", (1, 2), 120, 5, &["f"]).await;
        let second = service.commit_folds(parent.clone()).await.unwrap();
        assert_eq!(second.saved, 25);
        let (_, restart, again) = open(&path);
        assert_eq!(restart.commit_folds(parent.clone()).await.unwrap(), second);
        let read = read_folds(
            &again,
            &base.access.caller,
            id,
            &base.access.policy,
            &restart.raw_snapshot(id).await.unwrap().revision,
        )
        .await
        .unwrap();
        assert_eq!(read.receipts.iter().map(|r| r.saved).sum::<u64>(), 115);
        for text in ["another", "tail"] {
            restart.emit_event(id, message(text)).await.unwrap();
        }
        let sibling = next_fold(&restart, &base, "sibling", (3, 3), 50, 8, &[]).await;
        assert_eq!(restart.commit_folds(sibling).await.unwrap().saved, 42);
        let grand = next_fold(
            &restart,
            &base,
            "grand",
            (1, 3),
            170,
            3,
            &["parent", "sibling"],
        )
        .await;
        let receipt = restart.commit_folds(grand.clone()).await.unwrap();
        assert_eq!(receipt.saved, 10);
        let (_, reopen, final_fabric) = open(&path);
        assert_eq!(reopen.commit_folds(grand).await.unwrap(), receipt);
        let read = read_folds(
            &final_fabric,
            &base.access.caller,
            id,
            &base.access.policy,
            &reopen.raw_snapshot(id).await.unwrap().revision,
        )
        .await
        .unwrap();
        assert_eq!(
            read.receipts.iter().map(|r| r.saved).collect::<Vec<_>>(),
            [90, 25, 42, 10]
        );
        assert_eq!(read.receipts.iter().map(|r| r.saved).sum::<u64>(), 167);
    }

    #[tokio::test]
    async fn view_commit_atomic_old_version_isolated_but_forgery_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let (_, service, fabric) = open(&path);
        let p = seed(&service, &fabric).await;
        let id = &p.access.id;
        service.commit_folds(p.clone()).await.unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        // Simulate a genuine earlier producer by installing its matching namespace.
        let (payload, reference, digest): (String, String, String) = db
            .query_row(
                "SELECT payload,reference,input_digest FROM session_view_folds",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        // Legacy unscoped writes used the original input fingerprint.
        db.execute(
            "UPDATE session_view_folds SET policy_key=?1",
            [p.access.policy_key()],
        )
        .unwrap();
        let revision = service.raw_snapshot(id).await.unwrap().revision;
        assert_eq!(
            read_folds(&fabric, &p.access.caller, id, &p.access.policy, &revision)
                .await
                .unwrap()
                .folds
                .len(),
            1
        );
        let old_payload = payload.replace(BUILTIN_VERSION, "older-version");
        let old_key = p.access.storage_key(
            BUILTIN_FOLD_OWNER,
            "older-version",
            &reference,
            &digest,
            &old_payload,
        );
        db.execute(
            "UPDATE session_view_folds SET payload=?1,policy_key=?2",
            rusqlite::params![old_payload, old_key],
        )
        .unwrap();
        let (_, restart, again) = open(&path);
        let revision = restart.raw_snapshot(id).await.unwrap().revision;
        let read = read_folds(&again, &p.access.caller, id, &p.access.policy, &revision)
            .await
            .unwrap();
        assert!(read.folds.is_empty());
        assert!(restart.commit_folds(p.clone()).await.is_err());
        let new = next_fold(&restart, &p, "new", (1, 1), 100, 8, &[]).await;
        restart.commit_folds(new).await.unwrap();
        let revision = restart.raw_snapshot(id).await.unwrap().revision;
        assert_eq!(
            read_folds(&again, &p.access.caller, id, &p.access.policy, &revision)
                .await
                .unwrap()
                .folds
                .len(),
            1
        );
        db.execute("UPDATE session_view_folds SET payload=replace(payload,'older-version','forged') WHERE seq=4",[]).unwrap();
        assert!(
            read_folds(&again, &p.access.caller, id, &p.access.policy, &revision)
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn view_commit_atomic_restart_preserves_obsolete_producer_boundaries() {
        use crate::context::fabric::runtime_task3_tests::{descriptor, registry_for};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let (store, service, base) = open(&path);
        let mut a = seed(&service, &base).await;
        let caller = a.access.caller.clone();
        let id = a.access.id.clone();
        let registry = registry_for(
            &caller,
            vec![(
                "p",
                descriptor(
                    "replace",
                    ContextPhase::Compaction,
                    ContextCapabilityMode::Replace,
                ),
            )],
        );
        let fabric = ContextFabric::builder(registry.clone())
            .policy_store(store)
            .build();
        let policy = fabric.policy_for(&caller).await.unwrap();
        a.access = FoldAccess::new(
            &fabric,
            &caller,
            &id,
            policy.clone(),
            a.access.revision.clone(),
        )
        .unwrap();
        a.folds[0].record.owner = Some("p:replace".into());
        a.folds[0].producer_version = "1.0.0".into();
        service.commit_folds(a.clone()).await.unwrap();
        let mut b = next_fold(&service, &a, "builtin", (1, 1), 100, 8, &[]).await;
        b.folds[0].record.owner = Some(BUILTIN_FOLD_OWNER.into());
        b.folds[0].producer_version = BUILTIN_VERSION.into();
        service.commit_folds(b.clone()).await.unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        let (payload,reference,digest,key):(String,String,String,String)=db.query_row("SELECT payload,reference,input_digest,policy_key FROM session_view_folds WHERE request_id='builtin'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        let old = payload.replace(BUILTIN_VERSION, "obsolete");
        let old_key =
            b.access
                .storage_key(BUILTIN_FOLD_OWNER, "obsolete", &reference, &digest, &old);
        let replace = |payload: &str, key: &str| {
            db.execute(
                "UPDATE session_view_folds SET payload=?1,policy_key=?2 WHERE request_id='builtin'",
                [payload, key],
            )
            .unwrap();
        };
        replace(&old, &old_key);
        let (store, restart, _) = open(&path);
        let again = ContextFabric::builder(registry.clone())
            .policy_store(store)
            .build();
        let revision = restart.raw_snapshot(&id).await.unwrap().revision;
        assert!(read_folds(&again, &caller, &id, &policy, &revision)
            .await
            .unwrap()
            .folds
            .is_empty());
        assert!(restart.commit_folds(a.clone()).await.is_err());
        replace(&payload, &key);
        let latest = next_fold(&restart, &a, "latest", (1, 1), 100, 7, &[]).await;
        let expected = restart.commit_folds(latest.clone()).await.unwrap();
        replace(&old, &old_key);
        let (store, reopen, _) = open(&path);
        let after = ContextFabric::builder(registry).policy_store(store).build();
        let revision = reopen.raw_snapshot(&id).await.unwrap().revision;
        let active = read_folds(&after, &caller, &id, &policy, &revision)
            .await
            .unwrap();
        assert_eq!(active.receipts, vec![expected.clone()]);
        assert_eq!(reopen.commit_folds(latest).await.unwrap(), expected);
        let more = next_fold(&reopen, &a, "more", (2, 2), 50, 7, &[]).await;
        reopen.commit_folds(more).await.unwrap();
        replace("corrupt", &old_key);
        let revision = reopen.raw_snapshot(&id).await.unwrap().revision;
        assert!(read_folds(&after, &caller, &id, &policy, &revision)
            .await
            .is_err());
    }

    fn install_legacy(db: &rusqlite::Connection, p: &FoldProposal) {
        let head = p.access.revision.head;
        let seq = head + 1;
        let reference = uuid::Uuid::new_v4().to_string();
        let marker = crate::session::store::encode_row(&SessionEvent::ViewFoldsCommitted {
            reference: reference.clone(),
        })
        .unwrap();
        let digest = p
            .access
            .input_digest(head, &p.request_id, &p.folds, &Default::default())
            .unwrap();
        let receipt = FoldReceipt {
            version: seq,
            request_id: p.request_id.clone(),
            ranges: vec![p.folds[0].record.span()],
            saved: p.before - p.after,
        };
        let payload = serde_json::to_string(&(&p.folds, receipt)).unwrap();
        let key: String = db
            .query_row("SELECT session_id FROM session_events LIMIT 1", [], |r| {
                r.get(0)
            })
            .unwrap();
        db.execute("INSERT INTO session_events(session_id,seq,event_type,payload_json,created_at) VALUES (?1,?2,'view_folds_v1',?3,1)",rusqlite::params![key,seq,marker]).unwrap();
        db.execute("INSERT INTO session_view_folds(session_id,epoch,request_id,input_digest,seq,reference,policy_key,payload) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",rusqlite::params![key,p.access.policy.session_epoch,p.request_id,digest,seq,reference,p.access.policy_key(),payload]).unwrap();
    }
    #[tokio::test]
    async fn view_commit_atomic_restart_invalidates_legacy_attachment_tree_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let (_, service, fabric) = open(&path);
        let p = seed(&service, &fabric).await;
        let id = &p.access.id;
        for rich in [false, true, false] {
            let mut content = crate::session::events::MessageContent {
                text: "user".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            };
            if rich {
                content.blocks.push(serde_json::json!({"type":"image"}));
            }
            service
                .emit_event(
                    id,
                    SessionEvent::UserMessage {
                        turn_id: uuid::Uuid::new_v4(),
                        content,
                        synthetic: false,
                        author_user_id: None,
                        at: 1,
                    },
                )
                .await
                .unwrap();
            if rich {
                service
                    .emit_event(id, message("also folded"))
                    .await
                    .unwrap();
            }
        }
        let db = rusqlite::Connection::open(&path).unwrap();
        let child = next_fold(&service, &p, "attachment", (5, 5), 100, 10, &[]).await;
        install_legacy(&db, &child);
        let parent = next_fold(&service, &p, "parent", (5, 6), 120, 5, &["attachment"]).await;
        install_legacy(&db, &parent);
        let (_, restart, again) = open(&path);
        let revision = restart.raw_snapshot(id).await.unwrap().revision;
        let read = read_folds(&again, &p.access.caller, id, &p.access.policy, &revision)
            .await
            .unwrap();
        assert!(read.folds.is_empty() && read.receipts.is_empty());
        assert!(restart.commit_folds(child.clone()).await.is_err());
        assert!(restart.commit_folds(parent).await.is_err());
        let reused = next_fold(&restart, &p, "attachment", (1, 1), 80, 4, &[]).await;
        assert!(restart.commit_folds(reused).await.is_err());
        let fresh = next_fold(&restart, &p, "fresh", (6, 6), 20, 5, &[]).await;
        let receipt = restart.commit_folds(fresh.clone()).await.unwrap();
        let (_, reopen, after) = open(&path);
        let revision = reopen.raw_snapshot(id).await.unwrap().revision;
        let read = read_folds(&after, &p.access.caller, id, &p.access.policy, &revision)
            .await
            .unwrap();
        assert_eq!(read.receipts, vec![receipt.clone()]);
        assert_eq!(reopen.commit_folds(fresh).await.unwrap(), receipt);
        db.execute(
            "UPDATE session_view_folds SET input_digest='corrupt' WHERE request_id='parent'",
            [],
        )
        .unwrap();
        assert!(
            read_folds(&after, &p.access.caller, id, &p.access.policy, &revision)
                .await
                .is_err()
        );
    }
}
