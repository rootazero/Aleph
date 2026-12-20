//! Declarative workflow template schema.
//!
//! A [`WorkflowDef`] is a **named, reusable, user/LLM-authored** orchestration
//! template — the "workflow" half of Anthropic's *workflow vs agent*
//! distinction (predefined code paths, not LLM-directed control flow). It is
//! pure data: validation and topological ordering are deterministic, the
//! actual reasoning happens inside each step's agent run.
//!
//! Templates compile (see [`super::compile`]) into the existing
//! `coord_tasks` DAG and execute on the existing `TeamDispatcher` — this
//! module adds **no scheduler and no reasoning** (R10 / R7 safe).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::config::types::policies::SessionMode;
use crate::error::{AlephError, Result};

/// How agent names in the template are resolved at launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema, Default)]
#[serde(rename_all = "lowercase")]
pub enum WorkflowBinding {
    #[default]
    Members,
    Roles,
}

// Serde's externally tagged unit variants also accept objects such as {"roles": null}.
impl<'de> Deserialize<'de> for WorkflowBinding {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "members" => Ok(Self::Members),
            "roles" => Ok(Self::Roles),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["members", "roles"],
            )),
        }
    }
}

/// A reusable multi-step workflow template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowDef {
    #[serde(default)]
    pub binding: WorkflowBinding,
    /// Logical name. Used as the storage key and as the `coord_task` subject
    /// prefix at materialisation time. Sanitised on save.
    pub name: String,
    /// Human-facing summary of what the workflow does.
    #[serde(default)]
    pub description: String,
    /// Ordered list of steps. Execution order is derived from `depends_on` and `collect_from`
    /// edges, not list position — list order is only a human convenience.
    pub steps: Vec<WorkflowStepDef>,
}

/// What a step *does* when it runs.
///
/// Defaults to [`Agent`](WorkflowStepKind::Agent) so every pre-existing
/// template (which has no `kind` field) deserialises unchanged, and an agent
/// step serialises without a `kind` key (byte-identical on the wire).
///
/// **Collect is a marker, not a payload carrier.** A `Collect` step runs no
/// agent; it is the workflow's own primitive that waits for a list of
/// upstream steps to settle and reduces their outputs into a single
/// deliverable. The actual `collect_from` and `reduce` configuration lives
/// on `WorkflowStepDef` — keeping the variant a
/// unit keeps `WorkflowStepKind` `Copy`, which every match site across
/// `compile` / `manifest` / the workflow tool relies on, and keeps the wire
/// shape `{"kind": "collect", "collect_from": [...], "reduce": "concat"}`
/// instead of the nested `{"kind": {"collect": {...}}}` an externally-
/// tagged struct variant would force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStepKind {
    /// Run the step's `agent` against its `prompt` — the original behaviour.
    #[default]
    Agent,
    /// Pause the run, ask the user the `prompt` (optionally offering `choices`),
    /// and resume once they reply. Executed by the dispatcher via the shared
    /// clarification machinery — no agent runs (see [`crate::workflow::clarify`]).
    Clarify,
    /// Reduce a list of upstream steps' outputs into one deliverable.
    /// `collect_from` and `reduce` are carried on
    /// `WorkflowStepDef`; see
    /// [`crate::workflow::compile`] for the materialisation rules.
    Collect,
    /// Run the rendered prompt with a bounded dynamic coordinator.
    Swarm { rounds: u32, dispatches: u32 },
}

impl WorkflowStepKind {
    /// Whether this is the default agent kind (used to skip serialisation).
    #[must_use]
    pub const fn is_agent(&self) -> bool {
        matches!(self, Self::Agent)
    }

    /// Whether this step runs the workflow's own collect machinery rather
    /// than a team-member agent run.
    #[must_use]
    pub const fn is_collect(&self) -> bool {
        matches!(self, Self::Collect)
    }

    /// Whether this step runs no team-member agent (clarify and collect
    /// both pause the DAG for a non-agent reason). Used by `materialize`
    /// to decide which steps carry the strategy frame and which need an
    /// `agent` resolved against the team registry.
    #[must_use]
    pub const fn runs_no_agent(&self) -> bool {
        matches!(self, Self::Clarify | Self::Collect | Self::Swarm { .. })
    }
}

/// How a [`Collect`](WorkflowStepKind::Collect) step folds its upstream
/// outputs into the single deliverable it stamps onto the DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum CollectReduce {
    /// Concatenate the textual outputs of every upstream step in
    /// `collect_from` order, separated by `\n\n`. Default for a collect step
    /// when the field is unset — the safe shape that any model can read.
    #[default]
    Concat,
    /// Build a JSON array, one element per upstream step (the element is the
    /// step's textual output verbatim, not parsed). Suitable for handing a
    /// downstream step a structured "list of sources" to summarise or
    /// cross-reference.
    JsonArray,
    /// Take the first non-empty upstream output. Useful when the upstream is
    /// an N-way speculative generation and only the earliest deliverable
    /// matters (the others are diagnostic).
    First,
}

/// One step in a workflow. Compiles to a single `coord_task`.
///
/// An **agent** step is owned by `agent` and runs a full agent loop. A
/// **clarify** step pauses the DAG to collect a structured answer from the user;
/// its `prompt` is the question and `choices` (if any) the menu — `agent` is
/// ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WorkflowStepDef {
    /// Step-local identifier, unique within the workflow. Referenced by other
    /// steps' [`depends_on`](Self::depends_on). NOT the runtime `coord_task`
    /// id — the compiler maps these to freshly-minted task ids.
    pub id: String,
    /// Agent that executes this step. Becomes `coord_task.owner`; resolved
    /// against the `AgentRegistry` by the dispatcher at run time. Ignored (and
    /// may be omitted) for clarify and collect steps.
    #[serde(default)]
    pub agent: String,
    /// Concrete Aleph mode for an agent step. Omit for the task default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<SessionMode>,
    /// Prompt for this step. `{input}` is substituted with the run input at
    /// materialisation time. Outputs of upstream (`depends_on`) steps are
    /// injected automatically by `build_handoff_context` at run time, so the
    /// prompt only needs to describe *this* step's job. For a clarify step this
    /// is the question shown to the user. Collect steps omit it.
    #[serde(default)]
    pub prompt: String,
    /// Step-local ids this step waits for. Maps to `coord_task.blocked_by`.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// What this step does. Defaults to [`Agent`](WorkflowStepKind::Agent).
    #[serde(default, skip_serializing_if = "WorkflowStepKind::is_agent")]
    pub kind: WorkflowStepKind,
    /// For a [`Clarify`](WorkflowStepKind::Clarify) step: the menu of answers.
    /// Empty → free-text answer. Ignored for agent steps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// Gate this step behind lead review: a successful run parks the task in
    /// `WaitingReview` instead of `Completed`, and downstream steps stay
    /// blocked until the leader resolves it via `workflow_step_review`
    /// (approve / reject / retry / skip). Only valid on agent steps — a
    /// clarify step has no run to review. Defaults to `false`, and a
    /// non-reviewed step serialises without the key (byte-identical on the
    /// wire for every pre-existing template).
    #[serde(default, skip_serializing_if = "is_false")]
    pub review: bool,
    /// Restrict this review to the initiating user.
    #[serde(
        default,
        alias = "humanApprovalRequired",
        skip_serializing_if = "is_false"
    )]
    pub human_approval_required: bool,
    /// Require the reviewer to attach real measured evidence before approving
    /// this step (exit code / count / line count — never a self-report).
    ///
    /// Only meaningful together with [`review`](Self::review): it stamps the
    /// same `require_grounding` metadata `task_create` already writes, which
    /// `workflow_step_review`'s approve arm bounces on. Without it, the
    /// declarative path could declare a review gate but never demand that the
    /// gate touch reality — the review verdict was one model's word about
    /// another model's word, which is the failure mode the whole review gate
    /// exists to prevent. Absent on the wire when false (byte-identical legacy
    /// templates).
    #[serde(default, skip_serializing_if = "is_false")]
    pub require_grounding: bool,
    /// Run this step even if a step it `depends_on` ended `Failed` or
    /// `Cancelled`, instead of leaving it permanently `Unsatisfiable`.
    ///
    /// Off by default: a dependency edge normally means "I need this step's
    /// output", so a dead upstream kills the branch. Set it on a **synthesis /
    /// report / cleanup** step that can still do useful work with one input
    /// missing — the failed upstream's error text is handed to this step in
    /// place of a deliverable, so the agent knows what it did not get.
    ///
    /// Scope is deliberately narrow: it tolerates only this step's **direct**
    /// dependencies, and only for this step. A step two hops below a failure
    /// whose own (tolerant) parent then ran successfully is unblocked by that
    /// parent's success, not by this flag; a step whose direct parent is
    /// itself unsatisfiable stays blocked. Absent on the wire when false
    /// (byte-identical legacy templates).
    #[serde(default, skip_serializing_if = "is_false")]
    pub tolerate_failed_deps: bool,
    /// Per-step wall-clock timeout (seconds) for the member run. Stamped into
    /// the materialised task's metadata (`timeout_secs` — the same override
    /// channel `task_create` uses), so a deep-research step and a quick
    /// formatting step no longer share the dispatcher's one global budget.
    /// `None` → the global `[team_dispatcher] task_timeout_secs`. Absent on
    /// the wire when unset (byte-identical legacy templates). Accepts the
    /// legacy `timeout_secs` spelling for old saved workflows.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "timeout_secs"
    )]
    pub timeout_seconds: Option<u64>,
    /// Per-step automatic retry ceiling. Stamped into the materialised task's
    /// metadata (`max_retries`), overriding the dispatcher's
    /// `default_max_retries` for this step only. `0` = first failure is
    /// terminal. Absent on the wire when unset (byte-identical legacy
    /// templates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    /// Parallel-group label: when two or more sibling steps share the same
    /// `parallel_group`, the materialiser stamps every member of the group
    /// with `[workflow_parallel_group, workflow_parallel_index,
    /// workflow_parallel_size]` so the dispatcher (and reporting surfaces)
    /// can see they are co-scheduled. **Only the LABEL is declarative** — the
    /// runtime's actual concurrent execution depends on the existing DAG
    /// scheduler, which fires independent roots in parallel already. The
    /// group label makes the parallelism *visible* (a `status` report groups
    /// the rows the way the `.workflow.js` live view groups them) rather than
    /// implying a new scheduling primitive the layer does not own (R10). An
    /// empty / `None` label means "no group", the byte-identical legacy
    /// shape.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_group: Option<String>,
    /// For a [`Collect`](WorkflowStepKind::Collect) step: the upstream step
    /// ids whose outputs are reduced into the collect step's deliverable.
    /// Each id must reference an existing step (validated in
    /// [`WorkflowDef::validate`]) and must not be the collect step's own id
    /// (a self-collect has no defined reduction — there is exactly one input,
    /// the step's own empty prompt). Ignored on non-collect steps. Absent on
    /// the wire when empty (byte-identical legacy templates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collect_from: Vec<String>,
    /// For a [`Collect`](WorkflowStepKind::Collect) step: how the upstream
    /// outputs are folded. See [`CollectReduce`] for the available shapes.
    /// `None` on a non-collect step; `None` on a collect step means "default
    /// to [`Concat`](CollectReduce::Concat)" at materialisation time, so a
    /// collect author who only sets `collect_from` gets the safe reduce.
    /// Absent on the wire when `None` (byte-identical legacy templates).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduce: Option<CollectReduce>,
}

/// serde `skip_serializing_if` helper — keeps non-reviewed steps byte-identical.
const fn is_false(v: &bool) -> bool {
    !*v
}

impl WorkflowStepDef {
    /// Scheduling edges are unique, while the reducer keeps repeated sources.
    pub fn dependencies(&self) -> Vec<&str> {
        let mut seen = HashSet::new();
        self.depends_on
            .iter()
            .chain(self.collect_from.iter().filter(|_| self.kind.is_collect()))
            .map(String::as_str)
            .filter(|id| seen.insert(*id))
            .collect()
    }

    /// Whether this step pauses the run to ask the user a question.
    #[must_use]
    pub const fn is_clarify(&self) -> bool {
        matches!(self.kind, WorkflowStepKind::Clarify)
    }
}

impl WorkflowDef {
    /// Validate the template's internal consistency. Pure — touches no store.
    ///
    /// Checks: non-empty name, at least one step, unique step ids, every
    /// `depends_on` references an existing step, no self-dependency, and the
    /// dependency graph is acyclic. A passing `validate()` guarantees
    /// [`topo_order`](Self::topo_order) succeeds.
    pub fn validate(&self) -> Result<()> {
        self.validated_order().map(|_| ())
    }

    pub(super) fn validated_order(&self) -> Result<Vec<usize>> {
        if self.name.trim().is_empty() {
            return Err(AlephError::invalid_input("workflow name must not be empty"));
        }
        if self.steps.is_empty() {
            return Err(AlephError::invalid_input(
                "workflow must have at least one step",
            ));
        }

        let mut ids: HashSet<&str> = HashSet::with_capacity(self.steps.len());
        for step in &self.steps {
            if step.id.trim().is_empty() {
                return Err(AlephError::invalid_input("step id must not be empty"));
            }
            if !ids.insert(step.id.as_str()) {
                return Err(AlephError::invalid_input(format!(
                    "duplicate step id '{}'",
                    step.id
                )));
            }
        }
        for step in &self.steps {
            if let Some(mode) = step.execution_mode {
                if step.kind.runs_no_agent() {
                    return Err(AlephError::invalid_input(format!(
                        "step '{}' cannot set execution_mode without an agent run",
                        step.id
                    )));
                }
                crate::capability::mode::require_mode(mode).map_err(AlephError::invalid_input)?;
            }
            match step.kind {
                WorkflowStepKind::Swarm { rounds, dispatches } => {
                    if rounds == 0
                        || dispatches == 0
                        || step.prompt.trim().is_empty()
                        || !step.agent.is_empty()
                        || step.review
                        || step.max_retries.is_some()
                        || step.timeout_seconds.is_some()
                        || !step.collect_from.is_empty()
                        || !step.choices.is_empty()
                        || step.reduce.is_some()
                    {
                        return Err(AlephError::invalid_input("Swarm requires a goal and positive round and dispatch limits without agent options"));
                    }
                }
                WorkflowStepKind::Agent => {
                    if step.agent.trim().is_empty() {
                        return Err(AlephError::invalid_input(format!(
                            "step '{}' has no agent",
                            step.id
                        )));
                    }
                    if step.prompt.trim().is_empty() {
                        return Err(AlephError::invalid_input(format!(
                            "step '{}' has no prompt",
                            step.id
                        )));
                    }
                }
                WorkflowStepKind::Clarify => {
                    // A clarify step needs a question (the prompt); `agent` is
                    // unused so it may be empty.
                    if step.prompt.trim().is_empty() {
                        return Err(AlephError::invalid_input(format!(
                            "clarify step '{}' has no question (prompt must not be empty)",
                            step.id
                        )));
                    }
                    if step.review || step.require_grounding {
                        return Err(AlephError::invalid_input(format!(
                            "clarify step '{}' cannot require review/grounding — there is no agent run to review",
                            step.id
                        )));
                    }
                    // The tolerance flag is stamped onto the materialised
                    // task's metadata by the AGENT branch of `materialize`;
                    // a clarify row carries a different metadata shape and
                    // never gets it. Accepting the flag here would let it ride
                    // through save → export → import as data nothing applies —
                    // a declared guarantee with no machinery behind it, which
                    // is worse than refusing it at the boundary.
                    if step.tolerate_failed_deps {
                        return Err(AlephError::invalid_input(format!(
                            "clarify step '{}' cannot set tolerate_failed_deps — the flag is \
                             applied to an agent run's readiness, and a clarify step runs none",
                            step.id
                        )));
                    }
                    if step.timeout_seconds.is_some() || step.max_retries.is_some() {
                        return Err(AlephError::invalid_input(format!(
                            "clarify step '{}' cannot set timeout_seconds/max_retries — it runs no agent",
                            step.id
                        )));
                    }
                }
                WorkflowStepKind::Collect => {
                    // A collect step is the workflow's own primitive: it
                    // waits on a list of upstream steps, then folds their
                    // outputs. There is no agent run, so the agent and
                    // prompt fields must be empty (matching the clarify rule
                    // — the same shape, the same rationale).
                    if !step.agent.trim().is_empty() {
                        return Err(AlephError::invalid_input(format!(
                            "collect step '{}' cannot carry an agent — it runs no team-member loop",
                            step.id
                        )));
                    }
                    if !step.prompt.trim().is_empty() {
                        return Err(AlephError::invalid_input(format!(
                            "collect step '{}' cannot carry a prompt — its deliverable is the reduced upstream output",
                            step.id
                        )));
                    }
                    if step.collect_from.is_empty() {
                        return Err(AlephError::invalid_input(format!(
                            "collect step '{}' has no collect_from entries — there is nothing to reduce",
                            step.id
                        )));
                    }
                    if step.collect_from.contains(&step.id) {
                        return Err(AlephError::invalid_input(format!(
                            "collect step '{}' cannot collect from itself",
                            step.id
                        )));
                    }
                    if step.review || step.require_grounding {
                        return Err(AlephError::invalid_input(format!(
                            "collect step '{}' cannot require review/grounding — there is no agent run to review",
                            step.id
                        )));
                    }
                    if step.timeout_seconds.is_some() || step.max_retries.is_some() {
                        return Err(AlephError::invalid_input(format!(
                            "collect step '{}' cannot set timeout_seconds/max_retries — it runs no agent",
                            step.id
                        )));
                    }
                }
            }
            // A zero timeout would create a born-dead step (the very first
            // attempt times out immediately) — reject at the boundary (P7).
            // `max_retries: 0` is legitimate ("first failure is terminal").
            if step.timeout_seconds == Some(0) {
                return Err(AlephError::invalid_input(format!(
                    "step '{}' has timeout_seconds=0 — omit the field for the global default",
                    step.id
                )));
            }
            // Grounding is enforced at the review gate, so demanding it without
            // one means nobody is ever asked for the evidence: the flag would
            // read as a guarantee while doing nothing at all.
            if step.human_approval_required && !step.review {
                return Err(AlephError::invalid_input(format!(
                    "step '{}' requires review: true for human_approval_required",
                    step.id
                )));
            }
            if step.require_grounding && !step.review {
                return Err(AlephError::invalid_input(format!(
                    "step '{}' sets require_grounding without review — the evidence is \
                     demanded at the review gate, so add `review: true` (or drop the flag)",
                    step.id
                )));
            }
            for dep in step.dependencies() {
                if dep == step.id {
                    return Err(AlephError::invalid_input(format!(
                        "step '{}' depends on itself",
                        step.id
                    )));
                }
                if !ids.contains(dep) {
                    return Err(AlephError::invalid_input(format!(
                        "step '{}' depends on unknown step '{dep}'",
                        step.id
                    )));
                }
            }
        }

        // Acyclicity: a successful topological sort proves the graph is a DAG.
        self.topo_order()
    }

    /// Validate the resolved graph for ordered execution. The first step is a
    /// root, and each following step requires its immediate predecessor to
    /// succeed. Declaration order does not affect this check.
    pub fn validate_ordered(&self) -> Result<()> {
        self.ordered_steps().map(|_| ())
    }

    pub(super) fn ordered_steps(&self) -> Result<Vec<usize>> {
        let order = self.validated_order()?;
        let mut predecessor = None;
        for &index in &order {
            let step = &self.steps[index];
            if step
                .parallel_group
                .as_deref()
                .is_some_and(|group| !group.trim().is_empty())
                || step.tolerate_failed_deps
                || step.kind.is_collect()
                || matches!(step.kind, WorkflowStepKind::Swarm { .. })
            {
                return Err(AlephError::invalid_input(format!(
                    "ordered workflow step '{}' cannot use parallel groups, tolerate_failed_deps, or collect",
                    step.id
                )));
            }
            if !step.depends_on.iter().map(String::as_str).eq(predecessor) {
                return Err(AlephError::invalid_input(format!(
                    "ordered workflow step '{}' must have exactly its preceding step as a dependency (the first step has none)",
                    step.id
                )));
            }
            predecessor = Some(step.id.as_str());
        }
        Ok(order)
    }

    /// Every `{{name}}` this template's prompts reference, sorted and deduped.
    ///
    /// **Derived, never declared.** A `vars: Vec<String>` field on the manifest
    /// would be a second spelling of a fact the prompts already state, and the
    /// two would drift the first time someone edits a prompt without editing
    /// the list — after which `run` would either demand an arg no prompt uses
    /// or accept a launch missing one that every prompt does. Scanning the
    /// prompts means the declaration cannot be wrong, because there is no
    /// declaration.
    ///
    /// Covers clarify steps too: a clarify step's `prompt` IS the question put
    /// to the user, so an unsubstituted placeholder there is shown to a human
    /// rather than to a model.
    #[must_use]
    pub fn referenced_vars(&self) -> BTreeSet<String> {
        let mut vars = BTreeSet::new();
        for step in &self.steps {
            // `None` input and a lookup that never substitutes: the scan is
            // run purely for its side effect, so the names and the renderer's
            // notion of "what is a placeholder" cannot disagree.
            let _ = scan_prompt(&step.prompt, None, &mut |name| {
                vars.insert(name.to_string());
                None
            });
        }
        vars
    }

    /// The referenced vars `args` does not supply, in report order. Empty
    /// means the run can be rendered without leaving a placeholder behind.
    ///
    /// Fail-closed (P7) is the caller's job and `run`'s policy: an absent arg
    /// is "I do not know what this step should say", not "substitute nothing".
    /// Rendering it as the literal `{{region}}` would ship that question to the
    /// agent as if it were the instruction.
    #[must_use]
    pub fn missing_vars(&self, args: &HashMap<String, String>) -> Vec<String> {
        self.referenced_vars()
            .into_iter()
            .filter(|v| !args.contains_key(v))
            .collect()
    }

    /// Return step indices in dependency order: every step appears after all
    /// its dependencies, including collect inputs. Kahn's algorithm — `O(V + E)`.
    ///
    /// Errors with a cycle message if the graph is not acyclic, or with an
    /// unknown-dependency message if a `depends_on` references a step that does
    /// not exist. Assumes ids are unique (guaranteed once the id checks in
    /// [`validate`](Self::validate) pass; callable standalone otherwise).
    pub fn topo_order(&self) -> Result<Vec<usize>> {
        let index_of: HashMap<&str, usize> = self
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect();

        let mut indegree = vec![0usize; self.steps.len()];
        // dependents[i] = steps that wait for step i.
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); self.steps.len()];
        for (i, step) in self.steps.iter().enumerate() {
            for dep in step.dependencies() {
                let Some(&j) = index_of.get(dep) else {
                    return Err(AlephError::invalid_input(format!(
                        "step '{}' depends on unknown step '{dep}'",
                        step.id
                    )));
                };
                dependents[j].push(i);
                indegree[i] += 1;
            }
        }

        // Seed with all roots, preserving list order for deterministic output.
        let mut queue: VecDeque<usize> = (0..self.steps.len())
            .filter(|&i| indegree[i] == 0)
            .collect();
        let mut order = Vec::with_capacity(self.steps.len());
        while let Some(i) = queue.pop_front() {
            order.push(i);
            for &child in &dependents[i] {
                indegree[child] = indegree[child].saturating_sub(1);
                if indegree[child] == 0 {
                    queue.push_back(child);
                }
            }
        }

        if order.len() != self.steps.len() {
            return Err(AlephError::invalid_input(
                "workflow dependency graph contains a cycle",
            ));
        }
        Ok(order)
    }
}

/// Everything a single `run` substitutes into its step prompts.
///
/// One value rather than a growing positional argument list: `materialize`
/// already threads eight parameters, and the run's *inputs* are one fact with
/// two spellings — the anonymous `{input}` every template has always had, and
/// the named `{{var}}` args. A caller that forgets one of them is a caller
/// that constructed this struct, not one that mis-ordered a parameter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunInputs {
    /// Substituted for `{input}`.
    pub input: String,
    /// Substituted for `{{name}}`, by name.
    pub args: HashMap<String, String>,
}

impl RunInputs {
    /// The anonymous input alone — the shape every run had before named args.
    #[must_use]
    pub fn from_input(input: impl Into<String>) -> Self {
        Self {
            input: input.into(),
            args: HashMap::new(),
        }
    }
}

/// Walk `template` once, resolving both placeholder forms in a single pass.
///
/// A single pass is the point: substituting in two passes would re-scan the
/// text a value produced, so an arg whose value happens to contain `{input}`
/// (or vice versa) would be expanded a second time — a template injection
/// through a run's own data. Nothing a lookup returns is ever re-examined.
///
/// `{{name}}` matches only `[A-Za-z0-9_]+` between the braces. Anything else
/// after `{{` is not a placeholder and is copied through untouched, so a
/// prompt containing JSON or a shell brace expansion survives verbatim.
/// `lookup` returning `None` also leaves the placeholder untouched — that is
/// what makes this same scanner usable for *collecting* the names (see
/// [`WorkflowDef::referenced_vars`]) rather than only for rendering.
fn scan_prompt(
    template: &str,
    input: Option<&str>,
    lookup: &mut dyn FnMut(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(pos) = rest.find('{') {
        out.push_str(rest.get(..pos).unwrap_or(""));
        let at = rest.get(pos..).unwrap_or("");
        if let Some(after) = at.strip_prefix("{{") {
            // Identifier chars only; the first char that is not one ends the
            // candidate name (and `}}` must follow immediately).
            let name_len = after
                .char_indices()
                .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
                .map_or(after.len(), |(i, _)| i);
            let (name, tail) = after.split_at(name_len);
            if !name.is_empty() && tail.starts_with("}}") {
                match lookup(name) {
                    Some(value) => out.push_str(&value),
                    None => out.push_str(at.get(..name_len + 4).unwrap_or("")),
                }
                rest = tail.strip_prefix("}}").unwrap_or(tail);
                continue;
            }
            // Not a placeholder — emit the braces and resume after them, so a
            // `{{` that opens nothing cannot swallow the rest of the prompt.
            out.push_str("{{");
            rest = after;
            continue;
        }
        if let (Some(input), Some(tail)) = (input, at.strip_prefix("{input}")) {
            out.push_str(input);
            rest = tail;
            continue;
        }
        out.push('{');
        rest = at.strip_prefix('{').unwrap_or(at);
    }
    out.push_str(rest);
    out
}

/// Substitute a step prompt's placeholders with the run's inputs.
///
/// Two forms, both resolved in one pass: `{input}` (the run's anonymous input)
/// and `{{name}}` (a named `args` entry). A `{{name}}` with no matching arg is
/// left as written — `run` refuses such a launch up front (see
/// [`WorkflowDef::referenced_vars`]), so reaching here with one means the
/// caller deliberately rendered without validating.
///
/// Still not a templating engine (R6 — KISS): no conditionals, no loops, no
/// nesting. Upstream step outputs are injected at run time by the dispatcher's
/// `build_handoff_context`, so the prompt never needs to reference other steps.
#[must_use]
pub fn render_prompt(template: &str, inputs: &RunInputs) -> String {
    scan_prompt(template, Some(&inputs.input), &mut |name| {
        inputs.args.get(name).cloned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(id: &str, deps: &[&str]) -> WorkflowStepDef {
        WorkflowStepDef {
            id: id.into(),
            agent: "worker".into(),
            prompt: "do {input}".into(),
            depends_on: deps.iter().map(|s| s.to_string()).collect(),
            kind: WorkflowStepKind::Agent,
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
            kind: WorkflowStepKind::Clarify,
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

    fn collect_step(
        id: &str,
        collect_from: &[&str],
        reduce: Option<CollectReduce>,
    ) -> WorkflowStepDef {
        WorkflowStepDef {
            id: id.into(),
            agent: String::new(),
            prompt: String::new(),
            depends_on: Vec::new(),
            kind: WorkflowStepKind::Collect,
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
            reduce,
        }
    }

    fn def(steps: Vec<WorkflowStepDef>) -> WorkflowDef {
        WorkflowDef {
            binding: Default::default(),
            name: "wf".into(),
            description: String::new(),
            steps,
        }
    }

    #[test]
    fn validate_ordered_follows_edges_and_accepts_human_gates() {
        let first = step("first", &[]);
        let clarify = clarify_step("clarify", "Which option?", &["a"], &["first"]);
        let mut review = step("review", &["clarify"]);
        review.review = true;
        review.require_grounding = true;
        assert!(def(vec![review, first.clone(), clarify])
            .validate_ordered()
            .is_ok());
        assert!(def(vec![first]).validate_ordered().is_ok());
    }

    #[test]
    fn validate_ordered_rejects_general_workflow_shapes_without_changing_validate() {
        let root = step("root", &[]);
        let second = step("second", &["root"]);
        let mut parallel = second.clone();
        parallel.parallel_group = Some("parallel".into());
        let mut tolerant = second.clone();
        tolerant.tolerate_failed_deps = true;
        let mut collect = collect_step("collect", &["root"], None);
        collect.depends_on = vec!["root".into()];
        for steps in [
            vec![root.clone(), step("other-root", &[])],
            vec![root.clone(), second.clone(), step("branch", &["root"])],
            vec![root.clone(), second, step("join", &["root", "second"])],
            vec![root.clone(), step("duplicate-edge", &["root", "root"])],
            vec![root.clone(), parallel],
            vec![root.clone(), tolerant],
            vec![root, collect],
        ] {
            let workflow = def(steps);
            assert!(workflow.validate().is_ok(), "{workflow:?}");
            assert!(workflow.validate_ordered().is_err(), "{workflow:?}");
        }
    }

    #[test]
    fn validate_accepts_linear_chain() {
        let d = def(vec![step("a", &[]), step("b", &["a"]), step("c", &["b"])]);
        assert!(d.validate().is_ok());
    }

    #[test]
    fn validate_accepts_diamond() {
        let d = def(vec![
            step("a", &[]),
            step("b", &["a"]),
            step("c", &["a"]),
            step("d", &["b", "c"]),
        ]);
        assert!(d.validate().is_ok());
    }

    #[test]
    fn validate_rejects_empty_name() {
        let mut d = def(vec![step("a", &[])]);
        d.name = "  ".into();
        assert!(d.validate().is_err());
    }

    #[test]
    fn validate_rejects_no_steps() {
        assert!(def(vec![]).validate().is_err());
    }

    #[test]
    fn validate_rejects_duplicate_ids() {
        let d = def(vec![step("a", &[]), step("a", &[])]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("duplicate"), "got: {err}");
    }

    #[test]
    fn validate_rejects_unknown_dependency() {
        let d = def(vec![step("a", &["ghost"])]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("unknown step"), "got: {err}");
    }

    #[test]
    fn validate_rejects_self_dependency() {
        let d = def(vec![step("a", &["a"])]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("itself"), "got: {err}");
    }

    #[test]
    fn validate_rejects_cycle() {
        // a → b → c → a
        let d = def(vec![
            step("a", &["c"]),
            step("b", &["a"]),
            step("c", &["b"]),
        ]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("cycle"), "got: {err}");
    }

    #[test]
    fn validate_rejects_empty_agent() {
        let mut d = def(vec![step("a", &[])]);
        d.steps[0].agent = "".into();
        assert!(d.validate().is_err());
    }

    #[test]
    fn topo_order_places_deps_before_dependents() {
        let d = def(vec![step("c", &["b"]), step("b", &["a"]), step("a", &[])]);
        let order = d.topo_order().expect("acyclic");
        // Map back to ids and assert a precedes b precedes c.
        let ids: Vec<&str> = order.iter().map(|&i| d.steps[i].id.as_str()).collect();
        let pos = |id: &str| ids.iter().position(|x| *x == id).unwrap();
        assert!(pos("a") < pos("b"));
        assert!(pos("b") < pos("c"));
    }

    #[test]
    fn render_prompt_substitutes_input() {
        let inputs = |s: &str| RunInputs::from_input(s);
        assert_eq!(
            render_prompt("summarise {input}", &inputs("the logs")),
            "summarise the logs"
        );
        assert_eq!(
            render_prompt("no placeholder", &inputs("x")),
            "no placeholder"
        );
        assert_eq!(
            render_prompt("{input} and {input}", &inputs("a")),
            "a and a"
        );
    }

    fn with_args(input: &str, pairs: &[(&str, &str)]) -> RunInputs {
        RunInputs {
            input: input.into(),
            args: pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    #[test]
    fn render_prompt_substitutes_named_args() {
        let inputs = with_args("the logs", &[("region", "eu-west"), ("env", "prod")]);
        assert_eq!(
            render_prompt("deploy to {{env}} in {{region}}: {input}", &inputs),
            "deploy to prod in eu-west: the logs"
        );
        // Repeated use, and adjacency to ordinary text.
        assert_eq!(render_prompt("{{env}}/{{env}}!", &inputs), "prod/prod!");
    }

    #[test]
    fn a_run_input_is_never_re_scanned_as_a_template() {
        // Two passes would let a run's own DATA become template text: an arg
        // value containing `{input}` (or an input containing `{{env}}`) would
        // be expanded by the pass that follows. One pass, no re-entry.
        let inputs = with_args("{{env}}", &[("env", "prod"), ("literal", "{input}")]);
        assert_eq!(render_prompt("{input}", &inputs), "{{env}}");
        assert_eq!(render_prompt("{{literal}}", &inputs), "{input}");
    }

    #[test]
    fn a_brace_run_that_is_not_a_placeholder_survives_verbatim() {
        // Prompts carry JSON, shell braces and prose. Only `{{ident}}` is a
        // placeholder; everything else must reach the agent as written.
        let inputs = with_args("x", &[("a", "A")]);
        for text in [
            r#"return {"shape": {"n": 1}}"#,
            "{{ spaced }}",
            "{{}}",
            "{{a-b}}",
            "{{unclosed",
            "{notinput}",
        ] {
            assert_eq!(
                render_prompt(text, &inputs),
                text,
                "left as written: {text}"
            );
        }
        // …and an unsupplied name is left as written too (run refuses first).
        assert_eq!(render_prompt("{{ghost}}", &inputs), "{{ghost}}");
    }

    #[test]
    fn referenced_vars_are_derived_from_the_prompts() {
        // Single source of truth: the prompts declare the vars. Includes
        // clarify steps, whose prompt is the question shown to a human.
        let mut steps = vec![step("a", &[]), step("b", &["a"])];
        steps[0].prompt = "audit {{region}} for {{env}}, given {input}".into();
        steps[1].kind = WorkflowStepKind::Clarify;
        steps[1].prompt = "ship to {{env}}?".into();
        let d = def(steps);
        assert_eq!(
            d.referenced_vars().into_iter().collect::<Vec<_>>(),
            vec!["env".to_string(), "region".to_string()],
            "sorted, deduped, both step kinds"
        );
        let mut args = HashMap::new();
        args.insert("env".to_string(), "prod".to_string());
        assert_eq!(d.missing_vars(&args), vec!["region".to_string()]);
        args.insert("region".to_string(), "eu".to_string());
        assert!(d.missing_vars(&args).is_empty());

        // A template with no `{{...}}` references nothing — the byte-identical
        // path for every workflow written before named args existed.
        assert!(def(vec![step("a", &[])]).referenced_vars().is_empty());
    }

    #[test]
    fn execution_mode_is_optional_and_only_for_agent_steps() {
        let legacy = serde_json::json!({"id":"work", "agent":"a", "prompt":"build"});
        let agent: WorkflowStepDef = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(agent.execution_mode, None);
        assert!(serde_json::to_value(&agent)
            .unwrap()
            .get("execution_mode")
            .is_none());
        for invalid in ["auto", "unknown"] {
            let mut json = legacy.clone();
            json["execution_mode"] = invalid.into();
            assert!(serde_json::from_value::<WorkflowStepDef>(json).is_err());
        }
        for mut step in [
            clarify_step("ask", "which?", &[], &[]),
            collect_step("collect", &["work"], None),
        ] {
            def(vec![agent.clone(), step.clone()]).validate().unwrap();
            step.execution_mode = Some(SessionMode::Code);
            assert!(def(vec![agent.clone(), step]).validate().is_err());
        }
    }

    #[test]
    fn def_roundtrips_through_json() {
        let d = def(vec![step("a", &[]), step("b", &["a"])]);
        let s = serde_json::to_string(&d).unwrap();
        let back: WorkflowDef = serde_json::from_str(&s).unwrap();
        assert_eq!(d, back);
    }

    #[test]
    fn step_depends_on_defaults_to_empty() {
        let json = r#"{"id":"a","agent":"w","prompt":"go"}"#;
        let s: WorkflowStepDef = serde_json::from_str(json).unwrap();
        assert!(s.depends_on.is_empty());
    }

    // ---- Clarify steps -----------------------------------------------------

    #[test]
    fn agent_step_kind_defaults_and_skips_serialisation() {
        // A legacy step (no `kind`/`choices`) deserialises as an agent step,
        // and re-serialising an agent step omits both keys → byte-identical.
        let json = r#"{"id":"a","agent":"w","prompt":"go"}"#;
        let s: WorkflowStepDef = serde_json::from_str(json).unwrap();
        assert_eq!(s.kind, WorkflowStepKind::Agent);
        assert!(!s.is_clarify());
        let out = serde_json::to_string(&s).unwrap();
        assert!(!out.contains("kind"), "agent step omits kind: {out}");
        assert!(!out.contains("choices"), "agent step omits choices: {out}");
    }

    #[test]
    fn clarify_step_roundtrips_with_choices() {
        let json = r#"{"id":"ask","prompt":"Deploy where?","kind":"clarify","choices":["staging","prod"]}"#;
        let s: WorkflowStepDef = serde_json::from_str(json).unwrap();
        assert!(s.is_clarify());
        assert_eq!(s.choices, vec!["staging", "prod"]);
        assert!(s.agent.is_empty(), "agent optional for clarify steps");
    }

    #[test]
    fn validate_accepts_clarify_without_agent() {
        let d = def(vec![
            clarify_step("ask", "Pick env", &["a", "b"], &[]),
            step("deploy", &["ask"]),
        ]);
        assert!(d.validate().is_ok(), "{:?}", d.validate());
    }

    #[test]
    fn validate_rejects_clarify_without_question() {
        let d = def(vec![clarify_step("ask", "   ", &[], &[])]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("no question"), "got: {err}");
    }

    // ---- Review gate -------------------------------------------------------

    #[test]
    fn review_defaults_false_and_skips_serialisation() {
        // Legacy steps (no `review` key) deserialise as non-reviewed, and a
        // non-reviewed step serialises without the key → byte-identical.
        let json = r#"{"id":"a","agent":"w","prompt":"go"}"#;
        let s: WorkflowStepDef = serde_json::from_str(json).unwrap();
        assert!(!s.review);
        let out = serde_json::to_string(&s).unwrap();
        assert!(
            !out.contains("review"),
            "non-reviewed step omits key: {out}"
        );
    }

    #[test]
    fn review_step_roundtrips_through_json() {
        let json = r#"{"id":"a","agent":"w","prompt":"go","review":true}"#;
        let s: WorkflowStepDef = serde_json::from_str(json).unwrap();
        assert!(s.review);
        let out = serde_json::to_string(&s).unwrap();
        let back: WorkflowStepDef = serde_json::from_str(&out).unwrap();
        assert!(back.review);
    }

    #[test]
    fn validate_accepts_review_on_agent_step() {
        let mut d = def(vec![step("a", &[])]);
        d.steps[0].review = true;
        assert!(d.validate().is_ok());
    }

    #[test]
    fn validate_rejects_review_on_clarify_step() {
        let mut d = def(vec![clarify_step("ask", "Pick env", &[], &[])]);
        d.steps[0].review = true;
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("cannot require review"), "got: {err}");
    }

    // ---- Tolerant fan-in ---------------------------------------------------

    #[test]
    fn tolerate_failed_deps_roundtrips_and_stays_off_the_wire_when_false() {
        let mut d = def(vec![step("a", &[]), step("b", &["a"])]);
        d.steps[1].tolerate_failed_deps = true;
        assert!(d.validate().is_ok(), "{:?}", d.validate());
        let s = serde_json::to_string(&d).unwrap();
        let back: WorkflowDef = serde_json::from_str(&s).unwrap();
        assert!(back.steps[1].tolerate_failed_deps);
        assert!(
            !back.steps[0].tolerate_failed_deps,
            "the flag is per step, not per template"
        );

        // A template that does not use it is byte-identical to a legacy one.
        let plain = serde_json::to_string(&def(vec![step("a", &[])])).unwrap();
        assert!(!plain.contains("tolerate_failed_deps"), "{plain}");
    }

    /// A clarify step's readiness stamp is written only by the agent branch of
    /// `materialize`, so accepting the flag here would let it ride through
    /// save/export as a guarantee with no machinery behind it.
    #[test]
    fn validate_rejects_tolerate_failed_deps_on_clarify_step() {
        let mut d = def(vec![clarify_step("ask", "Pick env", &[], &[])]);
        d.steps[0].tolerate_failed_deps = true;
        let err = d.validate().unwrap_err().to_string();
        assert!(
            err.contains("cannot set tolerate_failed_deps"),
            "got: {err}"
        );
    }
    // ---- Per-step timeout / retry overrides --------------------------------

    #[test]
    fn timeout_and_retries_roundtrip_and_skip_when_unset() {
        let mut d = def(vec![step("a", &[])]);
        d.steps[0].timeout_seconds = Some(1800);
        d.steps[0].max_retries = Some(0);
        assert!(d.validate().is_ok(), "{:?}", d.validate());
        let s = serde_json::to_string(&d).unwrap();
        let back: WorkflowDef = serde_json::from_str(&s).unwrap();
        assert_eq!(back.steps[0].timeout_seconds, Some(1800));
        assert_eq!(
            back.steps[0].max_retries,
            Some(0),
            "0 = no auto-retry, legal"
        );

        // Unset fields stay off the wire (byte-identical legacy templates).
        let plain = serde_json::to_string(&def(vec![step("a", &[])])).unwrap();
        assert!(!plain.contains("timeout_secs"));
        assert!(!plain.contains("max_retries"));
    }

    #[test]
    fn validate_rejects_zero_timeout() {
        let mut d = def(vec![step("a", &[])]);
        d.steps[0].timeout_seconds = Some(0);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("timeout_seconds=0"), "got: {err}");
    }

    #[test]
    fn validate_rejects_timeout_on_clarify_step() {
        let mut d = def(vec![clarify_step("ask", "Pick env", &[], &[])]);
        d.steps[0].timeout_seconds = Some(60);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("runs no agent"), "got: {err}");
    }

    #[test]
    fn workflow_step_timeout_accepts_legacy_alias_for_saved_workflows() {
        let step: WorkflowStepDef = serde_json::from_value(serde_json::json!({
            "id": "a",
            "agent": "w",
            "prompt": "go",
            "timeout_secs": 300
        }))
        .unwrap();
        assert_eq!(step.timeout_seconds, Some(300));
    }

    // ---- Parallel-group label ---------------------------------------------

    /// A non-set `parallel_group` must not appear on the wire — the field is
    /// reserved for "this step is one of a labelled parallel fan-out", and
    /// every pre-existing template (which has no group) must keep its bytes.
    #[test]
    fn parallel_group_defaults_and_skips_serialisation() {
        let json = r#"{"id":"a","agent":"w","prompt":"go"}"#;
        let s: WorkflowStepDef = serde_json::from_str(json).unwrap();
        assert!(s.parallel_group.is_none());
        let out = serde_json::to_string(&s).unwrap();
        assert!(
            !out.contains("parallel_group"),
            "an ungrouped step omits the key (byte-identical legacy row): {out}"
        );
    }

    /// A set `parallel_group` round-trips, and the agent-step wire form is
    /// unchanged apart from the new key.
    #[test]
    fn parallel_group_roundtrips_through_json() {
        let mut s = step("a", &[]);
        s.parallel_group = Some("scan".into());
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains(r#""parallel_group":"scan""#));
        let back: WorkflowStepDef = serde_json::from_str(&json).unwrap();
        assert_eq!(back.parallel_group.as_deref(), Some("scan"));
    }

    // ---- Collect step -----------------------------------------------------

    /// `WorkflowStepKind::Collect` exists, is its own kind, and is detected
    /// by both `is_collect` and `runs_no_agent`. The `runs_no_agent` access
    /// is what the materialiser branches on, so the new variant must slot
    /// in alongside `Clarify`.
    #[test]
    fn collect_kind_exists_and_runs_no_agent() {
        let s = collect_step("synth", &["a", "b"], None);
        assert_eq!(s.kind, WorkflowStepKind::Collect);
        assert!(s.kind.is_collect());
        assert!(s.kind.runs_no_agent());
        assert!(!s.kind.is_agent());
        assert!(!s.is_clarify());
    }

    /// The wire form for a collect step is `{"kind":"collect",
    /// "collect_from":[...], "reduce":"concat"}`: the kind tag and the
    /// configuration fields at the same level. The fields MUST skip when
    /// absent so legacy templates keep their bytes.
    #[test]
    fn collect_step_wire_shape_is_flat_and_skips_when_unset() {
        let s = step("a", &[]);
        let plain = serde_json::to_string(&s).unwrap();
        assert!(
            !plain.contains("collect_from"),
            "no collect_from on agent: {plain}"
        );
        assert!(
            !plain.contains(r#""reduce""#),
            "no reduce on agent: {plain}"
        );

        let minimal: WorkflowStepDef =
            serde_json::from_str(r#"{"id":"join","kind":"collect","collect_from":["a"]}"#).unwrap();
        def(vec![step("a", &[]), minimal]).validate().unwrap();
        let c = collect_step("synth", &["a", "b"], Some(CollectReduce::Concat));
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains(r#""kind":"collect""#));
        assert!(json.contains(r#""collect_from":["a","b"]"#));
        assert!(json.contains(r#""reduce":"concat""#));
    }

    /// A collect step with the default reduce (`None`) gets `Concat` when
    /// it materialises, and the JSON form omits the field when unset —
    /// matching the same "absent is `Concat`" contract every other
    /// `Option<CollectReduce>` field has.
    #[test]
    fn collect_reduce_defaults_to_concat() {
        let s = collect_step("s", &["a"], None);
        assert!(s.reduce.is_none());
        let json = serde_json::to_string(&s).unwrap();
        assert!(
            !json.contains("reduce"),
            "None reduce stays off the wire: {json}"
        );
    }

    /// A happy-path workflow with one fan-out (a → b, c) and one collect
    /// step validates. The fan-in `collect_from` references valid steps and
    /// the step itself is otherwise empty (no agent, no prompt).
    #[test]
    fn validate_accepts_collect_step_with_valid_collect_from() {
        let d = def(vec![
            step("a", &[]),
            step("b", &["a"]),
            step("c", &["a"]),
            collect_step("synth", &["b", "c"], Some(CollectReduce::JsonArray)),
        ]);
        assert!(d.validate().is_ok(), "{:?}", d.validate());
    }

    /// A collect step must declare at least one upstream step — a collect
    /// with no sources is an empty reduce, and an empty reduce is what the
    /// author meant when they wrote the wrong template.
    #[test]
    fn validate_rejects_collect_with_empty_collect_from() {
        let d = def(vec![collect_step("synth", &[], None)]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("nothing to reduce"), "got: {err}");
    }

    /// `collect_from` is validated against the same id set `depends_on`
    /// uses: a typo'd upstream name fails the boundary check rather than
    /// becoming a runtime "stuck waiting on a never-created task".
    #[test]
    fn validate_rejects_collect_from_unknown_step() {
        let d = def(vec![
            step("a", &[]),
            collect_step("synth", &["a", "ghost"], None),
        ]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("unknown step 'ghost'"), "got: {err}");
    }

    /// A self-collect is structurally valid (the step exists) but
    /// semantically a no-op — its only "output" is its own empty prompt,
    /// and the reduce would produce an empty deliverable. The validator
    /// refuses so the author cannot ship the dead step.
    #[test]
    fn validate_rejects_collect_step_collecting_from_itself() {
        let d = def(vec![collect_step("synth", &["synth"], None)]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("cannot collect from itself"), "got: {err}");
    }

    /// A collect step runs no agent — the same shape `Clarify` enforces.
    /// An agent set on a collect step is a left-over from a copy-paste, and
    /// accepting it would silently route the collect step to a team member
    /// whose `prompt` (which is empty) was never rendered.
    #[test]
    fn validate_rejects_collect_step_with_agent() {
        let mut c = collect_step("synth", &["a"], None);
        c.agent = "writer".into();
        let d = def(vec![step("a", &[]), c]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("cannot carry an agent"), "got: {err}");
    }

    /// A collect step carries no prompt — its deliverable is the reduced
    /// upstream output, so a non-empty prompt would render into a
    /// `coord_task.description` the model never reads.
    #[test]
    fn validate_rejects_collect_step_with_prompt() {
        let mut c = collect_step("synth", &["a"], None);
        c.prompt = "summarise".into();
        let d = def(vec![step("a", &[]), c]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("cannot carry a prompt"), "got: {err}");
    }

    /// A collect step carries no per-step budget overrides: there is no
    /// agent run to retry or time out. Accepting the flags would put
    /// `timeout_secs` / `max_retries` on a `coord_task` row nothing reads.
    #[test]
    fn validate_rejects_budget_overrides_on_collect_step() {
        let mut c = collect_step("synth", &["a"], None);
        c.timeout_seconds = Some(60);
        let d = def(vec![step("a", &[]), c]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("runs no agent"), "got: {err}");

        let mut c = collect_step("synth", &["a"], None);
        c.max_retries = Some(3);
        let d = def(vec![step("a", &[]), c]);
        let err = d.validate().unwrap_err().to_string();
        assert!(err.contains("runs no agent"), "got: {err}");
    }

    /// `CollectReduce` round-trips through JSON for all three variants, and
    /// the snake_case rename means the wire form matches the `.workflow.js`
    /// vocabulary a downstream tool would import.
    #[test]
    fn collect_reduce_roundtrips_through_json() {
        for (variant, expected) in [
            (CollectReduce::Concat, r#""concat""#),
            (CollectReduce::JsonArray, r#""json_array""#),
            (CollectReduce::First, r#""first""#),
        ] {
            let s = collect_step("s", &["a"], Some(variant));
            let json = serde_json::to_string(&s).unwrap();
            assert!(
                json.contains(expected),
                "{variant:?} serialises as {expected}: {json}"
            );
            let back: WorkflowStepDef = serde_json::from_str(&json).unwrap();
            assert_eq!(back.reduce, Some(variant));
        }
    }

    /// The `runs_no_agent` accessor must return `true` for both clarify and
    /// collect — the only two kinds that pause the DAG for a non-agent
    /// reason — and `false` for an agent step. The materialiser branches on
    /// this single call, so its answer for the new variant must be correct
    /// by construction (the test, not the compiler).
    #[test]
    fn runs_no_agent_branches_on_collect() {
        assert!(!WorkflowStepKind::Agent.runs_no_agent());
        assert!(WorkflowStepKind::Clarify.runs_no_agent());
        assert!(WorkflowStepKind::Collect.runs_no_agent());
    }

    /// A workflow with NO new fields serialises to the exact JSON a legacy
    /// template produced before this change — the byte-identical invariant
    /// that every existing saved workflow depends on for `load` to round-trip
    /// without rewriting the file.
    #[test]
    fn legacy_workflow_roundtrips_byte_identically() {
        let legacy = def(vec![step("a", &[]), step("b", &["a"])]);
        let json = serde_json::to_string(&legacy).unwrap();
        // The four new-field keys must not appear at all on a template that
        // does not set them. A single regression in any skip_serializing_if
        // is caught here.
        for forbidden in ["parallel_group", "collect_from", "\"reduce\"", "kind"] {
            assert!(
                !json.contains(forbidden),
                "legacy template must not emit `{forbidden}`: {json}"
            );
        }
        // And the round-trip is structurally identical (no fields lost in
        // either direction).
        let back: WorkflowDef = serde_json::from_str(&json).unwrap();
        assert_eq!(back, legacy);
    }
    #[test]
    fn binding_round_trip_preserves_members() {
        let legacy = serde_json::json!({"name":"legacy","steps":[]});
        let template: WorkflowDef = serde_json::from_value(legacy).unwrap();
        assert_eq!(
            serde_json::to_value(template).unwrap()["binding"],
            "members"
        );
    }

    #[test]
    fn collect_edges_are_real_dependencies_cycle() {
        let cycle = def(vec![
            collect_step("a", &["b"], None),
            collect_step("b", &["a"], None),
        ]);
        assert!(cycle.validate().unwrap_err().to_string().contains("cycle"));
    }

    #[test]
    fn collect_edges_are_real_dependencies_even_with_forward_sources() {
        let d = def(vec![
            collect_step("summary", &["b", "b"], None),
            step("b", &[]),
        ]);
        d.validate().unwrap();
        assert_eq!(d.topo_order().unwrap(), vec![1, 0]);
        assert!(d.validate_ordered().is_err());
    }
}
