//! Session Service — append-only event log per session with in-process actor.
//!
//! Phase 1 of the managed-agents refactor. Consumers (primarily `agent_loop`)
//! interact with sessions exclusively through the `SessionService` trait;
//! the underlying `InProcessActorSessionService` spawns one tokio task per
//! session and persists events synchronously to `SQLite`.
//!
//! See `docs/superpowers/specs/2026-04-18-session-service-actor-design.md`.

pub mod actor;
pub mod boundary_repair;
pub mod call_log;
pub mod composite_observer;
pub mod continuity;
pub mod epoch_registrar;
pub mod events;
pub mod in_process;
pub mod markdown_projector;
pub mod marker_balance;
pub mod observer;
pub mod projection;
pub(crate) mod raw_view;
pub use raw_view::{RawRevision, RawSnapshot};
pub mod reduction;
pub mod replay;
#[cfg(feature = "test-helpers")]
pub(crate) mod replay_qa;
pub mod service;
pub mod steer_signal;
pub mod store;
pub mod tool_execution;
pub mod tool_trace;
pub mod usage_fold;

pub use actor::{ActorCommand, SessionActor};
pub use boundary_repair::{
    boundary_repair_text, boundary_repair_text_with_policy, repair_boundary,
    repair_boundary_with_policy, repairs_for, repairs_for_with_policy, DegradeNote, RepairReport,
};
pub use events::{
    ApprovalSource, ErrorKind, EventSeq, MessageContent, SessionEvent, SessionEventRecord,
    Timestamp, ToolOutput, TurnId, TurnTrigger,
};
pub use in_process::InProcessActorSessionService;
pub use marker_balance::{open_run_after_retire, retire_from_and_close_run, RetireOutcome};
pub use projection::project_row;
pub use reduction::{
    reduce_disposition, reduce_recovery_run, reduce_run, validate_slice, DanglingCall,
    DanglingProvenance, LogContradiction, RunDisposition, RunProgress, RunReduction, RunStartFacts,
};
pub use service::{SessionError, SessionHandle, SessionId, SessionService};
pub use store::SessionEventStore;
pub use tool_execution::{
    ToolExecutionAttempt, ToolExecutionCommit, ToolExecutionInputEvidence, ToolExecutionKey,
    ToolExecutionSettlement, ToolExecutionState,
};
pub use tool_trace::with_session_scope;

/// Re-export of the `SESSION_ID` task-local defined in `sandbox::context`.
///
/// Consumers should set this exclusively via [`with_session_scope`] and read
/// it via `crate::sandbox::current_session()`. The direct re-export exists
/// so that integration tests can inspect the task-local without pulling in
/// sandbox internals.
pub use crate::sandbox::context::SESSION_ID;
