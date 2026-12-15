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

struct Binding {
    session: String,
    study: String,
    run: String,
    generation: u64,
    lease: ResearchLease,
}

impl Binding {
    fn validate(&self, s: &Study) -> Result<(), String> {
        self.lease
            .validate()
            .map_err(|_| "research capability revoked")?;
        if s.run_id != self.run || s.generation != self.generation || s.state != State::Running {
            return Err("study paused, finished or changed".into());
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_invocation_cannot_inspect_a_study() {
        assert!(contribute(Contribution::Inspect).is_err());
    }
}
