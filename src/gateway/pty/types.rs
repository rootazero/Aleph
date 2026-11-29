/// The answer to "who created this session" — the input to the ONE ownership
/// predicate every `pty.*` face shares ([`owner_admits`]).
///
/// Two variants rather than `Option<Option<String>>` because the outer layer
/// is a different question from the inner one: `Unknown` is "there is no
/// record of this id" (never existed, or aged out of `OWNER_RETENTION`),
/// while `Known(None)` is "this session exists and was spawned through a face
/// that resolved no caller". Folding them together is how a fail-closed answer
/// gets consumed as a value — `CLAUDE.md` §0 rules on exactly that shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionOwner {
    /// The session is (or recently was) on record; this is its `created_by`.
    Known(Option<String>),
    /// No record at all.
    Unknown,
}

impl SessionOwner {
    /// Whether `actor` may address — or be delivered frames for — the session
    /// this stamp describes.
    #[must_use]
    pub fn admits(&self, actor: Option<&str>) -> bool {
        match self {
            Self::Known(created_by) => owner_admits(created_by.as_deref(), actor),
            // Never existed, or aged out: fail closed for anyone who has an
            // identity to compare against, unrestricted for an unscoped caller
            // on the same reasoning as `owner_admits`.
            Self::Unknown => actor.is_none(),
        }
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
