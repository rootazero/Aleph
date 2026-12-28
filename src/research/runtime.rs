//! Bind model operations to the admitted turn and the original capability lease.
use super::{
    control::notify,
    state::{Contribution, State, Study},
    store::Store,
};
use crate::capability::research::ResearchLease;
use serde_json::Value;
use std::sync::Arc;

tokio::task_local! { static CURRENT: Arc<Binding>; }

// Facts from the exact admitted handler, never from model-supplied arguments.
#[derive(Default)]
struct Observations {
    file_version: Option<String>,
    rolled_back: bool,
}
tokio::task_local! { static OBSERVED: std::cell::RefCell<Observations>; }

/// Return the exact digest for reuse by the read cache, without hashing outside research.
pub(crate) fn record_file_version(bytes: &[u8]) -> Option<[u8; 32]> {
    OBSERVED
        .try_with(|slot| {
            use sha2::Digest;
            let digest = sha2::Sha256::digest(bytes).into();
            slot.borrow_mut().file_version = Some(hex::encode(digest));
            digest
        })
        .ok()
}

pub(crate) fn record_publication_rollback() {
    let _ = OBSERVED.try_with(|slot| slot.borrow_mut().rolled_back = true);
}

struct Binding {
    session: String,
    study: String,
    run: String,
    generation: u64,
    lease: ResearchLease,
    cancel: tokio_util::sync::CancellationToken,
}

impl Binding {
    fn validate_generation(&self, s: &Study) -> Result<(), String> {
        self.lease
            .validate()
            .map_err(|_| "research capability revoked")?;
        if s.run_id != self.run || s.generation != self.generation {
            return Err("study paused, finished or changed".into());
        }
        Ok(())
    }
    fn validate(&self, s: &Study) -> Result<(), String> {
        self.validate_generation(s)?;
        if s.state != State::Running {
            return Err("study is not running".into());
        }
        Ok(())
    }
    fn change(&self, f: impl FnOnce(&mut Study) -> Result<(), String>) -> Result<Study, String> {
        let commit =
            Store::open(&super::path()?)?.change::<Study>(&self.session, &self.study, None, f)?;
        notify(&commit);
        Ok(commit.value)
    }
}

pub(crate) fn queue_query(provider: &str, terms: &str) -> Result<(), String> {
    let key = CURRENT
        .try_with(Arc::clone)
        .map_err(|_| "missing research binding")?;
    key.change(|s| {
        key.lease.validate().map_err(|_| "capability revoked")?;
        if s.run_id != key.run
            || s.generation != key.generation
            || !matches!(s.state, State::Running | State::AwaitingApproval)
        {
            return Err("study changed".into());
        }
        s.request("query", provider, terms);
        Ok(())
    })?;
    Ok(())
}

pub(super) fn validate_outbound() -> bool {
    CURRENT
        .try_with(|key| {
            Store::open(&super::path()?)?
                .get::<Study>(&key.session, &key.study)
                .and_then(|s| key.validate(&s))
        })
        .unwrap_or(Ok(()))
        .is_ok()
}

pub(crate) fn contribute(op: Contribution) -> Result<Value, String> {
    let key = CURRENT
        .try_with(Arc::clone)
        .map_err(|_| "requires an active research turn")?;
    let s = if matches!(op, Contribution::Inspect) {
        let s = Store::open(&super::path()?)?.get::<Study>(&key.session, &key.study)?;
        key.validate(&s)?;
        s
    } else if let Contribution::Reference { study_id, revision } = op {
        let db = Store::open(&super::path()?)?;
        key.change(|s| {
            key.validate(s)?;
            let prior = db.get::<Study>(&key.session, &study_id)?;
            if prior.revision != revision {
                return Err("study reference changed".into());
            }
            s.follow_up(prior)
        })?
    } else {
        key.change(|s| {
            key.validate(s)?;
            s.contribute(op)
        })?
    };
    let mut snapshot = s.snapshot();
    snapshot["cwd"] = s.cwd.into();
    snapshot["experiment"] = serde_json::to_value(s.receipt).map_err(|e| e.to_string())?;
    Ok(snapshot)
}

type Runs = std::collections::HashMap<String, std::sync::Weak<Binding>>;
static ACTIVE: std::sync::LazyLock<std::sync::Mutex<Runs>> =
    std::sync::LazyLock::new(Default::default);
pub(crate) struct Run(Arc<Binding>);

pub(crate) const CONTINUATION: &str = "research.continuation";

// Owned by admission, then by the spawned task until the engine claims the study.
pub(crate) struct Continuation {
    pub session: String,
    pub study: String,
    pub token: String,
}
impl Drop for Continuation {
    fn drop(&mut self) {
        if let Ok(mut db) = super::path().and_then(|p| Store::open(&p)) {
            if let Ok(commit) = db.change::<Study>(&self.session, &self.study, None, |s| {
                s.release_resume(&self.token)
            }) {
                notify(&commit)
            }
        }
    }
}
pub(crate) fn interrupt(run: &str) {
    if let Some(key) = ACTIVE.lock().ok().and_then(|map| map.get(run)?.upgrade()) {
        key.cancel.cancel();
    }
}

impl Run {
    pub(crate) fn begin(
        request: &crate::gateway::execution_engine::RunRequest,
        run: &str,
        cwd: &std::path::Path,
        owner: &str,
        cancel: tokio_util::sync::CancellationToken,
        has_history: bool,
    ) -> Result<Self, String> {
        let session = request.session_key.to_key_string();
        let lease = crate::capability::research::acquire().map_err(|_| "research unavailable")?;
        let mut map = ACTIVE.lock().map_err(|_| "research unavailable")?;
        let mut db = Store::open(&super::path()?)?;
        let cwd = cwd.to_str().ok_or("unsupported workspace")?;
        let mut previous = db.list::<Study>(&session)?;
        for s in &mut previous {
            if s.interrupted() {
                let update = db.change::<Study>(&session, &s.study_id, None, |old| {
                    old.reconcile();
                    Ok(())
                })?;
                notify(&update);
                *s = update.value;
            }
        }
        let commit = if let Some(token) = request.metadata.get(CONTINUATION) {
            let study = previous
                .iter()
                .find(|s| s.resume_nonce.is_some() && s.resume_message() == *token)
                .ok_or("continuation expired")?;
            db.change::<Study>(&session, &study.study_id, None, |s| {
                s.resume_into(run, cwd, owner, token)
            })?
        } else {
            if request.is_resume() {
                return Err("research requires explicit continuation".into());
            }
            if previous
                .iter()
                .any(|s| s.budget.in_flight > 0 || (s.state == State::Running && s.run_id != run))
            {
                return Err("another study is active or the resume request expired".into());
            }
            let mut s = Study::new(
                &session,
                run,
                &request.input,
                cwd,
                has_history || !request.attachments.is_empty() || !previous.is_empty(),
            );
            s.owner = owner.into();
            if let Some(prior) = previous.first().filter(|_| request.attachments.is_empty()) {
                s.offer_reference(prior);
            }
            for a in &request.attachments {
                if let Ok(data) = serde_json::to_value(a) {
                    s.observe("attachment", run, &data);
                }
            }
            db.create(&session, run, &s.study_id, &s)?
        };
        let s = &commit.value;
        if s.owner != owner
            || s.run_id != run
            || s.state != State::Running
            || map.get(run).and_then(std::sync::Weak::upgrade).is_some()
        {
            return Err("study already started".into());
        }
        let key = Arc::new(Binding {
            session,
            study: s.study_id.clone(),
            run: run.into(),
            generation: s.generation,
            lease,
            cancel,
        });
        map.insert(run.into(), Arc::downgrade(&key));
        drop(map);
        notify(&commit);
        Ok(Self(key))
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        let key = &self.0;
        if let Ok(mut map) = ACTIVE.lock() {
            map.remove(&key.run);
        }
        if let Err(e) = key.change(|s| {
            if s.generation != key.generation || s.run_id != key.run || s.state != State::Running {
                return Err("inactive".into());
            }
            if key.cancel.is_cancelled() || s.budget.in_flight > 0 {
                s.pause(false);
            } else {
                s.state = State::Partial;
                s.reason = Some("Research ended without a current report".into());
            }
            Ok(())
        }) {
            if e != "inactive" {
                tracing::warn!("research finalization failed: {e}");
            }
        }
    }
}

use crate::tools::service::{ToolError, ToolOutput};
type Outcome = Result<ToolOutput, ToolError>;
pub(crate) struct Attempt {
    key: Arc<Binding>,
    tool: String,
    id: String,
    input: Value,
}
impl Attempt {
    pub(crate) fn bind(
        turn: Option<&crate::tools::turn_context::TurnContext>,
        name: &str,
        id: &str,
        input: &Value,
    ) -> Result<Self, ToolError> {
        let deny = || ToolError::PermissionDenied {
            name: name.into(),
            reason: "inactive research turn".into(),
        };
        let turn = turn.ok_or_else(deny)?;
        let key = ACTIVE
            .lock()
            .ok()
            .and_then(|map| map.get(&turn.run_id)?.upgrade())
            .ok_or_else(deny)?;
        if key.session != turn.session_key.to_key_string() {
            return Err(deny());
        }
        Ok(Self {
            key,
            tool: name.into(),
            id: id.into(),
            input: input.clone(),
        })
    }
    pub(crate) async fn invoke(
        self,
        handler: impl std::future::Future<Output = Outcome>,
    ) -> Outcome {
        let Self {
            key,
            tool,
            id,
            input,
        } = self;
        let deny = |reason: String| ToolError::PermissionDenied {
            name: tool.clone(),
            reason,
        };
        if tool == "research_contribute" {
            return CURRENT.scope(key, handler).await;
        }
        let study = key
            .change(|s| {
                key.validate_generation(s)?;
                s.reserve(&id, &tool, &input)
            })
            .map_err(deny)?;
        let mut facts = Observations::default();
        let mut result = if matches!(tool.as_str(), "file_read" | "artifact_publish") {
            OBSERVED
                .scope(Default::default(), async {
                    let output = handler.await;
                    facts = OBSERVED.with(std::cell::RefCell::take);
                    output
                })
                .await
        } else if study.private
            || (tool == "web_fetch"
                && (study.source_scope.restricted() || study.sources.iter().any(|s| s.excluded)))
        {
            let approved = if study.private {
                study.approved_queries()
            } else {
                vec![(
                    super::state::Destination::Fetch.key(),
                    input["url"].as_str().unwrap_or_default().into(),
                )]
            };
            CURRENT
                .scope(key.clone(), super::egress::with_policy(approved, handler))
                .await
        } else {
            handler.await
        };
        if tool == "search" {
            if let Ok(output) = &mut result {
                study.filter_search(&mut output.value);
            }
        }
        if let (Some(version), Ok(output)) = (facts.file_version, &mut result) {
            if let Some(object) = output.value.as_object_mut() {
                object.insert("file_version".into(), Value::String(version));
            }
        }
        let valid = key.lease.validate().is_ok();
        let updated = key.change(|s| {
            if tool == "artifact_publish" && facts.rolled_back && result.is_err() {
                s.publication_rolled_back(&id);
            }
            s.finish_call(
                key.generation,
                &id,
                &tool,
                if valid {
                    result.as_ref().ok().map(|o| &o.value)
                } else {
                    None
                },
            );
            Ok(())
        });
        if !valid || updated.is_err() || updated.is_ok_and(|s| s.generation != key.generation) {
            return Err(ToolError::OutputWithheld { name: tool });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn research_returns_the_recorded_digest_only_in_scope() {
        use sha2::{Digest, Sha256};
        assert_eq!(record_file_version(b"text"), None);
        OBSERVED
            .scope(Default::default(), async {
                let digest: [u8; 32] = Sha256::digest(b"text").into();
                assert_eq!(record_file_version(b"text"), Some(digest));
                OBSERVED.with(|slot| {
                    assert_eq!(slot.borrow().file_version, Some(hex::encode(digest)));
                });
            })
            .await;
    }

    #[test]
    fn raw_invocation_cannot_inspect_a_study() {
        assert!(contribute(Contribution::Inspect).is_err());
    }
}
