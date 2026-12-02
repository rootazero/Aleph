//! Re-export shim — concurrency contract lives in `aleph-slot-api`.
//!
//! As of P0 Task 2, the pure concurrency contract — `ConcurrencyClaim`,
//! `ExclusiveScope`, the four constructors (`paths`, `nodes`,
//! `sessions`, `global`), the four helpers (`claims_conflict`,
//! `scopes_conflict`, `paths_overlap`, `path_pair_overlap`), and
//! the three private helpers (`normalize_path`,
//! `batch_parallelizable`, `partition_parallel_groups`) — moved to
//! `aleph_slot_api::concurrency`. This file re-exports them so every
//! existing `crate::tools::concurrency::*` path keeps compiling.
//!
//! ## Behavior preserved verbatim
//!
//! The migration is a pure re-export — no code changed, only the
//! file moved. `Paths` / `Nodes` claims stay non-conflicting;
//! `Sessions` continues to conflict with every other scope;
//! `normalize_path` keeps treating both `/` and `\\` as separators
//! on every host (the `windows_separators_fold_onto_the_same_scope`
//! test pins this). The 28 inline tests that exercise the rules
//! are now in the API crate.
//!
//! ## Scheduled claim / 已调度的声明
//!
//! The only code defined here is the task-local [`scheduled_claim`]. The
//! harness scopes it around each call of a parallel group, carrying the claim
//! the batch was grouped by; dispatch re-checks it against the handler it
//! captured and refuses a call whose claim changed in between. The claim is
//! bound to the turn and call identity, so a nested dispatch sees only its
//! own scheduled claim.

pub use aleph_slot_api::concurrency::*;

use crate::approval::{current_call_identity, CallIdentity};
use crate::session::events::TurnId;

tokio::task_local! {
    /// The claim a parallel group was scheduled with, for the call being
    /// dispatched.
    static SCHEDULED_CLAIM: Option<(CallIdentity, ConcurrencyClaim)>;
}

/// Run `f` with the claim carried from scheduling the specified call in this turn.
pub async fn with_scheduled_claim<F: std::future::Future>(
    turn_id: TurnId,
    scheduled: Option<(String, ConcurrencyClaim)>,
    f: F,
) -> F::Output {
    let scheduled = scheduled.map(|(call_id, claim)| (CallIdentity { turn_id, call_id }, claim));
    SCHEDULED_CLAIM.scope(scheduled, f).await
}

/// The claim the current call was grouped by. `None` outside a parallel
/// group (serial groups, single calls, RPC dispatch and tests) and for a call
/// whose identity is not the scheduled call's.
#[must_use]
pub fn scheduled_claim() -> Option<ConcurrencyClaim> {
    let current = current_call_identity()?;
    SCHEDULED_CLAIM
        .try_with(|scheduled| {
            let (identity, claim) = scheduled.as_ref()?;
            (current == *identity).then(|| claim.clone())
        })
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::with_call_identity;

    fn identity(call_id: &str) -> Option<CallIdentity> {
        Some(CallIdentity {
            turn_id: TurnId::nil(),
            call_id: call_id.into(),
        })
    }

    /// A tool that dispatches another call runs it under that call's own
    /// identity; the parent's scheduled claim says nothing about it.
    #[tokio::test]
    async fn only_the_scheduled_call_sees_its_claim() {
        let scheduled = Some(("c1".to_string(), ConcurrencyClaim::Shared));
        let call = with_call_identity(identity("c1"), async {
            assert_eq!(scheduled_claim(), Some(ConcurrencyClaim::Shared));
            let nested = with_call_identity(identity("nested"), async { scheduled_claim() });
            assert_eq!(nested.await, None);

            let other_turn = Some(CallIdentity {
                turn_id: TurnId::new_v4(),
                call_id: "c1".into(),
            });
            assert_eq!(
                with_call_identity(other_turn, async { scheduled_claim() }).await,
                None
            );
        });
        with_scheduled_claim(TurnId::nil(), scheduled, call).await;
    }
}
