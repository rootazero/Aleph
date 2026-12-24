use aleph_protocol::worktrees::WorktreeId;

/// A known session may have no actor only on legacy, unscoped paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOwner {
    Known {
        created_by: Option<String>,
        worktree_id: Option<WorktreeId>,
    },
    Unknown,
}

impl SessionOwner {
    /// Events carry the server's session stamp. Addressed RPCs also require
    /// the caller's explicit scope via `matches_scope`.
    #[must_use]
    pub fn admits(&self, actor: Option<&str>) -> bool {
        match self {
            Self::Known {
                created_by,
                worktree_id,
            } => {
                (worktree_id.is_none() || actor.is_some())
                    && owner_admits(created_by.as_deref(), actor)
            }
            Self::Unknown => actor.is_none(),
        }
    }

    pub(super) fn matches_scope(
        &self,
        actor: Option<&str>,
        requested: Option<&WorktreeId>,
    ) -> bool {
        matches!(self, Self::Known { worktree_id, .. } if worktree_id.as_ref() == requested)
            && self.admits(actor)
    }
}

/// The single derivation of "may this caller have this session", shared by
/// `pty.list`'s filter, the four addressed methods, and the
/// `pty.screen`/`pty.exit` delivery filter.
///
/// One body because a predicate answered once per face is this repo's
/// signature defect: an ownership rule enforced on `pty.list` and not on
/// `pty.input` is not an ownership rule, it is a hidden list.
///
/// `actor: None` is unrestricted, matching every `visibility::*_visible_to`
/// in the repo: it means no caller identity was resolved — internal wiring, a
/// test, or a deployment that resolves none — not "an anonymous stranger". On
/// the delivery face the topic is separately operator-gated by
/// `EventScopeGuard`, so a walled socket never reaches this predicate.
///
/// `created_by: None` with a scoped actor is REFUSED: a session nobody is
/// recorded as owning is not one a particular user may claim. In production
/// this cannot arise — the spawn path stamps `visibility::ambient_actor()`,
/// which resolves through `CALLER_USER` for every gateway dispatch, loopback
/// included (it resolves to `OWNER_USER_ID`).
#[must_use]
pub fn owner_admits(created_by: Option<&str>, actor: Option<&str>) -> bool {
    match actor {
        None => true,
        Some(actor) => created_by == Some(actor),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("terminal generation {generation}: {detail}")]
pub struct TerminalResidual {
    pub generation: u64,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_pty_ownership_requires_exact_tree_and_person() {
        let a = WorktreeId("a".into());
        let b = WorktreeId("b".into());
        let owner = SessionOwner::Known {
            created_by: Some("alice".into()),
            worktree_id: Some(a.clone()),
        };
        assert!(owner.matches_scope(Some("alice"), Some(&a)));
        assert!(!owner.matches_scope(Some("alice"), Some(&b)));
        assert!(!owner.matches_scope(Some("alice"), None));
        assert!(!owner.matches_scope(Some("bob"), Some(&a)));
        assert!(!owner.matches_scope(None, Some(&a)));
        let legacy = SessionOwner::Known {
            created_by: Some("alice".into()),
            worktree_id: None,
        };
        assert!(legacy.matches_scope(None, None));
        assert!(legacy.matches_scope(Some("alice"), None));
        assert!(!legacy.matches_scope(Some("bob"), None));
        assert!(!legacy.matches_scope(Some("alice"), Some(&a)));
        assert!(!SessionOwner::Unknown.matches_scope(None, None));
    }
}
