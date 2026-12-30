//! Event types for the session log.

use serde::{Deserialize, Serialize};

use crate::session::tool_execution::{
    ToolExecutionAttempt, ToolExecutionKey, ToolExecutionSettlement,
};
use crate::tools::descriptor::ToolCallIdentity;

/// Lossless workspace identity captured at a durable boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceEvidence {
    NoWorkspace,
    Verified {
        path: String,
    },
    /// A session-selected cwd and its independently resolved project identity.
    SessionDirectory {
        revision: u64,
        cwd: String,
        project_root: String,
    },
    /// Reset/default has a revision too. A one-turn override may still set a path.
    SessionDefault {
        revision: u64,
        path: Option<String>,
    },
    Unverified,
    #[serde(other)]
    Unsupported,
}

impl WorkspaceEvidence {
    pub fn capture(path: Option<&std::path::Path>) -> Self {
        match path {
            None => Self::NoWorkspace,
            Some(path) => match path.to_str() {
                Some(path) => Self::Verified {
                    path: path.to_owned(),
                },
                None => Self::Unverified,
            },
        }
    }

    /// Bind only evidence for the workspace the run actually received. A
    /// conflicting selection must never turn an unverified workspace into one
    /// that can be replayed after restart.
    pub fn with_session_directory(
        self,
        binding: Option<&crate::projects::DirectoryBinding>,
    ) -> Self {
        let Some(binding) = binding else { return self };
        let revision = binding.revision;
        match (self, &binding.selection) {
            (Self::Verified { path }, Some(selection)) if selection.cwd.to_str() == Some(&path) => {
                let Some(root) = selection.project_root.to_str() else {
                    return Self::Unverified;
                };
                Self::SessionDirectory {
                    revision,
                    cwd: path,
                    project_root: root.to_owned(),
                }
            }
            (Self::Verified { path }, None) => Self::SessionDefault {
                revision,
                path: Some(path),
            },
            (Self::NoWorkspace, None) => Self::SessionDefault {
                revision,
                path: None,
            },
            _ => Self::Unverified,
        }
    }

    pub(crate) fn directory_binding(&self) -> Option<crate::projects::DirectoryBinding> {
        use crate::projects::{DirectoryBinding, SelectedDirectory};
        match self {
            Self::SessionDirectory {
                revision,
                cwd,
                project_root,
            } => Some(DirectoryBinding {
                revision: *revision,
                selection: Some(SelectedDirectory {
                    cwd: cwd.into(),
                    project_root: project_root.into(),
                }),
            }),
            Self::SessionDefault { revision, .. } => Some(DirectoryBinding {
                revision: *revision,
                selection: None,
            }),
            _ => None,
        }
    }

    /// Old text may have been produced by a lossy native conversion.
    pub fn legacy(path: Option<&str>) -> Self {
        match path {
            Some(path) if path.contains('\u{fffd}') => Self::Unverified,
            Some(path) => Self::Verified {
                path: path.to_owned(),
            },
            None => Self::NoWorkspace,
        }
    }

    pub fn verified_path(&self) -> Result<Option<&str>, &'static str> {
        match self {
            Self::NoWorkspace => Ok(None),
            Self::Verified { path } | Self::SessionDirectory { cwd: path, .. } => Ok(Some(path)),
            Self::SessionDefault { path, .. } => Ok(path.as_deref()),
            Self::Unverified => Err("workspace identity is unverified; confirm and rebind the directory before submitting again"),
            Self::Unsupported => Err("workspace evidence version is unsupported; automatic recovery stopped"),
        }
    }
}

/// Wire-safe owner identity for durable capability claims.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum OwnerRefWire {
    Runtime,
    Session(String),
    Run(String),
    Task(String),
}

/// Wire-safe terminal state for a durable capability claim.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStateWire {
    Prepared,
    Active,
    Invoking,
    Succeeded,
    Failed,
    Unknown,
}

pub type Timestamp = i64; // unix milliseconds
pub type EventSeq = u64;
pub type TurnId = uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnTrigger {
    UserMessage,
    SubagentRequest,
    Scheduled,
    Wake,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// Who authorized a gated tool call.
///
/// `Autoconfirm` was removed: it had no constructor anywhere in the tree, so no
/// stored event can carry it and nothing could ever read it back. A variant
/// with no producer is a claim the enum cannot honour.
pub enum ApprovalSource {
    /// A human answered the prompt for this call.
    User,
    /// A grant taken earlier in the session satisfied the gate — nobody was
    /// asked this time. Produced by the session-approval-memory short circuit
    /// in `tools::scoped::dispatch::confirm_with_memory`.
    Trusted,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
/// What kind of failure a [`SessionEvent::Error`] receipt records.
///
/// Deliberately NOT open vocabulary. `Llm`, `Tool`, `Sandbox`, `Harness`,
/// `Serialization` and `Other` were removed for the same reason
/// `ApprovalSource::Autoconfirm` was: nothing constructed them, so no stored
/// event could carry one and nothing could ever read one back. The next kind
/// arrives in the same commit as the producer that emits it — a variant is a
/// claim about what the log can contain, and an unproduced one is false.
pub enum ErrorKind {
    /// Terminal failure of a registered workflow child.
    Subagent,
    /// A guardrail refused the run's input. Produced by
    /// [`crate::orchestrator::harness_bridge`] when a run finishes having
    /// screened its input and said nothing.
    Guardrail,
    /// A pre-seed lifecycle hook refused or stopped the run before it started
    /// (§5.4) — the set of seams is derived by
    /// `run_loop::hook_stop_tests::every_pre_seed_hook_exit_journals_the_stop`,
    /// not listed here. Produced by
    /// `gateway::execution_engine::run_loop::hook_stop_receipt`, which closes
    /// the run in the same batch, so the log says "a run happened and the hook
    /// stopped it" — never `Unanswered`.
    HookStop,
}

/// Why a dispatched call stopped at a gate instead of running (§6.1).
///
/// Serde name = the wire word; `Display` = the clause the boundary repair
/// reads to the model ("… was still waiting for {reason}"). Two spellings of
/// one fact, pinned to each other by
/// `tests::park_reason_wire_word_is_the_serde_name_and_display_is_the_clause`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ParkReason {
    /// A confirmation / operator card
    /// (`tools::scoped::dispatch::confirm_with_memory`), or the sandbox's
    /// capability-elevation card raised inside a shell tool's own `execute`
    /// (`sandbox::workspace`) — the set of stamped park sites is derived by
    /// `tools::scoped::tests::every_production_approval_park_is_stamped_or_named_exempt`,
    /// not listed here.
    Approval,
    /// A question delivered to the person and waiting for the answer
    /// (`clarification::ask` — reached by `ask_user` and by the scratchpad
    /// plan gate). Written only once delivery is proven, so the question WAS
    /// shown: the call did not "never run", the answer is what is missing.
    Clarification,
    /// A card a `BeforeToolCall` hook's `Ask` raised. NOT "the hook script
    /// was running": a crash inside a hook script stays OUTCOME UNKNOWN,
    /// because no release fact exists for it.
    PreHook,
}

impl ParkReason {
    /// Every variant, for the tests that walk them and for a wire face
    /// that wants to enumerate. Pinned complete by
    /// `tests::park_reason_all_lists_every_variant_once` (an exhaustive
    /// match, so a new variant does not compile until it is added here).
    pub const ALL: [ParkReason; 3] = [Self::Approval, Self::Clarification, Self::PreHook];

    /// The serde word, for a caller that wants the wire spelling without a
    /// serializer round-trip.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Clarification => "clarification",
            Self::PreHook => "pre_hook",
        }
    }
}

impl std::fmt::Display for ParkReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Approval => "operator approval",
            Self::Clarification => "the answer to your question",
            Self::PreHook => "a pre-tool hook",
        })
    }
}

/// A locator-only block on the original user row. Never a model attachment.
pub(crate) const WORKSPACE_FEEDBACK_BLOCK: &str = "workspace_feedback";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageContent {
    /// Free-form text body (UI-displayable).
    pub text: String,
    /// Optional rich blocks (images, `tool_use`). Uses JSON to avoid pulling in
    /// provider-specific types at this layer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<serde_json::Value>,
    /// Thinking/reasoning trace from extended-thinking models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// Opaque signature accompanying the thinking content. Anthropic requires
    /// a signed thinking block to be replayed verbatim on subsequent turns
    /// whenever the same assistant message also contains `tool_use` blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_signature: Option<String>,
}

impl SessionEvent {
    /// A plain-text `UserMessage` the harness wrote itself — a grace nudge, a
    /// stop-hook halt, a verifier veto.
    ///
    /// Three call sites in `src/harness/` had built this literal by hand, which
    /// is one past the point where the duplication should collapse (P6). The
    /// reason to collapse it *here* rather than leave three copies is the last
    /// field: a harness-authored message has no human author by construction,
    /// and this is what makes that unforgettable rather than merely true today.
    /// Adding a fourth synthetic message in the loop must not require
    /// remembering spec §6.2 — and it must not spend R10 budget on remembering.
    #[must_use]
    pub fn synthetic_user(turn_id: TurnId, text: String) -> Self {
        SessionEvent::UserMessage {
            turn_id,
            content: MessageContent {
                text,
                blocks: Vec::new(),
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: true,
            author_user_id: None,
        }
    }

    /// The 1+1 seed pair a single-text user turn opens with: `TurnStarted`
    /// then the `UserMessage`, sharing one `turn_id` and one `at`. Two
    /// writers (the bridge's `seed_history` and the L0 fast path) used to
    /// spell it by hand. `at` is the caller's so a batch that carries the
    /// pair alongside other rows stamps one instant on all of them.
    #[must_use]
    pub fn user_turn(
        turn_id: TurnId,
        content: MessageContent,
        author_user_id: Option<String>,
        at: Timestamp,
    ) -> [SessionEvent; 2] {
        [
            SessionEvent::TurnStarted {
                turn_id,
                trigger: TurnTrigger::UserMessage,
                at,
            },
            SessionEvent::UserMessage {
                turn_id,
                content,
                at,
                synthetic: false,
                author_user_id,
            },
        ]
    }

    /// Build the durable request marker at the dispatch boundary.
    #[must_use]
    pub fn tool_call_requested(
        turn_id: TurnId,
        call_id: String,
        name: String,
        input: serde_json::Value,
        identity: Option<ToolCallIdentity>,
    ) -> Self {
        Self::ToolCallRequested {
            turn_id,
            call_id,
            name,
            input,
            identity,
            at: now_ms(),
        }
    }

    /// Build the durable post-guardrail input marker.
    #[must_use]
    pub fn tool_call_effective_input(
        turn_id: TurnId,
        call_id: String,
        input: serde_json::Value,
    ) -> Self {
        Self::ToolCallEffectiveInput {
            turn_id,
            call_id,
            input,
            at: now_ms(),
        }
    }
}

// =============================================================================
// P0 Task 2: `ToolOutput` / `ToolOutputMetadata` / `ToolImage` moved to
// `aleph-slot-api`. Single source of truth for the wire shape. The
// `presentation: Option<aleph_protocol::Presentation>` field is the only
// home for that type in the crate graph — no second definition, no
// parallel field. Every existing
// `crate::session::events::ToolOutput` /
// `crate::session::events::ToolOutputMetadata` /
// `crate::session::events::ToolImage` path keeps compiling
// unchanged.
// =============================================================================
pub use aleph_slot_api::tool::{
    ToolImage, ToolOutput, ToolOutputMetadata, ToolResultSource, ToolSourceGap,
};

/// Terminal disposition of a harness run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// Run reached its natural end (model stop / final reply).
    Completed,
    /// Run was deliberately cancelled (user `/stop`). NOT resumed.
    Cancelled,
    /// Run ended with an error. NOT resumed (the error is in the log;
    /// re-running would likely hit the same error).
    Errored,
    /// Resume gave up on this run — cap reached or too old. Terminal.
    Abandoned,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffInput {
    #[default]
    Unverified,
    Human,
    FastCommand,
    Steering,
}

impl HandoffInput {
    fn is_unverified(&self) -> bool {
        *self == Self::Unverified
    }
}

/// Identity admitted for this run. A replay must recheck ownership and binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunHandoff {
    #[serde(default, skip_serializing_if = "HandoffInput::is_unverified")]
    pub input: HandoffInput,
    pub agent_id: String,
    pub revision: u64,
    pub owner_user_id: String,
    /// Input boundary for recovery, independent of new human ingress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_turn_id: Option<TurnId>,
}

/// The session-knob envelope a run started under, frozen onto its
/// `RunStarted` marker so a resume replays the crashed run's configuration
/// instead of re-deriving it from whatever the knobs say now.
///
/// Every knob field is a **String**, spelled with the same literal word the
/// `identity_meta.custom` bag uses, so the snapshot, the session row and the
/// client-facing `SessionSnapshot` share one vocabulary rather than three
/// enums that have to be kept convertible. The key set is pinned by a census
/// test against [`crate::gateway::session_snapshot::RUN_ENVELOPE_KNOB_KEYS`]
/// ∪ [`crate::gateway::resume_coordinator::RUN_ENVELOPE_FACT_KEYS`]: a new
/// field has to be filed as a knob or as a fact, or that test fails.
///
/// `model` / `model_provider` are the pair the run was **actually bound to**
/// after provider validation — not the pin that was asked for. A resume that
/// replayed the unvalidated hint would re-derive a route the crashed run never
/// took.
///
/// `local_only`, `allowed_tools` and `btw` are per-run **facts**. They have no
/// `custom` twin and no session / global rung, so a resume replays them from
/// this snapshot or not at all, and their absence is the normal case rather
/// than a loss.
///
/// Absent from the wire when `None` — a legacy log deserialises to `None`,
/// which `ResumeReport::unsnapshotted` counts rather than papers over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RunEnvelopeSnapshot {
    /// Effective model routing restriction for this run, including attachment policy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<RunHandoff>,
    /// `ExecTier::id()` — the tier the run was executing under. On resume this
    /// is a **ceiling**, never a request: recovery may only tighten.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec_tier: Option<String>,
    /// `SessionMode::id()` — chat / work / code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_mode: Option<String>,
    /// A run fact. It must never be restored as the user's mode preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_route_reason: Option<String>,
    /// The exact seed from human ingress. Missing on background and legacy runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_turn_id: Option<TurnId>,
    /// Private memory destination captured before any later directory switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_partition: Option<String>,
    /// `ThinkLevel::id()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub think_level: Option<String>,
    /// `MemoryMode::id()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mode: Option<String>,
    /// Initial concrete model. RunModelBound supersedes this on a route change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// A missing provider or model blocks replay of this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<String>,
    /// The `allowed-tools` restriction (a plugin `/<command>`'s) this run
    /// executed under. `Some(vec![])` is deny-all, `None` "declared nothing"
    /// (the `slash_skill_scope` tri-state). A skill's pre-grant is per turn
    /// and is deliberately not frozen here: a resume only ever tightens.
    /// A per-run FACT, not a knob: on resume it has one rung — this snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<Vec<String>>,
    /// The `/btw` stamp exactly as `btw::BTW_METADATA_KEY` carried it, so a
    /// resumed side question keeps its read-only ceiling
    /// (`turn_permissions`'s one `contains_key` read).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub btw: Option<String>,
}

/// Effective request binding after attachment preparation and before seeding.
/// Once RunStarted exists its route and subsequent transport receipts win.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedExecution {
    pub run_id: String,
    pub workspace: WorkspaceEvidence,
    pub envelope: RunEnvelopeSnapshot,
}

impl RunEnvelopeSnapshot {
    pub(crate) fn valid_settings(&self) -> bool {
        use crate::config::types::policies::{ExecTier, SessionMode};
        use crate::memory::session_memory_mode::MemoryMode;
        self.exec_tier
            .as_deref()
            .is_none_or(|s| ExecTier::from_id(s).is_some())
            && self
                .session_mode
                .as_deref()
                .is_none_or(|s| SessionMode::from_id(s).is_some())
            && self
                .memory_mode
                .as_deref()
                .is_none_or(|s| MemoryMode::from_id(s).is_some())
            && self
                .think_level
                .as_deref()
                .is_none_or(|s| crate::agents::thinking::stored_level(s, Some(2)).is_some())
    }

    /// The knob half of a snapshot, spelled once.
    ///
    /// Both writers — the harness bridge (`runner_impl::run_envelope_snapshot`)
    /// and the slash-command fast path (`slash_command::slash_gate_reason`) —
    /// go through this, so the `id()` vocabulary the resume parses back has a
    /// single derivation. The model pair and per-run facts are left at their
    /// defaults for each writer to fill in.
    #[must_use]
    pub fn from_knobs(
        exec_tier: Option<crate::config::types::policies::ExecTier>,
        session_mode: Option<crate::config::types::policies::SessionMode>,
        think_level: Option<crate::agents::thinking::ThinkLevel>,
        memory_mode: Option<crate::memory::session_memory_mode::MemoryMode>,
    ) -> Self {
        Self {
            exec_tier: exec_tier.map(|t| t.id().to_string()),
            session_mode: session_mode.map(|m| m.id().to_string()),
            think_level: think_level.map(|l| l.id().to_string()),
            memory_mode: memory_mode.map(|m| m.id().to_string()),
            ..Self::default()
        }
    }

    /// True when the writer resolved nothing at all.
    ///
    /// Distinct from a `None` envelope: `None` means *no writer captured one*
    /// (a legacy marker, or a producer that has no envelope to capture — a
    /// hook-stop receipt closes a run that never ran a turn), while an empty
    /// one means the capture happened and the gateway had resolved nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.local_only
            && self.handoff.is_none()
            && self.exec_tier.is_none()
            && self.session_mode.is_none()
            && self.mode_route_reason.is_none()
            && self.human_turn_id.is_none()
            && self.memory_partition.is_none()
            && self.think_level.is_none()
            && self.memory_mode.is_none()
            && self.model.is_none()
            && self.model_provider.is_none()
            && self.allowed_tools.is_none()
            && self.btw.is_none()
    }
}

/// Field-local, fail-closed decoder for [`SessionEvent::ToolCallRequested`]'s
/// optional `identity`.
///
/// An unknown nested `replay_policy` word, a missing required nested field, or
/// any malformed identity value decodes to `None` while the outer event stays
/// decodable — a future policy word is never reinterpreted as `Safe`. This
/// deliberately does **not** extend the public [`crate::tools::descriptor::ReplayPolicy`]
/// enum: the decoder, not the enum, absorbs the unknown value. A legacy row
/// with no `identity` key at all is `None` via `#[serde(default)]` and never
/// reaches this function.
fn deserialize_call_identity<'de, D>(deserializer: D) -> Result<Option<ToolCallIdentity>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw.and_then(|value| serde_json::from_value::<ToolCallIdentity>(value).ok()))
}

// NOTE: `PartialEq` is intentionally omitted from `SessionEvent` because
// some variants carry types that do not implement it.
// Tests that need comparison should compare on the serialized JSON form.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
// rust-doctor-disable-next-line large-enum-variant
pub enum SessionEvent {
    SessionWoken {
        at: Timestamp,
        prior_head: EventSeq,
    },

    /// A harness run began on this session.
    RunStarted {
        run_id: String,
        at: Timestamp,
        /// Project workspace this run was scoped to, when project-mode is
        /// active. Persisted so [`crate::gateway::resume_coordinator`] can
        /// re-trigger an interrupted run in the same project folder
        /// instead of falling back to `~/.aleph/workspaces/{agent_id}/`.
        /// Stored as a string (rather than `PathBuf`) so the JSON form
        /// stays platform-portable.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_root: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_evidence: Option<WorkspaceEvidence>,
        /// The knob envelope this run started under (see
        /// [`RunEnvelopeSnapshot`]). `None` on every marker written before
        /// the snapshot existed and on markers whose writer did not capture
        /// one; omitted from the wire when `None` so the legacy forms stay
        /// byte-identical.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        envelope: Option<RunEnvelopeSnapshot>,
        /// Server-authored telecom provenance marker for crash/boot/manual
        /// resume. `Legacy` (default) on every marker written before this
        /// field existed; omitted from wire when `Legacy` so legacy forms
        /// stay byte-identical. Resume uses this to restore the typed
        /// telecom context or refuse if unrecognised/corrupt.
        #[serde(
            default,
            skip_serializing_if = "crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::is_legacy"
        )]
        telecom_provenance: crate::gateway::telecom::persisted_marker::PersistedTelecomMarker,
    },
    /// A concrete route changed after RunStarted. Bind to both keys so a
    /// delayed writer cannot change the route of a newer run.
    RunModelBound {
        target: EventSeq,
        run_id: String,
        provider: String,
        model: Option<String>,
    },
    /// A harness run reached a terminal state on this session.
    RunFinished {
        run_id: String,
        outcome: RunOutcome,
        at: Timestamp,
    },
    /// Intent stamp written by `ResumeCoordinator` BEFORE it re-triggers a run
    /// (§5.1). `target` = seq of the `RunStarted` being resumed, or of the
    /// unanswered `UserMessage`. Marker-class: no turn, not prompt-bearing.
    ResumeAttempted {
        target: EventSeq,
        attempt: u32,
    },
    /// Server-authored run-origin carrier for the seed -> `RunStarted` crash
    /// window. `session_seed::seed_session` writes it immediately BEFORE the
    /// final real seed `UserMessage` of a run and binds it to that message by
    /// `turn_id` (exact id, never position or heuristic). A crash after the
    /// `UserMessage` but before `RunStarted` leaves an unanswered tail whose
    /// origin (`PersistedTelecomMarker`) would otherwise be unknowable;
    /// `ResumeCoordinator::handle_unanswered` reads it back through
    /// `reduction::unanswered_seed_provenance`.
    ///
    /// Marker-class: no turn of its own, not prompt-bearing (the prompt
    /// builder, projector and fold ignore it). Carries no body, phone or
    /// secret. `telecom_provenance` defaults to `Legacy` (= unproven, refuse)
    /// so a record that lost the field can never restore as ordinary.
    SeedProvenance {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution: Option<Box<SeedExecution>>,
        /// Same restriction as the run snapshot if the process dies before RunStarted.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        local_only: bool,
        /// `turn_id` of the seed `UserMessage` this marker vouches for.
        turn_id: TurnId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        handoff: Option<RunHandoff>,
        /// Gateway receipt for an admitted chat or a single attachment seed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_run_id: Option<String>,
        /// Identity issued by the session wakeup store before Gateway admission.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        loop_wakeup: Option<crate::looping::wakeups::LoopWakeOrigin>,
        #[serde(
            default,
            skip_serializing_if = "crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::is_legacy"
        )]
        telecom_provenance: crate::gateway::telecom::persisted_marker::PersistedTelecomMarker,
        at: Timestamp,
    },

    /// A turn opened. There is deliberately no closing `TurnEnded` marker: a
    /// turn ends when the next one opens or when the run does, and the crash
    /// boundary is read off the `RunStarted`/`RunFinished` pair instead
    /// ([`crate::session::reduction::reduce_disposition`]). A
    /// `TurnEnded` variant existed here for a long time with no producer, so
    /// every turn matched "crashed mid-turn" and nothing could use it.
    TurnStarted {
        turn_id: TurnId,
        trigger: TurnTrigger,
        at: Timestamp,
    },
    /// Request a model-only reminder for the matching steering input in this turn.
    ScratchpadReconcile {
        turn_id: TurnId,
        at: Timestamp,
    },
    UserMessage {
        turn_id: TurnId,
        content: MessageContent,
        at: Timestamp,
        /// `true` when this entry was injected by the harness itself rather
        /// than coming from the real end-user (e.g. verifier-veto nudge,
        /// grace-turn `MAX_STEPS` hint). Defaults to `false` for backward
        /// compatibility with on-disk session logs that pre-date this field.
        ///
        /// The prompt builder (G2) wraps every *real* mid-loop user message
        /// in `<system-reminder>` so the model treats it as an interjection;
        /// synthetic messages are passed through unchanged.
        #[serde(default)]
        synthetic: bool,
        /// Who typed this, in a multi-human project room (spec §6.2). `None`
        /// for every single-author session, for every harness-authored
        /// message, and for every event written before P2 — absent means "the
        /// session's own user", the same adoption-by-absence rule the rest of
        /// the multi-user arc uses.
        ///
        /// Stamped from [`crate::scope::room_author`], which is the single
        /// source for *when* a message needs an author at all. Only the id is
        /// stored: a display name is presentation, resolved fresh at render
        /// time through `scope::directory`, so a rename shows up in history
        /// instead of being frozen into it.
        ///
        /// Mirrors the [`SessionEvent::RunStarted::project_root`] precedent —
        /// an optional payload field, not a side channel — and like it,
        /// `skip_serializing_if` keeps it off the wire and out of the prompt's
        /// cached prefix for the single-author sessions that are still the
        /// overwhelming majority.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author_user_id: Option<String>,
    },
    AssistantMessage {
        turn_id: TurnId,
        content: MessageContent,
        /// What the provider billed for the ONE LLM call that produced this
        /// message. The harness emits an `AssistantMessage` per Think step, so
        /// calls and assistant rows are 1:1 and the attribution is exact — there
        /// is no "which of the run's N calls does this row own" to guess at.
        ///
        /// This is what `messages.input_tokens` / `output_tokens` are projected
        /// from. They had a column, a `MessageRecord` field, and were handed to
        /// the model (the `sessions` tool) and the Panel — as zeros, forever,
        /// because their only feeder was a `SessionEvent::LlmCallEnded` that no
        /// production code has ever emitted. A fabricated 0 reads as a
        /// measurement; this is the measurement.
        ///
        /// `None` on replayed pre-existing logs (hence `serde(default)`) and on
        /// a provider that reported no usage — absent, not zero.
        #[serde(default)]
        usage: Option<crate::orchestrator::dispatch::TokenBreakdown>,
        at: Timestamp,
        /// Provenance of the ONE LLM call that produced this message: which
        /// model served it, under which provider id, at which session-selection
        /// generation (see `session_model_handle::SessionModelSnapshot`).
        ///
        /// These are per-request *facts* captured from the provider's
        /// `last_request_target()` at the request boundary — never re-derived
        /// from a run-level hint, and never spliced into prompt reconstruction
        /// (prompt builders read `content` only). `None` when the provider
        /// cannot prove a target (plain providers, most decorators, replayed
        /// pre-existing logs). `serde(default)` keeps legacy rows deserialising;
        /// `skip_serializing_if` keeps the wire lean for the None majority.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_generation: Option<u64>,
    },
    /// Stamped after every completed run. Carries what the usage fold
    /// (`session::usage_fold`) cannot derive: the run_id join, context-window
    /// occupancy, the priced cost and the serving model. Token counters were
    /// removed 2026-09-12 — they are folded from `AssistantMessage.usage`
    /// (`session::usage_fold::run_usage_totals`) when the projector lands this
    /// stamp; rows written before then still carry `input_tokens` /
    /// `output_tokens`, which serde ignores on the way in.
    ///
    /// The three gauge fields are `None` when the run resolved no occupancy —
    /// a provider that reported no usage, a hook that stopped the run before
    /// its first Think. The meta is still emitted so the run_id join lands on
    /// the row the run did produce; the projector stamps the gauge only when
    /// all three are `Some`, and a missing key reads as absent, never as 0.
    /// Rows written before 2026-09-13 always carried the three as numbers and
    /// decode as `Some`.
    AssistantRunMeta {
        // Keep unreadable future presentations isolated from transcript recovery.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<serde_json::Value>,
        turn_id: TurnId,
        run_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author_agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_tokens: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_window: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total_tokens: Option<u64>,
        /// This run's cost in USD, or `None` when it could not be priced.
        /// `None` ≠ 0.0 — an unpriced run must not silently understate the
        /// session total.
        #[serde(default)]
        cost_usd: Option<f64>,
        /// Coverage of the recorded request settlements for this run.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_coverage: Option<aleph_protocol::team_usage::UsageCostTotal>,
        /// Model that served this run, and its provider — recorded onto
        /// `sessions.model` / `sessions.model_provider`.
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        model_provider: Option<String>,
        at: Timestamp,
    },
    SystemMessage {
        turn_id: TurnId,
        content: String,
        at: Timestamp,
    },

    ToolCallRequested {
        turn_id: TurnId,
        call_id: String,
        name: String,
        input: serde_json::Value,
        /// The durable, call-time capability identity of the tool this request
        /// targeted (schema version, registry revision, replay policy).
        ///
        /// Captured from the same registry generation that resolves the
        /// handler, so recovery can prove the call-time contract and the
        /// currently-resolved one are the same generation. `None` means
        /// *unknown* — a legacy row without the field, or an identity the
        /// fail-closed decoder refused — and is never replay eligible. Absent
        /// from the wire when `None` so legacy readers stay byte-identical.
        #[serde(
            default,
            deserialize_with = "deserialize_call_identity",
            skip_serializing_if = "Option::is_none"
        )]
        identity: Option<ToolCallIdentity>,
        at: Timestamp,
    },
    /// Fence marker. Appended in the same batch immediately after its request.
    ToolExecutionTracked {
        key: ToolExecutionKey,
        parent: Option<ToolExecutionKey>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        operation_owner_user_id: Option<String>,
        at: Timestamp,
    },
    ToolExecutionAdmitted {
        key: ToolExecutionKey,
        attempt: ToolExecutionAttempt,
        at: Timestamp,
    },
    ToolExecutionSettled {
        key: ToolExecutionKey,
        attempt_id: uuid::Uuid,
        settlement: ToolExecutionSettlement,
        at: Timestamp,
    },
    /// The durable post-guardrail input that actually reached the tool handler
    /// for a dispatched call (Phase 2B safe-replay marker). Written by the
    /// harness AFTER the tool-call guardrail, the before-tool hooks, and the
    /// within-batch / cross-batch dedup have all run — so it records the input
    /// the handler ran with, not the model's pre-sanitise request. Its
    /// presence proves a side effect may exist; its absence means "never ran /
    /// unknown". Emitted only for calls that crossed the dispatch line — a
    /// guardrail-`Block`ed call, a dedup-skipped call, or a memo hit never
    /// produces one, so a marker can never revive a call that was refused.
    /// Barrier durability (§4.3): it must reach disk before the handler is
    /// treated as replayable.
    ToolCallEffectiveInput {
        turn_id: TurnId,
        call_id: String,
        input: serde_json::Value,
        at: Timestamp,
    },
    ToolCallApproved {
        turn_id: TurnId,
        call_id: String,
        by: ApprovalSource,
        at: Timestamp,
    },
    ToolCallDenied {
        turn_id: TurnId,
        call_id: String,
        reason: String,
        at: Timestamp,
    },
    /// Written by the gate BEFORE it parks (§6.1) — an intent stamp, so a
    /// crash while parked reads "never ran" instead of "outcome unknown".
    /// Normal durability (U3): a lost stamp reads as "outcome unknown", the
    /// safe direction. No `tool_name`: the dispatch this pairs with owns it,
    /// and `clarification::ask` cannot know its caller's name. Written
    /// through ONE writer, `session::call_log::emit_for_ambient_call`.
    ToolCallParked {
        turn_id: TurnId,
        call_id: String,
        reason: ParkReason,
    },
    ToolResult {
        turn_id: TurnId,
        call_id: String,
        output: ToolOutput,
        at: Timestamp,
    },
    ToolError {
        turn_id: TurnId,
        call_id: String,
        error: String,
        /// True when this error closes the model reply without the handler's output.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        delivery_unavailable: bool,
        at: Timestamp,
    },

    SubagentSpawned {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attribution: Option<crate::scope::ScopeAttribution>,
        turn_id: TurnId,
        child_id: crate::routing::session_key::SessionKey,
        flow: String,
        at: Timestamp,
    },
    SubagentReturned {
        turn_id: TurnId,
        child_id: crate::routing::session_key::SessionKey,
        summary: String,
        at: Timestamp,
    },

    CompactionPerformed {
        from_seq: EventSeq,
        to_seq: EventSeq,
        /// Turn id of the summary `SystemMessage` written in the same batch
        /// (before 2026-09-12: its seq). No production reader resolves it; a
        /// future one must accept both.
        summary_ref: String,
        at: Timestamp,
    },

    /// Opaque witness only. Private payloads require a live, authorized join.
    ViewFoldsCommitted {
        reference: String,
    },

    /// The fold-registry record for one compaction (Context Fabric, spec
    /// 2026-10-01 §3.1a): the retired span made addressable. Emitted in the
    /// SAME `emit_batch` as the `CompactionPerformed` it annotates — both land
    /// or neither does — and carries what the checkpoint lacks: an
    /// addressable `fold_id`, the strategy/trigger vocabulary, and the token
    /// accounting the fold ledger reads. `CompactionPerformed` stays the
    /// checkpoint; this annotates it. Marker-class: no turn, not
    /// prompt-bearing, never projected to `messages`.
    FoldRecorded {
        fold_id: String,
        from_seq: EventSeq,
        to_seq: EventSeq,
        summary_ref: String,
        /// `FoldStrategy::as_str` vocabulary (`manual`, …) kept as a bare
        /// string so a log written by a newer build with more strategies
        /// still decodes here.
        strategy: String,
        /// `FoldTrigger::as_str` vocabulary, same open-vocabulary rationale.
        trigger: String,
        folded_tokens: u64,
        summary_tokens: u64,
        /// Capability owner that produced the fold. Missing on historical rows
        /// and therefore interpreted as the builtin owner.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        at: Timestamp,
    },

    /// Recorded as the first event of a child session created by
    /// compaction-driven session-split. `parent_session_id` is the parent
    /// session key string (`SessionKey::to_key_string()`).
    SessionForked {
        parent_session_id: String,
        at: Timestamp,
    },

    /// A durable receipt for a failure that produced no other trace.
    ///
    /// Its one producer is the input-guardrail block receipt in
    /// [`crate::orchestrator::harness_bridge`]: a screened-out input ends the
    /// run `Ok`, so without this the log reads as a clean empty run and every
    /// re-attaching client (reload, second tab, room peer) sees an unanswered
    /// user message. Projected to a `system` row by
    /// [`crate::session::projection::project_row`] so `chat.history` serves it;
    /// NOT prompt-bearing — the model must not be told its own refusal was
    /// something it said.
    Error {
        turn_id: Option<TurnId>,
        kind: ErrorKind,
        message: String,
        recoverable: bool,
        at: Timestamp,
    },
    /// Durable assertion that a capability effect claim was prepared.
    EffectClaimPrepared {
        request_id: String,
        owner: OwnerRefWire,
        owner_generation: u64,
        fence: u64,
        at: Timestamp,
    },
    /// Durable assertion that a capability effect claim was acquired.
    EffectClaimClaimed {
        request_id: String,
        owner: OwnerRefWire,
        owner_generation: u64,
        fence: u64,
        at: Timestamp,
    },
    /// Durable assertion that a capability effect claim is being invoked.
    EffectClaimInvoking {
        request_id: String,
        owner: OwnerRefWire,
        owner_generation: u64,
        fence: u64,
        at: Timestamp,
    },
    /// Durable terminal receipt for a capability effect claim.
    EffectClaimTerminal {
        request_id: String,
        owner: OwnerRefWire,
        owner_generation: u64,
        fence: u64,
        state: ClaimStateWire,
        at: Timestamp,
    },
    /// Durable approval memo associated with a capability request.
    ApprovalMemo {
        request_id: String,
        memo: String,
        at: Timestamp,
    },
    /// Durable hook memo associated with a capability request.
    HookMemo {
        request_id: String,
        memo: String,
        at: Timestamp,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEventRecord {
    pub seq: EventSeq,
    pub event: SessionEvent,
    pub created_at_ms: Timestamp,
}

/// What a batch retires in the same transaction as its inserts.
///
/// Both bounds are **inclusive**. Retiring is a soft delete (`retired_at` is
/// stamped, the row stays, seq allocation is unaffected) and idempotent: an
/// already-retired row keeps its original stamp and is not counted again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    /// Retire every live event with `seq <= through` — the head side, what
    /// `/compact` uses. The BM25 mirror is **kept**: compacted turns leave
    /// the prompt but must stay recallable.
    ///
    /// Conditional on the head being the one the caller read: the
    /// transaction rolls back with [`SessionError::RetireSpanChanged`] unless
    /// it retires exactly `live` rows. A head-side retire is always written
    /// on behalf of something computed from those rows (a summary of them),
    /// and `chat.clear` / `chat.rewind` retire from the tail without going
    /// through the session actor. A clear landing between the caller's read
    /// and this commit would otherwise put a summary of erased turns at the
    /// head of every future prompt. The count is exact because seqs only
    /// grow: no row with `seq <= through` can appear after the read, so the
    /// only way the count moves is a row the caller summarized having been
    /// retired by someone else.
    ///
    /// [`SessionError::RetireSpanChanged`]: crate::session::service::SessionError::RetireSpanChanged
    Through { through: EventSeq, live: usize },
    /// Retire every live event with `seq >= n` — the tail side, what
    /// `chat.clear` / `chat.rewind` / `/undo` use. The BM25 mirror rows for
    /// the same range are **deleted** in the same transaction, so erased
    /// turns cannot be searched back into the prompt.
    From(EventSeq),
}

/// Commit durability. `Barrier` fsyncs the WAL at commit (`PRAGMA synchronous=FULL`
/// for that one transaction); `Normal` is the store's resting level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Durability {
    Normal,
    Barrier,
}

/// An acknowledged fact must survive independently of a later turn or checkpoint.
/// Keep the decision exhaustive so a new event cannot silently inherit Normal.
pub const fn requires_receipt(event: &SessionEvent) -> bool {
    match event {
        SessionEvent::ApprovalMemo { .. }
        | SessionEvent::AssistantMessage { .. }
        | SessionEvent::CompactionPerformed { .. }
        | SessionEvent::EffectClaimClaimed { .. }
        | SessionEvent::EffectClaimInvoking { .. }
        | SessionEvent::EffectClaimPrepared { .. }
        | SessionEvent::EffectClaimTerminal { .. }
        | SessionEvent::Error { .. }
        | SessionEvent::FoldRecorded { .. }
        | SessionEvent::HookMemo { .. }
        | SessionEvent::RunModelBound { .. }
        | SessionEvent::ResumeAttempted { .. }
        | SessionEvent::RunFinished { .. }
        | SessionEvent::RunStarted { .. }
        | SessionEvent::SessionForked { .. }
        | SessionEvent::SubagentReturned { .. }
        | SessionEvent::SubagentSpawned { .. }
        | SessionEvent::SystemMessage { .. }
        | SessionEvent::ToolCallApproved { .. }
        | SessionEvent::ToolCallDenied { .. }
        | SessionEvent::ToolCallEffectiveInput { .. }
        | SessionEvent::ToolCallParked { .. }
        | SessionEvent::ToolCallRequested { .. }
        | SessionEvent::ToolError { .. }
        | SessionEvent::ToolExecutionAdmitted { .. }
        | SessionEvent::ToolExecutionSettled { .. }
        | SessionEvent::ToolExecutionTracked { .. }
        | SessionEvent::ToolResult { .. }
        | SessionEvent::UserMessage { .. }
        | SessionEvent::ViewFoldsCommitted { .. } => true,
        // Provenance precedes the user seed and is covered by its barrier.
        SessionEvent::SessionWoken { .. }
        | SessionEvent::TurnStarted { .. }
        | SessionEvent::SeedProvenance { .. }
        | SessionEvent::ScratchpadReconcile { .. }
        | SessionEvent::AssistantRunMeta { .. } => false,
    }
}

pub const fn durability_of(event: &SessionEvent) -> Durability {
    if requires_receipt(event) {
        Durability::Barrier
    } else {
        Durability::Normal
    }
}

/// A batch is as durable as its most durable member.
pub fn batch_durability<'a>(mut events: impl Iterator<Item = &'a SessionEvent>) -> Durability {
    if events.any(|e| durability_of(e) == Durability::Barrier) {
        Durability::Barrier
    } else {
        Durability::Normal
    }
}

/// Second column of the same table (§7.3): may an older binary skip this row
/// unread? Nothing declares it this round. Its one consumer is
/// [`crate::session::store::encode_row`], which writes `"ignorable": true`
/// on the row so a build that does not know the variant can skip it
/// (`decode_row` → `DecodedRow::Skipped`) instead of refusing the session.
pub const fn ignorable(event: &SessionEvent) -> bool {
    let _ = event;
    false
}

/// Current wall-clock in unix ms.
#[must_use]
pub fn now_ms() -> Timestamp {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now().duration_since(UNIX_EPOCH).map_or_else(
        |e| {
            tracing::warn!(error = %e, "System clock went backwards — returning 0");
            0
        },
        |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
    )
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    /// One constructed event per variant — moved here from `fork/tests.rs` so
    /// the fork guard and the durability census share ONE list. Completeness is
    /// pinned against the enum source in
    /// `tests::durability_barrier_set_is_exactly_the_four_ruled_events`.
    ///
    /// Kept as `(name, event)` pairs so the guards compare names, not shapes.
    pub(crate) fn sample_of_every_kind() -> Vec<(&'static str, SessionEvent)> {
        let t = uuid::Uuid::new_v4();
        let content = |text: &str| MessageContent {
            text: text.to_string(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        };
        vec![
            (
                "SessionWoken",
                SessionEvent::SessionWoken {
                    at: 0,
                    prior_head: 0,
                },
            ),
            (
                "RunStarted",
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: "r".into(),
                    at: 0,
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Legacy,
                },
            ),
            (
                "RunFinished",
                SessionEvent::RunFinished {
                    run_id: "r".into(),
                    outcome: RunOutcome::Cancelled,
                    at: 0,
                },
            ),
            (
                "RunModelBound",
                SessionEvent::RunModelBound {
                    target: 1,
                    run_id: "run".into(),
                    provider: "test".into(),
                    model: Some("model".into()),
                },
            ),
            (
                "ResumeAttempted",
                SessionEvent::ResumeAttempted {
                    target: 1,
                    attempt: 1,
                },
            ),
            (
                "SeedProvenance",
                SessionEvent::SeedProvenance {
                    execution: None,
                    local_only: false,
                    handoff: None,
                    turn_id: t,
                    source_run_id: None,
                    loop_wakeup: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                    at: 0,
                },
            ),
            (
                "TurnStarted",
                SessionEvent::TurnStarted {
                    turn_id: t,
                    trigger: TurnTrigger::SubagentRequest,
                    at: 0,
                },
            ),
            (
                "ScratchpadReconcile",
                SessionEvent::ScratchpadReconcile { turn_id: t, at: 0 },
            ),
            (
                "UserMessage",
                SessionEvent::UserMessage {
                    turn_id: t,
                    content: content("u"),
                    at: 0,
                    synthetic: false,
                    author_user_id: None,
                },
            ),
            (
                "AssistantMessage",
                SessionEvent::AssistantMessage {
                    turn_id: t,
                    content: content("a"),
                    usage: None,
                    at: 0,
                    model: None,
                    model_provider: None,
                    model_generation: None,
                },
            ),
            (
                "SystemMessage",
                SessionEvent::SystemMessage {
                    turn_id: t,
                    content: "s".into(),
                    at: 0,
                },
            ),
            (
                "ToolCallRequested",
                SessionEvent::ToolCallRequested {
                    identity: None,
                    turn_id: t,
                    call_id: "c".into(),
                    name: "bash".into(),
                    input: serde_json::json!({}),
                    at: 0,
                },
            ),
            (
                "ToolExecutionTracked",
                SessionEvent::ToolExecutionTracked {
                    key: ToolExecutionKey {
                        turn_id: t,
                        call_id: "call-1".into(),
                    },
                    parent: None,
                    operation_owner_user_id: None,
                    at: 1,
                },
            ),
            (
                "ToolExecutionAdmitted",
                SessionEvent::ToolExecutionAdmitted {
                    key: ToolExecutionKey {
                        turn_id: t,
                        call_id: "call-1".into(),
                    },
                    attempt: ToolExecutionAttempt {
                        attempt_id: uuid::Uuid::nil(),
                        target: crate::capability::descriptor::CapabilityId {
                            namespace: "aleph/tools".into(),
                            name: "test".into(),
                        },
                        input: crate::session::ToolExecutionInputEvidence::Withheld,
                        owner_generation: None,
                        replay: None,
                    },
                    at: 1,
                },
            ),
            (
                "ToolExecutionSettled",
                SessionEvent::ToolExecutionSettled {
                    key: ToolExecutionKey {
                        turn_id: t,
                        call_id: "call-1".into(),
                    },
                    attempt_id: uuid::Uuid::nil(),
                    settlement: ToolExecutionSettlement::Succeeded,
                    at: 1,
                },
            ),
            (
                "ToolCallEffectiveInput",
                SessionEvent::ToolCallEffectiveInput {
                    turn_id: t,
                    call_id: "c".into(),
                    input: serde_json::json!({}),
                    at: 0,
                },
            ),
            (
                "ToolCallApproved",
                SessionEvent::ToolCallApproved {
                    turn_id: t,
                    call_id: "c".into(),
                    by: ApprovalSource::Trusted,
                    at: 0,
                },
            ),
            (
                "ToolCallDenied",
                SessionEvent::ToolCallDenied {
                    turn_id: t,
                    call_id: "c".into(),
                    reason: "no".into(),
                    at: 0,
                },
            ),
            (
                "ToolCallParked",
                SessionEvent::ToolCallParked {
                    turn_id: t,
                    call_id: "c".into(),
                    reason: ParkReason::Approval,
                },
            ),
            (
                "ToolResult",
                SessionEvent::ToolResult {
                    turn_id: t,
                    call_id: "c".into(),
                    output: ToolOutput {
                        value: serde_json::Value::String("o".into()),
                        metadata: ToolOutputMetadata::default(),
                    },
                    at: 0,
                },
            ),
            (
                "ToolError",
                SessionEvent::ToolError {
                    turn_id: t,
                    call_id: "c".into(),
                    error: "e".into(),
                    delivery_unavailable: false,
                    at: 0,
                },
            ),
            (
                "AssistantRunMeta",
                SessionEvent::AssistantRunMeta {
                    answer: None,
                    turn_id: t,
                    run_id: "r".into(),
                    author_agent_id: None,
                    context_tokens: Some(0),
                    context_window: Some(0),
                    total_tokens: Some(0),
                    cost_usd: None,
                    cost_coverage: None,
                    model: None,
                    model_provider: None,
                    at: 0,
                },
            ),
            (
                "SubagentSpawned",
                SessionEvent::SubagentSpawned {
                    attribution: None,
                    turn_id: t,
                    child_id: crate::routing::session_key::SessionKey::parse("agent:main:peer:x")
                        .expect("fixture key parses"),
                    flow: "f".into(),
                    at: 0,
                },
            ),
            (
                "SubagentReturned",
                SessionEvent::SubagentReturned {
                    turn_id: t,
                    child_id: crate::routing::session_key::SessionKey::parse("agent:main:peer:x")
                        .expect("fixture key parses"),
                    summary: "s".into(),
                    at: 0,
                },
            ),
            (
                "CompactionPerformed",
                SessionEvent::CompactionPerformed {
                    from_seq: 0,
                    to_seq: 1,
                    summary_ref: "s".into(),
                    at: 0,
                },
            ),
            (
                "ViewFoldsCommitted",
                SessionEvent::ViewFoldsCommitted {
                    reference: "opaque".into(),
                },
            ),
            (
                "FoldRecorded",
                SessionEvent::FoldRecorded {
                    fold_id: "fold_00000000_0".into(),
                    from_seq: 0,
                    to_seq: 1,
                    summary_ref: "s".into(),
                    strategy: "manual".into(),
                    trigger: "manual-command".into(),
                    folded_tokens: 0,
                    summary_tokens: 0,
                    owner: None,
                    at: 0,
                },
            ),
            (
                "SessionForked",
                SessionEvent::SessionForked {
                    parent_session_id: "p".into(),
                    at: 0,
                },
            ),
            (
                "Error",
                SessionEvent::Error {
                    turn_id: None,
                    kind: ErrorKind::Guardrail,
                    message: "m".into(),
                    recoverable: false,
                    at: 0,
                },
            ),
            (
                "EffectClaimPrepared",
                SessionEvent::EffectClaimPrepared {
                    request_id: "req".into(),
                    owner: OwnerRefWire::Runtime,
                    owner_generation: 1,
                    fence: 1,
                    at: 0,
                },
            ),
            (
                "EffectClaimClaimed",
                SessionEvent::EffectClaimClaimed {
                    request_id: "req".into(),
                    fence: 1,
                    owner: OwnerRefWire::Runtime,
                    owner_generation: 1,
                    at: 0,
                },
            ),
            (
                "EffectClaimInvoking",
                SessionEvent::EffectClaimInvoking {
                    request_id: "req".into(),
                    owner: OwnerRefWire::Runtime,
                    owner_generation: 1,
                    fence: 1,
                    at: 0,
                },
            ),
            (
                "EffectClaimTerminal",
                SessionEvent::EffectClaimTerminal {
                    request_id: "req".into(),
                    fence: 1,
                    owner: OwnerRefWire::Runtime,
                    owner_generation: 1,
                    state: ClaimStateWire::Succeeded,
                    at: 0,
                },
            ),
            (
                "ApprovalMemo",
                SessionEvent::ApprovalMemo {
                    request_id: "req".into(),
                    memo: "approved".into(),
                    at: 0,
                },
            ),
            (
                "HookMemo",
                SessionEvent::HookMemo {
                    request_id: "req".into(),
                    memo: "hooked".into(),
                    at: 0,
                },
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::descriptor::ReplayPolicy;

    #[test]
    fn durable_capability_events_round_trip_and_require_receipts() {
        for (_, event) in fixtures::sample_of_every_kind()
            .into_iter()
            .filter(|(name, _)| {
                matches!(
                    *name,
                    "EffectClaimPrepared"
                        | "EffectClaimClaimed"
                        | "EffectClaimInvoking"
                        | "EffectClaimTerminal"
                        | "ApprovalMemo"
                        | "HookMemo"
                )
            })
        {
            let json = serde_json::to_string(&event).unwrap();
            let parsed: SessionEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(
                serde_json::to_string(&parsed).unwrap(),
                serde_json::to_string(&event).unwrap()
            );
            assert_eq!(durability_of(&parsed), Durability::Barrier);
        }
    }

    #[test]
    fn session_forked_event_round_trips_through_json() {
        let event = SessionEvent::SessionForked {
            parent_session_id: "agent:a/main:k:s2".to_string(),
            at: 1_700_000_000_000,
        };
        let json = serde_json::to_string(&event).unwrap();
        let parsed: SessionEvent = serde_json::from_str(&json).unwrap();
        match parsed {
            SessionEvent::SessionForked {
                parent_session_id, ..
            } => {
                assert_eq!(parent_session_id, "agent:a/main:k:s2");
            }
            other => panic!("expected SessionForked, got {other:?}"),
        }
    }

    /// `SeedProvenance` wire: Ordinary/Public round-trip; a record that lost
    /// the field reads `Legacy` (never Ordinary); `Legacy` is omitted from the
    /// wire; the payload holds no body.
    #[test]
    fn seed_provenance_round_trips_and_missing_field_is_legacy() {
        use crate::gateway::telecom::persisted_marker::PersistedTelecomMarker as M;
        let t = uuid::Uuid::new_v4();
        let ev = SessionEvent::SeedProvenance {
            execution: None,
            local_only: true,
            handoff: None,
            turn_id: t,
            source_run_id: Some("attachment-run".into()),
            loop_wakeup: None,
            telecom_provenance: M::Ordinary,
            at: 7,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"type\":\"seed_provenance\""));
        match serde_json::from_str::<SessionEvent>(&json).unwrap() {
            SessionEvent::SeedProvenance {
                local_only: true,
                turn_id,
                telecom_provenance,
                source_run_id,
                at,
                ..
            } => {
                assert_eq!((turn_id, at), (t, 7));
                assert_eq!(source_run_id.as_deref(), Some("attachment-run"));
                assert!(matches!(telecom_provenance, M::Ordinary));
            }
            other => panic!("expected SeedProvenance, got {other:?}"),
        }
        let bare = format!("{{\"type\":\"seed_provenance\",\"turn_id\":\"{t}\",\"at\":7}}");
        match serde_json::from_str::<SessionEvent>(&bare).unwrap() {
            SessionEvent::SeedProvenance {
                local_only: false,
                telecom_provenance,
                source_run_id,
                ..
            } => {
                assert!(matches!(telecom_provenance, M::Legacy));
                assert_eq!(source_run_id, None);
            }
            other => panic!("expected SeedProvenance, got {other:?}"),
        }
        let legacy = SessionEvent::SeedProvenance {
            execution: None,
            local_only: false,
            handoff: None,
            turn_id: t,
            source_run_id: None,
            loop_wakeup: None,
            telecom_provenance: M::Legacy,
            at: 7,
        };
        assert!(!serde_json::to_string(&legacy)
            .unwrap()
            .contains("telecom_provenance"));
    }

    /// `AssistantMessage` provenance: the three optional fields round-trip;
    /// a legacy row missing them deserialises to `None`; `None` fields are
    /// omitted from the wire entirely.
    #[test]
    fn assistant_message_provenance_round_trips_and_missing_fields_are_legacy() {
        let t = uuid::Uuid::new_v4();
        let content = MessageContent {
            text: "a".into(),
            blocks: Vec::new(),
            thinking: None,
            thinking_signature: None,
        };
        let ev = SessionEvent::AssistantMessage {
            turn_id: t,
            content,
            usage: None,
            at: 0,
            model: Some("gpt-6.1-sol".to_string()),
            model_provider: Some("openai".to_string()),
            model_generation: Some(3),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"model\":\"gpt-6.1-sol\""));
        assert!(json.contains("\"model_provider\":\"openai\""));
        assert!(json.contains("\"model_generation\":3"));
        match serde_json::from_str::<SessionEvent>(&json).unwrap() {
            SessionEvent::AssistantMessage {
                model,
                model_provider,
                model_generation,
                ..
            } => {
                assert_eq!(model.as_deref(), Some("gpt-6.1-sol"));
                assert_eq!(model_provider.as_deref(), Some("openai"));
                assert_eq!(model_generation, Some(3));
            }
            other => panic!("expected AssistantMessage, got {other:?}"),
        }

        // Legacy row: the three fields absent → all `None`.
        let mut value = serde_json::to_value(&ev).unwrap();
        if let Some(obj) = value.as_object_mut() {
            obj.remove("model");
            obj.remove("model_provider");
            obj.remove("model_generation");
        }
        let bare = serde_json::to_string(&value).unwrap();
        match serde_json::from_str::<SessionEvent>(&bare).unwrap() {
            SessionEvent::AssistantMessage {
                model,
                model_provider,
                model_generation,
                ..
            } => {
                assert!(model.is_none());
                assert!(model_provider.is_none());
                assert!(model_generation.is_none());
            }
            other => panic!("expected AssistantMessage, got {other:?}"),
        }

        // `None` fields are omitted from the wire entirely.
        let none_ev = SessionEvent::AssistantMessage {
            turn_id: t,
            content: MessageContent {
                text: "a".into(),
                blocks: Vec::new(),
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: 0,
            model: None,
            model_provider: None,
            model_generation: None,
        };
        let none_json = serde_json::to_string(&none_ev).unwrap();
        assert!(!none_json.contains("\"model\""));
        assert!(!none_json.contains("model_provider"));
        assert!(!none_json.contains("model_generation"));
    }

    /// Existing `UserMessage` wire is byte-compatible: no new field.
    #[test]
    fn user_message_wire_is_unchanged_by_the_seed_carrier() {
        let json = serde_json::to_value(
            SessionEvent::user_turn(
                uuid::Uuid::new_v4(),
                MessageContent {
                    text: "u".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                None,
                1,
            )[1]
            .clone(),
        )
        .unwrap();
        let mut keys: Vec<_> = json.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert!(!keys.iter().any(|k| k.contains("provenance")), "{keys:?}");
    }

    /// The intent stamp's two numbers survive the wire byte-for-byte: `target`
    /// is what the reducer matches against a `RunStarted` seq, `attempt` is
    /// the ordinal the operator reads in a boot log.
    #[test]
    fn resume_attempted_event_round_trips_through_json() {
        let event = SessionEvent::ResumeAttempted {
            target: 41,
            attempt: 3,
        };
        let json = serde_json::to_string(&event).unwrap();
        let parsed: SessionEvent = serde_json::from_str(&json).unwrap();
        match parsed {
            SessionEvent::ResumeAttempted { target, attempt } => {
                assert_eq!((target, attempt), (41, 3));
            }
            other => panic!("expected ResumeAttempted, got {other:?}"),
        }
        assert_eq!(
            serde_json::to_string(&serde_json::from_str::<SessionEvent>(&json).unwrap()).unwrap(),
            json
        );
    }

    #[test]
    fn tool_call_effective_input_round_trips_through_json() {
        let ev = SessionEvent::ToolCallEffectiveInput {
            turn_id: TurnId::new_v4(),
            call_id: "c1".into(),
            input: serde_json::json!({ "cmd": "ls", "args": ["-la"] }),
            at: 1_700_000_000_000,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(
            json.contains("\"type\":\"tool_call_effective_input\""),
            "{json}"
        );
        let back: SessionEvent = serde_json::from_str(&json).unwrap();
        match &back {
            SessionEvent::ToolCallEffectiveInput {
                call_id, input, at, ..
            } => {
                assert_eq!(call_id, "c1");
                assert_eq!(*input, serde_json::json!({ "cmd": "ls", "args": ["-la"] }));
                assert_eq!(*at, 1_700_000_000_000);
            }
            other => panic!("expected ToolCallEffectiveInput, got {other:?}"),
        }
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }

    #[test]
    fn tool_call_requested_identity_round_trips_through_json() {
        let ev = SessionEvent::ToolCallRequested {
            turn_id: TurnId::new_v4(),
            call_id: "c1".into(),
            name: "bash".into(),
            input: serde_json::json!({ "cmd": "ls" }),
            identity: Some(ToolCallIdentity {
                schema_version: 1,
                revision: 7,
                replay_policy: ReplayPolicy::Safe,
                replay_contract_fingerprint: None,
            }),
            at: 1_700_000_000_000,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"identity\""), "{json}");
        let back: SessionEvent = serde_json::from_str(&json).unwrap();
        match back {
            SessionEvent::ToolCallRequested { identity, .. } => {
                assert_eq!(
                    identity,
                    Some(ToolCallIdentity {
                        schema_version: 1,
                        revision: 7,
                        replay_policy: ReplayPolicy::Safe,
                        replay_contract_fingerprint: None,
                    })
                );
            }
            other => panic!("expected ToolCallRequested, got {other:?}"),
        }
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }

    #[test]
    fn tool_call_requested_legacy_row_without_identity_decodes_to_none() {
        let legacy = r#"{"type":"tool_call_requested","turn_id":"00000000-0000-0000-0000-000000000000","call_id":"c","name":"bash","input":{},"at":1}"#;
        let back: SessionEvent = serde_json::from_str(legacy).unwrap();
        let SessionEvent::ToolCallRequested { identity, .. } = back else {
            panic!("expected ToolCallRequested");
        };
        assert!(identity.is_none());
    }

    #[test]
    fn tool_call_requested_unknown_nested_replay_policy_decodes_identity_to_none() {
        let future = r#"{"type":"tool_call_requested","turn_id":"00000000-0000-0000-0000-000000000000","call_id":"c","name":"bash","input":{},"identity":{"schema_version":1,"revision":1,"replay_policy":"FuturePolicy"},"at":1}"#;
        let back: SessionEvent = serde_json::from_str(future)
            .expect("outer event must still decode when inner policy is unknown");
        let SessionEvent::ToolCallRequested { identity, .. } = back else {
            panic!("expected ToolCallRequested");
        };
        assert_eq!(identity, None);
    }

    #[test]
    fn tool_call_requested_with_identity_is_still_durability_barrier() {
        let ev = SessionEvent::ToolCallRequested {
            turn_id: TurnId::new_v4(),
            call_id: "c".into(),
            name: "bash".into(),
            input: serde_json::json!({}),
            identity: Some(ToolCallIdentity {
                schema_version: 1,
                revision: 1,
                replay_policy: ReplayPolicy::Unsafe,
                replay_contract_fingerprint: None,
            }),
            at: 1,
        };
        assert_eq!(durability_of(&ev), Durability::Barrier);
    }

    #[test]
    fn run_started_serde_round_trips() {
        let ev = SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-abc".into(),
            at: 1_700_000_000_000,
            project_root: None,
            envelope: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        };
        let json = serde_json::to_string(&ev).unwrap();
        let back: SessionEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        assert!(json.contains("\"type\":\"run_started\""));
        // Optional fields are omitted on the wire when None so the legacy
        // 2-field form stays byte-identical for old event-log readers.
        assert!(!json.contains("project_root"));
        assert!(!json.contains("envelope"));
    }

    /// New optional `project_root` field round-trips and survives the
    /// `#[serde(default)]` re-read path used by old logs (where the field
    /// simply doesn't exist).
    #[test]
    fn run_started_with_project_root_round_trips() {
        let ev = SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-pr".into(),
            at: 1_700_000_000_000,
            project_root: Some("/Users/alice/proj".into()),
            envelope: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"project_root\":\"/Users/alice/proj\""));
        let back: SessionEvent = serde_json::from_str(&json).unwrap();
        match back {
            SessionEvent::RunStarted { project_root, .. } => {
                assert_eq!(project_root.as_deref(), Some("/Users/alice/proj"));
            }
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Backward compatibility: deserialising a legacy 2-field RunStarted
    /// (no `project_root` key, no `envelope` key) and the 3-field form that
    /// predates `envelope` both yield `None` for every absent optional field
    /// thanks to `#[serde(default)]`.
    #[test]
    fn run_started_legacy_log_deserialises_with_none() {
        let two_field = r#"{"type":"run_started","run_id":"old","at":1700000000000}"#;
        let three_field =
            r#"{"type":"run_started","run_id":"old","at":1700000000000,"project_root":"/p"}"#;
        for (legacy, expected_root) in [(two_field, None), (three_field, Some("/p"))] {
            let back: SessionEvent = serde_json::from_str(legacy).unwrap();
            match back {
                SessionEvent::RunStarted {
                    project_root,
                    envelope,
                    ..
                } => {
                    assert_eq!(project_root.as_deref(), expected_root);
                    assert!(
                        envelope.is_none(),
                        "legacy log {legacy} must carry no envelope"
                    );
                }
                other => panic!("expected RunStarted, got {other:?}"),
            }
        }
    }

    /// Third generation: a marker written by a build that captures the ④
    /// envelope. Round-trips, and every field survives.
    #[test]
    fn run_started_with_an_envelope_round_trips() {
        let ev = SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-env".into(),
            at: 1_700_000_000_000,
            project_root: Some("/p".into()),
            envelope: Some(RunEnvelopeSnapshot {
                local_only: true,
                handoff: None,
                exec_tier: Some("full".into()),
                session_mode: Some("code".into()),
                mode_route_reason: Some("model".into()),
                human_turn_id: Some(TurnId::nil()),
                memory_partition: Some("agent::u-owner".into()),
                think_level: Some("high".into()),
                memory_mode: Some("off".into()),
                model: Some("m-old".into()),
                model_provider: Some("p-old".into()),
                allowed_tools: Some(vec!["grep".into()]),
                btw: Some("is it green?".into()),
            }),
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        };
        let json = serde_json::to_string(&ev).unwrap();
        let back: SessionEvent = serde_json::from_str(&json).unwrap();
        match back {
            SessionEvent::RunStarted { envelope, .. } => {
                let env = envelope.expect("envelope survives the round trip");
                assert!(env.local_only);
                assert_eq!(env.exec_tier.as_deref(), Some("full"));
                assert_eq!(env.session_mode.as_deref(), Some("code"));
                assert_eq!(env.mode_route_reason.as_deref(), Some("model"));
                assert_eq!(env.human_turn_id, Some(TurnId::nil()));
                assert_eq!(env.memory_partition.as_deref(), Some("agent::u-owner"));
                assert_eq!(env.think_level.as_deref(), Some("high"));
                assert_eq!(env.memory_mode.as_deref(), Some("off"));
                assert_eq!(env.model.as_deref(), Some("m-old"));
                assert_eq!(env.model_provider.as_deref(), Some("p-old"));
                assert_eq!(
                    env.allowed_tools.as_deref(),
                    Some(&["grep".to_string()][..])
                );
                assert_eq!(env.btw.as_deref(), Some("is it green?"));
                assert!(!env.is_empty());
            }
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// The optional tool restriction and `/btw` stamp are additive on the
    /// wire: a marker written before they existed decodes to `None` for both,
    /// `None` is never serialised, and an EMPTY scope is still a declaration
    /// (`[]` on the wire, `is_empty() == false`) — the `slash_skill_scope`
    /// tri-state survives the marker.
    #[test]
    fn an_old_run_started_without_the_fact_keys_decodes_to_none_and_none_stays_off_the_wire() {
        let old = r#"{"type":"run_started","run_id":"r","at":1,"envelope":{"exec_tier":"ask"}}"#;
        let SessionEvent::RunStarted {
            envelope: Some(env),
            ..
        } = serde_json::from_str(old).unwrap()
        else {
            panic!("a run_started with an envelope object decodes to Some");
        };
        assert!(!env.local_only);
        assert_eq!((env.allowed_tools.as_ref(), env.btw.as_ref()), (None, None));
        let json = serde_json::to_string(&env).unwrap();
        assert!(
            !json.contains("local_only")
                && !json.contains("allowed_tools")
                && !json.contains("btw"),
            "{json}"
        );
        let scoped = RunEnvelopeSnapshot {
            allowed_tools: Some(vec![]),
            btw: Some("q?".into()),
            ..Default::default()
        };
        assert!(
            serde_json::to_string(&scoped)
                .unwrap()
                .contains("\"allowed_tools\":[]"),
            "an empty list is a declaration"
        );
        assert!(!scoped.is_empty());
    }

    /// A captured-but-empty envelope is NOT the same answer as an absent one:
    /// it serialises as `{}` and deserialises back to `Some`, which is what
    /// lets `ResumeReport::unsnapshotted` mean "no writer captured one"
    /// instead of "the gateway had resolved nothing".
    #[test]
    fn an_empty_envelope_is_still_some() {
        let ev = SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run-empty".into(),
            at: 1,
            project_root: None,
            envelope: Some(RunEnvelopeSnapshot::default()),
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"envelope\":{}"), "{json}");
        match serde_json::from_str::<SessionEvent>(&json).unwrap() {
            SessionEvent::RunStarted { envelope, .. } => {
                let env = envelope.expect("an empty object is Some, not None");
                assert!(env.is_empty());
            }
            other => panic!("expected RunStarted, got {other:?}"),
        }
    }

    /// Census: the envelope's key set IS the knob vocabulary
    /// `session_snapshot` publishes PLUS the per-run facts
    /// `resume_coordinator::RUN_ENVELOPE_FACT_KEYS` names. A field added to
    /// the struct and filed with neither list fails here — which is the whole
    /// reason both arrays exist: the author has to say which kind the new
    /// field is.
    #[test]
    fn the_envelope_carries_exactly_the_published_knob_keys() {
        use crate::gateway::resume_coordinator::RUN_ENVELOPE_FACT_KEYS;
        let all = RunEnvelopeSnapshot {
            local_only: true,
            handoff: Some(RunHandoff {
                input: HandoffInput::Human,
                agent_id: "second".into(),
                revision: 1,
                owner_user_id: "owner".into(),
                seed_turn_id: Some(TurnId::nil()),
            }),
            exec_tier: Some("a".into()),
            session_mode: Some("b".into()),
            mode_route_reason: Some("model".into()),
            human_turn_id: Some(TurnId::nil()),
            memory_partition: Some("agent::u-owner".into()),
            think_level: Some("c".into()),
            memory_mode: Some("d".into()),
            model: Some("e".into()),
            model_provider: Some("f".into()),
            allowed_tools: Some(vec!["g".into()]),
            btw: Some("h".into()),
        };
        let value = serde_json::to_value(&all).unwrap();
        let mut got: Vec<String> = value
            .as_object()
            .expect("the envelope serialises as an object")
            .keys()
            .cloned()
            .collect();
        got.sort();
        let mut want: Vec<String> = crate::gateway::session_snapshot::RUN_ENVELOPE_KNOB_KEYS
            .iter()
            .chain(RUN_ENVELOPE_FACT_KEYS.iter())
            .map(|k| (*k).to_string())
            .collect();
        want.sort();
        assert_eq!(got, want);
    }

    /// One derivation for the knob half: both writers — the harness bridge
    /// and the slash-command fast path — spell the `id()` vocabulary through
    /// this, so the resume parses one spelling. Everything that is not a knob
    /// (the model pair and per-run facts) is left for the caller.
    #[test]
    fn from_knobs_spells_each_knob_by_its_id_and_leaves_the_rest_unset() {
        use crate::agents::thinking::ThinkLevel;
        use crate::config::types::policies::{ExecTier, SessionMode};
        use crate::memory::session_memory_mode::MemoryMode;

        let snap = RunEnvelopeSnapshot::from_knobs(
            Some(ExecTier::Ask),
            Some(SessionMode::Code),
            Some(ThinkLevel::High),
            Some(MemoryMode::Off),
        );
        assert_eq!(snap.exec_tier.as_deref(), Some(ExecTier::Ask.id()));
        assert_eq!(snap.session_mode.as_deref(), Some(SessionMode::Code.id()));
        assert_eq!(snap.think_level.as_deref(), Some(ThinkLevel::High.id()));
        assert_eq!(snap.memory_mode.as_deref(), Some(MemoryMode::Off.id()));
        assert_eq!(
            (
                snap.model,
                snap.model_provider,
                snap.allowed_tools,
                snap.btw
            ),
            (None, None, None, None)
        );
        assert!(RunEnvelopeSnapshot::from_knobs(None, None, None, None).is_empty());
    }

    /// `{}` parses iff every field is `#[serde(default)]`: an envelope written
    /// by a build that had fewer fields must still decode on this one, or the
    /// row that carries it turns undecodable and refuses its whole session. A
    /// field added without the attribute turns this red.
    #[test]
    fn every_envelope_field_is_defaultable() {
        let e: RunEnvelopeSnapshot = serde_json::from_str("{}").unwrap();
        assert!(!e.local_only);
        assert!(e.is_empty());
        let legacy: RunEnvelopeSnapshot =
            serde_json::from_str(r#"{"session_mode":"work"}"#).unwrap();
        assert_eq!(legacy.human_turn_id, None);
        assert_eq!(
            serde_json::to_string(&legacy).unwrap(),
            r#"{"session_mode":"work"}"#
        );
    }

    /// The four `custom`-bag names in that array are the ones the session
    /// snapshot's decoder actually reads — not just four strings that happen
    /// to match the struct. Feeds a metadata bag keyed by the array itself and
    /// asserts each value comes back out.
    #[test]
    fn the_custom_bag_names_in_the_array_are_the_ones_the_decoder_reads() {
        use crate::gateway::session_manager::SessionIdentityMeta;
        use crate::gateway::session_snapshot::{snapshot_from_metadata, RUN_ENVELOPE_KNOB_KEYS};
        use crate::gateway::session_store::types::SessionMetadata;

        let mut identity = SessionIdentityMeta::default();
        for (i, value) in ["full", "code", "high", "off"].iter().enumerate() {
            identity
                .custom
                .insert(RUN_ENVELOPE_KNOB_KEYS[i].to_string(), (*value).into());
        }
        let meta = SessionMetadata {
            identity_meta: Some(identity),
            model: Some("m".to_string()),
            model_provider: Some("p".to_string()),
            ..SessionMetadata::default()
        };
        let snap = snapshot_from_metadata(&meta);
        assert_eq!(snap.exec_tier.as_deref(), Some("full"));
        assert_eq!(snap.mode.as_deref(), Some("code"));
        assert_eq!(snap.think_level.as_deref(), Some("high"));
        assert_eq!(snap.memory_mode.as_deref(), Some("off"));
        assert_eq!(snap.model.as_deref(), Some("m"));
        assert_eq!(snap.model_provider.as_deref(), Some("p"));
    }

    #[test]
    fn run_finished_serde_round_trips_each_outcome() {
        for outcome in [
            RunOutcome::Completed,
            RunOutcome::Cancelled,
            RunOutcome::Errored,
            RunOutcome::Abandoned,
        ] {
            let ev = SessionEvent::RunFinished {
                run_id: "run-xyz".into(),
                outcome,
                at: 1_700_000_000_000,
            };
            let json = serde_json::to_string(&ev).unwrap();
            let back: SessionEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&back).unwrap(), json);
            assert!(json.contains("\"type\":\"run_finished\""));
        }
    }

    #[test]
    fn a_project_rooms_user_message_carries_its_author() {
        let ev = SessionEvent::UserMessage {
            turn_id: TurnId::new_v4(),
            content: MessageContent {
                text: "ship it".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: 1,
            synthetic: false,
            author_user_id: Some("u-alice".into()),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"author_user_id\":\"u-alice\""));
        let back: SessionEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }

    #[test]
    fn a_single_author_message_puts_no_author_on_the_wire() {
        // `skip_serializing_if` is not cosmetic here: these bytes sit in the
        // prompt's cached prefix, and a `"author_user_id":null` on every
        // message of every single-author session is a per-turn tax paid by the
        // sessions that get nothing back for it.
        let ev = SessionEvent::synthetic_user(TurnId::new_v4(), "hint".into());
        assert!(!serde_json::to_string(&ev)
            .unwrap()
            .contains("author_user_id"));
    }

    #[test]
    fn a_pre_p2_event_without_an_author_still_deserializes() {
        // On-disk session logs predate this field. `#[serde(default)]` is what
        // keeps every historical log readable, and reading it back as `None` is
        // adoption-by-absence: an unlabelled message belongs to the session's
        // own user, exactly as it always did.
        let legacy = r#"{"type":"user_message","turn_id":"11111111-1111-4111-8111-111111111111","content":{"text":"hi"},"at":7,"synthetic":false}"#;
        let ev: SessionEvent = serde_json::from_str(legacy).unwrap();
        match ev {
            SessionEvent::UserMessage {
                author_user_id,
                content,
                ..
            } => {
                assert_eq!(author_user_id, None);
                assert_eq!(content.text, "hi");
            }
            other => panic!("expected a user message, got {other:?}"),
        }
    }

    /// Rows written before 2026-09-12 carry `input_tokens` / `output_tokens`
    /// on the meta. The enum has no `deny_unknown_fields`, so they decode to
    /// the trimmed variant with the counters dropped on the floor — the fold
    /// re-derives them from the run's `AssistantMessage.usage`. Pinned so the
    /// counters are ignored rather than refused, by name. The same old row
    /// carries the three gauge numbers bare; they decode as `Some`.
    #[test]
    fn an_old_run_meta_with_token_counters_still_decodes() {
        let old = r#"{"type":"assistant_run_meta","turn_id":"11111111-1111-4111-8111-111111111111","run_id":"r-old","context_tokens":1234,"context_window":200000,"total_tokens":70,"input_tokens":45,"output_tokens":25,"cost_usd":0.12,"model":"claude","model_provider":"anthropic","at":3}"#;
        match serde_json::from_str::<SessionEvent>(old).unwrap() {
            SessionEvent::AssistantRunMeta {
                run_id,
                context_tokens,
                context_window,
                total_tokens,
                cost_usd,
                model,
                ..
            } => {
                assert_eq!(run_id, "r-old");
                assert_eq!(
                    (context_tokens, context_window, total_tokens),
                    (Some(1234), Some(200_000), Some(70))
                );
                assert_eq!(cost_usd, Some(0.12));
                assert_eq!(model.as_deref(), Some("claude"));
            }
            other => panic!("expected a run meta, got {other:?}"),
        }
    }

    /// A meta whose run resolved no gauge carries no gauge keys on the wire
    /// (`skip_serializing_if`), and a row without them decodes as `None` —
    /// absent, not zero, on both sides of the store.
    #[test]
    fn a_run_meta_without_a_gauge_keeps_the_keys_off_the_wire_and_decodes_as_none() {
        let meta = SessionEvent::AssistantRunMeta {
            answer: None,
            turn_id: uuid::Uuid::new_v4(),
            run_id: "r-no-gauge".into(),
            author_agent_id: None,
            context_tokens: None,
            context_window: None,
            total_tokens: None,
            cost_usd: None,
            cost_coverage: None,
            model: None,
            model_provider: None,
            at: 3,
        };
        let json = serde_json::to_string(&meta).unwrap();
        for key in ["answer", "context_tokens", "context_window", "total_tokens"] {
            assert!(
                !json.contains(key),
                "{key} must be absent, not null: {json}"
            );
        }
        match serde_json::from_str::<SessionEvent>(&json).unwrap() {
            SessionEvent::AssistantRunMeta {
                run_id,
                context_tokens,
                context_window,
                total_tokens,
                ..
            } => {
                assert_eq!(run_id, "r-no-gauge");
                assert_eq!(
                    (context_tokens, context_window, total_tokens),
                    (None, None, None)
                );
            }
            other => panic!("expected a run meta, got {other:?}"),
        }
    }

    #[test]
    fn run_outcome_renames_snake_case() {
        assert_eq!(
            serde_json::to_string(&RunOutcome::Completed).unwrap(),
            "\"completed\""
        );
        assert_eq!(
            serde_json::to_string(&RunOutcome::Abandoned).unwrap(),
            "\"abandoned\""
        );
    }

    /// `ParkReason` has two spellings of one fact: the serde word (what the
    /// wire and `as_str` say) and the `Display` clause (what the boundary
    /// repair reads to the model). They must differ — a wire word read aloud
    /// is not a sentence — and the event must round-trip under its own tag.
    #[test]
    fn park_reason_wire_word_is_the_serde_name_and_display_is_the_clause() {
        for r in ParkReason::ALL {
            assert_eq!(
                serde_json::to_value(r).unwrap(),
                serde_json::json!(r.as_str())
            );
            assert_ne!(r.as_str(), r.to_string());
        }
        let ev = SessionEvent::ToolCallParked {
            turn_id: TurnId::new_v4(),
            call_id: "c".into(),
            reason: ParkReason::PreHook,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(
            json.contains("\"type\":\"tool_call_parked\"")
                && json.contains("\"reason\":\"pre_hook\""),
            "{json}"
        );
        let _: SessionEvent = serde_json::from_str(&json).unwrap();
    }

    /// `ParkReason::ALL` is a hand-written list, so the compiler does not
    /// force a new variant into it. This exhaustive match does: a new variant
    /// fails to compile here until it has an index, and the `seen` array then
    /// fails until `ALL` carries it exactly once.
    #[test]
    fn park_reason_all_lists_every_variant_once() {
        fn index(r: ParkReason) -> usize {
            match r {
                ParkReason::Approval => 0,
                ParkReason::Clarification => 1,
                ParkReason::PreHook => 2,
            }
        }
        let mut seen = [0usize; ParkReason::ALL.len()];
        for r in ParkReason::ALL {
            seen[index(r)] += 1;
        }
        assert!(seen.iter().all(|n| *n == 1), "{seen:?}");
    }

    // -----------------------------------------------------------------------
    // Durability policy census (U3)
    // -----------------------------------------------------------------------

    /// Every variant name declared in `pub enum SessionEvent`, read off this
    /// file's production text — the owning type, not a remembered list.
    fn variant_names_from_source() -> Vec<String> {
        let src = crate::utils::source_scan::production_text(
            std::path::Path::new(file!()),
            include_str!("events.rs"),
        );
        let src = crate::utils::source_scan::strip_comment_lines(&src);
        let body = src
            .split("pub enum SessionEvent {")
            .nth(1)
            .expect("enum present");
        let body = body.split("\n}").next().expect("enum closes");
        body.lines()
            .filter(|l| {
                l.starts_with("    ") && !l.starts_with("     ") && !l.trim_start().starts_with('#')
            })
            .filter_map(|l| l.trim().split([' ', '{', '(']).next().map(str::to_string))
            .filter(|n| n.chars().next().is_some_and(char::is_uppercase))
            .collect()
    }

    /// The Barrier column of the durability table is exactly the five events
    /// U3 ruled on, the sample list constructs every declared variant, nothing
    /// is ignorable yet, and `durability_of` has no wildcard arm to hide a
    /// new variant behind.
    #[test]
    fn durability_barrier_set_matches_the_durable_event_contract() {
        let sample = fixtures::sample_of_every_kind();
        let mut sampled: Vec<&str> = sample.iter().map(|(n, _)| *n).collect();
        sampled.sort_unstable();
        let mut declared = variant_names_from_source();
        declared.sort_unstable();
        assert_eq!(
            sampled, declared,
            "sample_of_every_kind() must construct every variant"
        );
        let mut barrier: Vec<&str> = sample
            .iter()
            .filter(|(_, e)| durability_of(e) == Durability::Barrier)
            .map(|(n, _)| *n)
            .collect();
        barrier.sort_unstable();
        assert_eq!(
            barrier,
            [
                "ApprovalMemo",
                "AssistantMessage",
                "CompactionPerformed",
                "EffectClaimClaimed",
                "EffectClaimInvoking",
                "EffectClaimPrepared",
                "EffectClaimTerminal",
                "Error",
                "FoldRecorded",
                "HookMemo",
                "ResumeAttempted",
                "RunFinished",
                "RunModelBound",
                "RunStarted",
                "SessionForked",
                "SubagentReturned",
                "SubagentSpawned",
                "SystemMessage",
                "ToolCallApproved",
                "ToolCallDenied",
                "ToolCallEffectiveInput",
                "ToolCallParked",
                "ToolCallRequested",
                "ToolError",
                "ToolExecutionAdmitted",
                "ToolExecutionSettled",
                "ToolExecutionTracked",
                "ToolResult",
                "UserMessage",
                "ViewFoldsCommitted",
            ]
        );
        assert!(
            sample.iter().all(|(_, e)| !ignorable(e)),
            "no event is ignorable this round"
        );
        let src = crate::utils::source_scan::production_text(
            std::path::Path::new(file!()),
            include_str!("events.rs"),
        );
        let fn_body = src
            .split("fn requires_receipt")
            .nth(1)
            .unwrap()
            .split("\n}")
            .next()
            .unwrap();
        assert!(
            !fn_body.contains("_ =>"),
            "requires_receipt must force a decision on every new variant"
        );
        assert_eq!(
            batch_durability(
                [
                    &sample[0].1,
                    &SessionEvent::UserMessage {
                        turn_id: uuid::Uuid::new_v4(),
                        content: MessageContent {
                            text: "u".into(),
                            blocks: vec![],
                            thinking: None,
                            thinking_signature: None,
                        },
                        at: 0,
                        synthetic: false,
                        author_user_id: None,
                    },
                ]
                .into_iter()
            ),
            Durability::Barrier
        );
    }
}

#[cfg(test)]
mod workspace_evidence_tests {
    use super::*;

    #[test]
    fn workspace_evidence_survives_marker_decoding() {
        let event: SessionEvent = serde_json::from_value(serde_json::json!({
            "type": "run_started", "run_id": "workspace", "at": 1,
            "workspace_evidence": {"kind": "verified", "path": "literal-\u{fffd}"}
        }))
        .unwrap();
        let wire = serde_json::to_value(event).unwrap();
        assert_eq!(wire["workspace_evidence"]["path"], "literal-\u{fffd}");
    }
}

#[cfg(test)]
mod workspace_capture_tests {
    use super::WorkspaceEvidence;
    #[test]
    fn workspace_evidence_distinguishes_verified_legacy_and_unknown() {
        let literal = std::path::Path::new("literal-\u{fffd}");
        assert_eq!(
            WorkspaceEvidence::capture(None),
            WorkspaceEvidence::NoWorkspace
        );
        assert_eq!(
            WorkspaceEvidence::capture(Some(literal)).verified_path(),
            Ok(literal.to_str())
        );
        assert!(WorkspaceEvidence::legacy(literal.to_str())
            .verified_path()
            .is_err());
        assert_eq!(
            WorkspaceEvidence::legacy(Some("ordinary")).verified_path(),
            Ok(Some("ordinary"))
        );
        assert_eq!(
            serde_json::from_str::<WorkspaceEvidence>(r#"{"kind":"future"}"#).unwrap(),
            WorkspaceEvidence::Unsupported
        );
        #[cfg(windows)]
        let invalid = {
            use std::os::windows::ffi::OsStringExt;
            std::path::PathBuf::from(std::ffi::OsString::from_wide(&[0xd800]))
        };
        #[cfg(unix)]
        let invalid = {
            use std::os::unix::ffi::OsStringExt;
            std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff]))
        };
        assert_eq!(
            WorkspaceEvidence::capture(Some(&invalid)),
            WorkspaceEvidence::Unverified
        );
    }
}
