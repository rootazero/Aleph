use std::collections::HashMap;

use aleph_protocol::subagents_provider::{
    ChildHandle, ChildScope, ProviderFault, DEFAULT_MAX_CONCURRENT_SUBAGENTS,
    MAX_CONCURRENT_SUBAGENTS_CEILING,
};
use tokio_util::sync::CancellationToken;
const MAX_CHILDREN: usize = 128;

struct Child {
    scope: ChildScope,
    cancel: CancellationToken,
}

/// The generation owns child admission and cancellation. One owner task
/// mutates this table so a cap change is ordered with simultaneous starts.
pub(crate) struct Children {
    active: HashMap<ChildHandle, Child>,
    per_session: HashMap<String, usize>,
    limit: usize,
}

impl Default for Children {
    fn default() -> Self {
        Self {
            active: HashMap::new(),
            per_session: HashMap::new(),
            limit: DEFAULT_MAX_CONCURRENT_SUBAGENTS,
        }
    }
}

impl Children {
    pub(crate) fn set_limit(&mut self, limit: u32) {
        self.limit = (limit as usize).clamp(1, MAX_CONCURRENT_SUBAGENTS_CEILING);
    }

    pub(crate) fn start(
        &mut self,
        handle: ChildHandle,
        scope: ChildScope,
    ) -> Result<CancellationToken, ProviderFault> {
        if self.active.contains_key(&handle) {
            return Err(ProviderFault::InvalidRequest(
                "duplicate child handle".into(),
            ));
        }
        let session = session(&scope);
        let occupied = self.per_session.get(session).copied().unwrap_or_default();
        if occupied >= self.limit || self.active.len() >= MAX_CHILDREN {
            return Err(ProviderFault::Unavailable(
                "child concurrency limit reached".into(),
            ));
        }
        self.per_session.insert(session.to_owned(), occupied + 1);
        let cancel = CancellationToken::new();
        self.active.insert(
            handle,
            Child {
                scope,
                cancel: cancel.clone(),
            },
        );
        Ok(cancel)
    }

    pub(crate) fn cancel(&self, handle: ChildHandle) {
        if let Some(child) = self.active.get(&handle) {
            child.cancel.cancel();
        }
    }

    pub(crate) fn cancel_all(&self) {
        for child in self.active.values() {
            child.cancel.cancel();
        }
    }

    pub(crate) fn settle(&mut self, handle: ChildHandle) -> bool {
        let Some(child) = self.active.remove(&handle) else {
            return false;
        };
        let key = session(&child.scope);
        let count = self
            .per_session
            .get_mut(key)
            .expect("active child owns a slot");
        *count -= 1;
        if *count == 0 {
            self.per_session.remove(key);
        }
        true
    }
}

fn session(scope: &ChildScope) -> &str {
    match scope {
        ChildScope::Run { session, .. } | ChildScope::Session { session } => session,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn child(index: u128) -> ChildHandle {
        ChildHandle(Uuid::from_u128(index))
    }

    fn background(session: &str) -> ChildScope {
        ChildScope::Session {
            session: session.into(),
        }
    }

    #[test]
    fn lowered_limit_preserves_active_children_and_cancellation_releases_on_settlement() {
        let mut children = Children::default();
        children.set_limit(2);
        let first = children.start(child(1), background("a")).unwrap();
        let second = children
            .start(
                child(2),
                ChildScope::Run {
                    session: "a".into(),
                    run_id: "parent".into(),
                },
            )
            .unwrap();
        children.set_limit(1);
        children.start(child(3), background("b")).unwrap();
        assert!(matches!(
            children.start(child(4), background("a")),
            Err(ProviderFault::Unavailable(_))
        ));
        assert!(!first.is_cancelled());
        assert!(!second.is_cancelled());
        children.cancel(child(1));
        assert!(first.is_cancelled());
        assert!(children.settle(child(1)));
        assert!(matches!(
            children.start(child(4), background("a")),
            Err(ProviderFault::Unavailable(_))
        ));
        assert!(children.settle(child(2)));
        let replacement = children.start(child(4), background("a")).unwrap();
        assert!(!children.settle(child(2)));
        children.cancel_all();
        assert!(replacement.is_cancelled());
    }
}
