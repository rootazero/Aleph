//! `verify_state` action — a bounded, tri-state accessibility postcondition
//! check.
//!
//! After a mutating action, "did it land?" is usually answered today by a fixed
//! settle delay plus a screenshot the model squints at. `verify_state` replaces
//! the guess with a structured question over the target app's accessibility
//! tree: assert one to eight predicates (an element exists, holds focus, or
//! carries a value), poll until they hold *stably* or a bounded window elapses,
//! and get back a tri-state verdict per predicate.
//!
//! The design is ported from cua-driver's `verify_state`, and keeps its three
//! load-bearing decisions:
//!
//! 1. **`unknown` is a first-class outcome and never promotes to success.** An
//!    observation that could not prove either answer (no tree, an ambiguous
//!    match, a value withheld because the field is secure) is `unknown`, not a
//!    pass and not a fail.
//! 2. **Only presence can be asserted.** An AX walk is node-budgeted and never
//!    exhaustive, so "no element matches" is `unknown`, not `false`. There is no
//!    "absent" predicate — see [`StateAssertion`].
//! 3. **Settling is a parameter, not a magic sleep.** `stable_samples` says how
//!    many consecutive satisfied samples are required, and the result reports
//!    how long it actually took (`elapsed_ms`, `samples`).
//!
//! The window is **one absolute deadline**, not a per-iteration budget: the
//! same instant bounds the AX read, the sleep between reads, and the moment a
//! result may be accepted. Evidence that arrives after the deadline cannot
//! prove the postcondition — a read that raced the deadline is reported as the
//! explicit `unknown` it is, never as a pass.
//!
//! Pure orchestration over the existing [`AccessibilityCapability`] — no new
//! trait methods, no platform code touched (R10-aligned thin harness). Secure
//! values are read through [`safe_value`], so a password field's contents are
//! never compared or echoed: a value predicate over a secure element resolves
//! to `unknown`, never to a confirmed match.

use std::time::Duration;

use aleph_desktop::AccessibilityCapability;
use aleph_protocol::desktop_bridge::methods::ax::{
    AxElement, AxReferenceError, QueryFocusedParams, QueryTreeParams, DEFAULT_MAX_NODES,
};
use serde_json::json;
use tokio::time::Instant;

use super::interactable::safe_value;
use super::types::{DesktopOutput, StateAssertion, StatePredicate};

const DEFAULT_TIMEOUT_MS: u64 = 5_000;
/// A postcondition check is a foreground-blocking loop that re-walks another
/// process's AX tree every poll; 10 s is a generous ceiling for "did the UI
/// settle" without letting it monopolise the turn. (cua-driver caps at the same
/// 10 s.)
const MAX_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_STABLE_SAMPLES: u64 = 2;
const MAX_STABLE_SAMPLES: u64 = 5;
/// Interval between samples. Long enough not to hammer the bridge with a full
/// tree walk on every tick, short enough that a satisfied state is noticed
/// promptly.
const POLL_MS: u64 = 300;
const MAX_PREDICATES: usize = 8;
/// Depth for the verification walk. Deeper than the default read (6) because a
/// postcondition often names a control buried in a form, list or web view; the
/// node budget ([`DEFAULT_MAX_NODES`]) still bounds the total work per sample.
const VERIFY_DEPTH: u32 = 32;

/// The status of one predicate against one sample of the tree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PredStatus {
    /// Proven to hold.
    Satisfied,
    /// Proven not to hold (the element was observed and did not match / the
    /// value was read and differed / focus was read and belonged elsewhere).
    Unsatisfied,
    /// The observation could not prove either answer. Carries the reason.
    Unknown(UnknownReason),
}

/// Closed set of reasons a predicate is [`PredStatus::Unknown`]. A closed enum
/// is what keeps "we could not tell" from ever quietly becoming "it passed".
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnknownReason {
    /// No element matched the selector, and a bounded walk cannot prove absence.
    TargetMissing,
    /// More than one element matched a predicate that needs exactly one (a
    /// value assertion), so which value to check is ambiguous.
    MultiMatch,
    /// The tree / focus could not be read this sample (bridge error), or the
    /// matched element's value is withheld because the field is secure.
    ObservationUnavailable,
    /// The predicates held at the last sample but had not held for
    /// `stable_samples` *consecutive* samples when the window closed — the
    /// state was seen, never seen to settle. (cua-driver degrades the same
    /// way; a satisfied-without-stability verdict must not read as a pass.)
    StabilityUnproven,
}

impl UnknownReason {
    const fn as_str(self) -> &'static str {
        match self {
            Self::TargetMissing => "target_missing",
            Self::MultiMatch => "multi_match",
            Self::ObservationUnavailable => "observation_unavailable",
            Self::StabilityUnproven => "stability_unproven",
        }
    }
}

/// One predicate's evaluation against one sample, kept for the final report.
struct PredEval {
    assert: StateAssertion,
    status: PredStatus,
    /// How many elements matched the selector this sample (for the report; also
    /// what distinguishes a `target_missing` from a `multi_match`).
    matched: usize,
}

/// What one sample observed about the target app, fetched once and shared
/// across all predicates so a check with N predicates still costs one tree walk
/// (plus one focus query when any predicate needs it).
struct Observation {
    /// The tree root, or `None` when the app is inaccessible.
    root: Option<AxElement>,
    /// Whether `query_tree` returned `Ok` at all (an empty `Ok` tree is a real
    /// observation; an `Err` is not).
    tree_ok: bool,
    focus: FocusObs,
}

/// The focus half of an [`Observation`].
enum FocusObs {
    /// No predicate needed focus, so it was not queried.
    NotQueried,
    /// The focus query failed (bridge error).
    Failed,
    /// The focus query succeeded: `Some(el)` is the focused element, `None`
    /// means the app reported nothing focused.
    Read(Option<AxElement>),
}

/// Run a `verify_state` check. Assumes the AX capability is present — the
/// dispatcher refuses with a clear message when `platform.ax()` is `None`,
/// mirroring the other AX tools.
pub async fn run_verify_state(
    ax: &dyn AccessibilityCapability,
    pid: Option<i32>,
    window_id: Option<u64>,
    expect: &[StatePredicate],
    timeout_ms: Option<u64>,
    stable_samples: Option<u64>,
) -> DesktopOutput {
    if let Err(message) = validate(expect) {
        return DesktopOutput {
            success: false,
            data: None,
            message: Some(super::recovery::with_hint(message)),
        };
    }

    let scope = match (pid, window_id) {
        (Some(pid), Some(window_id)) => VerifyScope::Window { pid, window_id },
        (_, None) => VerifyScope::Process(pid),
        (None, Some(_)) => return unsupported_window(),
    };
    let requested_ms = timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS).min(MAX_TIMEOUT_MS);
    // Zero means "sample once and report" — an instantaneous check with no
    // stability loop, which the caller uses to read current state rather than
    // wait for it. The single read is still bounded, by the default window:
    // an unbounded read would let a wedged bridge hold the turn forever.
    let single = requested_ms == 0;
    let window = if single {
        Duration::from_millis(DEFAULT_TIMEOUT_MS)
    } else {
        Duration::from_millis(requested_ms)
    };
    let need_stable = stable_samples
        .unwrap_or(DEFAULT_STABLE_SAMPLES)
        .clamp(1, MAX_STABLE_SAMPLES);
    let poll = Duration::from_millis(POLL_MS);

    let start = Instant::now();
    // One absolute deadline for the whole check. It bounds the read, the sleep
    // between reads and the moment a result may be accepted; a per-iteration
    // budget would let a slow bridge walk past the window a little further
    // with every poll.
    let deadline = start + window;
    let mut samples: u64 = 0;
    let mut consecutive: u64 = 0;
    // The last observation actually made, kept so a window that closes between
    // two samples reports what was seen rather than nothing at all.
    let mut last_evals = unobserved(expect);
    let mut last_satisfied = false;

    // A park owes an arm to a mid-loop steer: the user's message is durably in
    // the session log and answered at the running turn's next boundary, and for
    // up to `MAX_TIMEOUT_MS` this loop *is* that turn. Same rule and same seam
    // as `wait_visual` — hooked to the inter-sample sleep, not wrapped around
    // the whole call, so a sample already in flight is never abandoned. See
    // `crate::session::steer_signal`.
    let mut steer = crate::session::steer_signal::watch_current_turn();

    loop {
        // The window may have closed during the sleep between two samples:
        // report the last observation instead of taking another one.
        if !single && Instant::now() >= deadline {
            return timeout_report(
                samples,
                start.elapsed(),
                last_evals,
                last_satisfied,
                consecutive,
                need_stable,
            );
        }

        samples += 1;
        // The read is bounded by the same absolute deadline as the window: a
        // bridge that never answers must not hold the turn past it.
        let evals = match tokio::time::timeout_at(deadline, sample(ax, scope, expect)).await {
            Ok(Ok(evals)) => {
                if Instant::now() > deadline {
                    // The evidence arrived after the window closed, so it
                    // cannot prove the postcondition — the read raced the
                    // deadline.
                    return deadline_report(samples, start.elapsed(), expect);
                }
                evals
            }
            Ok(Err(())) => return unsupported_window(),
            // The read did not finish inside the window: nothing was proven.
            Err(_) => return deadline_report(samples, start.elapsed(), expect),
        };
        let overall = fold(&evals);
        let satisfied = overall == PredStatus::Satisfied;
        consecutive = if satisfied { consecutive + 1 } else { 0 };
        last_satisfied = satisfied;
        last_evals = evals;

        if single {
            return report(
                satisfied,
                overall,
                samples,
                start.elapsed(),
                &last_evals,
                None,
            );
        }
        if satisfied && consecutive >= need_stable {
            return report(true, overall, samples, start.elapsed(), &last_evals, None);
        }
        if Instant::now() >= deadline {
            return timeout_report(
                samples,
                start.elapsed(),
                last_evals,
                last_satisfied,
                consecutive,
                need_stable,
            );
        }

        // The sleep is bounded by the deadline too: never rest past the end of
        // the window.
        let next = (Instant::now() + poll).min(deadline);
        tokio::select! {
            biased;
            () = steer.steered() => {
                // Not a verdict — we stopped looking. `unknown` is the honest
                // status for "observation cut short", distinct from the timeout
                // arm which watched the whole window.
                return report(
                    false,
                    PredStatus::Unknown(UnknownReason::ObservationUnavailable),
                    samples,
                    start.elapsed(),
                    &last_evals,
                    Some("user_input"),
                );
            }
            () = tokio::time::sleep_until(next) => {}
        }
    }
}

/// One predicate per expected check, all unproven: the observation never came
/// back, so nothing may be asserted about the app.
fn unobserved(expect: &[StatePredicate]) -> Vec<PredEval> {
    expect
        .iter()
        .map(|p| PredEval {
            assert: p.assert,
            status: PredStatus::Unknown(UnknownReason::ObservationUnavailable),
            matched: 0,
        })
        .collect()
}

/// The window closed before the check could prove anything: report the
/// explicit `unknown` state, never a verdict.
fn deadline_report(samples: u64, elapsed: Duration, expect: &[StatePredicate]) -> DesktopOutput {
    report(
        false,
        PredStatus::Unknown(UnknownReason::ObservationUnavailable),
        samples,
        elapsed,
        &unobserved(expect),
        Some("timeout"),
    )
}

/// The window closed without a stable verdict. cua-driver parity: a state that
/// was satisfied at the last sample but never held for `stable_samples`
/// consecutive samples is NOT a pass — it flickered through. Those predicates
/// are downgraded to `unknown/stability_unproven` before folding, so a caller
/// reading only `status` never mistakes "seen once" for "settled".
fn timeout_report(
    samples: u64,
    elapsed: Duration,
    evals: Vec<PredEval>,
    satisfied: bool,
    consecutive: u64,
    need_stable: u64,
) -> DesktopOutput {
    if satisfied && consecutive < need_stable {
        let downgraded: Vec<PredEval> = evals
            .into_iter()
            .map(|e| match e.status {
                PredStatus::Satisfied => PredEval {
                    status: PredStatus::Unknown(UnknownReason::StabilityUnproven),
                    ..e
                },
                _ => e,
            })
            .collect();
        return report(
            false,
            PredStatus::Unknown(UnknownReason::StabilityUnproven),
            samples,
            elapsed,
            &downgraded,
            Some("timeout"),
        );
    }
    let overall = fold(&evals);
    report(false, overall, samples, elapsed, &evals, Some("timeout"))
}

/// Validate the predicate list at the request boundary (fail fast, P7).
fn validate(expect: &[StatePredicate]) -> Result<(), String> {
    if expect.is_empty() {
        return Err("verify_state needs at least one `expect` predicate (e.g. \
             {assert:'exists', role:'AXButton', title:'Save'})."
            .to_string());
    }
    if expect.len() > MAX_PREDICATES {
        return Err(format!(
            "verify_state takes at most {MAX_PREDICATES} predicates; got {}. Split the check.",
            expect.len()
        ));
    }
    for (i, p) in expect.iter().enumerate() {
        let has_selector = p.role.is_some() || p.title.is_some() || p.title_contains.is_some();
        match p.assert {
            StateAssertion::ValueEquals | StateAssertion::ValueContains => {
                if p.value.is_none() {
                    return Err(format!(
                        "predicate {i} asserts a value but has no `value` to compare against."
                    ));
                }
                if !has_selector {
                    return Err(format!(
                        "predicate {i} needs a selector (role / title / title_contains) so it \
                         names which element's value to read."
                    ));
                }
            }
            StateAssertion::Exists => {
                if !has_selector {
                    return Err(format!(
                        "predicate {i} asserts existence but names no element — give it a \
                         role / title / title_contains selector (asserting that *anything* \
                         exists is always trivially true)."
                    ));
                }
            }
            // `focused` with no selector is meaningful: "something holds focus".
            StateAssertion::Focused => {}
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum VerifyScope {
    Process(Option<i32>),
    Window { pid: i32, window_id: u64 },
}

fn unsupported_window() -> DesktopOutput {
    DesktopOutput {
        success: false,
        data: Some(serde_json::json!({"code": "window_scope_unsupported"})),
        message: Some("The provider cannot observe this exact window.".into()),
    }
}

/// Take one observation at the requested scope and evaluate every predicate.
async fn sample(
    ax: &dyn AccessibilityCapability,
    scope: VerifyScope,
    expect: &[StatePredicate],
) -> Result<Vec<PredEval>, ()> {
    let need_focus = expect.iter().any(|p| p.assert == StateAssertion::Focused);
    if let VerifyScope::Window { pid, window_id } = scope {
        let observation = match ax
            .query_window_observation(
                pid,
                window_id,
                QueryTreeParams {
                    pid: Some(pid),
                    max_depth: VERIFY_DEPTH,
                    max_nodes: DEFAULT_MAX_NODES,
                },
            )
            .await
        {
            Ok(observation) if !observation.tree.truncated => observation,
            Err(aleph_desktop::DesktopError::AxReference {
                code: AxReferenceError::WindowScopeUnsupported,
                ..
            }) => return Err(()),
            _ => return Ok(unobserved(expect)),
        };
        let obs = Observation {
            tree_ok: observation.tree.element.is_some(),
            root: observation.tree.element,
            focus: if observation.focus_known {
                FocusObs::Read(observation.focused)
            } else {
                FocusObs::Failed
            },
        };
        return Ok(expect.iter().map(|p| eval(p, &obs)).collect());
    }

    let VerifyScope::Process(pid) = scope else {
        unreachable!()
    };
    let (root, tree_ok) = match ax
        .query_tree(QueryTreeParams {
            pid,
            max_depth: VERIFY_DEPTH,
            max_nodes: DEFAULT_MAX_NODES,
        })
        .await
    {
        Ok(result) => (result.element, true),
        Err(_) => (None, false),
    };

    let focus = if need_focus {
        match ax.query_focused(QueryFocusedParams { pid }).await {
            Ok(element) => FocusObs::Read(element),
            Err(_) => FocusObs::Failed,
        }
    } else {
        FocusObs::NotQueried
    };

    let obs = Observation {
        root,
        tree_ok,
        focus,
    };
    Ok(expect.iter().map(|p| eval(p, &obs)).collect())
}

/// Evaluate one predicate against one observation.
fn eval(p: &StatePredicate, obs: &Observation) -> PredEval {
    match p.assert {
        StateAssertion::Exists => {
            let n = obs.root.as_ref().map_or(0, |root| count_matches(root, p));
            let status = if n >= 1 {
                PredStatus::Satisfied
            } else if obs.tree_ok {
                // The walk succeeded and found nothing — but a node-budgeted
                // walk cannot prove absence, so this is unknown, not false.
                PredStatus::Unknown(UnknownReason::TargetMissing)
            } else {
                PredStatus::Unknown(UnknownReason::ObservationUnavailable)
            };
            PredEval {
                assert: p.assert,
                status,
                matched: n,
            }
        }
        StateAssertion::Focused => {
            let (status, matched) = match &obs.focus {
                FocusObs::Read(Some(el)) => {
                    if element_matches(el, p) {
                        (PredStatus::Satisfied, 1)
                    } else {
                        // Focus was read and belongs to a different element:
                        // a provable negative.
                        (PredStatus::Unsatisfied, 1)
                    }
                }
                // The app was asked and reported nothing focused — provable.
                FocusObs::Read(None) => (PredStatus::Unsatisfied, 0),
                FocusObs::Failed | FocusObs::NotQueried => (
                    PredStatus::Unknown(UnknownReason::ObservationUnavailable),
                    0,
                ),
            };
            PredEval {
                assert: p.assert,
                status,
                matched,
            }
        }
        StateAssertion::ValueEquals | StateAssertion::ValueContains => {
            let matches: Vec<&AxElement> = obs
                .root
                .as_ref()
                .map(|root| collect_matches(root, p))
                .unwrap_or_default();
            let status = match matches.as_slice() {
                [] if obs.tree_ok => PredStatus::Unknown(UnknownReason::TargetMissing),
                [] => PredStatus::Unknown(UnknownReason::ObservationUnavailable),
                [only] => value_status(only, p),
                _ => PredStatus::Unknown(UnknownReason::MultiMatch),
            };
            PredEval {
                assert: p.assert,
                status,
                matched: matches.len(),
            }
        }
    }
}

/// Compare a single matched element's value against the predicate. The value is
/// read through [`safe_value`], so a secure field withholds its contents and
/// the result is `unknown` — never a confirmed match on a password.
fn value_status(el: &AxElement, p: &StatePredicate) -> PredStatus {
    let Some(expected) = p.value.as_deref() else {
        // Guarded at the boundary; defensive.
        return PredStatus::Unknown(UnknownReason::ObservationUnavailable);
    };
    let Some(actual) = safe_value(el) else {
        return PredStatus::Unknown(UnknownReason::ObservationUnavailable);
    };
    let hit = match p.assert {
        StateAssertion::ValueEquals => actual == expected,
        StateAssertion::ValueContains => actual.contains(expected),
        _ => false,
    };
    if hit {
        PredStatus::Satisfied
    } else {
        PredStatus::Unsatisfied
    }
}

/// Does one element satisfy the predicate's selector (role / title /
/// title_contains, all ANDed)? Title compares case-insensitively; roles compare
/// after [`normalize_role`], so a selector may name the role in any toolkit's
/// dialect (`button`, `AXButton`, `pushbutton`).
fn element_matches(el: &AxElement, p: &StatePredicate) -> bool {
    if let Some(role) = p.role.as_deref() {
        if normalize_role(&el.role) != normalize_role(role) {
            return false;
        }
    }
    if let Some(title) = p.title.as_deref() {
        match el.title.as_deref() {
            Some(actual) if actual.eq_ignore_ascii_case(title) => {}
            _ => return false,
        }
    }
    if let Some(needle) = p.title_contains.as_deref() {
        let hit = el
            .title
            .as_deref()
            .is_some_and(|actual| actual.to_lowercase().contains(&needle.to_lowercase()));
        if !hit {
            return false;
        }
    }
    true
}

/// Normalize a role for selector comparison: case-folded, non-alphanumerics
/// dropped, the `ax` prefix stripped, and the common cross-toolkit aliases
/// folded (`pushbutton`→`button`, `pagetab`/`tabitem`→`tab`). The tree speaks
/// the macOS `AX*` vocabulary on every platform (the limbs map their native
/// roles into it); model-written selectors arrive in every dialect — the
/// comparison, not the tree, absorbs that. (Same normalization as cua-driver's
/// verify_state role matching.)
fn normalize_role(role: &str) -> String {
    let folded: String = role
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    let stripped = folded.strip_prefix("ax").unwrap_or(&folded);
    match stripped {
        "pushbutton" => "button".to_string(),
        "pagetab" | "tabitem" => "tab".to_string(),
        other => other.to_string(),
    }
}

/// Count elements in the subtree that match the selector.
fn count_matches(root: &AxElement, p: &StatePredicate) -> usize {
    let mut n = 0;
    walk(root, &mut |el| {
        if element_matches(el, p) {
            n += 1;
        }
    });
    n
}

/// Collect references to elements in the subtree that match the selector.
fn collect_matches<'a>(root: &'a AxElement, p: &StatePredicate) -> Vec<&'a AxElement> {
    let mut out = Vec::new();
    walk(root, &mut |el| {
        if element_matches(el, p) {
            out.push(el);
        }
    });
    out
}

/// Depth-first walk over an element and its descendants.
fn walk<'a>(node: &'a AxElement, visit: &mut impl FnMut(&'a AxElement)) {
    visit(node);
    for child in &node.children {
        walk(child, visit);
    }
}

/// Fold per-predicate statuses (ANDed) into one overall status. A provable
/// `unsatisfied` wins over `unknown`, because the conjunction is definitively
/// false the moment one conjunct is — and `unsatisfied` is the more actionable
/// answer. `unknown` never yields `satisfied`.
fn fold(evals: &[PredEval]) -> PredStatus {
    let mut unknown: Option<UnknownReason> = None;
    for e in evals {
        match e.status {
            PredStatus::Unsatisfied => return PredStatus::Unsatisfied,
            PredStatus::Unknown(r) => unknown = unknown.or(Some(r)),
            PredStatus::Satisfied => {}
        }
    }
    match unknown {
        Some(r) => PredStatus::Unknown(r),
        None => PredStatus::Satisfied,
    }
}

/// Build the structured `DesktopOutput`. `success` is always `true`: a verdict —
/// including `unsatisfied` and `unknown` — is a successful observation, and the
/// caller reads `status`. Only a malformed request (handled in [`validate`])
/// returns `success: false`.
fn report(
    stable: bool,
    overall: PredStatus,
    samples: u64,
    elapsed: Duration,
    evals: &[PredEval],
    reason: Option<&str>,
) -> DesktopOutput {
    let status_str = status_word(overall);
    let predicates: Vec<serde_json::Value> = evals
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let (word, unknown_reason) = match e.status {
                PredStatus::Satisfied => ("satisfied", None),
                PredStatus::Unsatisfied => ("unsatisfied", None),
                PredStatus::Unknown(r) => ("unknown", Some(r.as_str())),
            };
            json!({
                "index": i,
                "assert": e.assert,
                "status": word,
                "unknown_reason": unknown_reason,
                "matched": e.matched,
            })
        })
        .collect();

    DesktopOutput {
        success: true,
        data: Some(json!({
            "status": status_str,
            "stable": stable,
            "elapsed_ms": elapsed.as_millis() as u64,
            "samples": samples,
            "predicates": predicates,
            "reason": reason,
        })),
        message: message_for(overall, reason),
    }
}

const fn status_word(status: PredStatus) -> &'static str {
    match status {
        PredStatus::Satisfied => "satisfied",
        PredStatus::Unsatisfied => "unsatisfied",
        PredStatus::Unknown(_) => "unknown",
    }
}

fn message_for(overall: PredStatus, reason: Option<&str>) -> Option<String> {
    if reason == Some("user_input") {
        return Some(
            "verify_state: the user sent new input, so this check returned early instead of \
             watching for the full window — their message is in your context, read it first. \
             The postconditions were NOT confirmed and NOT refuted; nothing was observed after \
             this point."
                .to_string(),
        );
    }
    match overall {
        PredStatus::Satisfied => None,
        PredStatus::Unsatisfied => Some(super::recovery::with_hint(
            "verify_state: the postconditions did not hold — the state you expected is not the \
             state that is there. Re-observe (screenshot / ax_snapshot) before acting."
                .to_string(),
        )),
        PredStatus::Unknown(_) => Some(super::recovery::with_hint(
            "verify_state: could not confirm the postconditions. `unknown` means the observation \
             could not prove either answer (element not found within the node budget, an \
             ambiguous match, or a value withheld as secure) — it is never a pass. Narrow the \
             selector, name a `pid`, or re-observe."
                .to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::session_key::SessionKey;
    use crate::sync_primitives::Mutex;
    use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
    use aleph_desktop::Result as DResult;
    use aleph_protocol::desktop_bridge::methods::ax::QueryResult;
    use async_trait::async_trait;

    /// A scripted AX capability: returns a fixed sequence of tree roots (one per
    /// sample) and a fixed focused element. `None` in the tree sequence models a
    /// failed/empty observation.
    struct ScriptedAx {
        trees: Mutex<Vec<Option<AxElement>>>,
        idx: Mutex<usize>,
        focused: Option<AxElement>,
        tree_err: bool,
        exact_window: Option<(
            i32,
            u64,
            aleph_protocol::desktop_bridge::methods::ax::AxWindowObservation,
        )>,
        /// Artificial latency of the tree read — the paused-clock tests use it
        /// to land a read *after* the deadline.
        delay: Option<Duration>,
        /// A read that never returns — models a wedged bridge.
        hang: bool,
        /// How many tree reads were attempted.
        reads: Mutex<usize>,
    }

    impl ScriptedAx {
        fn with_trees(trees: Vec<Option<AxElement>>) -> Self {
            Self {
                trees: Mutex::new(trees),
                idx: Mutex::new(0),
                focused: None,
                tree_err: false,
                exact_window: None,
                delay: None,
                hang: false,
                reads: Mutex::new(0),
            }
        }
        fn focused(mut self, el: Option<AxElement>) -> Self {
            self.focused = el;
            self
        }
        fn at_window(
            mut self,
            pid: i32,
            id: u64,
            root: Option<AxElement>,
            truncated: bool,
        ) -> Self {
            self.exact_window = Some((
                pid,
                id,
                aleph_protocol::desktop_bridge::methods::ax::AxWindowObservation {
                    tree: QueryResult {
                        element: root,
                        node_count: 1,
                        truncated,
                    },
                    focused: None,
                    focus_known: false,
                },
            ));
            self
        }
        fn tree_err(mut self) -> Self {
            self.tree_err = true;
            self
        }
        /// Make every tree read take `d` (paused-clock time).
        fn delay(mut self, d: Duration) -> Self {
            self.delay = Some(d);
            self
        }
        /// Make every tree read never return.
        fn hang(mut self) -> Self {
            self.hang = true;
            self
        }
        /// How many tree reads were attempted.
        fn reads(&self) -> usize {
            *self.reads.lock().unwrap_or_else(|e| e.into_inner())
        }
    }

    #[async_trait]
    impl AccessibilityCapability for ScriptedAx {
        async fn query_focused(&self, _p: QueryFocusedParams) -> DResult<Option<AxElement>> {
            Ok(self.focused.clone())
        }
        async fn query_tree(&self, _p: QueryTreeParams) -> DResult<QueryResult> {
            {
                let mut reads = self.reads.lock().unwrap_or_else(|e| e.into_inner());
                *reads += 1;
            }
            if let Some(d) = self.delay {
                tokio::time::sleep(d).await;
            }
            if self.hang {
                // A bridge that never answers: the read has to be cut off by
                // the deadline, never waited on.
                return std::future::pending::<DResult<QueryResult>>().await;
            }
            if self.tree_err {
                return Err(aleph_desktop::DesktopError::NotImplemented(
                    "query_tree".into(),
                ));
            }
            let mut idx = self.idx.lock().unwrap_or_else(|e| e.into_inner());
            let trees = self.trees.lock().unwrap_or_else(|e| e.into_inner());
            let i = (*idx).min(trees.len().saturating_sub(1));
            *idx = (*idx + 1).min(trees.len().saturating_sub(1));
            Ok(QueryResult {
                element: trees.get(i).cloned().flatten(),
                node_count: 1,
                truncated: false,
            })
        }
        async fn query_window_observation(
            &self,
            pid: i32,
            window_id: u64,
            limit: QueryTreeParams,
        ) -> DResult<aleph_protocol::desktop_bridge::methods::ax::AxWindowObservation> {
            let (expected_pid, expected_window, observed) =
                self.exact_window.as_ref().expect("exact window test");
            assert_eq!(
                (pid, window_id, limit.pid),
                (*expected_pid, *expected_window, Some(pid))
            );
            Ok(observed.clone())
        }
        async fn query_by_role(
            &self,
            _p: aleph_protocol::desktop_bridge::methods::ax::QueryByRoleParams,
        ) -> DResult<aleph_protocol::desktop_bridge::methods::ax::QueryListResult> {
            unimplemented!()
        }
    }

    fn el(role: &str, title: Option<&str>) -> AxElement {
        AxElement {
            role: role.to_string(),
            title: title.map(str::to_string),
            ..Default::default()
        }
    }

    fn tree(role: &str, children: Vec<AxElement>) -> AxElement {
        AxElement {
            role: role.to_string(),
            children,
            ..Default::default()
        }
    }

    fn exists(role: &str, title: &str) -> StatePredicate {
        StatePredicate {
            assert: StateAssertion::Exists,
            role: Some(role.to_string()),
            title: Some(title.to_string()),
            title_contains: None,
            value: None,
        }
    }

    #[tokio::test]
    async fn satisfied_when_the_element_is_present_and_stable() {
        let root = tree("AXWindow", vec![el("AXButton", Some("Save"))]);
        let ax = ScriptedAx::with_trees(vec![Some(root.clone()), Some(root.clone()), Some(root)]);
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(5_000),
            Some(2),
        )
        .await;
        assert!(out.success);
        let data = out.data.unwrap();
        assert_eq!(data["status"], "satisfied");
        assert_eq!(data["stable"], serde_json::Value::Bool(true));
        // Two consecutive satisfied samples were required.
        assert!(data["samples"].as_u64().unwrap() >= 2);
    }

    #[tokio::test]
    async fn missing_element_is_unknown_not_unsatisfied() {
        // A bounded walk that finds nothing cannot prove absence.
        let root = tree("AXWindow", vec![el("AXButton", Some("Cancel"))]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(0),
            None,
        )
        .await;
        let data = out.data.unwrap();
        assert_eq!(data["status"], "unknown", "absence is unknown, never false");
        assert_eq!(data["predicates"][0]["unknown_reason"], "target_missing");
        assert_eq!(data["stable"], serde_json::Value::Bool(false));
    }

    #[tokio::test]
    async fn verify_sibling_window_cannot_satisfy_predicate() {
        let sibling = tree("AXWindow", vec![el("AXButton", Some("Save"))]);
        let target = tree("AXWindow", vec![el("AXButton", Some("Cancel"))]);
        let id = u64::from(u32::MAX) + 3;
        let ax = ScriptedAx::with_trees(vec![Some(sibling)]).at_window(42, id, Some(target), false);
        let output = run_verify_state(
            &ax,
            Some(42),
            Some(id),
            &[exists("AXButton", "Save")],
            Some(0),
            None,
        )
        .await;
        assert_eq!(output.data.unwrap()["status"], "unknown");
        assert_eq!(ax.reads(), 0);
    }

    #[tokio::test]
    async fn verify_truncated_window_evidence_is_unknown() {
        let target = tree("AXWindow", vec![el("AXButton", Some("Save"))]);
        let ax = ScriptedAx::with_trees(vec![]).at_window(42, 48, Some(target), true);
        let output = run_verify_state(
            &ax,
            Some(42),
            Some(48),
            &[exists("AXButton", "Save")],
            Some(0),
            None,
        )
        .await;
        assert_eq!(output.data.unwrap()["status"], "unknown");
        assert_eq!(ax.reads(), 0);
    }

    #[tokio::test]
    async fn a_read_tree_error_is_observation_unavailable() {
        let ax = ScriptedAx::with_trees(vec![None]).tree_err();
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(0),
            None,
        )
        .await;
        let data = out.data.unwrap();
        assert_eq!(data["status"], "unknown");
        assert_eq!(
            data["predicates"][0]["unknown_reason"],
            "observation_unavailable"
        );
    }

    #[tokio::test]
    async fn value_mismatch_is_a_provable_unsatisfied() {
        let field = AxElement {
            role: "AXTextField".to_string(),
            title: Some("Email".to_string()),
            value: Some("wrong@example.com".to_string()),
            ..Default::default()
        };
        let root = tree("AXWindow", vec![field]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let pred = StatePredicate {
            assert: StateAssertion::ValueEquals,
            role: Some("AXTextField".to_string()),
            title: Some("Email".to_string()),
            title_contains: None,
            value: Some("right@example.com".to_string()),
        };
        let out = run_verify_state(&ax, None, None, &[pred], Some(0), None).await;
        let data = out.data.unwrap();
        assert_eq!(
            data["status"], "unsatisfied",
            "the value was read and differed"
        );
    }

    #[tokio::test]
    async fn a_secure_value_is_never_confirmed() {
        // A password field withholds its value via safe_value → unknown, never
        // a confirmed match, even when the raw bytes would equal the assertion.
        let field = AxElement {
            role: "AXTextField".to_string(),
            title: Some("Password".to_string()),
            value: Some("hunter2".to_string()),
            secure: Some(true),
            ..Default::default()
        };
        let root = tree("AXWindow", vec![field]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let pred = StatePredicate {
            assert: StateAssertion::ValueEquals,
            role: Some("AXTextField".to_string()),
            title: Some("Password".to_string()),
            title_contains: None,
            value: Some("hunter2".to_string()),
        };
        let out = run_verify_state(&ax, None, None, &[pred], Some(0), None).await;
        let data = out.data.unwrap();
        assert_eq!(data["status"], "unknown");
        assert_eq!(
            data["predicates"][0]["unknown_reason"],
            "observation_unavailable"
        );
    }

    #[tokio::test]
    async fn ambiguous_value_match_is_multi_match() {
        let a = AxElement {
            role: "AXTextField".to_string(),
            title: Some("Cell".to_string()),
            value: Some("1".to_string()),
            ..Default::default()
        };
        let b = AxElement {
            role: "AXTextField".to_string(),
            title: Some("Cell".to_string()),
            value: Some("2".to_string()),
            ..Default::default()
        };
        let root = tree("AXWindow", vec![a, b]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let pred = StatePredicate {
            assert: StateAssertion::ValueEquals,
            role: Some("AXTextField".to_string()),
            title: Some("Cell".to_string()),
            title_contains: None,
            value: Some("1".to_string()),
        };
        let out = run_verify_state(&ax, None, None, &[pred], Some(0), None).await;
        let data = out.data.unwrap();
        assert_eq!(data["status"], "unknown");
        assert_eq!(data["predicates"][0]["unknown_reason"], "multi_match");
    }

    #[tokio::test]
    async fn focused_reads_the_apps_own_focus() {
        let root = tree("AXWindow", vec![el("AXTextField", Some("Search"))]);
        let ax = ScriptedAx::with_trees(vec![Some(root)])
            .focused(Some(el("AXTextField", Some("Search"))));
        let pred = StatePredicate {
            assert: StateAssertion::Focused,
            role: Some("AXTextField".to_string()),
            title: Some("Search".to_string()),
            title_contains: None,
            value: None,
        };
        let out = run_verify_state(&ax, None, None, &[pred], Some(0), None).await;
        assert_eq!(out.data.unwrap()["status"], "satisfied");
    }

    #[tokio::test]
    async fn focus_elsewhere_is_a_provable_unsatisfied() {
        let root = tree("AXWindow", vec![el("AXTextField", Some("Search"))]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]).focused(Some(el("AXButton", Some("OK"))));
        let pred = StatePredicate {
            assert: StateAssertion::Focused,
            role: Some("AXTextField".to_string()),
            title: Some("Search".to_string()),
            title_contains: None,
            value: None,
        };
        let out = run_verify_state(&ax, None, None, &[pred], Some(0), None).await;
        assert_eq!(out.data.unwrap()["status"], "unsatisfied");
    }

    #[tokio::test]
    async fn unsatisfied_wins_over_unknown_in_the_fold() {
        // One predicate provably false, one unknown → overall unsatisfied,
        // because the conjunction is definitively false.
        let field = AxElement {
            role: "AXTextField".to_string(),
            title: Some("Email".to_string()),
            value: Some("wrong".to_string()),
            ..Default::default()
        };
        let root = tree("AXWindow", vec![field]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let value_pred = StatePredicate {
            assert: StateAssertion::ValueEquals,
            role: Some("AXTextField".to_string()),
            title: Some("Email".to_string()),
            title_contains: None,
            value: Some("right".to_string()),
        };
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[value_pred, exists("AXButton", "Nope")],
            Some(0),
            None,
        )
        .await;
        assert_eq!(out.data.unwrap()["status"], "unsatisfied");
    }

    #[tokio::test]
    async fn empty_expect_is_refused() {
        let ax = ScriptedAx::with_trees(vec![None]);
        let out = run_verify_state(&ax, None, None, &[], Some(0), None).await;
        assert!(!out.success);
        assert!(out.message.unwrap().contains("at least one"));
    }

    #[tokio::test]
    async fn a_value_predicate_without_a_value_is_refused() {
        let ax = ScriptedAx::with_trees(vec![None]);
        let pred = StatePredicate {
            assert: StateAssertion::ValueEquals,
            role: Some("AXTextField".to_string()),
            title: None,
            title_contains: None,
            value: None,
        };
        let out = run_verify_state(&ax, None, None, &[pred], Some(0), None).await;
        assert!(!out.success);
        assert!(out.message.unwrap().contains("no `value`"));
    }

    #[tokio::test]
    async fn timeout_reports_the_last_status_without_stability() {
        // Element never appears; the check watches the whole (tiny) window and
        // reports unknown/timeout rather than hanging.
        let empty = tree("AXWindow", vec![]);
        let ax = ScriptedAx::with_trees(vec![Some(empty)]);
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(250),
            Some(2),
        )
        .await;
        let data = out.data.unwrap();
        assert_eq!(data["status"], "unknown");
        assert_eq!(data["reason"], "timeout");
        assert_eq!(data["stable"], serde_json::Value::Bool(false));
    }

    #[tokio::test]
    async fn satisfied_without_stability_at_timeout_is_not_a_pass() {
        // The element is present at every sample, but `stable_samples: 3`
        // requires three *consecutive* satisfied samples and the window closes
        // after the first — "seen once" must degrade to
        // `unknown/stability_unproven`, never report satisfied.
        let root = tree("AXWindow", vec![el("AXButton", Some("Save"))]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(250),
            Some(3),
        )
        .await;
        let data = out.data.unwrap();
        assert_eq!(data["status"], "unknown", "unstable is not satisfied");
        assert_eq!(data["reason"], "timeout");
        assert_eq!(
            data["predicates"][0]["unknown_reason"],
            "stability_unproven"
        );
    }

    #[tokio::test]
    async fn role_selectors_match_across_toolkit_dialects() {
        // The tree speaks macOS `AX*`; the selector may say "button" or the
        // AT-SPI "pushbutton" — the comparison absorbs the dialect.
        let root = tree("AXWindow", vec![el("AXButton", Some("Save"))]);
        for role in ["button", "Button", "pushbutton", "AXButton"] {
            let ax = ScriptedAx::with_trees(vec![Some(root.clone())]);
            let pred = StatePredicate {
                assert: StateAssertion::Exists,
                role: Some(role.to_string()),
                title: Some("Save".to_string()),
                title_contains: None,
                value: None,
            };
            let out = run_verify_state(&ax, None, None, &[pred], Some(0), None).await;
            assert_eq!(
                out.data.unwrap()["status"],
                "satisfied",
                "role {role:?} should match AXButton"
            );
        }
        // …while a genuinely different role still does not match.
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXSlider", "Save")],
            Some(0),
            None,
        )
        .await;
        assert_eq!(out.data.unwrap()["status"], "unknown");
    }

    #[tokio::test]
    async fn a_steer_cuts_the_check_short() {
        // Never-satisfied so only a steer or the timeout can end it; the steer
        // must win and report user_input, never a verdict.
        let empty = tree("AXWindow", vec![]);
        let ax = ScriptedAx::with_trees(vec![Some(empty)]);
        let session = SessionKey::peer("main", "verify-steer");
        let turn = TurnContext {
            session_key: session.clone(),
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let steered = session.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            crate::session::steer_signal::note_steer(&steered);
        });
        let out = tokio::time::timeout(
            Duration::from_secs(10),
            TURN_CONTEXT.scope(
                turn,
                run_verify_state(
                    &ax,
                    None,
                    None,
                    &[exists("AXButton", "Save")],
                    Some(10_000),
                    Some(2),
                ),
            ),
        )
        .await
        .expect("a steered check must not run its full window");
        let data = out.data.unwrap();
        assert_eq!(data["reason"], "user_input");
        assert_eq!(data["status"], "unknown");
    }

    /// A read that lands *after* the deadline cannot prove the postcondition.
    ///
    /// The only matching read here completes one millisecond past the window:
    /// accepting it would report a pass for evidence that arrived too late, and
    /// re-reading to make up for it would spend a second read outside the
    /// window the caller asked for.
    #[tokio::test(start_paused = true)]
    async fn verify_rejects_late_success() {
        let root = tree("AXWindow", vec![el("AXButton", Some("Save"))]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]).delay(Duration::from_millis(101));
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(100),
            Some(2),
        )
        .await;
        let data = out.data.unwrap();
        assert_ne!(
            data["status"], "satisfied",
            "a read that landed after the deadline cannot prove the postcondition"
        );
        assert_eq!(data["stable"], serde_json::Value::Bool(false));
        assert_eq!(data["reason"], "timeout");
        assert_eq!(
            ax.reads(),
            1,
            "the check must not take a second read after the deadline"
        );
    }

    /// The zero window means "sample once" — and that single sample is still
    /// bounded, by the 5,000 ms default window, so a wedged bridge cannot hold
    /// the turn.
    #[tokio::test(start_paused = true)]
    async fn verify_zero_runs_one_bounded_read() {
        let root = tree("AXWindow", vec![el("AXButton", Some("Save"))]);
        let ax = ScriptedAx::with_trees(vec![Some(root)]);
        let out = run_verify_state(
            &ax,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(0),
            None,
        )
        .await;
        let data = out.data.unwrap();
        assert_eq!(data["status"], "satisfied");
        assert_eq!(
            data["samples"], 1,
            "the zero window takes exactly one sample"
        );
        assert_eq!(ax.reads(), 1, "the zero window reads the tree once");
        assert_eq!(
            data["elapsed_ms"], 0,
            "the zero window has no inter-poll sleep"
        );

        // The one read is bounded: a read that never returns is cut off at the
        // default window instead of waiting for the bridge.
        let hanging = ScriptedAx::with_trees(vec![None]).hang();
        let out = run_verify_state(
            &hanging,
            None,
            None,
            &[exists("AXButton", "Save")],
            Some(0),
            None,
        )
        .await;
        let data = out.data.unwrap();
        assert_ne!(data["status"], "satisfied");
        assert_eq!(data["reason"], "timeout");
        assert_eq!(
            data["elapsed_ms"], 5_000,
            "the zero window's single read is bounded by the 5,000 ms default"
        );
        assert_eq!(hanging.reads(), 1);
    }
}
