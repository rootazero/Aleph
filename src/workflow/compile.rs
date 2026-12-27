//! Compile a [`WorkflowDef`] into runnable `coord_tasks`.
//!
//! Validate and lower the full graph before issuing a single storage request.
//! The stored scope selects the scheduler. Metadata describes step behavior.

use std::collections::HashMap;

use crate::tasks::coordination::CompiledLaunch;
pub use crate::tasks::coordination::MaterializedWorkflow;
use serde_json::json;

use crate::error::{AlephError, Result};
use crate::json_canvas_io::sanitise_name;
use crate::strategy::{render_workflow_global_frame, Strategy};
use crate::tasks::coordination::{
    run::{RunKind, RunOrigin, RunSpec, RunTarget, StepDraft},
    CoordTaskId, CoordTaskStore, NewCoordTask, Priority,
};
use crate::teams::dispatcher::{MANAGED_BY_DISPATCHER, MANAGED_BY_KEY};
use crate::workflow::clarify::{ClarifyContext, ClarifyTaskMeta, CLARIFY_META_KEY, CLARIFY_OWNER};
use crate::workflow::def::{render_prompt, RunInputs, WorkflowDef, WorkflowStepDef};

/// Metadata key carrying the workflow template name on every materialised task.
pub const WORKFLOW_NAME_KEY: &str = "workflow";
/// Metadata key carrying the step-local id on every materialised task.
pub const WORKFLOW_STEP_KEY: &str = "workflow_step";
/// Metadata key carrying the per-run identity on every materialised task.
/// Two runs of the same template on the same team are only distinguishable by
/// this id — it is what `workflow(action='status'|'cancel')` groups on.
pub const WORKFLOW_RUN_ID_KEY: &str = "workflow_run_id";
/// Immutable definition revision bound at ordered workflow creation.
pub const WORKFLOW_DEFINITION_REVISION_KEY: &str = "workflow_definition_revision";
/// Metadata key carrying a step's per-step model override (when the template's
/// AWI manifest set one). The dispatcher reads it via [`workflow_model_override`]
/// and turns it into a `RunRequest.model_override` so the member run executes on
/// the requested model — the executable wiring of the manifest's `model` field.
/// Absent on steps with no override (byte-identical legacy rows).
pub const WORKFLOW_MODEL_KEY: &str = "workflow_model";
/// Metadata key carrying a step's per-step reasoning-effort override (when the
/// template's AWI manifest set one, e.g. `"low"`/`"max"`). The dispatcher reads
/// it via [`workflow_effort_think_level`] and threads it into the member run's
/// `RunRequest.metadata["think_level"]` — the executable wiring of the
/// manifest's `effort` field, exactly mirroring [`WORKFLOW_MODEL_KEY`].
/// Absent on steps with no override (byte-identical legacy rows).
pub const WORKFLOW_EFFORT_KEY: &str = "workflow_effort";
/// Metadata key carrying a step's phase title (the manifest's per-step `phase`,
/// i.e. the `.workflow.js` `phase("…")` marker the step sits under). Read back
/// by `workflow(action='status')` to group the run's steps the way the
/// `.workflow.js` live view does. Interchange-only until this key existed: the
/// phase plan round-tripped through `import`/`export` and was invisible to
/// every runtime face. Absent on steps with no phase (byte-identical rows).
pub const WORKFLOW_PHASE_KEY: &str = "workflow_phase";
/// Output schema shown at handoff and checked against the final JSON reply
/// before either dispatcher can mark an agent step complete.
pub const WORKFLOW_SCHEMA_KEY: &str = "workflow_schema";
/// Metadata key carrying the run-global welded strategy frame on every
/// materialised **agent** step. Stamped once per run (beside [`WORKFLOW_RUN_ID_KEY`])
/// from the planned `Strategy` via
/// `render_workflow_global_frame`;
/// `build_handoff_context` renders it as a `## Global Strategy` section after the
/// task block. Absent when no strategy was planned (byte-identical legacy rows).
/// Clarify steps run no agent, so they are never stamped.
pub const WORKFLOW_STRATEGY_KEY: &str = "workflow_strategy";
/// Metadata key carrying the originating channel address
/// (`{"channel_id", "conversation_id"}`) on every materialised task of an
/// interactively-launched run. The dispatcher's settle sweep
/// (`notify_settled_workflow_runs`) reads it to push the run's terminal
/// summary back to the user's channel (R5 — autonomous terminal states never
/// die silently). Absent for non-interactive runs (byte-identical legacy rows).
pub const WORKFLOW_ORIGIN_KEY: &str = "workflow_origin";
/// Metadata key marking a run whose terminal notification has already been
/// delivered (or deliberately suppressed — the `workflow` tool's `cancel`
/// stamps it because the cancelling user already knows). Stamped on one task
/// of the run with the epoch-seconds stamp time; its presence on ANY task
/// silences the settle sweep, making the notification once-only across daemon
/// restarts. The sweep clears it (re-arms) when a marked run is reopened by a
/// step retry, grace-gated on the stamp's age so a mid-cancel window is never
/// mistaken for a reopen.
pub const WORKFLOW_NOTIFIED_KEY: &str = "workflow_notified";

/// Which stamper wrote [`WORKFLOW_NOTIFIED_KEY`] — [`NOTIFIED_BY_SETTLE`] or
/// [`NOTIFIED_BY_CANCEL`].
///
/// The re-arm rule needs to know whether the marked run was fully settled at
/// stamp time, and the stamp's AGE was standing in for that. It cannot: the
/// grace exists because `cancel` stamps BEFORE its status writes land, so for a
/// few moments a marked run legitimately has unsettled tasks — but applying that
/// window to the settle sweep's OWN marker blinds it to the most likely reopen
/// of all, "it failed" → the user says retry, seconds later. The corrected run's
/// real outcome then never reaches anyone. Provenance answers the question the
/// clock was being asked to guess.
///
/// Absent on rows stamped before this key existed → provenance unknown → the age
/// grace still applies, i.e. exactly the previous behaviour.
pub const WORKFLOW_NOTIFIED_BY_KEY: &str = "workflow_notified_by";
/// Stamped by the dispatcher's settle sweep, which only ever writes the marker
/// after observing the run fully settled. Any later unsettled task is therefore
/// a genuine reopen, with no window to protect.
pub const NOTIFIED_BY_SETTLE: &str = "settle";
/// Cancellation may stamp the marker before all task statuses settle.
pub const NOTIFIED_BY_CANCEL: &str = "cancel";
/// Metadata key carrying a step's parallel-group label (the manifest's
/// per-step `parallelGroup`, when set). Sibling steps that share the same
/// label carry the same value, so a `status` reporter can group a run's
/// co-scheduled steps together even though the dispatcher executes them via
/// its existing DAG scheduler. The label is a **grouping affordance, not a
/// scheduling primitive** — the runtime schedules independent roots in
/// parallel already, and changing that contract here would couple the
/// workflow layer to the dispatcher's internals (R10).
pub const WORKFLOW_PARALLEL_GROUP_KEY: &str = "workflow_parallel_group";
/// Metadata key carrying a member step's zero-based position WITHIN its
/// parallel group. Pairs with [`WORKFLOW_PARALLEL_GROUP_KEY] and
/// [`WORKFLOW_PARALLEL_SIZE_KEY`] so a consumer can render the group as an
/// ordered list without rescanning the manifest. `None` / `0` size for steps
/// outside any group, byte-identical legacy rows.
pub const WORKFLOW_PARALLEL_INDEX_KEY: &str = "workflow_parallel_index";
/// Metadata key carrying the size (member count) of a step's parallel
/// group. Together with [`WORKFLOW_PARALLEL_INDEX_KEY`] a consumer learns
/// "this is step 2 of 4 in group `scan`" without walking the manifest.
pub const WORKFLOW_PARALLEL_SIZE_KEY: &str = "workflow_parallel_size";

/// Read the originating channel address stamped on a materialised workflow
/// task under [`WORKFLOW_ORIGIN_KEY`]. Returns `(channel_id, conversation_id)`;
/// `None` for legacy rows or non-interactive runs. Pure.
#[must_use]
pub fn workflow_origin(metadata: &serde_json::Value) -> Option<(String, String)> {
    let origin = metadata.get(WORKFLOW_ORIGIN_KEY)?;
    let channel = origin.get("channel_id")?.as_str()?.trim();
    let conversation = origin.get("conversation_id")?.as_str()?.trim();
    if channel.is_empty() || conversation.is_empty() {
        return None;
    }
    Some((channel.to_string(), conversation.to_string()))
}

/// Read a step's per-step model override off its materialised `coord_task`
/// metadata and build a [`ModelOverride`](crate::gateway::model_override::ModelOverride).
///
/// `"provider/model"` pins both (Qualified); a bare `"model"` is Raw and lets the
/// provider registry resolve the provider. Empty / missing → `None` (the run uses
/// the agent's default model). Pure — the dispatcher calls it at launch time.
#[must_use]
pub fn workflow_model_override(
    metadata: &serde_json::Value,
) -> Option<crate::gateway::model_override::ModelOverride> {
    use crate::gateway::model_override::ModelOverride;
    let raw = metadata.get(WORKFLOW_MODEL_KEY).and_then(|v| v.as_str())?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    match raw.split_once('/') {
        Some((provider, model)) if !provider.trim().is_empty() && !model.trim().is_empty() => {
            Some(ModelOverride::Qualified {
                provider: provider.trim().to_string(),
                model: model.trim().to_string(),
            })
        }
        _ => Some(ModelOverride::Raw {
            model: raw.to_string(),
        }),
    }
}

/// Read a step's per-step reasoning-effort override off its materialised
/// `coord_task` metadata. Workflow effort is unversioned and retains the
/// original `max` alias for `High`.
/// Missing / unknown → `None` (the run keeps the session's default depth).
/// Pure — the dispatcher calls it at launch time.
#[must_use]
pub fn workflow_effort_think_level(
    metadata: &serde_json::Value,
) -> Option<crate::agents::thinking::ThinkLevel> {
    let raw = metadata.get(WORKFLOW_EFFORT_KEY).and_then(|v| v.as_str())?;
    crate::agents::thinking::stored_level(raw, None)
}

/// Step overrides carried into task metadata and reported by [`StepPins::census`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepPins {
    /// Per-step model or provider/model override.
    pub model: Option<String>,
    /// Per-step thinking level.
    pub effort: Option<String>,
    /// Phase title this step sits under → grouped `status` reporting.
    pub phase: Option<String>,
    /// JSON Schema for handoff and result validation. See [`WORKFLOW_SCHEMA_KEY`].
    pub schema: Option<serde_json::Value>,
}

impl StepPins {
    /// True when this step pins nothing — the caller then leaves the task row
    /// byte-identical to a legacy materialisation.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.model.is_none()
            && self.effort.is_none()
            && self.phase.is_none()
            && self.schema.is_none()
    }

    /// Name every pin this value carries, in declaration order.
    ///
    /// Implemented by **exhaustive destructuring** on purpose: adding a field
    /// to [`StepPins`] without adding it here is a compile error, which forces
    /// its author to answer "does this need a surface?" at the moment they add
    /// it. The `workflow` tool's projection test asserts against this list, so
    /// a pin that reaches task metadata but no reporting face fails a test
    /// **by name** instead of shipping invisible (which is exactly how `effort`
    /// shipped).
    #[must_use]
    pub fn census(&self) -> Vec<&'static str> {
        let Self {
            model,
            effort,
            phase,
            schema,
        } = self;
        let mut out = Vec::new();
        if model.is_some() {
            out.push("model");
        }
        if effort.is_some() {
            out.push("effort");
        }
        if phase.is_some() {
            out.push("phase");
        }
        if schema.is_some() {
            out.push("schema");
        }
        out
    }

    /// The full field vocabulary, independent of what this value holds.
    /// Derived from `census` on a fully-populated value so the two can never
    /// disagree.
    #[must_use]
    pub fn all_fields() -> Vec<&'static str> {
        Self {
            model: Some(String::new()),
            effort: Some(String::new()),
            phase: Some(String::new()),
            schema: Some(serde_json::Value::Null),
        }
        .census()
    }

    /// Stamp this step's pins onto `meta` (a task-metadata object). A `None`
    /// pin writes nothing, so a step that pins nothing leaves the row
    /// byte-identical. Blank strings are treated as absent — a manifest field
    /// set to `""` is "unset spelled differently", and letting it through
    /// would put an empty `workflow_model` on the wire that every reader then
    /// has to re-filter.
    pub fn stamp(&self, meta: &mut serde_json::Value) {
        let Some(obj) = meta.as_object_mut() else {
            return;
        };
        for (key, value) in [
            (WORKFLOW_MODEL_KEY, self.model.as_deref()),
            (WORKFLOW_EFFORT_KEY, self.effort.as_deref()),
            (WORKFLOW_PHASE_KEY, self.phase.as_deref()),
        ] {
            if let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) {
                obj.insert(key.to_string(), serde_json::json!(v));
            }
        }
        if let Some(schema) = self.schema.as_ref().filter(|s| !s.is_null()) {
            obj.insert(WORKFLOW_SCHEMA_KEY.to_string(), schema.clone());
        }
    }
}

/// The normalised parallel-group label of a step, or `None` when the step
/// declares no group (or an empty / whitespace-only one).
///
/// One place for the rule, because the group list, the group size and the
/// group stamp must all agree on which steps carry a group: a label spelled
/// two ways in two places is one typo away from a group that is listed but
/// never stamped.
fn parallel_label(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

/// List the parallel groups declared by `manifest`, in declaration order
/// (the order the first member of each group first appears in the step
/// list). Each inner `Vec` is the set of step ids that share a
/// `WorkflowStepDef::parallel_group` label, sorted by the position of
/// each member in `manifest.steps`. Steps with no `parallel_group` label
/// are omitted entirely; a label declared on only one step is reported as
/// a one-member group (the labelling is the authoritive part — the count
/// is informational).
///
/// **Pure, non-materialising** — callers that only want to render the
/// groups (e.g. a `parallel_groups_for` projection in the workflow tool,
/// or a unit test) get the same answer `materialize` would compute for the
/// group stamps without standing up a `coord_task` store. The function is
/// defined on the manifest rather than the def because the manifest's
/// `.workflow.js` interchange lane also carries the same field, and a
/// caller that has only the manifest (the import path) should not have to
/// project to a def to list groups.
#[must_use]
pub fn parallel_groups_for(
    manifest: &crate::workflow::interop::manifest::WorkflowManifest,
) -> Vec<Vec<String>> {
    use std::collections::HashMap;
    // label → ordered Vec<step_id> preserving manifest.steps order.
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    // Track declaration order of labels so the outer Vec is stable across
    // runs — HashMap's iteration order is otherwise non-deterministic and
    // the projection is a stable surface for tests and UI.
    let mut label_order: Vec<String> = Vec::new();
    for step in &manifest.steps {
        let Some(label) = parallel_label(step.parallel_group.as_deref()) else {
            continue;
        };
        if !groups.contains_key(label) {
            label_order.push(label.to_string());
        }
        groups
            .entry(label.to_string())
            .or_default()
            .push(step.id.clone());
    }
    label_order
        .into_iter()
        .map(|label| groups.remove(&label).unwrap_or_default())
        .collect()
}

/// Per-step assignment of `(group_label, zero_based_index, group_size)` for
/// the parallel groups declared in `def`. Steps outside any group are
/// absent from the map — the caller distinguishes "no group" (absent) from
/// "labelled group with size 1" (present, index = 0, size = 1).
///
/// The function takes a [`WorkflowDef`] rather than a manifest because
/// The compiler operates on a def: the manifest interchange lane calls
/// `to_def()` before lowering, so the assignments computed from the
/// def match exactly what the materialiser would compute from the same
/// manifest. The size is computed once up-front (rather than per-step) so
/// every member of a group reports the SAME size — without this, a step
/// that joined late in the iteration order would carry a size computed
/// against a yet-incomplete map, and the stamps would disagree.
fn compute_parallel_assignments(
    def: &WorkflowDef,
) -> std::collections::HashMap<String, (String, usize, usize)> {
    use std::collections::HashMap;
    let mut label_to_size: HashMap<String, usize> = HashMap::new();
    // First pass: count members of every label so the size is stable.
    for step in &def.steps {
        if let Some(label) = parallel_label(step.parallel_group.as_deref()) {
            *label_to_size.entry(label.to_string()).or_insert(0) += 1;
        }
    }
    // Second pass: assign each labelled step its zero-based index. The
    // first step to claim a label gets index 0, the next gets 1, etc.
    // This is a single-key counter rather than a `HashMap<String, usize>`
    // because two groups with the same name would otherwise collide on the
    // counter — the inner map gates the counter by label.
    let mut counters: HashMap<String, usize> = HashMap::new();
    let mut out: HashMap<String, (String, usize, usize)> = HashMap::new();
    for step in &def.steps {
        let Some(label) = parallel_label(step.parallel_group.as_deref()) else {
            continue;
        };
        let size = label_to_size[label];
        let counter = counters.entry(label.to_string()).or_insert(0);
        let index = *counter;
        *counter += 1;
        out.insert(step.id.clone(), (label.to_string(), index, size));
    }
    out
}

/// Stamp the parallel-group triple onto a materialised task's metadata.
///
/// Shared by the agent and the collect branch of the compiler so both rows
/// carry the same three keys. `None` (a step outside any labelled group)
/// writes nothing — byte-identical legacy rows.
fn stamp_parallel_group(meta: &mut serde_json::Value, assignment: Option<&(String, usize, usize)>) {
    let Some((group, index, size)) = assignment else {
        return;
    };
    let Some(obj) = meta.as_object_mut() else {
        return;
    };
    obj.insert(WORKFLOW_PARALLEL_GROUP_KEY.to_string(), json!(group));
    obj.insert(WORKFLOW_PARALLEL_INDEX_KEY.to_string(), json!(index));
    obj.insert(WORKFLOW_PARALLEL_SIZE_KEY.to_string(), json!(size));
}

pub(super) fn lower_session(
    graph: &mut CompiledLaunch,
    manifest: &crate::workflow::WorkflowManifest,
    inputs: &RunInputs,
    ordered: bool,
    clarify_ctx: Option<&ClarifyContext>,
    strategy: Option<&Strategy>,
) -> Result<()> {
    manifest.validate()?;
    let def = manifest.to_def();
    let order = if ordered {
        def.ordered_steps()?
    } else {
        def.validated_order()?
    };
    let missing = def.missing_vars(&inputs.args);
    if !missing.is_empty() {
        return Err(AlephError::invalid_input(format!(
            "Missing workflow arguments: {}",
            missing.join(", ")
        )));
    }
    if def.steps.iter().any(WorkflowStepDef::is_clarify)
        && !clarify_ctx.is_some_and(|ctx| {
            ctx.session_key == graph.root
                && !ctx.channel_id.trim().is_empty()
                && !ctx.conversation_id.trim().is_empty()
        })
    {
        return Err(AlephError::invalid_input(
            "A clarification step needs an interactive channel for its originating session",
        ));
    }
    let pins = manifest.step_pins();
    let lowering = WorkflowLowering {
        name: &def.name,
        inputs,
        team_id: "",
        clarify_ctx,
        // Only the immutable session snapshot carries verified outbound authority.
        notification_origin: None,
        pins: Some(&pins),
        strategy_frame: strategy.map(render_workflow_global_frame),
        origin_session: Some(&graph.root),
        parallel_assignments: compute_parallel_assignments(&def),
    };
    graph.tasks = order
        .into_iter()
        .map(|index| {
            let step = &def.steps[index];
            let deps = step.dependencies().into_iter().map(str::to_owned).collect();
            let mut task = lowering.task(step, deps);
            task.team_id = None;
            task.metadata[WORKFLOW_RUN_ID_KEY] = json!(graph.run_id);
            task.metadata[WORKFLOW_DEFINITION_REVISION_KEY] = json!(graph.revision);
            task
        })
        .collect();
    Ok(())
}

/// Reconstruct historical team workflows in compatibility tests only.
#[cfg(test)]
pub async fn materialize(
    def: &WorkflowDef,
    inputs: &RunInputs,
    team_id: &str,
    store: &dyn CoordTaskStore,
    clarify_ctx: Option<&ClarifyContext>,
    pins: Option<&std::collections::HashMap<String, StepPins>>,
    strategy: Option<&Strategy>,
    origin_session: Option<&str>,
) -> Result<MaterializedWorkflow> {
    materialize_bound(
        def,
        inputs,
        team_id,
        store,
        clarify_ctx,
        pins,
        strategy,
        origin_session,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn materialize_bound(
    def: &WorkflowDef,
    inputs: &RunInputs,
    team_id: &str,
    store: &dyn CoordTaskStore,
    clarify_ctx: Option<&ClarifyContext>,
    pins: Option<&std::collections::HashMap<String, StepPins>>,
    strategy: Option<&Strategy>,
    origin_session: Option<&str>,
    launch: Option<RunSpec>,
) -> Result<MaterializedWorkflow> {
    let order = def.validated_order()?;
    if def
        .steps
        .iter()
        .any(|step| matches!(step.kind, super::WorkflowStepKind::Swarm { .. }))
        && !launch
            .as_ref()
            .is_some_and(|spec| spec.snapshot["swarm_binding"].is_object())
    {
        return Err(crate::error::AlephError::invalid_input(
            "Swarm steps require an authorized workflow launch",
        ));
    }

    let lowering = WorkflowLowering {
        name: &def.name,
        inputs,
        team_id,
        clarify_ctx,
        notification_origin: if launch
            .as_ref()
            .is_some_and(|s| s.snapshot["ordered"] == true || s.parent_run.is_some())
        {
            None
        } else {
            clarify_ctx
        },
        pins,
        strategy_frame: strategy.map(render_workflow_global_frame),
        origin_session,
        parallel_assignments: compute_parallel_assignments(def),
    };

    let steps = order
        .into_iter()
        .map(|index| {
            let step = &def.steps[index];
            StepDraft {
                step_id: step.id.clone(),
                task: {
                    let mut task = lowering.task(step, Vec::new());
                    if launch
                        .as_ref()
                        .is_some_and(|s| matches!(s.target, RunTarget::Personal { .. }))
                    {
                        task.team_id = None;
                    }
                    if let Some(spec) = launch.as_ref().filter(|s| s.snapshot["ordered"] == true) {
                        task.metadata[WORKFLOW_DEFINITION_REVISION_KEY] =
                            spec.snapshot["revision"].clone();
                    }
                    task
                },
                depends_on: step.dependencies().into_iter().map(str::to_owned).collect(),
            }
        })
        .collect();
    let members = def
        .steps
        .iter()
        .filter(|step| step.kind.is_agent())
        .map(|step| (step.id.clone(), step.agent.clone()))
        .collect();
    let spec = launch.unwrap_or_else(|| RunSpec {
        kind: RunKind::Workflow,
        target: RunTarget::Team {
            team_id: team_id.to_owned(),
            members,
        },
        origin: RunOrigin {
            user: crate::gateway::visibility::ambient_principal().unwrap_or_default(),
            session: origin_session
                .or_else(|| clarify_ctx.map(|ctx| ctx.session_key.as_str()))
                .unwrap_or_default()
                .to_owned(),
            project: None,
            reply_to: clarify_ctx.map(|ctx| {
                json!({
                    "channel_id": ctx.channel_id,
                    "conversation_id": ctx.conversation_id,
                    "session_key": ctx.session_key,
                })
            }),
        },
        // Legacy launches have no caller-supplied retry key or authorization proof.
        request_id: uuid::Uuid::new_v4().to_string(),
        authorization_digest: String::new(),
        snapshot: json!({"definition": def, "input": inputs.input, "args": inputs.args}),
        parent_run: None,
        parent_step: None,
    });
    let receipt = store.commit_run(&spec, steps).await?;
    Ok(MaterializedWorkflow {
        run_id: receipt.run_id,
        task_ids: receipt.task_ids,
    })
}

#[cfg(test)]
/// Historical ordered team run fixture.
#[derive(Debug, Clone, Copy)]
pub struct OrderedWorkflowTarget<'a> {
    pub run_id: &'a str,
    pub definition_revision: &'a str,
    pub team_id: &'a str,
    pub origin_session: &'a str,
    /// Required for definitions containing a clarify step.
    pub clarify_ctx: Option<&'a ClarifyContext>,
    /// Per-step overrides from a registered manifest, if present.
    pub pins: Option<&'a HashMap<String, StepPins>>,
}

/// Atomically materialize an ordered workflow with a caller-reserved run ID.
/// An exact replay returns the existing task IDs in the original chain order.
/// Callers authorize the team, session and principal before creation or replay.
#[cfg(test)]
pub async fn materialize_ordered(
    def: &WorkflowDef,
    inputs: &RunInputs,
    target: &OrderedWorkflowTarget<'_>,
    store: &dyn CoordTaskStore,
) -> Result<MaterializedWorkflow> {
    let order = def.ordered_steps()?;
    let origin_session = target.origin_session.trim();
    if origin_session.is_empty() {
        return Err(AlephError::invalid_input(
            "ordered workflow requires an origin session",
        ));
    }
    if def.steps.iter().any(WorkflowStepDef::is_clarify)
        && !target.clarify_ctx.is_some_and(|ctx| {
            !ctx.channel_id.trim().is_empty()
                && !ctx.conversation_id.trim().is_empty()
                && ctx.session_key == origin_session
        })
    {
        return Err(AlephError::invalid_input(
            "ordered workflow clarification requires a channel and conversation for its origin session",
        ));
    }
    let lowering = WorkflowLowering {
        name: &def.name,
        inputs,
        team_id: target.team_id,
        clarify_ctx: target.clarify_ctx,
        notification_origin: None,
        pins: target.pins,
        strategy_frame: None,
        origin_session: Some(origin_session),
        parallel_assignments: HashMap::new(),
    };
    let inputs = order
        .into_iter()
        .map(|index| {
            let step = &def.steps[index];
            let mut task = lowering.task(
                step,
                step.dependencies().into_iter().map(str::to_owned).collect(),
            );
            task.metadata[WORKFLOW_RUN_ID_KEY] = json!(target.run_id);
            task.metadata[WORKFLOW_DEFINITION_REVISION_KEY] = json!(target.definition_revision);
            task
        })
        .collect();
    let tasks = store.create_workflow_tasks(target.run_id, inputs).await?;
    Ok(MaterializedWorkflow {
        run_id: target.run_id.to_string(),
        task_ids: tasks.into_iter().map(|task| task.id).collect(),
    })
}

struct WorkflowLowering<'a> {
    name: &'a str,
    inputs: &'a RunInputs,
    team_id: &'a str,
    clarify_ctx: Option<&'a ClarifyContext>,
    // Ordered runs use Loop for terminal delivery and keep the existing
    // embedded clarification route for the dispatcher's human gate.
    notification_origin: Option<&'a ClarifyContext>,
    pins: Option<&'a HashMap<String, StepPins>>,
    strategy_frame: Option<String>,
    origin_session: Option<&'a str>,
    parallel_assignments: HashMap<String, (String, usize, usize)>,
}

impl WorkflowLowering<'_> {
    fn task(&self, step: &WorkflowStepDef, blocked_by: Vec<CoordTaskId>) -> NewCoordTask {
        // The rendered prompt doubles as the clarify question.
        let rendered = render_prompt(&step.prompt, self.inputs);

        // A clarify step is owned by the sentinel and carries its awaiting
        // record in metadata; an agent step is owned by its agent. A collect
        // step is owned by ITS OWN sentinel (parallel to `__clarify__`) and
        // carries the reduce spec in metadata — there is no agent run, no
        // user question, just the runtime's own fold of upstream outputs.
        // All three keep the dispatcher-managed + workflow provenance tags.
        let (owner, metadata) = if step.is_clarify() {
            let ctx = self.clarify_ctx.cloned().unwrap_or_default();
            let clarify_meta = ClarifyTaskMeta {
                question: rendered.clone(),
                choices: step.choices.clone(),
                channel_id: ctx.channel_id,
                conversation_id: ctx.conversation_id,
                session_key: ctx.session_key,
            };
            (
                CLARIFY_OWNER.to_string(),
                json!({
                    MANAGED_BY_KEY: MANAGED_BY_DISPATCHER,
                    WORKFLOW_NAME_KEY: self.name,
                    WORKFLOW_STEP_KEY: step.id,
                    CLARIFY_META_KEY: clarify_meta.to_value(),
                }),
            )
        } else if matches!(step.kind, super::WorkflowStepKind::Swarm { .. }) {
            (
                crate::tasks::coordination::child_run::CHILD_OWNER.into(),
                json!({
                    MANAGED_BY_KEY:MANAGED_BY_DISPATCHER, WORKFLOW_NAME_KEY:self.name, WORKFLOW_STEP_KEY:step.id,
                }),
            )
        } else if step.kind.is_collect() {
            let collect_meta = crate::workflow::collect::CollectTaskMeta {
                collect_from: step.collect_from.clone(),
                reduce: step.reduce.unwrap_or_default(),
            };
            let mut meta = json!({
                MANAGED_BY_KEY: MANAGED_BY_DISPATCHER,
                WORKFLOW_NAME_KEY: self.name,
                WORKFLOW_STEP_KEY: step.id,
                crate::workflow::collect::COLLECT_META_KEY: collect_meta.to_value(),
            });
            // Parallel-group stamp: a collect step can still be a member of
            // a parallel group (a synth over a labelled fan-out is a real
            // shape), so the same labelling applies. `None` for an
            // ungrouped collect → byte-identical row.
            stamp_parallel_group(&mut meta, self.parallel_assignments.get(step.id.as_str()));
            (crate::workflow::collect::COLLECT_OWNER.to_string(), meta)
        } else {
            let mut meta = json!({
                MANAGED_BY_KEY: MANAGED_BY_DISPATCHER,
                WORKFLOW_NAME_KEY: self.name,
                WORKFLOW_STEP_KEY: step.id,
            });
            // Review-gated step: stamp the flag the dispatcher reads at
            // completion time to park the run in WaitingReview instead of
            // Completed. Absent for non-reviewed steps (byte-identical rows).
            if step.review {
                // Stamp the flag through the acceptance helper so the
                // dispatcher reads exactly the key shape that helper writes
                // (one writer, one shape — not a hand-rolled duplicate).
                meta =
                    crate::tasks::coordination::acceptance::with_lead_review_required(meta, true);
                if let Some(obj) = meta.as_object_mut() {
                    // The anchor demand rides the SAME metadata channel
                    // `task_create(require_grounding=…)` writes, so the review
                    // tools' existing bounce reads it with zero new plumbing.
                    // `validate()` already refuses grounding without review, so
                    // this is the only place it can be stamped.
                    if step.human_approval_required {
                        obj.insert("human_approval_required".into(), json!(true));
                    }
                    if step.require_grounding {
                        obj.insert(
                            crate::tasks::coordination::acceptance::REQUIRE_GROUNDING_METADATA_KEY
                                .to_string(),
                            json!(true),
                        );
                    }
                }
            }
            if let Some(mode) = step.execution_mode {
                meta[crate::tasks::coordination::EXECUTION_MODE_KEY] = json!(mode.id());
            }
            // Per-step pins (from the AWI manifest): model / effort / phase /
            // output-contract, stamped through the ONE carrier so a new pin
            // reaches metadata by adding a field rather than by remembering to
            // add a fourth block here. Pins the step does not set write
            // nothing → byte-identical rows.
            if let Some(step_pins) = self.pins.and_then(|m| m.get(step.id.as_str())) {
                step_pins.stamp(&mut meta);
            }
            // Run-global strategy frame: the same welded objective + cross-cutting
            // guardrails on every agent step (the DAG itself is the phase
            // structure, so no phase list). Absent when no strategy was planned.
            if let Some(frame) = self.strategy_frame.as_deref() {
                if let Some(obj) = meta.as_object_mut() {
                    obj.insert(WORKFLOW_STRATEGY_KEY.to_string(), json!(frame));
                }
            }
            // Parallel-group assignment: stamped onto every member of a
            // labelled parallel fan-out so `status` reporting can group them
            // the way the `.workflow.js` live view does. Steps outside any
            // group see `None` from `compute_parallel_assignments` and leave
            // their row byte-identical (no keys at all). Stamp only on agent
            // steps — clarify and collect carry the workflow provenance but
            // their row shape is different (clarify has CLARIFY_META_KEY,
            // collect is handled in the collect branch below), and parallel
            // grouping is meaningless on a step that does not run an agent.
            stamp_parallel_group(&mut meta, self.parallel_assignments.get(step.id.as_str()));
            // Per-step execution-budget overrides: stamped through the SAME
            // metadata helpers `task_create` uses, so the dispatcher's
            // existing consumers (`effective_timeout_secs` at launch,
            // `read_max_retries` on failure) pick them up with zero new
            // plumbing. `None` leaves the row byte-identical (helpers are
            // no-ops on None).
            let meta =
                crate::tasks::coordination::timeout::with_task_timeout(meta, step.timeout_seconds);
            let meta = crate::tasks::coordination::retry::with_max_retries(meta, step.max_retries);
            (step.agent.clone(), meta)
        };

        // Origin stamp: the originating channel captured at run start rides on
        // EVERY task (agent and clarify alike) so the dispatcher's settle sweep
        // can push the run's terminal summary back to the user (R5). Absent
        // when the run was launched non-interactively (byte-identical legacy
        // rows) — the sweep then stays silent for this run.
        let metadata = {
            // Readiness uses the stored flag for both agents and collect steps.
            let mut metadata = crate::tasks::coordination::acceptance::with_tolerate_failed_deps(
                metadata,
                step.tolerate_failed_deps,
            );
            if let Some(ctx) = self.notification_origin {
                if !ctx.channel_id.is_empty() && !ctx.conversation_id.is_empty() {
                    if let Some(obj) = metadata.as_object_mut() {
                        obj.insert(
                            WORKFLOW_ORIGIN_KEY.to_string(),
                            json!({
                                "channel_id": ctx.channel_id,
                                "conversation_id": ctx.conversation_id,
                            }),
                        );
                    }
                }
            }
            // Goal-tree budget anchor: the launching session captured at run
            // start rides on every task so the dispatcher's member runs enroll
            // into the creating session's goal tree budget (same key as
            // `task_create` / the workflow canvas). Absent when the run has no
            // session context (byte-identical legacy rows) — the children then
            // run unaccounted, exactly as before this anchor existed.
            if let Some(session) = self.origin_session.map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(obj) = metadata.as_object_mut() {
                    obj.insert(
                        crate::gateway::goal_budget::ORIGIN_SESSION_METADATA_KEY.to_string(),
                        json!(session),
                    );
                }
            }
            metadata
        };

        NewCoordTask {
            team_id: Some(self.team_id.to_owned()),
            // Keep the first colon as the downstream name/step boundary.
            subject: format!("{}:{}", sanitise_name(self.name), sanitise_name(&step.id)),
            description: rendered,
            owner: Some(owner),
            priority: Priority::Normal,
            blocked_by,
            metadata,
        }
    }
}

/// Epoch seconds, the unit [`WORKFLOW_NOTIFIED_KEY`] is stored in.
pub(crate) fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::coordination::{
        store::SqliteCoordTaskStore, CoordTaskStatus, CoordTaskUpdate,
    };
    use crate::workflow::def::WorkflowStepDef;
    use rusqlite::Connection;

    async fn setup_store() -> SqliteCoordTaskStore {
        let conn = Connection::open_in_memory().expect("open in-memory db");
        let store = SqliteCoordTaskStore::new(conn);
        store.migrate().await.expect("migrate");
        store
    }

    fn step(id: &str, agent: &str, deps: &[&str]) -> WorkflowStepDef {
        WorkflowStepDef {
            id: id.into(),
            agent: agent.into(),
            prompt: format!("handle {{input}} for {id}"),
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            kind: crate::workflow::def::WorkflowStepKind::Agent,
            choices: vec![],
            review: false,
            human_approval_required: false,
            require_grounding: false,
            tolerate_failed_deps: false,
            timeout_seconds: None,
            execution_mode: None,
            max_retries: None,
            parallel_group: None,
            collect_from: Vec::new(),
            reduce: None,
        }
    }

    fn clarify_step(id: &str, question: &str, choices: &[&str], deps: &[&str]) -> WorkflowStepDef {
        WorkflowStepDef {
            id: id.into(),
            agent: String::new(),
            prompt: question.into(),
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            kind: crate::workflow::def::WorkflowStepKind::Clarify,
            choices: choices.iter().map(|s| s.to_string()).collect(),
            review: false,
            human_approval_required: false,
            require_grounding: false,
            tolerate_failed_deps: false,
            timeout_seconds: None,
            execution_mode: None,
            max_retries: None,
            parallel_group: None,
            collect_from: Vec::new(),
            reduce: None,
        }
    }

    fn collect_step(id: &str, collect_from: &[&str]) -> WorkflowStepDef {
        WorkflowStepDef {
            id: id.into(),
            agent: String::new(),
            prompt: String::new(),
            depends_on: Vec::new(),
            kind: crate::workflow::def::WorkflowStepKind::Collect,
            choices: Vec::new(),
            review: false,
            human_approval_required: false,
            require_grounding: false,
            tolerate_failed_deps: false,
            timeout_seconds: None,
            execution_mode: None,
            max_retries: None,
            parallel_group: None,
            collect_from: collect_from.iter().map(|s| (*s).to_string()).collect(),
            reduce: None,
        }
    }

    fn linear_def() -> WorkflowDef {
        WorkflowDef {
            binding: Default::default(),
            name: "pipeline".into(),
            description: String::new(),
            steps: vec![
                step("gather", "researcher", &[]),
                step("write", "writer", &["gather"]),
            ],
        }
    }

    #[tokio::test]
    async fn session_collect_edges_reject_cycles_and_propagate_failure() {
        let mut def = linear_def();
        let mut join = collect_step("join", &["write", "gather", "write"]);
        join.depends_on = vec!["gather".into()];
        def.steps.insert(0, join);
        def.steps[2].depends_on = vec!["join".into()];
        assert!(def.validate().unwrap_err().to_string().contains("cycle"));
        def.steps[2].depends_on.clear();
        let mut graph = CompiledLaunch::new(
            "root",
            "actor",
            "scope",
            "message",
            "r1",
            ("agent", true),
            json!({}),
        )
        .unwrap();
        lower_session(
            &mut graph,
            &crate::workflow::WorkflowManifest::from_def(&def),
            &RunInputs::default(),
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(graph.tasks[2].blocked_by, ["gather", "write"]);
        assert_eq!(
            crate::workflow::collect::collect_task_meta(&graph.tasks[2].metadata)
                .unwrap()
                .collect_from,
            ["write", "gather", "write"]
        );
        let store = setup_store().await;
        let run = store.commit_launch(&graph).await.unwrap();
        let source = store.get_task(&run.task_ids[1]).await.unwrap().unwrap();
        crate::workflow::control::cancel_step(&store, &source)
            .await
            .unwrap();
        let join = store.get_task(&run.task_ids[2]).await.unwrap().unwrap();
        assert_eq!(join.status, CoordTaskStatus::Unsatisfiable);
    }

    #[tokio::test]
    async fn launch_loop_equivalence_and_general_dag() {
        use crate::tasks::coordination::CompiledLaunch;
        let mut def = linear_def();
        def.steps[0].human_approval_required = true;
        assert!(def.validate().is_err());
        def.steps[0].review = true;
        let build = |ordered: bool| {
            let mut graph = CompiledLaunch::new(
                "root",
                "actor",
                "scope",
                "message",
                "r1",
                ("agent", true),
                json!({}),
            )
            .unwrap();
            lower_session(
                &mut graph,
                &crate::workflow::WorkflowManifest::from_def(&def),
                &RunInputs::from_input("subject"),
                ordered,
                None,
                None,
            )
            .unwrap();
            graph
        };
        let ordinary = build(false);
        let ordered = build(true);
        assert_eq!(ordinary.run_id, ordered.run_id);
        assert_eq!(ordinary.tasks[0].metadata["human_approval_required"], true);
        assert!(ordinary.tasks[1]
            .metadata
            .get("human_approval_required")
            .is_none());
        assert!(ordinary.tasks.iter().all(|t| t.team_id.is_none()));
        for (left, right) in ordinary.tasks.iter().zip(&ordered.tasks) {
            assert_eq!(left.blocked_by, right.blocked_by);
            assert_eq!(left.description, right.description);
            assert_eq!(left.metadata, right.metadata);
            assert_eq!(left.metadata[WORKFLOW_DEFINITION_REVISION_KEY], "r1");
            assert_eq!(
                left.metadata[crate::gateway::goal_budget::ORIGIN_SESSION_METADATA_KEY],
                "root"
            );
        }
        let store = setup_store().await;
        assert_eq!(
            store.commit_launch(&ordinary).await.unwrap(),
            store.commit_launch(&ordered).await.unwrap()
        );
    }
    #[tokio::test]
    async fn same_template_on_another_team_keeps_output_work_and_review_separate() {
        let store = setup_store().await;
        let mut def = linear_def();
        def.steps.push(step("review", "editor", &["gather"]));
        let inputs = RunInputs::default();
        let old = materialize(&def, &inputs, "team-a", &store, None, None, None, None)
            .await
            .unwrap();
        let states = [
            CoordTaskStatus::Completed,
            CoordTaskStatus::InProgress,
            CoordTaskStatus::WaitingReview,
        ];
        for (id, status) in old.task_ids.iter().zip(&states) {
            store
                .update_task(
                    id,
                    CoordTaskUpdate {
                        status: Some(status.clone()),
                        result: (*status == CoordTaskStatus::Completed)
                            .then(|| "old output".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
        let fresh = materialize(&def, &inputs, "team-b", &store, None, None, None, None)
            .await
            .unwrap();
        assert_ne!(old.run_id, fresh.run_id);
        for (id, status) in old.task_ids.iter().zip(states) {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(task.team_id.as_deref(), Some("team-a"));
            assert_eq!(task.status, status);
            if status == CoordTaskStatus::Completed {
                assert_eq!(task.result.as_deref(), Some("old output"));
            }
        }
        for (index, id) in fresh.task_ids.iter().enumerate() {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(task.team_id.as_deref(), Some("team-b"));
            assert_eq!(
                task.status,
                if index == 0 {
                    CoordTaskStatus::Pending
                } else {
                    CoordTaskStatus::Blocked
                }
            );
            assert!(task.result.is_none());
            assert!(task
                .dependencies
                .iter()
                .all(|dep| fresh.task_ids.contains(dep)));
        }
    }

    #[tokio::test]
    async fn commit_run_is_atomic_across_connections() {
        let db = tempfile::NamedTempFile::new().unwrap();
        let bus = std::sync::Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
        let store = SqliteCoordTaskStore::new(Connection::open(db.path()).unwrap())
            .with_event_bus(bus.clone());
        store.migrate().await.unwrap();
        let reader = Connection::open(db.path()).unwrap();
        reader
            .execute_batch(
                "CREATE TRIGGER fail_second BEFORE INSERT ON coord_tasks
            WHEN (SELECT count(*) FROM coord_tasks) = 1
            BEGIN SELECT RAISE(ABORT, 'second step failed'); END;",
            )
            .unwrap();
        let mut rx = bus.subscribe();
        let err = materialize(
            &linear_def(),
            &RunInputs::default(),
            "team",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .err()
        .unwrap();
        assert!(err.to_string().contains("second step failed"), "{err}");
        let (runs, tasks, edges): (i64, i64, i64) = reader
            .query_row(
                "SELECT (SELECT count(*) FROM coord_workflow_runs),
                    (SELECT count(*) FROM coord_tasks),
                    (SELECT count(*) FROM coord_task_dependencies)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        let mut events = 0;
        while rx.try_recv().is_ok() {
            events += 1;
        }
        assert_eq!((runs, tasks, edges, events), (0, 0, 0, 0));
        let bindings: i64 = reader
            .query_row(
                "SELECT (SELECT count(*) FROM coord_runs) + (SELECT count(*) FROM coord_run_steps)",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bindings, 0);
    }

    #[tokio::test]
    async fn ordered_workflow_gates_failure_and_human_review() {
        use crate::gateway::goal_budget::ORIGIN_SESSION_METADATA_KEY;
        use crate::tasks::coordination::acceptance::lead_review_required;

        let store = setup_store().await;
        let mut def = linear_def();
        def.steps[1].depends_on = vec!["review".into()];
        let mut review = step("review", "lead", &["clarify"]);
        review.review = true;
        def.steps.push(review);
        def.steps.push(clarify_step(
            "clarify",
            "Which {input}?",
            &["blue"],
            &["gather"],
        ));
        let route = ClarifyContext {
            channel_id: "channel".into(),
            conversation_id: "conversation".into(),
            session_key: "session".into(),
        };
        let pins = HashMap::from([(
            "review".into(),
            StepPins {
                model: Some("provider/model".into()),
                ..Default::default()
            },
        )]);
        let mut target = OrderedWorkflowTarget {
            run_id: "human-gates",
            definition_revision: "rev-1",
            team_id: "team-1",
            origin_session: "session",
            clarify_ctx: Some(&route),
            pins: Some(&pins),
        };
        let inputs = RunInputs::from_input("colour");
        let mat = materialize_ordered(&def, &inputs, &target, &store)
            .await
            .unwrap();
        let [gather, clarify, review, write] = mat.task_ids.as_slice() else {
            panic!("expected all four stages in chain order")
        };
        for (id, predecessor, step_id) in [
            (gather, None, "gather"),
            (clarify, Some(gather), "clarify"),
            (review, Some(clarify), "review"),
            (write, Some(review), "write"),
        ] {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(task.metadata[WORKFLOW_STEP_KEY], step_id);
            assert_eq!(task.metadata[WORKFLOW_RUN_ID_KEY], target.run_id);
            assert_eq!(
                task.metadata[WORKFLOW_DEFINITION_REVISION_KEY],
                target.definition_revision
            );
            assert_eq!(
                task.metadata[ORIGIN_SESSION_METADATA_KEY],
                target.origin_session
            );
            assert_eq!(task.metadata[MANAGED_BY_KEY], MANAGED_BY_DISPATCHER);
            assert_eq!(
                task.dependencies,
                predecessor.cloned().into_iter().collect::<Vec<_>>()
            );
            assert_eq!(
                task.status,
                if predecessor.is_some() {
                    CoordTaskStatus::Blocked
                } else {
                    CoordTaskStatus::Pending
                }
            );
            assert!(workflow_origin(&task.metadata).is_none());
        }
        let clarify_row = store.get_task(clarify).await.unwrap().unwrap();
        let meta = ClarifyTaskMeta::from_metadata(&clarify_row.metadata).unwrap();
        assert_eq!(meta.question, "Which colour?");
        assert_eq!(meta.choices, ["blue"]);
        assert_eq!(meta.channel_id, route.channel_id);
        assert_eq!(meta.conversation_id, route.conversation_id);
        assert_eq!(meta.session_key, route.session_key);
        let review_row = store.get_task(review).await.unwrap().unwrap();
        assert!(lead_review_required(&review_row.metadata));
        assert_eq!(review_row.metadata[WORKFLOW_MODEL_KEY], "provider/model");
        def.steps.reverse();
        assert_eq!(
            materialize_ordered(&def, &inputs, &target, &store)
                .await
                .unwrap(),
            mat
        );

        for (current, status, next, next_status) in [
            (
                gather,
                CoordTaskStatus::Completed,
                clarify,
                CoordTaskStatus::Pending,
            ),
            (
                clarify,
                CoordTaskStatus::Paused,
                review,
                CoordTaskStatus::Blocked,
            ),
            (
                clarify,
                CoordTaskStatus::Completed,
                review,
                CoordTaskStatus::Pending,
            ),
            (
                review,
                CoordTaskStatus::WaitingReview,
                write,
                CoordTaskStatus::Blocked,
            ),
            (
                review,
                CoordTaskStatus::Completed,
                write,
                CoordTaskStatus::Pending,
            ),
        ] {
            store
                .update_task(
                    current,
                    CoordTaskUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                store.get_task(next).await.unwrap().unwrap().status,
                next_status
            );
        }

        for (run_id, status) in [
            ("failed", CoordTaskStatus::Failed),
            ("cancelled", CoordTaskStatus::Cancelled),
        ] {
            target.run_id = run_id;
            let mat = materialize_ordered(&def, &inputs, &target, &store)
                .await
                .unwrap();
            store
                .update_task(
                    &mat.task_ids[0],
                    CoordTaskUpdate {
                        status: Some(status),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                store
                    .get_task(&mat.task_ids[1])
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                CoordTaskStatus::Unsatisfiable
            );
            assert!(store
                .get_newly_unblocked(&mat.task_ids[0])
                .await
                .unwrap()
                .is_empty());
        }
    }

    #[tokio::test]
    async fn materialize_ordered_rejects_missing_or_mismatched_clarification_route() {
        use crate::tasks::coordination::CoordTaskFilter;

        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "clarification".into(),
            description: String::new(),
            steps: vec![clarify_step("clarify", "Which colour?", &[], &[])],
        };
        let bad_session = ClarifyContext {
            channel_id: "channel".into(),
            conversation_id: "conversation".into(),
            session_key: "another-session".into(),
        };
        let blank_channel = ClarifyContext {
            channel_id: " ".into(),
            conversation_id: "conversation".into(),
            session_key: "session".into(),
        };
        for clarify_ctx in [None, Some(&bad_session), Some(&blank_channel)] {
            let target = OrderedWorkflowTarget {
                run_id: "routed",
                definition_revision: "rev-1",
                team_id: "team-1",
                origin_session: "session",
                clarify_ctx,
                pins: None,
            };
            let error = materialize_ordered(&def, &RunInputs::default(), &target, &store)
                .await
                .unwrap_err();
            assert!(error
                .to_string()
                .contains("clarification requires a channel and conversation"));
        }
        assert!(store
            .list_tasks(CoordTaskFilter::default())
            .await
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn agent_step_lowers_execution_mode() {
        let store = setup_store().await;
        let mut def = linear_def();
        def.steps[0].execution_mode = Some(crate::config::types::policies::SessionMode::Code);
        let mat = materialize(
            &def,
            &RunInputs::from_input("topic"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let task = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert_eq!(task.metadata["execution_mode"], "code");
        let next = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert!(next.metadata.get("execution_mode").is_none());
    }

    #[tokio::test]
    async fn materialize_creates_one_task_per_step() {
        let store = setup_store().await;
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("the topic"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .expect("materialise");
        assert_eq!(mat.task_ids.len(), 2);
    }

    #[tokio::test]
    async fn materialize_substitutes_input_and_tags_dispatcher() {
        let store = setup_store().await;
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("quantum computing"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        let first = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert_eq!(first.subject, "pipeline:gather");
        assert_eq!(first.description, "handle quantum computing for gather");
        assert_eq!(first.owner.as_deref(), Some("researcher"));
        assert_eq!(
            first.metadata.get(MANAGED_BY_KEY).and_then(|v| v.as_str()),
            Some(MANAGED_BY_DISPATCHER)
        );
        assert_eq!(
            first.metadata.get("workflow_step").and_then(|v| v.as_str()),
            Some("gather")
        );
    }

    #[tokio::test]
    async fn materialize_stamps_one_run_id_on_every_task() {
        let store = setup_store().await;
        let first = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(!first.run_id.is_empty(), "run id is minted");
        for id in &first.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(
                task.metadata
                    .get(WORKFLOW_RUN_ID_KEY)
                    .and_then(|v| v.as_str()),
                Some(first.run_id.as_str()),
                "every task carries the run id"
            );
        }
        // A second run of the same template mints a distinct identity.
        let second = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_ne!(first.run_id, second.run_id, "runs are distinguishable");
    }

    #[tokio::test]
    async fn materialize_wires_dependency_so_dependent_is_blocked() {
        let store = setup_store().await;
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        // task_ids[0] is "gather" (root), [1] is "write" (depends on gather).
        let root = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        let dependent = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert_eq!(root.status, CoordTaskStatus::Pending, "root has no deps");
        assert_eq!(
            dependent.status,
            CoordTaskStatus::Blocked,
            "dependent waits on gather"
        );

        // Completing the root unblocks the dependent.
        store
            .update_task(
                &mat.task_ids[0],
                crate::tasks::coordination::CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Completed),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let after = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert_eq!(after.status, CoordTaskStatus::Pending);
    }

    #[tokio::test]
    async fn materialize_collapses_duplicate_dependency() {
        // A step listing the same dependency twice must NOT emit a duplicate
        // (task_id, depends_on) edge — that would hit the dependency table's
        // PRIMARY KEY and abort materialisation. `validate()` allows the
        // duplicate (it is semantically a no-op), so the compiler collapses it.
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "dup".into(),
            description: String::new(),
            steps: vec![step("a", "w", &[]), step("b", "w", &["a", "a"])],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "t",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .expect("duplicate dep collapses instead of aborting");
        assert_eq!(mat.task_ids.len(), 2);
        let dependent = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert_eq!(dependent.subject, "dup:b");
        assert_eq!(dependent.status, CoordTaskStatus::Blocked);
    }

    #[tokio::test]
    async fn materialize_rejects_invalid_def() {
        let store = setup_store().await;
        let mut def = linear_def();
        def.steps[1].depends_on = vec!["ghost".into()];
        assert!(materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn materialize_diamond_orders_dependencies_first() {
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "diamond".into(),
            description: String::new(),
            steps: vec![
                step("a", "w", &[]),
                step("b", "w", &["a"]),
                step("c", "w", &["a"]),
                step("d", "w", &["b", "c"]),
            ],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "t",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(mat.task_ids.len(), 4);
        // The final task "d" must be blocked until both b and c complete.
        let last = store
            .get_task(mat.task_ids.last().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.subject, "diamond:d");
        assert_eq!(last.status, CoordTaskStatus::Blocked);
    }

    #[tokio::test]
    async fn materialize_clarify_step_stamps_owner_and_meta() {
        use crate::workflow::clarify::{ClarifyContext, ClarifyTaskMeta, CLARIFY_OWNER};
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "deploy".into(),
            description: String::new(),
            steps: vec![
                clarify_step("ask", "Deploy to {input}?", &["staging", "prod"], &[]),
                step("run", "deployer", &["ask"]),
            ],
        };
        let ctx = ClarifyContext {
            channel_id: "telegram".into(),
            conversation_id: "user-1".into(),
            session_key: "telegram:bot:1:user-1".into(),
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("us-east"),
            "team-1",
            &store,
            Some(&ctx),
            None,
            None,
            None,
        )
        .await
        .unwrap();

        let ask = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        // Owned by the sentinel — never routed to a team member.
        assert_eq!(ask.owner.as_deref(), Some(CLARIFY_OWNER));
        // The awaiting record carries the rendered question, choices, and the
        // originating channel address.
        let meta = ClarifyTaskMeta::from_metadata(&ask.metadata).expect("clarify meta present");
        assert_eq!(meta.question, "Deploy to us-east?");
        assert_eq!(meta.choices, vec!["staging", "prod"]);
        assert_eq!(meta.channel_id, "telegram");
        assert_eq!(meta.session_key, "telegram:bot:1:user-1");

        // The downstream agent step waits on the clarify answer.
        let run = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert_eq!(run.status, CoordTaskStatus::Blocked);
    }

    #[tokio::test]
    async fn materialize_review_step_stamps_lead_review_flag() {
        use crate::tasks::coordination::acceptance::{
            lead_review_required, LEAD_REVIEW_METADATA_KEY,
        };
        let store = setup_store().await;
        let mut def = linear_def();
        def.steps[1].review = true;
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        // Non-reviewed step: no flag key at all (byte-identical to legacy rows).
        let first = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert!(first.metadata.get(LEAD_REVIEW_METADATA_KEY).is_none());
        assert!(!lead_review_required(&first.metadata));

        // Reviewed step: flag stamped true alongside the dispatcher marker.
        let second = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert!(lead_review_required(&second.metadata));
        assert_eq!(
            second.metadata.get(MANAGED_BY_KEY).and_then(|v| v.as_str()),
            Some(MANAGED_BY_DISPATCHER)
        );
    }

    /// The tolerant-fan-in flag only exists at run time as a metadata stamp:
    /// readiness is derived from the stored row + its edges, and that
    /// derivation never sees the template. An unstamped step must stay
    /// byte-identical (no key at all), or every legacy row acquires a field.
    #[tokio::test]
    async fn materialize_tolerant_step_stamps_the_readiness_flag() {
        use crate::tasks::coordination::acceptance::{
            tolerate_failed_deps, TOLERATE_FAILED_DEPS_METADATA_KEY,
        };
        let store = setup_store().await;
        let mut def = linear_def();
        def.steps[1].tolerate_failed_deps = true;
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        let first = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert!(
            first
                .metadata
                .get(TOLERATE_FAILED_DEPS_METADATA_KEY)
                .is_none(),
            "an ordinary step's row carries no key (byte-identical legacy row)"
        );
        assert!(!tolerate_failed_deps(&first.metadata));

        let second = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert!(
            tolerate_failed_deps(&second.metadata),
            "the tolerant step's row carries the stamp the store reads: {:?}",
            second.metadata
        );
        assert_eq!(
            second.metadata.get(MANAGED_BY_KEY).and_then(|v| v.as_str()),
            Some(MANAGED_BY_DISPATCHER)
        );
    }
    #[tokio::test]
    async fn materialize_clarify_without_context_has_empty_address() {
        use crate::workflow::clarify::ClarifyTaskMeta;
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "wf".into(),
            description: String::new(),
            steps: vec![clarify_step("ask", "Which file?", &[], &[])],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "t",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let ask = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        let meta = ClarifyTaskMeta::from_metadata(&ask.metadata).expect("clarify meta present");
        assert!(meta.channel_id.is_empty());
        assert!(meta.session_key.is_empty());
    }

    #[tokio::test]
    async fn materialize_stamps_per_step_model_override() {
        // A pins map keyed by step id stamps WORKFLOW_MODEL_KEY onto exactly
        // the matching agent step; an unlisted step stays byte-identical (no
        // key), so non-overridden runs keep the agent's default model.
        let store = setup_store().await;
        let mut pins = std::collections::HashMap::new();
        pins.insert(
            "gather".to_string(),
            StepPins {
                model: Some("opus".into()),
                ..Default::default()
            },
        );
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            Some(&pins),
            None,
            None,
        )
        .await
        .unwrap();

        let gather = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert_eq!(
            gather
                .metadata
                .get(WORKFLOW_MODEL_KEY)
                .and_then(|v| v.as_str()),
            Some("opus"),
            "listed step carries its model override"
        );
        let write = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert!(
            write.metadata.get(WORKFLOW_MODEL_KEY).is_none(),
            "unlisted step has no override key (legacy byte-identical row)"
        );
    }

    #[test]
    fn workflow_model_override_parses_raw_and_qualified() {
        use crate::gateway::model_override::ModelOverride;
        // Bare model → Raw (registry resolves the provider).
        let raw = workflow_model_override(&json!({ WORKFLOW_MODEL_KEY: "opus" }));
        assert_eq!(
            raw,
            Some(ModelOverride::Raw {
                model: "opus".into()
            })
        );
        // "provider/model" → Qualified (both pinned).
        let qual = workflow_model_override(&json!({ WORKFLOW_MODEL_KEY: "openai/gpt-5" }));
        assert_eq!(
            qual,
            Some(ModelOverride::Qualified {
                provider: "openai".into(),
                model: "gpt-5".into(),
            })
        );
        // Missing / empty → None (run stays on the default model).
        assert!(workflow_model_override(&json!({})).is_none());
        assert!(workflow_model_override(&json!({ WORKFLOW_MODEL_KEY: "  " })).is_none());
    }

    #[tokio::test]
    async fn materialize_stamps_per_step_effort_override() {
        // A pins map keyed by step id stamps WORKFLOW_EFFORT_KEY onto exactly
        // the matching agent step; an unlisted step stays byte-identical (no
        // key) — the exact WORKFLOW_MODEL_KEY contract.
        let store = setup_store().await;
        let mut pins = std::collections::HashMap::new();
        pins.insert(
            "gather".to_string(),
            StepPins {
                effort: Some("max".into()),
                ..Default::default()
            },
        );
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            Some(&pins),
            None,
            None,
        )
        .await
        .unwrap();

        let gather = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert_eq!(
            gather
                .metadata
                .get(WORKFLOW_EFFORT_KEY)
                .and_then(|v| v.as_str()),
            Some("max"),
            "listed step carries its effort override"
        );
        // The dispatcher-side reader normalises the .workflow.js vocabulary
        // through the unversioned workflow vocabulary ("max" → High).
        assert_eq!(
            workflow_effort_think_level(&gather.metadata),
            Some(crate::agents::thinking::ThinkLevel::High)
        );
        let write = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert!(
            write.metadata.get(WORKFLOW_EFFORT_KEY).is_none(),
            "unlisted step has no override key (legacy byte-identical row)"
        );
        assert!(workflow_effort_think_level(&write.metadata).is_none());
    }

    #[test]
    fn workflow_effort_think_level_normalizes_and_rejects() {
        use crate::agents::thinking::ThinkLevel;
        assert_eq!(
            workflow_effort_think_level(&json!({ WORKFLOW_EFFORT_KEY: "low" })),
            Some(ThinkLevel::Low)
        );
        assert_eq!(
            workflow_effort_think_level(&json!({ WORKFLOW_EFFORT_KEY: "xhigh" })),
            Some(ThinkLevel::XHigh)
        );
        assert_eq!(
            workflow_effort_think_level(&json!({ WORKFLOW_EFFORT_KEY: "max" })),
            Some(ThinkLevel::High)
        );
        // Missing / unknown → None (run keeps the default depth).
        assert!(workflow_effort_think_level(&json!({})).is_none());
        assert!(workflow_effort_think_level(&json!({ WORKFLOW_EFFORT_KEY: "turbo" })).is_none());
    }

    #[tokio::test]
    async fn materialize_stamps_strategy_frame_on_agent_steps_only() {
        let store = setup_store().await;
        let strategy = crate::strategy::Strategy {
            objective: "ship the pipeline".into(),
            approach: "incremental".into(),
            phases: vec!["phase a".into(), "phase b".into()],
            guardrails: vec!["no network in tests".into()],
            success_criteria: "all green".into(),
            goal_id: None,
        };
        let mut def = linear_def();
        def.steps
            .push(clarify_step("ask", "which mode?", &["A", "B"], &["gather"]));

        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            Some(&strategy),
            None,
        )
        .await
        .unwrap();

        let mut saw_agent_stamp = false;
        let mut saw_clarify_stamp = false;
        for id in &mat.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            let stamped = task
                .metadata
                .get(WORKFLOW_STRATEGY_KEY)
                .and_then(|v| v.as_str());
            if task.owner.as_deref() == Some(CLARIFY_OWNER) {
                saw_clarify_stamp |= stamped.is_some();
            } else if let Some(frame) = stamped {
                saw_agent_stamp = true;
                // Global frame = objective + guardrails, NO phase list.
                assert!(frame.contains("ship the pipeline"));
                assert!(!frame.contains("phase a"));
            }
        }
        assert!(saw_agent_stamp, "agent steps must carry the strategy frame");
        assert!(!saw_clarify_stamp, "clarify steps must NOT be stamped");
    }

    #[tokio::test]
    async fn materialize_stamps_per_step_timeout_and_retries() {
        use crate::tasks::coordination::retry::read_max_retries;
        use crate::tasks::coordination::timeout::effective_timeout_secs;
        let store = setup_store().await;
        let mut def = linear_def();
        def.steps[0].timeout_seconds = Some(1800);
        def.steps[0].max_retries = Some(0);
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        // The overridden step carries both keys, readable through the exact
        // dispatcher-side consumers.
        let gather = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert_eq!(effective_timeout_secs(&gather.metadata, 600), 1800);
        assert_eq!(read_max_retries(&gather.metadata), Some(0));

        // The unlisted step stays byte-identical (global defaults apply).
        let write = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert!(write.metadata.get("timeout_secs").is_none());
        assert!(write.metadata.get("max_retries").is_none());
        assert_eq!(effective_timeout_secs(&write.metadata, 600), 600);
    }

    #[tokio::test]
    async fn materialize_stamps_origin_on_every_task() {
        use crate::workflow::clarify::ClarifyContext;
        let store = setup_store().await;
        let ctx = ClarifyContext {
            channel_id: "telegram".into(),
            conversation_id: "user-1".into(),
            session_key: "telegram:bot:1:user-1".into(),
        };
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            Some(&ctx),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        for id in &mat.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(
                workflow_origin(&task.metadata),
                Some(("telegram".to_string(), "user-1".to_string())),
                "every task carries the origin stamp"
            );
        }
        // Non-interactive runs stay byte-identical (no origin key).
        let silent = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        for id in &silent.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert!(task.metadata.get(WORKFLOW_ORIGIN_KEY).is_none());
            assert!(workflow_origin(&task.metadata).is_none());
        }
    }

    #[tokio::test]
    async fn materialize_stamps_origin_session_on_every_task() {
        use crate::gateway::goal_budget::origin_session_from_metadata;
        let store = setup_store().await;
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            Some("channel:telegram:user-1"),
        )
        .await
        .unwrap();
        for id in &mat.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(
                origin_session_from_metadata(&task.metadata).as_deref(),
                Some("channel:telegram:user-1"),
                "every task carries the goal-budget anchor"
            );
        }
        // No session context → byte-identical rows (no key at all).
        let silent = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        for id in &silent.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert!(origin_session_from_metadata(&task.metadata).is_none());
        }
    }

    #[tokio::test]
    async fn materialize_without_strategy_is_byte_identical() {
        let store = setup_store().await;
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        for id in &mat.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert!(task.metadata.get(WORKFLOW_STRATEGY_KEY).is_none());
        }
    }

    #[tokio::test]
    async fn materialize_stamps_phase_and_schema_pins() {
        // `phase` and `schema` ride the same StepPins carrier as model/effort.
        // Phase feeds grouped `status` reporting; schema feeds the handoff's
        // `## Output Contract` section. An unpinned step stays byte-identical.
        let store = setup_store().await;
        let mut pins = std::collections::HashMap::new();
        pins.insert(
            "gather".to_string(),
            StepPins {
                phase: Some("Scan".into()),
                schema: Some(json!({"type": "object", "required": ["paths"]})),
                ..Default::default()
            },
        );
        let mat = materialize(
            &linear_def(),
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            Some(&pins),
            None,
            None,
        )
        .await
        .unwrap();

        let gather = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert_eq!(
            gather
                .metadata
                .get(WORKFLOW_PHASE_KEY)
                .and_then(|v| v.as_str()),
            Some("Scan")
        );
        assert_eq!(
            gather
                .metadata
                .get(WORKFLOW_SCHEMA_KEY)
                .and_then(|v| v.get("required")),
            Some(&json!(["paths"]))
        );
        let write = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert!(write.metadata.get(WORKFLOW_PHASE_KEY).is_none());
        assert!(write.metadata.get(WORKFLOW_SCHEMA_KEY).is_none());
    }

    #[test]
    fn step_pins_census_is_exhaustive_and_stamp_covers_it() {
        // `census()` destructures exhaustively, so a new StepPins field is a
        // compile error until it is named there. This test closes the second
        // half: every named pin must actually LAND in metadata when stamped —
        // a field that is censused but not stamped would report itself as
        // carried while writing nothing (the `effort` failure shape, one layer
        // down).
        let pins = StepPins {
            model: Some("opus".into()),
            effort: Some("max".into()),
            phase: Some("Scan".into()),
            schema: Some(json!({"type": "object"})),
        };
        let mut meta = json!({});
        pins.stamp(&mut meta);
        let obj = meta.as_object().unwrap();
        assert_eq!(
            pins.census(),
            StepPins::all_fields(),
            "fully-set = full census"
        );
        for field in StepPins::all_fields() {
            let key = match field {
                "model" => WORKFLOW_MODEL_KEY,
                "effort" => WORKFLOW_EFFORT_KEY,
                "phase" => WORKFLOW_PHASE_KEY,
                "schema" => WORKFLOW_SCHEMA_KEY,
                other => panic!("StepPins grew `{other}` with no metadata key mapping"),
            };
            assert!(obj.contains_key(key), "pin `{field}` did not stamp `{key}`");
        }
        // Blank strings are "unset spelled differently" — nothing lands.
        let mut blank_meta = json!({});
        StepPins {
            model: Some("  ".into()),
            ..Default::default()
        }
        .stamp(&mut blank_meta);
        assert!(blank_meta.as_object().unwrap().is_empty());
    }

    // ---- Parallel group materialisation ------------------------------------

    /// Two steps sharing a `parallel_group` label are stamped with
    /// `[workflow_parallel_group, workflow_parallel_index, workflow_parallel_size]`,
    /// and each member's index matches its position in the steps array.
    /// Unrelated steps carry no group keys — byte-identical legacy rows.
    #[tokio::test]
    async fn materialize_stamps_parallel_group_on_sibling_steps() {
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "fanout".into(),
            description: String::new(),
            steps: vec![
                step("root", "w", &[]),
                {
                    let mut s = step("a", "w", &["root"]);
                    s.parallel_group = Some("scan".into());
                    s
                },
                {
                    let mut s = step("b", "w", &["root"]);
                    s.parallel_group = Some("scan".into());
                    s
                },
            ],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let root = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert!(
            root.metadata.get(WORKFLOW_PARALLEL_GROUP_KEY).is_none(),
            "ungrouped step has no group key (byte-identical legacy row)"
        );
        let a = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        let b = store.get_task(&mat.task_ids[2]).await.unwrap().unwrap();
        for (task, expected_idx) in [(&a, 0usize), (&b, 1usize)] {
            assert_eq!(
                task.metadata
                    .get(WORKFLOW_PARALLEL_GROUP_KEY)
                    .and_then(|v| v.as_str()),
                Some("scan"),
                "group label rides with the member"
            );
            assert_eq!(
                task.metadata
                    .get(WORKFLOW_PARALLEL_INDEX_KEY)
                    .and_then(|v| v.as_u64()),
                Some(expected_idx as u64),
                "zero-based index matches position"
            );
            assert_eq!(
                task.metadata
                    .get(WORKFLOW_PARALLEL_SIZE_KEY)
                    .and_then(|v| v.as_u64()),
                Some(2),
                "size is the SAME on every member (no per-step recomputation)"
            );
        }
    }

    /// A single-member parallel group still gets the keys — the labelling is
    /// the author's intent, the count is informational. Not recognising a
    /// one-member group would make "this is a labelled solo step" silently
    /// invisible, which is the byte-identical legacy shape.
    #[tokio::test]
    async fn materialize_stamps_parallel_group_on_a_solo_step() {
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "solo".into(),
            description: String::new(),
            steps: vec![step("a", "w", &[]), {
                let mut s = step("solo", "w", &["a"]);
                s.parallel_group = Some("scan".into());
                s
            }],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let solo = store.get_task(&mat.task_ids[1]).await.unwrap().unwrap();
        assert_eq!(
            solo.metadata
                .get(WORKFLOW_PARALLEL_GROUP_KEY)
                .and_then(|v| v.as_str()),
            Some("scan")
        );
        assert_eq!(
            solo.metadata
                .get(WORKFLOW_PARALLEL_INDEX_KEY)
                .and_then(|v| v.as_u64()),
            Some(0)
        );
        assert_eq!(
            solo.metadata
                .get(WORKFLOW_PARALLEL_SIZE_KEY)
                .and_then(|v| v.as_u64()),
            Some(1),
            "a solo group has size 1"
        );
    }

    /// Two parallel groups side-by-side do NOT cross-share their index
    /// counters — the second group's first member gets index 0, not index 1.
    /// A single-key counter would silently merge them.
    #[tokio::test]
    async fn parallel_groups_keep_separate_indexes_per_label() {
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "two-fans".into(),
            description: String::new(),
            steps: vec![
                step("root", "w", &[]),
                {
                    let mut s = step("a1", "w", &["root"]);
                    s.parallel_group = Some("scan".into());
                    s
                },
                {
                    let mut s = step("a2", "w", &["root"]);
                    s.parallel_group = Some("scan".into());
                    s
                },
                {
                    let mut s = step("b1", "w", &["root"]);
                    s.parallel_group = Some("review".into());
                    s
                },
            ],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        // tasks 1,2 = scan; task 3 = review
        let scan_members: Vec<&CoordTaskId> = mat.task_ids.iter().take(3).skip(1).collect();
        let review_member = &mat.task_ids[3];
        for (i, id) in scan_members.iter().enumerate() {
            let t = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(
                t.metadata
                    .get(WORKFLOW_PARALLEL_INDEX_KEY)
                    .and_then(|v| v.as_u64()),
                Some(i as u64),
                "scan group member {} has index {}",
                i,
                i
            );
        }
        let review = store.get_task(review_member).await.unwrap().unwrap();
        assert_eq!(
            review
                .metadata
                .get(WORKFLOW_PARALLEL_INDEX_KEY)
                .and_then(|v| v.as_u64()),
            Some(0),
            "review group starts its own index counter at 0"
        );
        assert_eq!(
            review
                .metadata
                .get(WORKFLOW_PARALLEL_GROUP_KEY)
                .and_then(|v| v.as_str()),
            Some("review")
        );
        assert_eq!(
            review
                .metadata
                .get(WORKFLOW_PARALLEL_SIZE_KEY)
                .and_then(|v| v.as_u64()),
            Some(1)
        );
    }

    /// `parallel_groups_for` is pure, manifest-level, and order-stable:
    /// ungrouped steps are omitted, the outer Vec follows declaration order
    /// (first-label-first), and the inner Vec follows step order. Empty
    /// input → empty output.
    #[test]
    fn parallel_groups_for_lists_groups_in_declaration_order() {
        use crate::workflow::interop::manifest::WorkflowManifest;
        let mut manifest = WorkflowManifest::from_def(&linear_def());
        manifest.steps[0].parallel_group = Some("scan".into());
        // linear_def() has two steps; add two more with different groups.
        let mut a = step("a", "w", &[]);
        a.parallel_group = Some("scan".into());
        let mut b = step("b", "w", &[]);
        b.parallel_group = Some("review".into());
        let mut c = step("c", "w", &[]);
        c.parallel_group = Some("review".into());
        let mut d = step("d", "w", &[]);
        d.parallel_group = Some("ship".into());
        let def = WorkflowDef {
            binding: Default::default(),
            name: "x".into(),
            description: String::new(),
            steps: vec![a, b, c, d],
        };
        let manifest = WorkflowManifest::from_def(&def);
        let groups = parallel_groups_for(&manifest);
        // Declaration order: scan first (in step `a`), then review (in `b`), then ship.
        assert_eq!(
            groups,
            vec![
                vec!["a".to_string()],
                vec!["b".to_string(), "c".to_string()],
                vec!["d".to_string()],
            ]
        );

        // No groups declared → empty Vec.
        let plain = WorkflowManifest::from_def(&def);
        // clear all labels
        let plain = WorkflowManifest {
            binding: Default::default(),
            name: plain.name,
            description: plain.description,
            when_to_use: plain.when_to_use,
            phases: plain.phases,
            steps: plain
                .steps
                .into_iter()
                .map(|mut s| {
                    s.parallel_group = None;
                    s
                })
                .collect(),
        };
        assert!(parallel_groups_for(&plain).is_empty());
    }

    // ---- Collect step materialisation --------------------------------------

    /// A collect step materialises with the `__collect__` sentinel owner and
    /// its `collect_from`/`reduce` config stamped under `COLLECT_META_KEY`.
    /// Downstream consumers (`build_handoff_context`, `status`) read the
    /// meta the same way they read a clarify step's awaiting record.
    #[tokio::test]
    async fn materialize_stamps_collect_step_owner_and_meta() {
        use crate::workflow::collect::{collect_task_meta, COLLECT_META_KEY, COLLECT_OWNER};
        use crate::workflow::def::CollectReduce;
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "fan-in".into(),
            description: String::new(),
            steps: vec![
                step("a", "w", &[]),
                step("b", "w", &["a"]),
                step("c", "w", &["a"]),
                {
                    let mut s = collect_step("synth", &["b", "c"]);
                    s.reduce = Some(CollectReduce::JsonArray);
                    s
                },
            ],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        // The collect step's row carries the sentinel owner + meta.
        let mut synth_id = None;
        for id in &mat.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            if task
                .metadata
                .get(WORKFLOW_STEP_KEY)
                .and_then(|v| v.as_str())
                == Some("synth")
            {
                synth_id = Some(id.clone());
                break;
            }
        }
        let synth_id = synth_id.expect("collect step in task_ids");
        let synth = store.get_task(&synth_id).await.unwrap().unwrap();
        assert_eq!(synth.owner.as_deref(), Some(COLLECT_OWNER));
        let meta = collect_task_meta(&synth.metadata).expect("collect meta present");
        assert_eq!(meta.collect_from, vec!["b".to_string(), "c".to_string()]);
        assert_eq!(meta.reduce, CollectReduce::JsonArray);

        // The upstream steps still see a real team-member owner (the
        // sentinel is for the collect only).
        let upstream_a = store.get_task(&mat.task_ids[0]).await.unwrap().unwrap();
        assert_eq!(upstream_a.owner.as_deref(), Some("w"));

        // No keys on the upstream rows beyond the dispatcher + workflow tags
        // — the collect meta is per-step, not propagated.
        assert!(upstream_a.metadata.get(COLLECT_META_KEY).is_none());
        assert!(
            synth.metadata.get(WORKFLOW_STRATEGY_KEY).is_none(),
            "a collect step runs no agent, so it never gets the strategy frame"
        );
    }

    /// A collect step with no explicit `reduce` defaults to `Concat`. The
    /// materialiser stamps the explicit value on the row so the dispatcher
    /// reads it without re-deriving the default.
    #[tokio::test]
    async fn materialize_defaults_collect_reduce_to_concat() {
        use crate::workflow::collect::collect_task_meta;
        use crate::workflow::def::CollectReduce;
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "wf".into(),
            description: String::new(),
            steps: vec![
                step("a", "w", &[]),
                collect_step("synth", &["a"]), // no reduce set
            ],
        };
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let mut synth_id = None;
        for id in &mat.task_ids {
            let task = store.get_task(id).await.unwrap().unwrap();
            if task
                .metadata
                .get(WORKFLOW_STEP_KEY)
                .and_then(|v| v.as_str())
                == Some("synth")
            {
                synth_id = Some(id.clone());
                break;
            }
        }
        let synth_id = synth_id.expect("collect step in task_ids");
        let synth = store.get_task(&synth_id).await.unwrap().unwrap();
        let meta = collect_task_meta(&synth.metadata).expect("collect meta present");
        assert_eq!(
            meta.reduce,
            CollectReduce::Concat,
            "None on the step defaults to Concat at materialisation"
        );
    }

    /// `materialize` rejects a def that passed no `validate()` (because the
    /// caller built the collect step manually with a typo'd upstream name).
    /// The wiring of `collect` into the validate/compile pair is the same
    /// shape as `clarify` — the compile step is downstream of the gate.
    #[tokio::test]
    async fn materialize_rejects_collect_with_unknown_upstream() {
        // Skipping `validate()` to assert the runtime defensiveness; the
        // save/import path always validates, but a hand-built def is fair game.
        let store = setup_store().await;
        let def = WorkflowDef {
            binding: Default::default(),
            name: "wf".into(),
            description: String::new(),
            steps: vec![step("a", "w", &[]), collect_step("synth", &["a", "ghost"])],
        };
        assert!(materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .is_err());
    }
    #[tokio::test]
    async fn collect_edges_are_real_dependencies() {
        let store = setup_store().await;
        let mut def = linear_def();
        let mut collect = collect_step("summary", &["write", "gather", "write"]);
        collect.depends_on = vec!["gather".into()];
        def.steps.push(collect);
        let mat = materialize(
            &def,
            &RunInputs::from_input("x"),
            "team-1",
            &store,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let summary = store.get_task(&mat.task_ids[2]).await.unwrap().unwrap();
        assert_eq!(summary.metadata[WORKFLOW_STEP_KEY], "summary");
        assert_eq!(summary.dependencies.len(), 2);
    }

    #[tokio::test]
    async fn collect_edges_are_real_dependencies_reject_foreign_run() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("coord.db");
        let store =
            std::sync::Arc::new(SqliteCoordTaskStore::new(Connection::open(&path).unwrap()));
        store.migrate().await.unwrap();
        let mut def = linear_def();
        def.steps[1] = collect_step("summary", &["gather", "gather"]);
        def.steps[1].reduce = Some(crate::workflow::CollectReduce::First);
        let mut runs = Vec::new();
        for input in ["first", "second", "forged-source", "forged-summary"] {
            let mat = materialize(
                &def,
                &RunInputs::from_input(input),
                "team-1",
                store.as_ref(),
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
            store
                .update_task(
                    &mat.task_ids[0],
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Completed),
                        result: Some(input.into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            runs.push(mat.task_ids);
        }
        let writer = SqliteCoordTaskStore::new(Connection::open(path).unwrap()).connection_handle();
        let db = writer.lock().await;
        let rewrite = "UPDATE coord_task_dependencies SET depends_on=?1 WHERE task_id=?2";
        let edge = [&runs[1][0], &runs[0][1]];
        assert!(db.execute(rewrite, edge).is_err());
        // Reproduce a corrupt legacy edge in this isolated database.
        db.execute_batch("DROP TRIGGER coord_task_edge_immutable")
            .unwrap();
        assert_eq!(db.execute(rewrite, edge).unwrap(), 1);
        // Same team and matching metadata cannot make a different task the declared source.
        db.execute("UPDATE coord_tasks SET metadata=json_set(metadata, '$.workflow_step', 'other') WHERE id=?1", [&runs[2][0]]).unwrap();
        db.execute("UPDATE coord_tasks SET metadata=json_set(metadata, '$.collect.collect_from', json_array('other')) WHERE id=?1", [&runs[2][1]]).unwrap();
        db.execute("UPDATE coord_tasks SET metadata=json_set(metadata, '$.workflow_step', 'other') WHERE id=?1", [&runs[3][1]]).unwrap();
        drop(db);
        let (dispatcher, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(tmp.path(), store.clone()).await;
        dispatcher.dispatch_once().await;
        let rejected = store.get_task(&runs[0][1]).await.unwrap().unwrap();
        assert_eq!(rejected.status, CoordTaskStatus::Failed);
        assert!(!rejected.result.unwrap_or_default().contains("second"));
        for run in &runs[2..] {
            let forged = store.get_task(&run[1]).await.unwrap().unwrap();
            assert_eq!(forged.status, CoordTaskStatus::Failed);
        }
        let own = store.get_task(&runs[1][1]).await.unwrap().unwrap();
        assert_eq!(own.status, CoordTaskStatus::Completed);
        assert_eq!(own.result.as_deref(), Some("second"));
    }
}
