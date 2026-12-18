//! Session-scoped denial ledger — the **negative twin** of
//! [`grants`](super::grants).
//!
//! [`GrantStore`](super::grants::GrantStore) remembers what the user *approved*
//! — for the rest of a session, or until revoked — so a confirm-gated tool is
//! not re-prompted. This module remembers what the user *denied*, for two
//! reasons that the positive store cannot cover:
//!
//! 1. **Blind-retry guard.** Once a user denies a specific action, an agent
//!    must not be able to re-request the *identical* intent and re-prompt the
//!    user. Re-prompting for something already refused is noise at best and a
//!    fatigue / coercion loop at worst. A denial is sticky for that intent for
//!    the rest of the session — the agent has to change its approach.
//!
//! 2. **Circuit breaker.** After enough *consecutive* denials in one session,
//!    the autonomous escalation path is paused: further elevation prompts
//!    auto-deny without bothering the user. This bounds how hard a runaway or
//!    adversarial loop can push against the approval gate. Three states, like
//!    the guardian judge's provider breaker it is modelled on: an approval
//!    ([`DenialLedger::record_approval`]) closes it, and a cooldown lets one
//!    probe through so a paused session is a pause and not a brick.
//!
//! Maps `OpenSquilla`'s `DenialLedger` (`sandbox/governance.py`) — its
//! `action_fingerprint` (SHA over action+argv+cwd) + per-session counter +
//! `autonomous_paused` flag + `DenialReason` taxonomy — onto Aleph,
//! reusing the same bounded-FIFO, process-wide, session-keyed shape as
//! [`grants::GrantStore`](super::grants::GrantStore) so the two stores are
//! structural mirrors and evict identically.

use crate::routing::session_key::SessionKey;
use crate::sync_primitives::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// The one way to address a session in this ledger — and in its positive twin,
/// [`grants`](super::grants), which must share the bucket.
///
/// Two gates write here: the tool confirm gate
/// (`ScopedToolService::confirm_with_memory`) and the sandbox capability
/// elevation path (`sandbox::workspace`). They must derive the key identically,
/// or the same session addresses two disjoint buckets of one global map — and
/// that is exactly what happened. The sandbox path keyed the ledger with
/// `session_key_to_filename`, the SHA-256 *filename* encoder borrowed from the
/// workspace directory layout, while the confirm gate used the plain
/// [`SessionKey`] string. The two strings never collide, so:
///
/// * a refusal at one gate was invisible to the other, and
/// * the "3 denials pause the session" circuit breaker counted each path
///   separately — it was really 3 per *path*, not 3 per session, which is twice
///   the brute-force headroom the threshold was chosen to allow.
///
/// Deriving the key here, once, is what makes that class of drift impossible
/// rather than merely fixed. A filename encoder is not an identity.
#[must_use]
pub fn ledger_key(session: &SessionKey) -> String {
    session.to_string()
}

/// Max distinct sessions retained before FIFO eviction kicks in. Matches
/// [`grants`](super::grants)'s bound so the two stores have an identical
/// memory ceiling.
const MAX_SESSIONS: usize = 1024;

/// **Consecutive** denied intents in one session before the autonomous
/// escalation path is paused. Conservative: a paused session only auto-denies
/// *elevation / confirm* prompts — it never blocks already-approved or
/// auto-execute tools — so the cost of tripping it is at most a delayed
/// re-prompt, never silent data loss.
///
/// Set to 3 to match the product spec ("3 consecutive denials → AI auto-pauses
/// execution, preventing brute-force guessing") and `OpenSquilla`'s `DEFAULT_DENIAL_THRESHOLD = 3` — the
/// circuit breaker should trip the moment a brute-force pattern is
/// unmistakable, not give it two more free attempts.
///
/// # Consecutive, and it did not use to be
///
/// The counter was cumulative: it only ever went up, and no approval reset it.
/// So the word "consecutive" — in this doc, in the module doc, and in the
/// product spec all three quote — described something the code never did. A
/// user who declined three *different* suggestions across an hour of otherwise
/// productive work tripped a **permanent** pause, after which every confirm
/// gate (including the operator gate a chat-tier device needs to get anything
/// authorized) auto-denied with no card, for the rest of the conversation. The
/// countermeasure built for a brute-force loop fired on the most attentive
/// possible user, and the only way out was to widen `exec_tier` — a gate that
/// pushes people toward the least safe setting has inverted its own purpose.
/// [`DenialLedger::record_approval`] now ends the run, which is what makes the
/// word true.
const SESSION_PAUSE_THRESHOLD: u32 = 3;

/// How long a tripped session pause holds before one probe is let through.
///
/// Mirrors `GUARDIAN_BREAKER_COOLDOWN` in `src/approval/guardian_requester.rs`
/// — this repo's other circuit breaker, which guards the guardian judge's
/// provider (`Closed` / `Open` / `HalfOpen`, 300 s, reset on success).
///
/// The two breakers answer the same question — "how does a tripped breaker
/// recover?" — and used to answer it differently: the guardian breaker cools
/// down and half-opens, this one never reopened at all. When twins disagree one
/// of them is a bug, and permanence is the wrong answer here for the same
/// reason it would be there: a breaker that cannot close is a fuse, and nobody
/// shipped a way to replace it.
///
/// Five minutes is chosen from the attacker's side of the trade: a runaway or
/// adversarial loop gets at most one prompt per cooldown (and a human's refusal
/// re-opens it immediately), which is not a brute-force channel. From the
/// user's side it is a pause, not a brick.
const SESSION_PAUSE_COOLDOWN: Duration = Duration::from_secs(300);

/// Why an action is being auto-denied by the ledger (independent of the live
/// approval gate). Carries an agent-facing hint so the harness can tell the
/// model *why* a retry was refused and what to do instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenialReason {
    /// The user explicitly rejected this action earlier in the session.
    UserRejected,
    /// The approval request expired with no answer. Refuses the call *this*
    /// turn, but is never written to the ledger — see
    /// [`DenialLedger::record_denial`] for why a non-answer must not harden
    /// into a refusal the user never made.
    Timeout,
    /// The exact same intent was already denied — a blind retry.
    RepeatedSameIntent,
    /// **Nobody could be asked.** No approval transport is wired, the channel
    /// refused or failed the delivery, no route resolves, or the run is
    /// unattended. Like [`Self::Timeout`] it refuses the call *this* turn and
    /// is never written to the ledger — see [`DenialLedger::record_denial`].
    Unreachable,
    /// The session crossed the denial threshold; escalation is paused.
    ThresholdExceeded,
}

impl DenialReason {
    /// The ledger reason a **refusal** carries, derived from the outcome the
    /// requester returned. `None` for an approved outcome.
    ///
    /// The one mapping. Both gates that can refuse — the tool confirm gate and
    /// the sandbox capability elevation gate — used to spell it out inline, and
    /// both spelled it the same wrong way: `Timeout` was special-cased and
    /// *everything else* fell through to [`Self::UserRejected`], so a delivery
    /// failure, an unwired requester and an unattended run were all filed as
    /// "the user said no". Deriving it here means a new
    /// `ApprovalOutcome` variant is a compile error at one site instead of a
    /// silent mislabel at two.
    #[must_use]
    pub const fn for_refusal(outcome: super::gate::ApprovalOutcome) -> Option<Self> {
        use super::gate::ApprovalOutcome as O;
        match outcome {
            O::Approved | O::ApprovedForSession | O::ApprovedAlways => None,
            O::Denied => Some(Self::UserRejected),
            O::Timeout => Some(Self::Timeout),
            O::Unavailable => Some(Self::Unreachable),
        }
    }

    /// Whether this refusal is **a decision a person made**.
    ///
    /// The ledger's two stores only answer questions about those: `counts` is
    /// "what did the user refuse?" and the breaker is "how hard is this session
    /// pushing against the gate?". A non-decision answers neither, so
    /// [`DenialLedger::record_denial`] drops it — and a surface rendering the
    /// refusal must not attribute it to the user either.
    #[must_use]
    pub const fn is_a_human_decision(self) -> bool {
        matches!(self, Self::UserRejected)
    }

    /// The one sentence a refusal leaves in the durable trails — the signed
    /// identity ledger's detail and the session log's `ToolCallDenied.reason`
    /// — for the `outcome` the requester returned. Names the user only when
    /// [`is_a_human_decision`](Self::is_a_human_decision): an `Unavailable`
    /// or a `Timeout` attributed to "the user" would put a decision they
    /// never made into a non-repudiable record. Shared by the tool confirm
    /// gate and the sandbox capability-elevation gate so the two trails
    /// cannot drift on the one point a reader of the log acts on.
    #[must_use]
    pub fn refusal_trail(self, outcome: super::gate::ApprovalOutcome) -> String {
        if self.is_a_human_decision() {
            format!("user did not approve ({outcome:?})")
        } else {
            format!("not authorized — nobody was asked ({outcome:?})")
        }
    }

    /// Short, model-facing explanation appended to the refusal so the agent
    /// stops re-attempting and changes approach instead of looping.
    #[must_use]
    pub const fn agent_hint(self) -> &'static str {
        match self {
            Self::UserRejected => {
                "The user already declined this exact action this session; do not re-request it — try a different approach or ask the user directly."
            }
            Self::Timeout => {
                "The approval request for this action expired with no answer — nobody appears to be at the keyboard. Do not silently retry it; surface the blocker to the user and stop."
            }
            Self::RepeatedSameIntent => {
                "This exact intent was denied earlier this session and is now auto-refused. Change the plan rather than repeating the request."
            }
            Self::ThresholdExceeded => {
                "Too many actions were denied this session, so autonomous escalation is paused. Stop and let the user decide how to proceed."
            }
            Self::Unreachable => {
                "This action needs a person's approval and there is no way to reach one on this run — nobody refused it. Do not retry: either take an approach that needs no approval, or hand back to the user so they can run it themselves."
            }
        }
    }
}

/// Where a session's brute-force breaker stands.
///
/// Same three states as the guardian judge's `GuardianBreaker`, for the same
/// reason: an `Open` breaker with no path back to `Closed` cannot distinguish a
/// runaway loop from a user who simply said "no" a few times, and permanently
/// punishes the second one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum PauseState {
    /// Prompts flow normally.
    #[default]
    Closed,
    /// Escalation is paused; every confirm gate in this session auto-denies
    /// until the cooldown elapses.
    Open { since: Instant },
    /// The cooldown elapsed and exactly one prompt is being let through as a
    /// probe. A refusal there re-opens immediately (no second free attempt); an
    /// approval closes the breaker.
    HalfOpen,
}

/// Per-session denial state: counts keyed by action fingerprint, the current
/// **run** of consecutive refusals, and the breaker.
#[derive(Default)]
struct SessionDenials {
    counts: HashMap<String, u32>,
    /// Consecutive refusals since the last approval. Reset by
    /// [`DenialLedger::record_approval`] — that reset is what makes the word
    /// "consecutive" in [`SESSION_PAUSE_THRESHOLD`] true.
    consecutive: u32,
    state: PauseState,
}

impl SessionDenials {
    /// Whether escalation is paused right now, WITHOUT advancing the breaker.
    ///
    /// The read-only half of [`Self::paused_now`], for callers that already
    /// know they will not prompt anybody — see [`DenialLedger::is_blocked`],
    /// where spending the probe on a call that was never going to reach a human
    /// is the bug this split exists to prevent.
    fn paused_without_probing(&self) -> bool {
        match self.state {
            PauseState::Closed | PauseState::HalfOpen => false,
            // An `Open` whose cooldown has already elapsed is not "in force" —
            // it is one probe away from recovering. Reading the clock without
            // writing the transition is the whole point of this method.
            PauseState::Open { since } => since.elapsed() < SESSION_PAUSE_COOLDOWN,
        }
    }

    /// Whether escalation is paused *right now*, transitioning `Open` →
    /// `HalfOpen` when the cooldown has elapsed.
    ///
    /// Mutating inside a query mirrors `GuardianBreaker::allows`, and for the
    /// same reason: the cooldown can only be observed to have elapsed by
    /// something that looks, and the alternative is a timer task per session.
    ///
    /// **Only call this when the caller will actually put a card in front of a
    /// human if it returns `false`.** The transition it performs is the probe:
    /// spending it on a call that a per-intent refusal will short-circuit
    /// anyway means the breaker leaves `Open` without anybody being asked, and
    /// the one question the probe exists to ask — "is this session still
    /// pushing?" — goes unasked until the next denial resets the clock.
    fn paused_now(&mut self) -> bool {
        match self.state {
            PauseState::Closed | PauseState::HalfOpen => false,
            PauseState::Open { since } => {
                if since.elapsed() >= SESSION_PAUSE_COOLDOWN {
                    self.state = PauseState::HalfOpen;
                    false
                } else {
                    true
                }
            }
        }
    }
}

#[derive(Default)]
struct Inner {
    by_session: HashMap<String, SessionDenials>,
    /// FIFO of session keys, for bounded eviction of the oldest session.
    order: VecDeque<String>,
}

/// Process-wide record of denied actions, keyed by session.
pub struct DenialLedger {
    inner: Mutex<Inner>,
}

/// Stable fingerprint grouping "the same intent" — for the denial ledger AND,
/// via [`grant_fingerprint`](super::action::grant_fingerprint), the positive
/// session-grant store.
///
/// Truncated SHA-256 over `tool\x1Fdetail`. It shares the store with the grant
/// path now, so a collision is no longer merely "two intents share a denial
/// bucket": it would let an "approve for session" on one action authorize a
/// *different* action that happens to collide — a privilege escalation. A
/// second-preimage-resistant hash removes that class of risk; `sha2` + `hex`
/// are already direct workspace deps (see `sandbox/workspace/path.rs`), so the
/// old "avoid a crypto-hash dependency" tradeoff no longer applies. 128 bits is
/// ample against both accidental and adversarial collision. The `0x1F`
/// separator keeps `tool` and `detail` unambiguous.
#[must_use]
pub fn action_fingerprint(tool: &str, detail: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(tool.as_bytes());
    hasher.update([0x1fu8]);
    hasher.update(detail.as_bytes());
    let hash = hasher.finalize();
    hex::encode(hash.get(..16).unwrap_or(hash.as_slice()))
}

impl DenialLedger {
    fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Reading an existing source must not consume a half-open approval probe.
    pub(crate) fn is_paused(&self, session: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_session
            .get(session)
            .is_some_and(SessionDenials::paused_without_probing)
    }

    /// Single pre-prompt check: if this action should be auto-denied *without*
    /// re-prompting the user, return why. `None` means "go ahead and prompt".
    ///
    /// Ordering matters: a tripped session pause outranks a per-intent blind
    /// retry, because the circuit breaker is the stronger, session-wide signal.
    ///
    /// Takes `&self` and mutates: the `Open` → `HalfOpen` transition is
    /// observed here, exactly as `GuardianBreaker::allows` observes its own.
    /// A half-open session still honours per-intent stickiness — the probe is
    /// about whether the *session* may ask again, not about re-litigating an
    /// answer the user already gave.
    ///
    /// # A blind retry does not spend the probe
    ///
    /// Per-intent stickiness is checked FIRST, against a **non-advancing** read
    /// of the breaker. It used to be checked second, after `paused_now` had
    /// already flipped `Open` → `HalfOpen`: a repeat of an
    /// already-refused action, arriving any time after the cooldown, consumed
    /// the one probe the cooldown had just bought — without a card ever being
    /// rendered, because the very next line refused the call for being a blind
    /// retry. An agent looping on the action it was refused could therefore
    /// keep the breaker's recovery permanently spent on itself.
    ///
    /// The reported reason keeps the original precedence: while the pause is
    /// genuinely in force, a sticky intent is still reported as
    /// [`DenialReason::ThresholdExceeded`], because that is the stronger and
    /// more actionable statement. Only once the cooldown has elapsed — where
    /// the session-wide pause is no longer the operative fact — does it report
    /// the per-intent refusal, and it leaves the probe unspent for whichever
    /// call actually reaches a human.
    pub fn is_blocked(&self, session: &str, fingerprint: &str) -> Option<DenialReason> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let denials = guard.by_session.get_mut(session)?;
        if denials.counts.contains_key(fingerprint) {
            return Some(if denials.paused_without_probing() {
                DenialReason::ThresholdExceeded
            } else {
                DenialReason::RepeatedSameIntent
            });
        }
        if denials.paused_now() {
            return Some(DenialReason::ThresholdExceeded);
        }
        None
    }

    /// The user said **yes** to something in this session.
    ///
    /// Ends the run of consecutive refusals and closes the breaker. Called from
    /// both gates that can obtain a live approval — the tool confirm gate
    /// (`ScopedToolService::confirm_with_memory`) and the sandbox capability
    /// elevation gate — because they share one session bucket, so a yes at
    /// either is a yes for the session's brute-force posture.
    ///
    /// Deliberately does NOT clear `counts`: an approval of action A says
    /// nothing about the refusal of action B, and the per-intent stickiness is
    /// the guard that keeps an agent from re-asking its way around a `no`.
    ///
    /// No-op for a session with no recorded denials, which is the overwhelming
    /// majority — a plain `HashMap` miss, no insertion, so a healthy session
    /// never allocates a bucket here.
    pub fn record_approval(&self, session: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(denials) = guard.by_session.get_mut(session) else {
            return;
        };
        if denials.consecutive == 0 && denials.state == PauseState::Closed {
            return;
        }
        tracing::debug!(
            session = %session,
            cleared = denials.consecutive,
            "approval closed the denial circuit-breaker for this session"
        );
        denials.consecutive = 0;
        denials.state = PauseState::Closed;
    }

    /// Record that `fingerprint` was denied in `session` for `reason`. Bumps
    /// the per-intent count and the session total, tripping the sticky pause
    /// flag once the total reaches `SESSION_PAUSE_THRESHOLD`.
    ///
    /// Returns `true` iff this call *just* tripped the session pause (the
    /// circuit-breaker flipped false→true on this denial, never on later ones
    /// since the flag is sticky). Callers use that edge to fire one-shot side
    /// effects — e.g. purging the offloaded tool-result cache so a paused,
    /// adversarial session cannot mine previously-cached results
    /// (anti-reference-bypass). The return is advisory: existing callers that
    /// ignore it are unaffected.
    ///
    /// # Only a decision the user made is recorded
    ///
    /// [`DenialReason::Timeout`] and [`DenialReason::Unreachable`] are
    /// deliberately **not recorded** — the gate is
    /// [`DenialReason::is_a_human_decision`]. Both stores
    /// this ledger keeps answer questions about a *decision the user made*:
    /// `counts` is "what did the user refuse?" (sticky, so the agent cannot
    /// re-prompt its way around a `no`), and `total` is "how hard is this
    /// session pushing against the gate?" (whose trip purges the offloaded
    /// tool-result cache as an **anti-adversarial** countermeasure). An expired
    /// approval answers neither: it is the *absence* of a decision.
    ///
    /// Recording it anyway produced two traps. A user who stepped away from the
    /// desk for one gated call came back to find that intent auto-refused for
    /// the rest of the session and never asked again — they reasonably read
    /// that as "it stopped asking me". Three such lapses tripped the breaker
    /// and **destroyed the session's cached tool output**, punishing inattention
    /// with the countermeasure built for an attacker.
    ///
    /// Nothing is lost by dropping it: an unanswered prompt grants the agent no
    /// capability, so there is no brute-force avenue to bound here, and an agent
    /// looping against an absent user is already bounded by the approval timeout
    /// itself plus the run-level turn timeout. The refusal still reaches the
    /// model this turn, carrying [`DenialReason::agent_hint`], which tells it to
    /// surface the blocker rather than retry.
    ///
    /// [`DenialReason::Unreachable`] is the same argument one step further out
    /// and it was getting the opposite treatment: a Telegram delivery that
    /// failed, a channel with no approval capability, an unwired requester and
    /// an unattended run all arrived here spelled `UserRejected`. Each one made
    /// the intent sticky for the session and advanced the breaker, so three
    /// network hiccups paused every gate in the conversation for five minutes —
    /// and the model was told, in words it relays to the user, that *the user
    /// had already declined it*. Nobody had declined anything.
    ///
    /// The rule lives here, at the ledger, rather than at the two call sites
    /// (the confirm gate and the sandbox elevation path) so a third caller
    /// cannot reintroduce it by forgetting.
    ///
    /// # A repeat of an intent already refused is not a second strike
    ///
    /// `counts` is per-intent and `consecutive` is the brute-force signal, and
    /// the second used to advance on every *card* rather than every *intent*.
    /// One tool call can raise several identical cards at once — concurrent
    /// subagents, a teams broadcast — and every one of them lands here with the
    /// same fingerprint after the human says "no" once. Three siblings therefore
    /// tripped the three-strike breaker on a single refusal: the countermeasure
    /// built for an agent *guessing* fired on a user answering a fan-out the
    /// system itself raised. A blind retry cannot reach this line at all (it is
    /// short-circuited by [`Self::is_blocked`]), so the only thing this rule
    /// gives up is double-counting.
    pub fn record_denial(&self, session: &str, fingerprint: &str, reason: DenialReason) -> bool {
        if !reason.is_a_human_decision() {
            tracing::info!(
                session = %session,
                fingerprint = %fingerprint,
                reason = ?reason,
                "refusal not recorded — nobody decided it (only a person's `no` \
                 makes an intent sticky or moves the breaker)"
            );
            return false;
        }
        let session_key = session.to_string();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.by_session.contains_key(&session_key) {
            // New session: enforce the bound before inserting so the map and
            // the FIFO order stay in lockstep (mirrors the grant store).
            while guard.order.len() >= MAX_SESSIONS {
                match guard.order.pop_front() {
                    Some(evicted) => {
                        guard.by_session.remove(&evicted);
                    }
                    None => break,
                }
            }
            guard.order.push_back(session_key.clone());
        }
        let denials = guard.by_session.entry(session_key).or_default();
        // Distinct intents in a row, not clicks in a row — see the doc above.
        let first_refusal_of_this_intent = !denials.counts.contains_key(fingerprint);
        *denials.counts.entry(fingerprint.to_string()).or_insert(0) += 1;
        if first_refusal_of_this_intent {
            denials.consecutive = denials.consecutive.saturating_add(1);
        }
        // A refusal at the half-open probe re-opens the breaker immediately —
        // the probe asked "is this session still pushing?" and got its answer.
        // Same rule as `GuardianBreaker::record_failure`.
        //
        // Redundant *today*: nothing reaches `HalfOpen` without leaving
        // `consecutive` at or above the threshold (only `record_approval` clears
        // the counter, and it closes the breaker in the same breath), so the
        // second disjunct already covers this. Kept because it states the
        // property we actually mean — a failed probe re-opens, whatever the
        // counter says — and it is the only thing holding that rule the moment
        // those two resets are decoupled.
        let probe_failed = denials.state == PauseState::HalfOpen;
        let trip = probe_failed || denials.consecutive >= SESSION_PAUSE_THRESHOLD;
        // Only a Closed→Open edge counts: re-opening after a failed probe must
        // not re-fire the one-shot cache purge, which already ran on the first
        // trip and whose whole point is that it happens once.
        let just_tripped = trip && denials.state == PauseState::Closed;
        if trip {
            denials.state = PauseState::Open {
                since: Instant::now(),
            };
        }
        tracing::info!(
            session = %session,
            fingerprint = %fingerprint,
            reason = ?reason,
            consecutive = denials.consecutive,
            state = ?denials.state,
            "denial ledger recorded a refused action"
        );
        just_tripped
    }

    /// Number of times `fingerprint` was denied in `session`. Test-only
    /// introspection: production reaches its decisions through
    /// [`is_blocked`](Self::is_blocked), never a raw count, so this accessor is
    /// gated out of the public API rather than implying a consumer that does not
    /// exist.
    #[cfg(test)]
    fn denial_count(&self, session: &str, fingerprint: &str) -> u32 {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .by_session
            .get(session)
            .and_then(|d| d.counts.get(fingerprint).copied())
            .unwrap_or(0)
    }

    /// Consecutive refusals currently standing for `session`. Test-only
    /// introspection: the breaker-trip path reads the field inline.
    #[cfg(test)]
    fn consecutive(&self, session: &str) -> u32 {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_session.get(session).map_or(0, |d| d.consecutive)
    }

    /// Force a paused session's cooldown to look elapsed, so the half-open
    /// behaviour is testable without sleeping for five minutes.
    ///
    /// Test-only, and it rewinds the clock rather than exposing a setter for
    /// the state: a test that could write `HalfOpen` directly would stop
    /// proving that the transition is reachable from `Open` by waiting, which
    /// is the property that matters.
    #[cfg(test)]
    fn expire_cooldown(&self, session: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = guard.by_session.get_mut(session) {
            if let PauseState::Open { .. } = d.state {
                d.state = PauseState::Open {
                    since: Instant::now() - SESSION_PAUSE_COOLDOWN - Duration::from_secs(1),
                };
            }
        }
    }
}

static GLOBAL: LazyLock<DenialLedger> = LazyLock::new(DenialLedger::new);

/// Process-wide denial ledger shared by the confirm gate and the sandbox
/// elevation path — the negative counterpart to
/// [`grants::global`](super::grants::global).
#[must_use]
pub fn global() -> &'static DenialLedger {
    &GLOBAL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_stable_and_intent_sensitive() {
        let a = action_fingerprint("bash_exec", "rm -rf /tmp/x");
        let b = action_fingerprint("bash_exec", "rm -rf /tmp/x");
        let c = action_fingerprint("bash_exec", "ls -la");
        assert_eq!(a, b, "same intent → same fingerprint");
        assert_ne!(a, c, "different intent → different fingerprint");
        assert_eq!(a.len(), 32, "128-bit truncated SHA-256, hex-encoded");
    }

    #[test]
    fn first_request_is_not_blocked_then_blind_retry_is() {
        let led = DenialLedger::new();
        let fp = action_fingerprint("code_exec", "allow_network");
        assert!(led.is_blocked("s1", &fp).is_none(), "first ask may prompt");
        led.record_denial("s1", &fp, DenialReason::UserRejected);
        assert_eq!(
            led.is_blocked("s1", &fp),
            Some(DenialReason::RepeatedSameIntent),
            "the identical intent now auto-denies"
        );
        assert_eq!(led.denial_count("s1", &fp), 1);
    }

    #[test]
    fn denials_do_not_leak_across_sessions() {
        let led = DenialLedger::new();
        let fp = action_fingerprint("code_exec", "allow_network");
        led.record_denial("s1", &fp, DenialReason::UserRejected);
        // A denial in s1 must never auto-deny s2 — the isolation invariant.
        assert!(led.is_blocked("s2", &fp).is_none());
    }

    #[test]
    fn distinct_intents_do_not_block_each_other() {
        let led = DenialLedger::new();
        let denied = action_fingerprint("bash_exec", "rm -rf /");
        let fresh = action_fingerprint("bash_exec", "echo hi");
        led.record_denial("s1", &denied, DenialReason::UserRejected);
        assert!(led.is_blocked("s1", &denied).is_some());
        assert!(
            led.is_blocked("s1", &fresh).is_none(),
            "a different intent under the same tool may still prompt"
        );
    }

    #[test]
    fn pause_threshold_matches_spec_of_three() {
        // Product spec + OpenSquilla parity: brute-force pause trips at 3.
        assert_eq!(SESSION_PAUSE_THRESHOLD, 3);
    }

    /// REGRESSION — the counter said "consecutive" and behaved cumulatively.
    ///
    /// Two refusals, a yes, two more refusals: five denials in the session,
    /// none of them three in a row. Under the old cumulative `total` the
    /// session was paused (permanently) by the fourth. The user was not
    /// brute-forcing anything; they were reviewing suggestions and approving
    /// some, which is the behaviour the gate exists to make possible.
    #[test]
    fn an_approval_ends_the_run_of_consecutive_denials() {
        let led = DenialLedger::new();
        let deny = |i: u32| action_fingerprint("code_exec", &format!("intent-{i}"));

        led.record_denial("s1", &deny(1), DenialReason::UserRejected);
        led.record_denial("s1", &deny(2), DenialReason::UserRejected);
        assert_eq!(led.consecutive("s1"), 2);

        led.record_approval("s1");
        assert_eq!(led.consecutive("s1"), 0, "a yes ends the run");

        led.record_denial("s1", &deny(3), DenialReason::UserRejected);
        led.record_denial("s1", &deny(4), DenialReason::UserRejected);
        let fresh = action_fingerprint("code_exec", "never-asked-before");
        assert_eq!(
            led.is_blocked("s1", &fresh),
            None,
            "five denials, never three in a row — the session must not be paused"
        );
        // …and the intents that WERE refused stay refused. The reset is about
        // the brute-force posture, not about forgetting a `no`.
        assert_eq!(
            led.is_blocked("s1", &deny(1)),
            Some(DenialReason::RepeatedSameIntent)
        );
    }

    /// A paused session recovers. Before, `paused` was set once and never
    /// cleared by anything: every confirm gate in that conversation auto-denied
    /// with no card for the rest of its life, and the documented way out was to
    /// widen `exec_tier`. Its twin (`GuardianBreaker`) has always cooled down
    /// and half-opened; this is that behaviour, here.
    #[test]
    fn a_paused_session_half_opens_after_the_cooldown_and_closes_on_a_yes() {
        let led = DenialLedger::new();
        for i in 0..SESSION_PAUSE_THRESHOLD {
            let fp = action_fingerprint("code_exec", &format!("intent-{i}"));
            led.record_denial("s1", &fp, DenialReason::UserRejected);
        }
        assert!(led.is_paused("s1"));
        assert!(!led.is_paused("s2"));
        let fresh = action_fingerprint("code_exec", "fresh");
        assert_eq!(
            led.is_blocked("s1", &fresh),
            Some(DenialReason::ThresholdExceeded),
            "the breaker is open while the cooldown holds"
        );

        led.expire_cooldown("s1");
        for _ in 0..2 {
            assert!(!led.is_paused("s1"));
            assert!(matches!(
                led.inner.lock().unwrap().by_session["s1"].state,
                PauseState::Open { .. }
            ));
        }
        assert_eq!(
            led.is_blocked("s1", &fresh),
            None,
            "after the cooldown one probe is let through"
        );

        // The probe was approved → closed, and the consecutive run is cleared.
        led.record_approval("s1");
        assert_eq!(led.consecutive("s1"), 0);
        let another = action_fingerprint("code_exec", "another");
        assert_eq!(
            led.is_blocked("s1", &another),
            None,
            "a closed breaker prompts normally again"
        );
    }

    /// The other half: a refusal at the probe re-opens immediately. A session
    /// that is genuinely pushing gets one prompt per cooldown, not a free run
    /// back up to the threshold.
    #[test]
    fn a_refusal_at_the_probe_reopens_without_a_fresh_countdown() {
        let led = DenialLedger::new();
        for i in 0..SESSION_PAUSE_THRESHOLD {
            let fp = action_fingerprint("code_exec", &format!("intent-{i}"));
            led.record_denial("s1", &fp, DenialReason::UserRejected);
        }
        led.expire_cooldown("s1");
        let probe = action_fingerprint("code_exec", "probe");
        assert_eq!(led.is_blocked("s1", &probe), None, "probe is let through");

        // The human says no again → straight back to Open, and the one-shot
        // cache purge must NOT re-fire (it already ran on the first trip).
        assert!(
            !led.record_denial("s1", &probe, DenialReason::UserRejected),
            "re-opening after a failed probe is not a fresh Closed→Open edge"
        );
        let other = action_fingerprint("code_exec", "other");
        assert_eq!(
            led.is_blocked("s1", &other),
            Some(DenialReason::ThresholdExceeded),
            "one refused probe re-pauses the session"
        );
    }

    /// A blind retry must not spend the probe.
    ///
    /// The recovery a cooldown buys is "one card may reach a human". A repeat
    /// of an already-refused intent reaches nobody — the very next branch
    /// refuses it — so consuming the `Open` → `HalfOpen` transition on it left
    /// the breaker recovered on paper and unasked in fact. An agent looping on
    /// the action it was just refused could keep every cooldown to itself
    /// while the user saw nothing.
    #[test]
    fn a_blind_retry_does_not_spend_the_probe() {
        let led = DenialLedger::new();
        let sticky = action_fingerprint("code_exec", "intent-0");
        led.record_denial("s1", &sticky, DenialReason::UserRejected);
        for i in 1..SESSION_PAUSE_THRESHOLD {
            let fp = action_fingerprint("code_exec", &format!("intent-{i}"));
            led.record_denial("s1", &fp, DenialReason::UserRejected);
        }
        led.expire_cooldown("s1");

        // The agent re-requests the refused action, twice. Neither call can
        // reach a human, so neither may consume the recovery.
        for _ in 0..2 {
            assert_eq!(
                led.is_blocked("s1", &sticky),
                Some(DenialReason::RepeatedSameIntent),
                "a refused intent stays refused"
            );
        }

        // The probe is still there for the call that would actually be shown.
        let fresh = action_fingerprint("code_exec", "fresh");
        assert_eq!(
            led.is_blocked("s1", &fresh),
            None,
            "the cooldown's one probe survived the blind retries"
        );
    }

    /// While the pause is genuinely in force, the reported reason is still the
    /// session-wide one — the stronger and more actionable statement. Only
    /// after the cooldown elapses does a sticky intent report itself.
    #[test]
    fn a_sticky_intent_reports_the_pause_while_the_pause_is_in_force() {
        let led = DenialLedger::new();
        let sticky = action_fingerprint("code_exec", "intent-0");
        for i in 0..SESSION_PAUSE_THRESHOLD {
            let fp = if i == 0 {
                sticky.clone()
            } else {
                action_fingerprint("code_exec", &format!("intent-{i}"))
            };
            led.record_denial("s1", &fp, DenialReason::UserRejected);
        }
        assert_eq!(
            led.is_blocked("s1", &sticky),
            Some(DenialReason::ThresholdExceeded),
            "the breaker outranks per-intent stickiness while it is Open"
        );
        led.expire_cooldown("s1");
        assert_eq!(
            led.is_blocked("s1", &sticky),
            Some(DenialReason::RepeatedSameIntent),
            "once the pause has cooled down, the per-intent refusal is the live fact"
        );
    }

    /// `record_approval` for a session with nothing recorded must not create a
    /// bucket — otherwise every healthy session in a long-lived daemon would
    /// allocate one and churn the bounded FIFO that protects the footprint.
    #[test]
    fn approving_in_a_clean_session_allocates_nothing() {
        let led = DenialLedger::new();
        led.record_approval("never-denied");
        let guard = led.inner.lock().unwrap_or_else(|e| e.into_inner());
        assert!(guard.by_session.is_empty());
        assert!(guard.order.is_empty());
    }

    #[test]
    fn threshold_trips_sticky_session_pause() {
        let led = DenialLedger::new();
        // `SESSION_PAUSE_THRESHOLD` consecutive denied intents trip the pause.
        for i in 0..SESSION_PAUSE_THRESHOLD {
            let fp = action_fingerprint("code_exec", &format!("intent-{i}"));
            led.record_denial("s1", &fp, DenialReason::UserRejected);
        }
        assert_eq!(led.consecutive("s1"), SESSION_PAUSE_THRESHOLD);
        // Even a brand-new, never-seen intent is now auto-denied by the pause.
        let fresh = action_fingerprint("code_exec", "totally-new-intent");
        assert_eq!(
            led.is_blocked("s1", &fresh),
            Some(DenialReason::ThresholdExceeded),
            "pause outranks per-intent state"
        );
    }

    /// The user walked away; the card expired. That is not a `no`. When they
    /// come back and ask for the same thing, they must be *asked*, not silently
    /// refused — the "it stopped asking me" trap.
    #[test]
    fn a_timed_out_approval_never_hardens_into_a_refusal() {
        let led = DenialLedger::new();
        let fp = action_fingerprint("bash_exec", "echo hi");

        led.record_denial("s1", &fp, DenialReason::Timeout);

        assert_eq!(
            led.is_blocked("s1", &fp),
            None,
            "an unanswered approval must leave the intent askable"
        );
        assert_eq!(led.denial_count("s1", &fp), 0);
    }

    /// The breaker's trip purges the offloaded tool-result cache as an
    /// anti-adversarial measure. Inattention is not an attack: no number of
    /// expired approvals may fire it.
    #[test]
    fn timeouts_never_trip_the_circuit_breaker() {
        let led = DenialLedger::new();
        for i in 0..(SESSION_PAUSE_THRESHOLD * 3) {
            let fp = action_fingerprint("code_exec", &format!("intent-{i}"));
            assert!(
                !led.record_denial("s1", &fp, DenialReason::Timeout),
                "a timeout must never report a breaker trip"
            );
        }
        assert_eq!(led.consecutive("s1"), 0);
        let fresh = action_fingerprint("code_exec", "anything");
        assert_eq!(
            led.is_blocked("s1", &fresh),
            None,
            "walking away must not pause the session"
        );
    }

    /// The other half of the contract: an explicit `no` is still sticky, and a
    /// prior timeout on the same intent does not soften it.
    #[test]
    fn an_explicit_rejection_is_still_sticky_after_a_timeout() {
        let led = DenialLedger::new();
        let fp = action_fingerprint("bash_exec", "rm -rf /");

        led.record_denial("s1", &fp, DenialReason::Timeout);
        led.record_denial("s1", &fp, DenialReason::UserRejected);

        assert_eq!(
            led.is_blocked("s1", &fp),
            Some(DenialReason::RepeatedSameIntent),
            "a decided refusal must still block the blind retry"
        );
        assert_eq!(led.consecutive("s1"), 1, "only the decision was counted");
    }

    #[test]
    fn record_denial_signals_pause_trip_exactly_once() {
        let led = DenialLedger::new();
        // The denials below the threshold must not signal a trip.
        for i in 0..(SESSION_PAUSE_THRESHOLD - 1) {
            let fp = action_fingerprint("code_exec", &format!("intent-{i}"));
            assert!(
                !led.record_denial("s1", &fp, DenialReason::UserRejected),
                "denial {i} must not trip the pause yet"
            );
        }
        // The threshold-th distinct denial trips the circuit-breaker — once.
        let trip_fp = action_fingerprint("code_exec", "intent-trip");
        assert!(
            led.record_denial("s1", &trip_fp, DenialReason::UserRejected),
            "the threshold denial must signal the false→true pause trip"
        );
        // A sticky pause must not re-signal on later denials (one-shot edge).
        let after_fp = action_fingerprint("code_exec", "intent-after");
        assert!(
            !led.record_denial("s1", &after_fp, DenialReason::UserRejected),
            "an already-paused session must not re-fire the trip signal"
        );
    }

    /// REGRESSION: the sandbox capability-elevation path keyed this ledger with
    /// `session_key_to_filename` — a SHA-256 *filename* encoder lifted from the
    /// workspace directory layout — while the tool confirm gate used the plain
    /// `SessionKey` string. Same session, two strings that never collide, so one
    /// global map held two disjoint ledgers: neither gate could see the other's
    /// refusals, and the "3 denials pause the session" breaker was really 3 per
    /// *path*. [`ledger_key`] is now the only derivation.
    #[test]
    fn cross_gate_denials_share_one_bucket_per_session() {
        let sk = SessionKey::Main {
            agent_id: "a1".into(),
            main_key: "main".into(),
            epoch: 0,
        };
        let led = DenialLedger::new();
        let fp = action_fingerprint("bash", "sudo rm -rf /");

        // The sandbox elevation gate refuses it...
        led.record_denial(&ledger_key(&sk), &fp, DenialReason::UserRejected);

        // ...and the tool confirm gate, keying the SAME session, must see it.
        assert_eq!(
            led.is_blocked(&ledger_key(&sk), &fp),
            Some(DenialReason::RepeatedSameIntent),
            "a refusal at one gate must be visible at the other"
        );

        // Proof the old key really did address a different bucket — this is the
        // bug, pinned: had either gate kept the filename encoding, the lookup
        // above would have missed and the user would have been re-prompted for
        // something they already refused.
        let filename_key = crate::sandbox::workspace::session_key_to_filename(&sk);
        assert_ne!(
            ledger_key(&sk),
            filename_key,
            "the filename encoding is a different string — that was the whole bug"
        );
        assert_eq!(
            led.is_blocked(&filename_key, &fp),
            None,
            "the filename-keyed bucket is empty: the two gates never met"
        );
    }

    #[test]
    fn bounded_eviction_drops_oldest_session() {
        let led = DenialLedger::new();
        let fp = action_fingerprint("t", "x");
        for i in 0..MAX_SESSIONS {
            led.record_denial(&format!("s{i}"), &fp, DenialReason::UserRejected);
        }
        assert!(led.is_blocked("s0", &fp).is_some());
        led.record_denial("overflow", &fp, DenialReason::UserRejected);
        // Oldest (s0) evicted; newest retained.
        assert!(led.is_blocked("s0", &fp).is_none());
        assert!(led.is_blocked("overflow", &fp).is_some());
        let guard = led.inner.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(guard.order.len(), MAX_SESSIONS);
        assert_eq!(guard.by_session.len(), MAX_SESSIONS);
    }

    #[test]
    fn agent_hints_are_non_empty() {
        for r in [
            DenialReason::UserRejected,
            DenialReason::Timeout,
            DenialReason::RepeatedSameIntent,
            DenialReason::ThresholdExceeded,
            DenialReason::Unreachable,
        ] {
            assert!(!r.agent_hint().is_empty());
        }
    }

    /// Exactly one outcome is a decision a person made. The mapping is the one
    /// both gates read, so a new [`ApprovalOutcome`] variant lands here rather
    /// than in a `_ =>` arm that silently calls it a user's refusal.
    #[test]
    fn only_a_real_denial_maps_to_a_user_rejection() {
        use crate::sandbox::exec_approval::gate::ApprovalOutcome as O;
        assert_eq!(
            DenialReason::for_refusal(O::Denied),
            Some(DenialReason::UserRejected)
        );
        assert_eq!(
            DenialReason::for_refusal(O::Timeout),
            Some(DenialReason::Timeout)
        );
        assert_eq!(
            DenialReason::for_refusal(O::Unavailable),
            Some(DenialReason::Unreachable)
        );
        for approved in [O::Approved, O::ApprovedForSession, O::ApprovedAlways] {
            assert_eq!(DenialReason::for_refusal(approved), None);
        }
        assert!(DenialReason::UserRejected.is_a_human_decision());
        for not_a_decision in [
            DenialReason::Timeout,
            DenialReason::Unreachable,
            DenialReason::RepeatedSameIntent,
            DenialReason::ThresholdExceeded,
        ] {
            assert!(!not_a_decision.is_a_human_decision(), "{not_a_decision:?}");
        }
    }

    /// A refusal nobody made is not recorded — the `Timeout` rule, applied to
    /// the refusals that used to arrive dressed as a person's answer.
    ///
    /// This is the shape that bricked sessions: a channel that could not
    /// deliver returned `Denied`, so three transient failures made three
    /// intents permanently sticky AND paused every gate in the conversation,
    /// while the model told the user they had declined.
    #[test]
    fn an_unreachable_refusal_neither_sticks_nor_moves_the_breaker() {
        let led = DenialLedger::new();
        for i in 0..5 {
            let fp = action_fingerprint("bash", &format!("deploy {i}"));
            assert!(!led.record_denial("s", &fp, DenialReason::Unreachable));
            assert_eq!(
                led.is_blocked("s", &fp),
                None,
                "a delivery failure must leave the intent askable"
            );
        }
        assert_eq!(led.consecutive("s"), 0);
    }

    /// The breaker counts refused **intents**, not the cards the system chose
    /// to raise for them. One tool call can park several identical cards
    /// (concurrent subagents, a teams broadcast); answering that fan-out with a
    /// single "no" is one refusal, and it used to be three.
    #[test]
    fn a_fan_out_of_identical_cards_is_one_strike() {
        let led = DenialLedger::new();
        let fp = action_fingerprint("bash", "rm -rf build");
        for _ in 0..(SESSION_PAUSE_THRESHOLD + 2) {
            led.record_denial("s", &fp, DenialReason::UserRejected);
        }
        assert_eq!(led.consecutive("s"), 1);
        assert_eq!(
            led.denial_count("s", &fp),
            SESSION_PAUSE_THRESHOLD + 2,
            "the per-intent count still sees every card"
        );
        // A different intent is still askable: the session is not paused.
        let other = action_fingerprint("bash", "ls");
        assert_eq!(led.is_blocked("s", &other), None);

        // And three DISTINCT refusals still trip it — the countermeasure is
        // intact, it just stopped firing on the fan-out it caused itself.
        for i in 0..SESSION_PAUSE_THRESHOLD {
            let fp = action_fingerprint("bash", &format!("guess {i}"));
            led.record_denial("s2", &fp, DenialReason::UserRejected);
        }
        assert_eq!(
            led.is_blocked("s2", &action_fingerprint("bash", "anything")),
            Some(DenialReason::ThresholdExceeded)
        );
    }
}
