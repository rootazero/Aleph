//! Workflow admission, compilation, execution and transcript archiving.
//!
//! Both saved templates and inline plans pass through authenticated admission.
//! The compiler lowers the full graph into shared coordination tasks. The
//! workflow scheduler dispatches session-owned steps through Subagents.
//! Existing team-owned runs stay with the team dispatcher.

pub(crate) mod admission;
pub mod archive;
pub mod budget;
pub mod clarify;
pub mod collect;
pub mod compile;
pub(crate) mod control;
pub mod def;
pub mod determinism;
pub mod interop;
pub(crate) mod launch;
pub mod proposal;
pub mod scheduler;
pub mod store;

/// A channel-safe status summary. Never include task payloads or error text.
pub(crate) fn settlement_summary(
    name: &str,
    run_id: &str,
    tasks: &[crate::tasks::coordination::CoordTask],
) -> String {
    let mut counts: Vec<(&'static str, usize)> = Vec::new();
    for task in tasks {
        let key = task.status.as_str();
        match counts.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => counts.push((key, 1)),
        }
    }
    let breakdown: Vec<String> = counts
        .into_iter()
        .map(|(k, n)| format!("{n} {k}"))
        .collect();
    let all_clean = tasks.iter().all(|t| t.status.satisfies_dependency());
    let icon = if all_clean { "✅" } else { "⚠️" };
    let rid_short: String = run_id.chars().take(8).collect();
    format!(
        "{icon} Workflow '{name}' finished (run {rid_short}): {} step(s) — {}",
        tasks.len(),
        breakdown.join(", ")
    )
}

// Re-exports carry only names with live `crate::workflow::X` consumers;
// everything else is reached fully-qualified (`workflow::store::…`,
// `workflow::proposal::…`, `workflow::clarify::…`) at its call sites.
pub use budget::{BudgetOutcome, BudgetSnapshot, WorkflowRunBudget};
pub use clarify::{ClarifyContext, CLARIFY_DELIVERY_PENDING_KEY};
pub use collect::{is_collect_task, CollectTaskMeta, COLLECT_META_KEY, COLLECT_OWNER};
#[cfg(test)]
pub use compile::materialize;
pub use compile::{
    parallel_groups_for, workflow_effort_think_level, workflow_model_override, workflow_origin,
    MaterializedWorkflow, StepPins, NOTIFIED_BY_CANCEL, NOTIFIED_BY_SETTLE, WORKFLOW_EFFORT_KEY,
    WORKFLOW_MODEL_KEY, WORKFLOW_NAME_KEY, WORKFLOW_NOTIFIED_BY_KEY, WORKFLOW_NOTIFIED_KEY,
    WORKFLOW_ORIGIN_KEY, WORKFLOW_PARALLEL_GROUP_KEY, WORKFLOW_PARALLEL_INDEX_KEY,
    WORKFLOW_PARALLEL_SIZE_KEY, WORKFLOW_PHASE_KEY, WORKFLOW_RUN_ID_KEY, WORKFLOW_SCHEMA_KEY,
    WORKFLOW_STEP_KEY, WORKFLOW_STRATEGY_KEY,
};
pub use def::{
    render_prompt, CollectReduce, RunInputs, WorkflowDef, WorkflowStepDef, WorkflowStepKind,
};
pub use determinism::{audit_step_prompt, DeterminismFinding, DeterminismFindingKind};
pub use interop::{parse_workflow_js, render_workflow_js, ImportOutcome, WorkflowManifest};

pub(crate) mod capability;
pub(crate) mod session_launch;
