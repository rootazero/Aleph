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
//! captured and refuses a call whose claim changed in between.

pub use aleph_slot_api::concurrency::*;

tokio::task_local! {
    /// The claim a parallel group was scheduled with, for the call being
    /// dispatched.
    static SCHEDULED_CLAIM: Option<ConcurrencyClaim>;
}

/// Run `f` with `claim` as the current call's scheduled concurrency claim.
pub async fn with_scheduled_claim<F: std::future::Future>(
    claim: Option<ConcurrencyClaim>,
    f: F,
) -> F::Output {
    SCHEDULED_CLAIM.scope(claim, f).await
}

/// The claim the current call was grouped by. `None` outside a parallel
/// group: serial groups, single calls, RPC dispatch and tests.
#[must_use]
pub fn scheduled_claim() -> Option<ConcurrencyClaim> {
    SCHEDULED_CLAIM.try_with(Clone::clone).ok().flatten()
}
