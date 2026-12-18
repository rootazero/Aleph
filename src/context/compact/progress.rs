//! Fold notifications are scoped to the admitted run. No summary, raw error,
//! tool arguments or transcript rows cross this boundary.
use super::commit::FoldReceipt;
use aleph_protocol::events::{
    ContextProgress, ContextProgressPhase as Phase, ContextProgressReason as Reason,
};
use std::{
    future::Future,
    sync::{Arc, Mutex},
};

struct Run {
    session: String,
    id: String,
    send: Box<dyn Fn(ContextProgress) + Send + Sync>,
    pending: Mutex<Option<ContextProgress>>,
    had_omissions: std::sync::atomic::AtomicBool,
}

tokio::task_local! { static RUN: Arc<Run>; }

pub(crate) async fn scope<F: Future>(
    session: String,
    id: String,
    send: impl Fn(ContextProgress) + Send + Sync + 'static,
    future: F,
) -> F::Output {
    RUN.scope(
        Arc::new(Run {
            session,
            id,
            send: Box::new(send),
            pending: Mutex::default(),
            had_omissions: Default::default(),
        }),
        future,
    )
    .await
}

/// Owned tool handlers may be polled on a different task.
pub(crate) fn carry<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let run = RUN.try_with(Clone::clone).ok();
    async move {
        match run {
            Some(run) => RUN.scope(run, future).await,
            None => future.await,
        }
    }
}

/// Publish only the request whose response survived all retry loops. A later
/// full request clears the previous window without fabricating a fold receipt.
pub(crate) fn responded(session: &str, omitted: Vec<(u64, u64)>) {
    let _ = RUN.try_with(|run| {
        if run.session != session {
            return;
        }
        let clear = run
            .had_omissions
            .swap(!omitted.is_empty(), std::sync::atomic::Ordering::Relaxed);
        if clear || !omitted.is_empty() {
            (run.send)(ContextProgress {
                session_key: run.session.clone(),
                run_id: Some(run.id.clone()),
                request_id: uuid::Uuid::new_v4().to_string(),
                version: None,
                phase: Phase::Window,
                before_tokens: None,
                after_tokens: None,
                estimated: false,
                saved_tokens: None,
                reason: None,
                continued: false,
                omitted,
            });
        }
        let pending = run.pending.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut progress) = pending {
            progress.continued = true;
            (run.send)(progress);
        }
    });
}

fn committed(session_key: String, receipt: &FoldReceipt) -> ContextProgress {
    ContextProgress {
        session_key,
        run_id: None,
        request_id: receipt.request_id.clone(),
        version: Some(receipt.version),
        phase: Phase::Committed,
        before_tokens: None,
        after_tokens: None,
        estimated: true,
        saved_tokens: Some(receipt.saved),
        reason: None,
        continued: false,
        omitted: vec![],
    }
}

/// Only called after history admission. Re-read the current producer and branch
/// instead of treating the existence of a marker as authorization to replay.
pub(crate) async fn recover(
    fabric: &crate::context::fabric::ContextFabric,
    id: &crate::session::service::SessionId,
) -> Option<ContextProgress> {
    use crate::{
        context::fabric::{AuthenticatedCaller, ContextMode},
        session::raw_view,
    };
    let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).ok()?;
    raw_view::authorize(&caller, id).ok()?;
    let policy = fabric.policy_for(&caller).await.ok()?;
    if policy.mode == ContextMode::Off {
        return None;
    }
    let store = fabric.session_store()?;
    let mut candidate = None;
    store
        .with_fold_recovery(id, &mut |snapshot| {
            candidate = snapshot.fold_revision(policy.session_epoch)?;
            Ok(())
        })
        .await
        .ok()?;
    let revision = candidate?;
    let current = super::commit::read_folds(fabric, &caller, id, &policy, &revision)
        .await
        .ok()?;
    let receipt = current.receipts.iter().max_by_key(|r| r.version)?;
    fabric.revalidate_policy(&caller, &policy).await.ok()?;
    raw_view::authorize(&caller, id).ok()?;
    Some(committed(id.to_key_string(), receipt))
}

pub(super) struct Progress {
    run: Option<Arc<Run>>,
    request_id: String,
    started: bool,
}

impl Progress {
    pub(super) fn new(session: &str) -> Self {
        Self {
            run: RUN
                .try_with(Clone::clone)
                .ok()
                .filter(|r| r.session == session),
            request_id: uuid::Uuid::new_v4().to_string(),
            started: false,
        }
    }

    pub(super) fn start(&mut self, request_id: Option<String>) -> String {
        if let Some(id) = request_id {
            self.request_id = id;
        }
        self.started = true;
        self.emit(Phase::Queued, None);
        self.request_id.clone()
    }

    pub(super) fn running(&self) {
        self.emit(Phase::Running, None);
    }

    fn emit(&self, phase: Phase, reason: Option<Reason>) {
        if let Some(run) = &self.run {
            (run.send)(ContextProgress {
                session_key: run.session.clone(),
                run_id: Some(run.id.clone()),
                request_id: self.request_id.clone(),
                version: None,
                phase,
                before_tokens: None,
                after_tokens: None,
                estimated: true,
                saved_tokens: None,
                reason,
                continued: false,
                omitted: vec![],
            });
        }
    }

    pub(super) fn skipped(&mut self, reason: Option<&str>) {
        let reason = match reason {
            Some("context mode is off") => Reason::Disabled,
            Some("a compaction of this conversation is already in progress") => Reason::Busy,
            Some(
                "conversation changed while preparing summary"
                | "conversation or authorization changed while the summary was generated",
            ) => Reason::Changed,
            Some(
                "conversation already fits the verbatim tail budget"
                | "no eligible original history"
                | "nothing summarizable before the verbatim tail",
            ) => Reason::Fits,
            Some("the summary would not be smaller than the turns it replaces") => {
                Reason::NoSavings
            }
            _ => Reason::Unavailable,
        };
        self.emit(Phase::Skipped, Some(reason));
        self.run = None;
    }

    pub(super) fn failed(&mut self, cancelled: bool) {
        if cancelled {
            self.emit(Phase::Cancelled, Some(Reason::Cancelled));
        } else {
            self.emit(Phase::Failed, Some(Reason::Failed));
        }
        self.run = None;
    }

    pub(super) fn committed(&mut self, receipt: &FoldReceipt, before: u64) {
        if let Some(run) = self.run.take() {
            let mut progress = committed(run.session.clone(), receipt);
            progress.run_id = Some(run.id.clone());
            progress.before_tokens = Some(before);
            progress.after_tokens = before.checked_sub(receipt.saved);
            *run.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(progress.clone());
            (run.send)(progress);
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.started {
            self.failed(true);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn view_progress_window_clears_without_creating_a_receipt() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        scope(
            "session".into(),
            "run".into(),
            move |p| tx.send(p).unwrap(),
            async {
                responded("foreign", vec![(1, 2)]);
                responded("session", vec![]);
                responded("session", vec![(2, 4), (9, 9)]);
                responded("session", vec![]);
                responded("session", vec![]);
            },
        )
        .await;
        let event = rx.try_recv().unwrap();
        assert_eq!(event.phase, Phase::Window);
        assert_eq!(event.omitted, [(2, 4), (9, 9)]);
        assert_eq!(event.run_id.as_deref(), Some("run"));
        let cleared = rx.try_recv().unwrap();
        assert_eq!(cleared.phase, Phase::Window);
        assert!(cleared.omitted.is_empty());
        assert!(rx.try_recv().is_err());
        let wire = serde_json::to_value(&cleared).unwrap();
        assert!(wire.get("omitted").is_none());
        assert_eq!(
            serde_json::from_value::<ContextProgress>(wire).unwrap(),
            cleared
        );
    }

    #[tokio::test]
    async fn view_progress_redaction() {
        let secret = "plugin error with private summary and credentials";
        let events = Arc::new(Mutex::new(Vec::new()));
        let output = events.clone();
        scope(
            "session".into(),
            "run".into(),
            move |p| output.lock().unwrap().push(p),
            async {
                let mut skipped = Progress::new("session");
                skipped.start(None);
                skipped.running();
                skipped.skipped(Some(secret));
                let mut failed = Progress::new("session");
                failed.start(None);
                failed.running();
                failed.failed(false);
                let mut cancelled = Progress::new("session");
                cancelled.start(None);
                cancelled.running();
                let mut foreign = Progress::new("other");
                foreign.start(None);
                foreign.running();
                let mut committed = Progress::new("session");
                committed.start(Some("request".into()));
                committed.running();
                committed.committed(
                    &FoldReceipt {
                        request_id: "request".into(),
                        version: 9,
                        saved: 100,
                        ranges: vec![(1, 4)],
                    },
                    140,
                );
                responded("session", vec![]);
                responded("session", vec![]);
            },
        )
        .await;
        let events = events.lock().unwrap();
        let wire = serde_json::to_string(&*events).unwrap();
        assert!(!wire.contains(secret));
        assert!(!wire.contains("ranges"));
        assert!(events
            .iter()
            .all(|p| p.session_key == "session" && p.run_id.as_deref() == Some("run")));
        assert_eq!(
            events.iter().map(|p| p.phase).collect::<Vec<_>>(),
            [
                Phase::Queued,
                Phase::Running,
                Phase::Skipped,
                Phase::Queued,
                Phase::Running,
                Phase::Failed,
                Phase::Queued,
                Phase::Running,
                Phase::Queued,
                Phase::Running,
                Phase::Committed,
                Phase::Committed,
                Phase::Cancelled
            ]
        );
        assert_eq!(events[10].after_tokens, Some(40));
        assert!(!events[10].continued);
        assert!(events[11].continued);
        assert_eq!(events[11].version, Some(9));
    }
}
