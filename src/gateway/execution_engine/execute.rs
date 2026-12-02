use super::gate::GateOutcome;
use super::slash_command::stamp_btw;
use super::{ExecutionEngine, ExecutionError, RunRequest, RunState};
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::event_emitter::{EventEmitter, StreamEvent};
use crate::gateway::execution_adapter::ChatRunCancellation;
use crate::gateway::inbound_router::SLASH_COMMAND_MODE_KEY;
use crate::resilience::TaskStatus;
use crate::sync_primitives::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

/// Pure gate for the naked agent-loop strategic planner. ORIGIN/PLUMBING FACTS
/// ONLY (R7 — never a message-content heuristic): fire only for a genuine human
/// interactive first message. Excludes cron / group-chat member / subagent /
/// ephemeral runs (non-interactive `SessionKey`), resume runs, empty input,
/// and slash-command invocations (a `/name ...` first message is protocol
/// syntax, not a naked objective — `/goal`·`/loop` run their OWN planner, and
/// planning over raw slash text would weld a garbage session Strategy; most
/// slash inputs used to be excluded implicitly by the fast path's metadata
/// flag, but `/loop`·`/goal` now deliberately fall through to the full loop).
/// Pure ⇒ host-testable without an LLM or a live gateway.
fn naked_loop_planner_should_fire(
    session_key: &crate::routing::session_key::SessionKey,
    is_first_message: bool,
    is_resume: bool,
    input: &str,
) -> bool {
    let trimmed = input.trim();
    is_first_message
        && session_key.is_interactive()
        && !is_resume
        && !trimmed.is_empty()
        && !trimmed.starts_with('/')
}

/// Cap the planner objective at a generous UTF-8 char boundary. Naked-loop input
/// is raw channel text (goal/loop objectives are already tool-bounded), so a
/// multi-KB paste must not bloat the planner prompt.
fn bounded_objective(input: &str) -> String {
    const MAX_OBJECTIVE_CHARS: usize = 4000;
    match input.char_indices().nth(MAX_OBJECTIVE_CHARS) {
        Some((byte_idx, _)) => input[..byte_idx].to_string(),
        None => input.to_string(),
    }
}

/// Move a stamped `/btw` request onto its own session, and hand back the main
/// session it was asked from.
///
/// `None` — and `request` untouched — for every ordinary run. `Some(main)`
/// means the request now carries the derived side key
/// ([`crate::gateway::btw::side_key_for`]) and the main key came back for the
/// one caller that still needs it: the seed source.
///
/// # Why this runs before admission, and not where the key is "derived"
///
/// [`ExecutionEngine::admit_run`] keys the busy-input lane on
/// `request.session_key` (`SessionRunRegistry::try_claim`). A side question
/// still carrying the main key is therefore admitted on the **main** session's
/// lane and — with the main run already holding it — is steered, interrupted
/// or queued against that run. That is the single thing `/btw` exists not to
/// do, and nothing would report it: the turn would simply behave like an
/// ordinary message. The redirect belongs immediately after
/// [`stamp_btw`], which is `execute()`'s first statement, and the rest of the
/// function then reads the side key everywhere by construction rather than by
/// each site remembering to.
///
/// # This is the write, not the decision
///
/// The decision is [`btw::execution_session`], and the engine is not the first
/// to ask it: `busy_queue` keys its arrival lane on the same answer, one layer
/// further out. Keying that lane wrong strands the run's own ticket on the main
/// lane for the whole side question — `mark_admitted` withdraws a ticket only
/// from the lane the run *claimed* — and makes it wait behind, and take a slot
/// from, the main conversation's waiting messages. See `register_run`.
///
/// This function is the one place that *writes* the answer into the request.
/// Asking is free; writing twice would derive the side key of the side key,
/// which is why `execution_session` returns an already-derived key unchanged
/// and why this returns `None` on a re-entry that carries one.
///
/// [`btw::execution_session`]: crate::gateway::btw::execution_session
pub(super) fn redirect_to_side_session(
    request: &mut RunRequest,
) -> Option<crate::routing::session_key::SessionKey> {
    let resolved = crate::gateway::btw::execution_session(&request.session_key, &request.metadata);
    if resolved == request.session_key {
        return None;
    }
    Some(std::mem::replace(&mut request.session_key, resolved))
}

impl<P, R> ExecutionEngine<P, R>
where
    P: crate::thinker::ProviderRegistry + 'static,
    R: crate::executor::ToolRegistry + 'static,
{
    /// Fire the tool-free strategic planner ONCE for a genuine human first
    /// message on the naked agent loop, concurrently with the remaining
    /// first-message setup. Returns `(store_key, handle)` the caller awaits and
    /// stores BEFORE dispatching the harness run, so the Strategy is welded on
    /// turn 1. Returns `None` (a no-op) when the planner is disabled
    /// (`planner_provider` is `None` ⇒ `[strategy].enabled`/`plan_naked_loop`
    /// off), the origin gate rejects the run, the strategy subsystem is
    /// uninitialized, or a Strategy already exists for this session (fire-once).
    fn spawn_naked_loop_planner(
        &self,
        request: &RunRequest,
        is_first_message: bool,
    ) -> Option<(
        String,
        tokio::task::JoinHandle<Option<crate::strategy::Strategy>>,
    )> {
        let provider = self.planner_provider.clone()?;
        let is_resume = request.is_resume();
        if !naked_loop_planner_should_fire(
            &request.session_key,
            is_first_message,
            is_resume,
            &request.input,
        ) {
            return None;
        }
        let store = crate::strategy::global()?;
        let session_key_str = request.session_key.to_key_string();
        let key = crate::strategy::session_key(&session_key_str);
        // Fire-exactly-once: only when the slot is provably empty. `matches!`,
        // NOT `==` (anyhow::Result<Option<_>> is not Eq); a transient Err skips
        // so a read failure never risks a double-write (P7).
        if !matches!(store.get(&key), Ok(None)) {
            return None;
        }
        let objective = bounded_objective(&request.input);
        let handle = tokio::spawn(async move {
            let ctx = crate::strategy::planner::PlannerContext {
                tool_descriptions: Vec::new(),
                env_summary: crate::strategy::planner::env_summary(),
                lessons: Vec::new(),
            };
            crate::strategy::planner::plan_strategy(&provider, &objective, &ctx, None).await
        });
        Some((key, handle))
    }

    /// Bring this run's side session up to date with the main conversation the
    /// side question was asked from.
    ///
    /// # What is an error here and what is not
    ///
    /// A failure from [`ensure_seeded`] IS this run's error. It reports a store
    /// fault or a cursor it cannot interpret, and both are states in which
    /// carrying on would re-copy the same prefix on every later question —
    /// silently, and forever. That is worth stopping for.
    ///
    /// A missing handle is not. Both are `Some` on every gateway boot and
    /// `None` only in unit fixtures and the simple engine, and the two halves
    /// of `/btw` that are load-bearing — its own lane and its read-only
    /// ceiling — are already established by the time this runs and do not
    /// depend on it. Refusing here would turn a boot-shape fact into a
    /// refusal of the question the user just asked. It warns instead, by name,
    /// so an install that somehow reaches it says so.
    ///
    /// [`ensure_seeded`]: crate::gateway::btw::seed::ensure_seeded
    async fn seed_side_session(
        &self,
        main: &crate::routing::session_key::SessionKey,
        request: &RunRequest,
    ) -> Result<(), ExecutionError> {
        let Some(orchestrator) = self.orchestrator.get() else {
            warn!(
                run_id = %request.run_id,
                "side question runs with no inherited context: this engine has no orchestrator, \
                 so there is no session service to read the main transcript from"
            );
            return Ok(());
        };
        let Some(store) = self.session_manager.as_ref() else {
            warn!(
                run_id = %request.run_id,
                "side question runs with no inherited context: this engine has no session store, \
                 so the seed cursor has nowhere to live"
            );
            return Ok(());
        };

        let budget = self.btw_fork_budget(orchestrator).await?;
        let outcome = crate::gateway::btw::seed::ensure_seeded(
            orchestrator.session_service.as_ref(),
            store.as_ref(),
            main,
            &request.session_key,
            &request.metadata,
            &budget,
        )
        .await
        .map_err(ExecutionError::Failed)?;

        info!(
            run_id = %request.run_id,
            main = %main.to_key_string(),
            side = %request.session_key.to_key_string(),
            events_added = outcome.events_added,
            "Side session seeded from the main conversation"
        );
        Ok(())
    }

    /// Emit the terminal frame for a failure that returns from `execute()`
    /// *before* `RunAccepted`, or for a managed failure at any phase.
    ///
    /// The run loop's own `RunError` producer is unreachable from up here, and
    /// the two delivery wrappers both decline to report an attempt that "ran"
    /// on the assumption that the engine already did. Without this, such a
    /// failure is invisible on every surface: no message on a channel, an
    /// unclosable in-flight bubble on the Panel.
    ///
    /// `scope` is the session the frame is charged to, which is deliberately a
    /// parameter rather than `request.session_key`: the run may already have
    /// been redirected onto a session the user's client has never heard of, and
    /// a receipt has to arrive where the person is looking.
    pub(super) async fn emit_pre_admission_run_error<E: EventEmitter + Send + Sync + 'static>(
        &self,
        emitter: &E,
        run_id: &str,
        scope: &crate::routing::session_key::SessionKey,
        request: &RunRequest,
        error: &ExecutionError,
    ) {
        let (error_code, error_message) = error.user_receipt(
            crate::gateway::i18n::Locale::from_run_metadata(&request.metadata),
        );
        let seq = emitter.next_seq();
        if let Err(emit_err) = emitter
            .emit(StreamEvent::RunError {
                run_id: run_id.to_string(),
                seq,
                error: error_message,
                error_code: Some(error_code.to_string()),
                session_key: Some(scope.to_key_string()),
            })
            .await
        {
            tracing::warn!(
                run_id = %run_id,
                error_code = %error_code,
                error = %emit_err,
                "failed to emit a scoped RunError stream event"
            );
        }
    }

    /// The budget one cold side seed may spend.
    ///
    /// `max_turns` is the bound that does the work and always applies:
    /// `[policies] btw_fork_turns`, defaulting to
    /// [`DEFAULT_BTW_FORK_TURNS`](crate::config::types::policies::DEFAULT_BTW_FORK_TURNS).
    ///
    /// The character ceiling comes from
    /// [`ForkBudget::for_child`](crate::agents::subagent_spawner::fork::ForkBudget::for_child),
    /// which derives it from the install's `[context_budget]` so a cold seed
    /// lands below the side session's own compaction line instead of paying an
    /// LLM to summarise the history we just paid to copy.
    ///
    /// Two departures from that function's own contract, both deliberate:
    ///
    /// * **`system_prompt_chars` is `0`.** `for_child` subtracts the child's
    ///   system block because a sub-agent spawner has built it by the time it
    ///   plans a fork. Here the side session's prompt is assembled by the very
    ///   run this seeding precedes, so the honest input is "not known yet" and
    ///   the derived ceiling is the window's warning line rather than that
    ///   line minus one system block. It errs generous by exactly that block;
    ///   the turn cap is what actually bounds a cold seed, so the ceiling is a
    ///   backstop for one pathologically large turn rather than the operative
    ///   limit.
    /// * **Context management switched off is not a refusal.** With
    ///   `[context_budget] enabled = false` the harness has no budget, so
    ///   treating `for_child`'s `None` as "I cannot size this" would make
    ///   `/btw` refuse on every such install — a floor with no door. Off means
    ///   the install has opted out of window management altogether: the main
    ///   conversation being forked from runs uncompacted too, so there is no
    ///   line to stay below and the turn cap is the whole bound. (A missing
    ///   section is on — `Config::effective_context_budget` — so a default
    ///   install takes the sized path.) This is the
    ///   same conclusion `btw::seed`'s own `delta_budget` reaches for the warm
    ///   path, and the same degradation `run_loop` applies when it declines to
    ///   hand a spawned child a budget it does not have.
    ///
    /// A window too small to hold a fork IS a refusal: context management is
    /// on, so there is a line to stay below, and it cannot hold one — whether
    /// the operator pinned it or it was derived from the model. That is loud,
    /// and it names the effective window and the `[context_budget]` section —
    /// deliberately not one key inside it; the body below says why.
    async fn btw_fork_budget(
        &self,
        orchestrator: &crate::orchestrator::Orchestrator,
    ) -> Result<crate::agents::subagent_spawner::fork::ForkBudget, ExecutionError> {
        use crate::agents::subagent_spawner::fork::ForkBudget;

        let turns = self.btw_fork_turns().await;
        let Some(cfg) = orchestrator.harness.context_budget_config() else {
            return Ok(ForkBudget {
                max_turns: Some(turns),
                max_chars: usize::MAX,
            });
        };
        ForkBudget::for_child(Some(&cfg), 0, Some(turns)).ok_or_else(|| {
            // Names the effective window and the section, not one key inside
            // it. `token_budget` may be a value the operator never wrote —
            // `build_context_budget_config` fills it from the chain-minimum
            // model when it is omitted — and it is the wrong key outright when
            // the floor is reached via `warning_threshold = 0.0`, which is
            // clamped rather than rejected. Quoting a setting nobody typed is
            // the same misdirection `GateRule::PolicyDeny` is careful about.
            ExecutionError::Failed(format!(
                "side question cannot be seeded: the effective context window \
                 ({} tokens × warning threshold {}, from `[context_budget]`) \
                 leaves no room to carry any of this conversation",
                cfg.token_budget, cfg.warning_threshold
            ))
        })
    }

    /// `[policies] btw_fork_turns`, read live from the shared config so a
    /// change takes effect on the next side question with no restart — the
    /// same contract every other `[policies]` read in this engine has.
    async fn btw_fork_turns(&self) -> usize {
        let configured = match self.app_config.as_ref() {
            Some(cfg) => cfg.read().await.policies.btw_fork_turns,
            None => None,
        };
        configured.unwrap_or(crate::config::types::policies::DEFAULT_BTW_FORK_TURNS)
    }

    /// The fast path handed this run to the agent loop: it is `Running`, on
    /// the model its request now names. A `/command` whose mode was stamped
    /// after admission may just have pinned one (`slash_command_body::admit`;
    /// a mode stamped before it was pinned before `admit_run`,
    /// `slash_command_body::pin_model`), and the busy lane's steer-fold check
    /// (`steering::find_busy_sibling`) compares this stored copy — not the
    /// request the run was admitted with — against an incoming message.
    pub(super) async fn mark_fallen_through(&self, run_id: &str, request: &RunRequest) {
        if let Some(run) = self.active_runs.write().await.get_mut(run_id) {
            run.state = RunState::Running;
            run.request
                .model_override
                .clone_from(&request.model_override);
        }
    }

    /// Execute a run request
    ///
    /// Returns a stream of events for the run.
    ///
    /// # Arguments
    ///
    /// * `request` - The run request containing input and metadata
    /// * `agent` - The agent instance to execute with
    /// * `emitter` - Event emitter for streaming events
    pub async fn execute<E: EventEmitter + Send + Sync + 'static>(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
    ) -> Result<(), ExecutionError> {
        self.execute_with_chat_cancellation(request, agent, emitter, None)
            .await
    }

    pub(in crate::gateway) async fn execute_with_chat_cancellation<
        E: EventEmitter + Send + Sync + 'static,
    >(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
        chat_cancellation: Option<&ChatRunCancellation>,
    ) -> Result<(), ExecutionError> {
        let Some(cancellation) = chat_cancellation else {
            return self.execute_inner(request, agent, emitter, None).await;
        };
        let result = self
            .execute_inner(request.clone(), agent, emitter.clone(), Some(cancellation))
            .await;
        // The busy queue still owns AgentBusy: it can retry this same receipt.
        if matches!(&result, Err(ExecutionError::AgentBusy(_))) {
            return result;
        }
        let result = cancellation.finish(result);
        if let Err(error) = &result {
            self.emit_pre_admission_run_error(
                emitter.as_ref(),
                &request.run_id,
                &request.session_key,
                &request,
                error,
            )
            .await;
        }
        result
    }

    async fn execute_inner<E: EventEmitter + Send + Sync + 'static>(
        &self,
        mut request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
        chat_cancellation: Option<&ChatRunCancellation>,
    ) -> Result<(), ExecutionError> {
        if let Some(cancellation) = chat_cancellation {
            cancellation.check()?;
        }
        let run_id = request.run_id.clone();
        let owned_worktree = request.owns_worktree();
        // Only Team has an authoritative restart path for gateway-owned checkouts.
        if owned_worktree && !crate::teams::run_mode::is_team_session(&request.session_key) {
            return Err(ExecutionError::Failed(
                "owned worktree requires a Team session".into(),
            ));
        }

        // First, before ANYTHING reads the metadata — `admit_run`'s steer-fold
        // resolves this turn's permissions below: no request keeps a
        // `/<skill>` pre-grant it arrived with, nor a typed marker without the
        // slash mode it vouches for (`slash_skill_scope::forget_at_ingress`).
        // `slash_skill_pregrant::split`, further down, derives the turn's own.
        super::slash_skill_scope::forget_at_ingress(&mut request.metadata);

        // Recognise a `/btw` side question unconditionally, before anything
        // else in this function reads `request.metadata` — most importantly
        // `admit_run` below, whose busy-lane fold decision
        // (`steering::carries_more_than_text`) reads `BTW_METADATA_KEY` to
        // keep a side question from being folded into a running sibling as
        // plain steering text. This must NOT be nested inside the later gate
        // keyed on `SLASH_COMMAND_MODE_KEY` (the "did `/foo` resolve to a
        // command" question, further down): that gate goes false for any
        // request a channel's shared parser has already resolved, which has
        // nothing to do with whether the input is a side question, and
        // stamping is otherwise cheap and side-question-free input resolves
        // to nothing (`BtwTurn::resolve` returns `None`).
        stamp_btw(&request.input, &mut request.metadata);

        // ...and move it onto its own session before ANYTHING keys off the
        // session it was typed in. `admit_run` below is the reason this is
        // here rather than further down — see `redirect_to_side_session`. The
        // main key comes back because it is still needed once: it is the
        // source the side session is seeded from, further down.
        let btw_main_session = redirect_to_side_session(&mut request);

        // `/btw promote` is served HERE, and it is the only branch of this
        // function that is not a run: a read off the side log, an append onto
        // the main one, and a receipt. Nothing about it needs a model.
        //
        // Placed after the redirect and before `admit_run` for two separate
        // reasons, and both directions matter:
        //
        // * **After the redirect**, because the redirect has already asked
        //   `btw::execution_session` and written the answer down. Deriving the
        //   side key again here would be a second answer to "which session is
        //   the side thread" — the exact duplication that function's doc
        //   refuses — and this way promote reads the log that side questions
        //   actually ran on, by construction rather than by agreement. The two
        //   keys it needs are then both in hand: `request.session_key` is the
        //   side thread, `btw_main_session` the conversation to append to.
        // * **Before `admit_run`**, because promote must work while the
        //   conversation is busy — which is the normal case, since `/btw` exists
        //   to be asked alongside a running turn. Admitted, it would be steered
        //   into (or queued behind) whatever holds the side lane, and the user
        //   who asked for the answer to cross would get nothing until that run
        //   ended.
        //
        // What "not a run" does and does NOT cover, because the two halves live
        // in different files and only one of them is here:
        //
        // * **No engine admission.** No `SessionRunRegistry::try_claim`, so no
        //   run slot, no `RunSlot`, no concurrency permit, and no
        //   `mark_admitted` — a promote cannot displace or be displaced by the
        //   run holding the side session.
        // * **The busy-queue ARRIVAL ticket still applies**, and it is taken
        //   before `execute()` is ever called: `busy_queue::spawn_queued_run`
        //   → `register_run` keys the lane on `btw::execution_session`, i.e.
        //   the side key, for any stamped request including this one. A full
        //   side lane therefore rejects a promote, and side questions already
        //   waiting there make it wait FIFO. Nothing leaks (`TicketGuard` is
        //   RAII and `deliver_with_ticket` runs the attempt as soon as the
        //   ticket is at the front — the lane is a waiting room, not a run
        //   registry), and a *running* side question holds no ticket at all,
        //   so the ordinary case reaches here immediately. Serving promote
        //   ahead of ticketing would mean a second dispatch path outside the
        //   queue, which costs more than the corner it removes.
        //
        // `promote_is_bound_by_the_same_ceiling` stays green and stays
        // meaningful: it pins the read-only tier a promote still resolves to,
        // which is what governs any path that reaches the loop with this stamp
        // rather than being served here.
        if let Some(main) = btw_main_session.as_ref() {
            if crate::gateway::btw::is_promote(&request.metadata) {
                if let Some(cancellation) = chat_cancellation {
                    cancellation.commit_inline()?;
                }
                return self
                    .serve_btw_promote(
                        main,
                        &request,
                        &agent,
                        emitter.as_ref(),
                        &run_id,
                        chat_cancellation.is_none(),
                    )
                    .await;
            }
        }

        // Run-admission spend arm: deny before anything below claims a
        // session run slot, a concurrency permit, or an `ActiveRun` — a
        // principal already over its ceiling should never be handed a
        // resource it is about to be denied anyway. See
        // `run_loop::deny_if_over_spend`'s doc for why this must run ahead
        // of `admit_run`, not alongside or after it. `_and_report` (not the
        // bare `?` this used to be) because this fires before `RunAccepted`
        // — see that function's doc for why the caller cannot be left to
        // find out any other way.
        //
        // Placed AFTER the `/btw promote` branch on purpose: promote is not
        // a run (no run slot, no permit, no model — a read off the side log
        // and an append onto the main one), so an over-ceiling principal
        // keeps the read-only crossing while everything that would actually
        // spend is still refused here.
        if chat_cancellation.is_some() {
            super::run_loop::deny_if_over_spend(&request)?;
        } else {
            super::run_loop::deny_if_over_spend_and_report(&request, emitter.as_ref()).await?;
        }

        // Create cancellation channel
        let (cancel_tx, mut cancel_rx) = mpsc::channel::<()>(1);

        // Create CancellationToken for fine-grained agent loop cancellation.
        // The bridge task converts the coarse cancel_rx signal into a token cancellation.
        let cancel_token = chat_cancellation.map_or_else(CancellationToken::new, |cancellation| {
            cancellation.token().child_token()
        });

        // Admission gate: claim the session's run slot, resolve busy-input
        // policy (Steer / Interrupt / Queue) if it's already held, acquire a
        // run-lifetime concurrency permit, and register the `ActiveRun`.
        // Extracted to `gate.rs` (Task 2); Task 6 rewrote the predicate to be
        // per-session (`SessionRunRegistry`) instead of per-agent
        // (`AgentState`). `_run_slot` is bound here — in `execute()`'s own
        // body scope, not inside this match arm — so it lives across the
        // run's execution (including every early return below and a panic
        // unwind). It is dropped explicitly inside each terminal arm of the
        // result match further down — on the `Ok` arm only after the run's
        // `AssistantRunMeta` is appended — and in both arms before the
        // post-run continuation/steering-rescue logic that may re-enter
        // `execute()` on the SAME session (see the release sites for why
        // holding it until the literal end of this function would deadlock
        // that re-entry, and why the `Ok` arm holds it through the meta).
        //
        // A plugin command's `model:` is pinned first: `admit_run` registers
        // this request as the run's copy — a steer target while it parks for
        // a slot — and the busy lane folds a follow-up only into a run on the
        // same model (`slash_command_body::pin_model`).
        if chat_cancellation.is_some() {
            tokio::select! {
                biased;
                _ = cancel_token.cancelled() => return Err(ExecutionError::Cancelled),
                () = super::slash_command_body::pin_model(&mut request) => {}
            }
        } else {
            super::slash_command_body::pin_model(&mut request).await;
        }
        let admission = self
            .admit_run(
                &request,
                &run_id,
                &agent,
                cancel_tx,
                &mut cancel_rx,
                cancel_token.clone(),
                chat_cancellation,
            )
            .await;
        let _run_slot = match admission {
            Ok(GateOutcome::Admitted(slot)) => slot,
            Err(error) => {
                if chat_cancellation.is_none()
                    && matches!(&error, ExecutionError::DeliveryUnconfirmed)
                {
                    self.emit_pre_admission_run_error(
                        emitter.as_ref(),
                        &run_id,
                        &request.session_key,
                        &request,
                        &error,
                    )
                    .await;
                }
                return Err(error);
            }
            Ok(GateOutcome::HandledInline { joined_run_id }) => {
                if chat_cancellation.is_some() {
                    // Close the exact receipt without following the sibling run.
                    let _ = emitter
                        .emit(StreamEvent::RunAccepted {
                            run_id: run_id.clone(),
                            session_key: request.session_key.to_key_string(),
                            accepted_at: chrono::Utc::now().to_rfc3339(),
                        })
                        .await;
                    let _ = emitter
                        .emit(StreamEvent::RunComplete {
                            run_id: run_id.clone(),
                            seq: emitter.next_seq(),
                            summary: Default::default(),
                            total_duration_ms: 0,
                        })
                        .await;
                } else {
                    // `chat.send` already handed `run_id` to its caller, and this
                    // is the last word that id will ever get: without it a client
                    // waiting for the id's terminal frame stays busy forever. Not
                    // `RunComplete` — the conversation is still running.
                    if let Err(e) = emitter
                        .emit(StreamEvent::RunJoined {
                            run_id: run_id.clone(),
                            session_key: request.session_key.to_key_string(),
                            joined_run_id,
                        })
                        .await
                    {
                        tracing::warn!(run_id = %run_id, "failed to emit RunJoined: {e}");
                    }
                }
                return Ok(());
            }
        };

        let trace_task_persisted = self
            .persist_run_task_started(&run_id, &request, &agent)
            .await;

        // Log lifecycle event: agent started
        info!(
            event_type = "agent.lifecycle.started",
            agent_id = %agent.id(),
            run_id = %run_id,
            "Agent execution started"
        );

        // Ensure session exists in memory + SQLite before adding messages.
        // Scoped: the CREATE branch stamps `owner_user_id`/`scope_id` from the
        // ambient scope, which no producer still has by here (they all spawn).
        // See `run_loop::prepare_session_for_run`.
        let session_preparation = super::run_loop::prepare_session_for_run(&agent, &request).await;
        if let Err(error) = session_preparation {
            let error =
                ExecutionError::Failed(format!("session metadata preparation failed: {error}"));
            let error = if let Some(cancellation) = chat_cancellation {
                cancellation.finish::<()>(Err(error)).unwrap_err()
            } else {
                self.emit_pre_admission_run_error(
                    emitter.as_ref(),
                    &run_id,
                    btw_main_session.as_ref().unwrap_or(&request.session_key),
                    &request,
                    &error,
                )
                .await;
                error
            };
            {
                let mut runs = self.active_runs.write().await;
                if let Some(run) = runs.get_mut(&run_id) {
                    run.state = RunState::Failed {
                        error: error.to_string(),
                    };
                    run.completed_at = Some(chrono::Utc::now());
                    run.cancel_tx = None;
                }
            }
            if trace_task_persisted {
                self.persist_run_task_status(&run_id, TaskStatus::Failed)
                    .await;
            }
            let runs_clone = self.active_runs.clone();
            let run_id_clone = run_id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
                runs_clone.write().await.remove(&run_id_clone);
            });
            return Err(error);
        }
        // Carry whatever has settled on the main conversation into the side
        // session, so a side question is asked *about* the thing the user is
        // looking at rather than into an empty room. After the scope step
        // above (the side row is opened under the run's attribution, which
        // EE1-04: seed failure now routes through terminal cleanup
        // `ensure_seeded` re-establishes from the same metadata) and before
        // dispatch, because the harness reads history further down.
        if let Some(main) = btw_main_session.as_ref() {
            if let Err(e) = self.seed_side_session(main, &request).await {
                // This is the only fallible early return `execute()` has before
                // `RunAccepted`, and NOTHING downstream voices it. Both delivery
                // wrappers stay quiet on the same stated assumption — "the
                // engine already put a sanitized receipt on the wire" — which is
                // true of every other failure and false of this one: the single
                // in-engine `RunError` producer lives in the run loop's result
                // match, far below here. So the failure mode is a channel user
                // getting nothing at all and a Panel user getting a spinner that
                // nothing will ever close, and it is STICKY: an uninterpretable
                // `btw_seed_cursor` fails at this same point on every later
                // `/btw`, silently and permanently.
                //
                // `session_key` names the MAIN session, not the side one, for
                // the same reason `spawn_queued_run` documents for its own
                // never-ran receipt: it is the conversation the user is looking
                // at, and it is the key the delivery filter can resolve — the
                // side row may not exist yet, and no `RunAccepted` has seeded
                // the run→session index. (`src/gateway/CLAUDE.md` 地雷 H: a
                // frame emitted before admission must carry its own scope.)
                let e = if let Some(cancellation) = chat_cancellation {
                    cancellation.finish::<()>(Err(e)).unwrap_err()
                } else {
                    self.emit_pre_admission_run_error(
                        emitter.as_ref(),
                        &run_id,
                        main,
                        &request,
                        &e,
                    )
                    .await;
                    e
                };

                // Settle the registered run and persisted task before returning.
                // The slot drops (releasing claim + permit) on function exit.
                {
                    let mut runs = self.active_runs.write().await;
                    if let Some(run) = runs.get_mut(&run_id) {
                        run.state = RunState::Failed {
                            error: e.to_string(),
                        };
                        run.completed_at = Some(chrono::Utc::now());
                        run.cancel_tx = None;
                    }
                }
                if trace_task_persisted {
                    self.persist_run_task_status(&run_id, TaskStatus::Failed)
                        .await;
                }
                // Schedule delayed removal like normal completion path
                let runs_clone = self.active_runs.clone();
                let run_id_clone = run_id.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
                    runs_clone.write().await.remove(&run_id_clone);
                });
                return Err(e);
            }
        }

        // Emit run accepted event — AFTER the row above exists, and this order
        // is load-bearing rather than tidy. `RunAccepted` classifies as
        // `SessionIdentity::BySessionKey`, so the delivery filter resolves it
        // by reading that row; emitted before the CREATE it lost the race and
        // was denied (correctly, and the denial is deliberately not cached —
        // `event_visibility.rs::an_absent_session_row_is_transient_not_a_cached_denial`).
        // But this is also the ONE frame carrying `{run_id, session_key}`: it
        // seeds `EventVisibilityIndex`'s run→session index, and the Panel binds
        // run→conversation on it alone (`chat/events.rs::resolve_target` drops
        // any other frame whose run id it cannot look up). Losing it therefore
        // did not cost one frame — it silently voided the ENTIRE first turn of
        // every new conversation on every client, operator included: chunks and
        // traces arrived and were dropped unrendered, and the reply only
        // appeared after a reload re-read the transcript (2026-08-09
        // real-machine QA). Re-emitting later cannot repair it either; the
        // Panel starts an assistant bubble on this frame, so a duplicate leaves
        // an empty one behind. Same reasoning as the republish below — one row,
        // two things that could not resolve without it.
        if let Err(e) = emitter
            .emit(StreamEvent::RunAccepted {
                run_id: run_id.clone(),
                session_key: request.session_key.to_key_string(),
                accepted_at: chrono::Utc::now().to_rfc3339(),
            })
            .await
        {
            tracing::warn!(
                run_id = %run_id,
                session_key = %request.session_key.to_key_string(),
                error = %e,
                "failed to emit RunAccepted stream event"
            );
        }

        // The claim broadcast inside `admit_run` above went out BEFORE that row
        // existed, so the per-connection projection
        // (`event_visibility::EventVisibilityIndex::project_for`) could not
        // resolve this session key and dropped it — every Panel recorded an
        // empty running set at that seq. Re-publish now that the key resolves.
        // Without this the sidebar's running dot stays dark for the ENTIRE
        // first turn of every new conversation: for a single in-flight run the
        // only later frame is the release at run end, which excludes the key
        // too. See `SessionRunRegistry::republish_running_set` for why it must
        // carry a higher seq.
        self.session_run_registry.republish_running_set();

        // Check if this is the first real user message (for auto-topic generation).
        // Slash commands routed via fast-path don't count — they bypass
        // add_message entirely, so history stays empty for the next real message.
        let history_empty = agent
            .get_history(&request.session_key, Some(1))
            .await
            .is_empty();
        let is_slash = request.metadata.contains_key(SLASH_COMMAND_MODE_KEY);
        let is_first_message = history_empty && !is_slash;

        if is_first_message {
            info!(
                session_key = %request.session_key.to_key_string(),
                "First message detected for session (will generate topic)"
            );
            // Record the originating channel once, on session creation, so
            // sessions.list / sessions.changed can surface conversation origin
            // (Panel can identify + continue channel-originated conversations).
            // "gui:chat" for Panel chat.send, the real channel id for inbound
            // channels (both land in metadata["channel_id"]). The store call is
            // idempotent and skips the empty/"unknown" sentinel.
            if let Some(channel) = request.metadata.get("channel_id") {
                let conversation = request.metadata.get("conversation_id").map(String::as_str);
                agent
                    .set_session_source_channel(&request.session_key, channel, conversation)
                    .await;
            }
        }

        // The user message is now SSOT via SessionEvent::UserMessage (seed_session
        // path) — no direct add_message call here.

        // Announce the session the moment it's created (first message), not just
        // when the run completes. Without this, a brand-new session is silent for
        // the entire first turn and never appears in clients that refresh their
        // session list on `SessionUpdated` (e.g. the Panel sidebar) until a manual
        // reload. The run-completion `SessionUpdated` below still fires for
        // topic/title/token updates. Published on the global bus (not the
        // per-run emitter) so channel-originated runs reach the Panel too.
        if is_first_message {
            self.publish_session_updated(
                &request.session_key,
                request.metadata.get("channel_id").map(String::as_str),
                &request.run_id,
            );
        }

        // Inline slash command resolution for non-router paths (Panel, CLI)
        if request.input.trim().starts_with('/')
            && !request.metadata.contains_key(SLASH_COMMAND_MODE_KEY)
        {
            // Safety net for producers that never pass through a handler —
            // cron jobs, heartbeat, team dispatch, `sessions_send`, A2A,
            // goal/loop continuations — and so cannot stamp before the busy
            // lane. `chat.send` and `agent.run` stamp earlier (they must: see
            // `stamp_slash_mode`), and this call is a no-op for them. Unattested:
            // none of this text is a person typing `/foo`, so a `/skill` it
            // resolves never pre-grants (`slash_skill_pregrant`).
            let slash_workspace = request.workspace_path().map(std::path::Path::to_path_buf);
            self.stamp_slash_mode_unattested(
                &request.input,
                &mut request.metadata,
                slash_workspace.as_deref(),
            )
            .await;
        }

        // Naked agent-loop strategic planner (StraTA round 2): on a genuine
        // human first message that is NOT a slash command, plan a Strategy
        // concurrently with the remaining first-message setup. Placed AFTER
        // slash resolution so the SLASH_COMMAND_MODE_KEY plumbing flag (set
        // just above) lets us skip slash commands: /goal·/loop·/workflow run
        // their OWN planner, and fast-path commands return before the await
        // below, so spawning for them would burn a detached planner LLM call
        // whose result is silently discarded (dropping a tokio JoinHandle
        // detaches the task; it does not cancel it). Skipping on the plumbing
        // flag — not a message-content heuristic — keeps this R7-clean.
        // Awaited + stored just before harness dispatch so StrategyLayer welds
        // it on turn 1. A no-op otherwise.
        let naked_loop_planner = if request.metadata.contains_key(SLASH_COMMAND_MODE_KEY)
            || (chat_cancellation.is_some() && cancel_token.is_cancelled())
        {
            None
        } else {
            self.spawn_naked_loop_planner(&request, is_first_message)
        };

        // Propagate session context BEFORE fast path so agent management
        // tools (agent_create, agent_delete) can resolve the session correctly.
        if let Some(sc_handle) = self.tool_registry.session_context_handle() {
            let mut sc = sc_handle.write().await;
            sc.channel = request
                .metadata
                .get("channel_id")
                .cloned()
                .unwrap_or_default();
            sc.peer_id = request
                .metadata
                .get("sender_id")
                .cloned()
                .unwrap_or_default();
            sc.session_key_str = request.session_key.to_key_string();
            sc.conversation_id = request
                .metadata
                .get("conversation_id")
                .cloned()
                .unwrap_or_default();
        }

        // Propagate session key to the shared registry handle. This handle is
        // process-global and rewritten by every concurrent run, so it is NOT
        // authoritative during tool execution: session-binding tools (loop /
        // goal / scratchpad / strategy / memory_search) read the per-run
        // TURN_CONTEXT task-local first and only fall back to this handle on
        // non-scoped paths (direct invocations outside the dispatch chokepoint).
        if let Some(sk_handle) = self.tool_registry.session_key_handle() {
            *sk_handle.write().await = request.session_key.to_key_string();
        }

        // Propagate the active agent's memory scope + smart-recall profile to
        // memory_search (see MemorySearchTool::default_workspace_handle /
        // smart_recall_config_handle).
        //
        // The workspace handle is process-global and rewritten by every
        // concurrent run, so it is NOT authoritative during tool execution:
        // memory_search reads the per-run TURN_CONTEXT task-local first
        // (turn_context::current_agent_id) and only falls back to this handle
        // on non-scoped paths. The smart-recall map is keyed per agent, so a
        // concurrent run of another agent writes its own entry instead of
        // clobbering this run's profile.
        let env_agent_id = request.session_key.agent_id().to_string();
        if let Some(ws_handle) = self.tool_registry.workspace_handle() {
            *ws_handle.write().await = env_agent_id.clone();
        }
        if let Some(sr_handle) = self.tool_registry.smart_recall_config_handle() {
            let smart_recall = match self.workspace_manager {
                Some(ref wm) => {
                    crate::gateway::agent_env::ActiveAgentEnv::from_agent_id(wm, &env_agent_id)
                        .await
                        .profile
                        .smart_recall
                }
                None => None,
            };
            let mut slots = sr_handle.write().await;
            match smart_recall {
                Some(cfg) => {
                    slots.insert(env_agent_id.clone(), cfg);
                }
                None => {
                    slots.remove(&env_agent_id);
                }
            }
        }

        // This turn's `allowed-tools:` facts, from the slash mode and the
        // registration it names (`slash_skill_pregrant::split`): a plugin
        // COMMAND's list RESTRICTS the surface the agent loop
        // (run_loop/inner.rs) builds, a SKILL's list PRE-GRANTS the named
        // tools for this turn's tool gate (`resolve_turn_permissions`). Lifted
        // into metadata once, so neither is re-parsed on every Think→Act
        // iteration. Run for EVERY request, slash or not; it is the only
        // writer of either key (any pre-grant the request arrived with was
        // removed as this function's first statement).
        //
        // Nothing here injects skill text into the prompt: a SKILL's
        // *description* reaches the model through the `<available_skills>`
        // block (`thinker::layers::skill_instructions`, budgeted and
        // sanitised), and its *body* only through the always-resident
        // `skill_read` tool, which is the sole path that runs
        // `preprocess_skill_content` and records the use. A plugin COMMAND's
        // body is different — it is the user's instruction for this turn —
        // and is admitted in the fast path's fallthrough arm below
        // (`slash_command_body::admit`), once its owner has been judged
        // visible, then rendered by the run loop after the turn-start hooks
        // (`slash_command_body::render_admitted`).
        super::slash_skill_pregrant::split(&mut request, agent.id()).await;

        // Slash command fast path (L0): bypass full agent loop
        if let Some(mode_json) = request.metadata.get(SLASH_COMMAND_MODE_KEY) {
            let fast_result = async {
                if let Some(cancellation) = chat_cancellation {
                    cancellation.check()?;
                }
                self.execute_slash_command_fast_path(
                    &run_id,
                    mode_json,
                    &request,
                    agent.clone(),
                    emitter.clone(),
                    chat_cancellation,
                )
                .await
            }
            .await;

            match fast_result {
                Ok(response) => {
                    self.finalize_fast_path_success(
                        &run_id,
                        &request,
                        &agent,
                        &emitter,
                        response,
                        trace_task_persisted,
                    )
                    .await?;
                    // Same post-run steering rescue as the normal completion
                    // path: a side question steered into this command was
                    // acknowledged into the log but never answered.
                    self.post_run_steering_rescue(&request, &agent, &emitter)
                        .await;
                    return Ok(());
                }
                Err(ExecutionError::Fallthrough { ref reason }) => {
                    // Skills/custom commands need LLM processing — fall through
                    // to the agent loop.
                    //
                    warn!(
                        run_id = %run_id,
                        reason = %reason,
                        "Command falling through to agent loop"
                    );
                    // A plugin COMMAND is admitted here, not with the skill
                    // scope above: the fast path just judged its owning plugin
                    // visible to this session (face ④), and only the
                    // registration that owner holds under the exact key the
                    // mode names is admitted (`slash_command_body::owned_command`).
                    // Admission judges the command's `model:` (a refused one
                    // fails the turn visibly, before anything runs) and spawns
                    // nothing: the body renders in the run loop, after the
                    // turn-start hooks let the turn go ahead.
                    //
                    // No `active_runs` guard may be alive across this call:
                    // the refusal below takes that lock again.
                    let admitted = super::slash_command_body::admit(&mut request).await;
                    self.mark_fallen_through(&run_id, &request).await;
                    if let Err(why) = admitted {
                        return self
                            .finalize_fast_path_error(
                                &run_id,
                                &request,
                                &agent,
                                &emitter,
                                &why,
                                trace_task_persisted,
                                chat_cancellation
                                    .is_some_and(|c| c.begin_terminal_commit().is_err()),
                            )
                            .await;
                    }
                    // Fall through to normal agent loop
                }
                Err(ref e) => {
                    // Direct tool errors: return error response, do NOT fall through
                    return self
                        .finalize_fast_path_error(
                            &run_id,
                            &request,
                            &agent,
                            &emitter,
                            &e.to_string(),
                            trace_task_persisted,
                            chat_cancellation.is_some_and(|c| {
                                let stopped = c.begin_terminal_commit().is_err();
                                stopped || matches!(e, ExecutionError::Cancelled)
                            }),
                        )
                        .await;
                }
            }
        }

        // Join the naked-loop planner (started above, overlapped with setup) and
        // store its Strategy before harness dispatch so the weld is present on
        // turn 1. Best-effort: any failure (planner error / put error / join
        // error) leaves the prompt byte-identical and the run proceeds (P7).
        if let Some((key, mut handle)) = naked_loop_planner {
            let planned = if chat_cancellation.is_some() {
                tokio::select! {
                    biased;
                    _ = cancel_token.cancelled() => {
                        handle.abort();
                        None
                    }
                    planned = &mut handle => Some(planned),
                }
            } else {
                Some(handle.await)
            };
            if let Some(Ok(Some(strategy))) = planned {
                if let Some(store) = crate::strategy::global() {
                    let _ = store.put(&key, &strategy);
                }
            }
        }

        // Execute the run
        let active_runs = self.active_runs.clone();
        let timeout_secs = request
            .timeout_secs
            .or(agent.config().timeout_secs())
            .unwrap_or(self.config.default_timeout_secs);

        let deadline = Arc::new(tokio::sync::Mutex::new(
            tokio::time::Instant::now() + tokio::time::Duration::from_secs(timeout_secs),
        ));

        // Shared slot the dispatch drain fills with the last turn's authoritative
        // context-window occupancy; read after the loop to stamp it onto the
        // persisted assistant message (so the Panel gauge survives a reload).
        let occupancy_out: Arc<std::sync::Mutex<Option<super::helpers::RunContextOccupancy>>> =
            Arc::new(std::sync::Mutex::new(None));

        // Hooks fired in this task and in the harness task
        // `orchestrator::dispatch` spawns (which carries it across) read
        // `transcript_path` from THIS store (`extension::hooks::session_facts`),
        // so the SQLite backend answers `None` instead of a re-derived
        // file-backend path. Published outside `run_agent_loop` so its
        // `BeforeAgentStart` / `AgentEnd` seams are inside the scope too.
        // Sub-work spawned through `CarriedAttribution` (batch legs,
        // background sub-agents) does not carry it and omits the key.
        let run = crate::extension::hooks::with_transcript_source(
            Some(Arc::new(
                crate::gateway::session_store::hook_transcripts::StoreTranscripts::new(
                    agent.session_store(),
                ),
            )),
            Box::pin(self.run_agent_loop(
                &run_id,
                &request,
                agent.clone(),
                emitter.clone(),
                deadline.clone(),
                trace_task_persisted.then(|| run_id.clone()),
                cancel_token.clone(),
                occupancy_out.clone(),
                chat_cancellation,
            )),
        );
        tokio::pin!(run);
        let result: Result<String, ExecutionError> = tokio::select! {
            result = &mut run => result,

            _ = cancel_rx.recv() => {
                // Keep the harness alive until the checkout owner or managed run settles.
                cancel_token.cancel();
                info!("Run {} cancelled", run_id);
                if chat_cancellation.is_some() {
                    run.await
                } else {
                    if owned_worktree {
                        let _ = run.await;
                    }
                    Err(ExecutionError::Cancelled)
                }
            }

            _ = super::deadline::wait_for_deadline(deadline.clone()) => {
                cancel_token.cancel();
                warn!("Run {} timed out after {}s effective time", run_id, timeout_secs);
                if let Some(cancellation) = chat_cancellation {
                    match run.await {
                        Err(ExecutionError::Cancelled) if !cancellation.finished_after_request() => {
                            Err(ExecutionError::Timeout)
                        }
                        result => result,
                    }
                } else {
                    if owned_worktree {
                        let _ = run.await;
                    }
                    Err(ExecutionError::Timeout)
                }
            }
        };

        let result = match chat_cancellation {
            Some(cancellation) => cancellation.finish(result),
            None => result,
        };

        // Update run state based on result
        let final_state = match &result {
            Ok(_) => RunState::Completed,
            Err(ExecutionError::Cancelled) => RunState::Cancelled,
            Err(e) => RunState::Failed {
                error: e.to_string(),
            },
        };

        // Log lifecycle event: agent completed
        info!(
            event_type = "agent.lifecycle.completed",
            agent_id = %agent.id(),
            run_id = %run_id,
            success = matches!(final_state, RunState::Completed),
            "Agent execution completed"
        );

        // Close the active-run record. Stream sequence numbers belong to the
        // emitter, not this bookkeeping record: the drain has already emitted
        // RunComplete and a separate counter would order RunError before it.
        {
            let mut runs = active_runs.write().await;
            if let Some(run) = runs.get_mut(&run_id) {
                run.state = final_state.clone();
                run.completed_at = Some(chrono::Utc::now());
                run.cancel_tx = None;
            }
        }

        // The session claim + concurrency permit (`_run_slot`) is released
        // explicitly inside each arm below — not left to drop at the end of
        // `execute()`, because the post-run continuation/steering-rescue
        // logic may re-enter `execute()` on this SAME session (a fresh run,
        // new run_id), which needs `try_claim` to succeed again.
        //
        // `Ok` arm: released right AFTER `stamp_run_meta` returns. While the
        // claim is held, no queued run on this session can append its
        // `RunStarted` ahead of this run's `AssistantRunMeta`. Before the fix,
        // the claim was released before the meta, by a single drop above this
        // match. A queued run's opener then landed first; the projector anchored the
        // meta on THAT opener, found no assistant row in the range, finalised
        // it `NoRowInRange`, and this run went unbilled until the next boot,
        // where the heal synthesizes a stamp from the run's own messages —
        // tokens only, never the meta's gauge, cost or model
        // (`session_projector::collect_run_spans`). Holding across the stamp
        // cannot deadlock: `stamp_run_meta` is one append through the session
        // actor, and nothing on that path takes the claim or the permit.
        //
        // `Err` arm: there is no meta, so the release is the arm's first
        // statement — the same lifetime the old single drop gave it.
        //
        // Pinned by `tests::execute_holds_the_run_slot_through_the_meta_stamp_
        // and_releases_it_on_both_arms` (source ordering, because the real
        // `Ok` arm needs a live orchestrator).
        let final_result = match result {
            Ok(_response) => {
                if trace_task_persisted {
                    self.persist_run_task_status(&run_id, TaskStatus::Completed)
                        .await;
                }

                let occupancy = occupancy_out.lock().ok().and_then(|g| g.clone());
                // SSOT: the harness already emitted SessionEvent::AssistantMessage for
                // `_response` (the projector writes that row). Emit run_id + occupancy so
                // the projector stamps them onto that row — preserving the Panel context
                // gauge + workspace trace across a session reload — and bills the
                // session from the run's own messages. `None` here means no gauge
                // was resolved (no usage reported, no window known), not "no
                // assistant row": the meta still goes out, gauge-less, so the
                // run_id join lands — the arms are in `stamp_run_meta`'s doc.
                let svc = crate::session::service::global_session_service();
                super::helpers::stamp_run_meta(
                    svc.as_deref(),
                    &request.session_key,
                    &run_id,
                    occupancy,
                )
                .await;
                drop(_run_slot);

                // Notify UI that the session was updated (global bus, so
                // channel-originated runs reach the Panel too). RunComplete
                // itself is single-sourced from the orchestrator drain.
                self.announce_turn_end(&request);

                // The project-folder stamp and the auto-topic — see
                // `settle::settle_first_message` for why they live in a helper
                // both arms call rather than in this one.
                self.settle_first_message(&request, is_first_message);

                // Record conversation turn for compression scheduling. Content-blind:
                // the turn-threshold cadence only. "Was this a correction worth
                // remembering?" is the model's call, via flag_user_correction (R7).
                if let Some(runtime) = &self.memory_runtime {
                    runtime.record_turn().await;
                }

                // Async session compaction (hierarchical summarization).
                // Capture this turn's project root AND scope attribution
                // BEFORE the spawn: neither the `projects::run_context` nor
                // the `crate::scope` task-local crosses a `tokio::spawn`
                // boundary (and the run-loop's own scopes are already closed
                // here), so resolving the storage agent id inside the spawned
                // task would always fall back to the base/org id while the
                // in-turn readers resolve the project- or personal-scoped id
                // — writes and reads would silently split. Mirrors the
                // workspace capture in the goal_continuation hook below.
                if let Some(ref sc) = self.session_compactor {
                    let sc = sc.clone();
                    let agent_clone = agent.clone();
                    let session_key_clone = request.session_key.clone();
                    let project_root = request.workspace_path().map(std::path::Path::to_path_buf);
                    let scope_attr = crate::scope::current_scope();
                    tokio::spawn(crate::scope::with_scope(scope_attr, async move {
                        if let Err(e) = sc
                            .post_turn_compress(
                                &agent_clone,
                                &session_key_clone,
                                project_root.as_deref(),
                            )
                            .await
                        {
                            warn!(error = %e, "Session compaction failed");
                        }
                    }));
                }

                // Autonomous-continuation hook (R7/R10-safe, opt-in).
                // Fires only when the session has a standing goal with
                // `PursuitMode::Active` that still needs more work. The whole
                // post-run decision — lazy token-baseline capture, in-flight
                // dedupe, cap enforcement, iteration bump — is ONE atomic store
                // call (`GoalStore::try_claim_continuation`) inside
                // `goal_continuation`: the clock-less sibling of the loop's
                // `try_claim_tick` just below.
                let owned_worktree = request
                    .workspace_override
                    .as_ref()
                    .is_some_and(crate::sandbox::context::ExecWorkspace::is_owned_worktree);
                if let (Some(cont_deps), false) = (self.continuation_deps.get(), owned_worktree) {
                    // Continuations can outlive a checkout owner. Only
                    // ordinary runs may publish a path to these new runs.
                    // Both continuation chains inherit this turn's policy inputs;
                    // chaining is transitive, since continuation N's own post_run
                    // reads them back out of N's metadata.
                    let policy_meta = carry_policy_metadata(&request.metadata);
                    // …and this turn's project root. It is NOT recoverable from
                    // the ambient context at hook time:
                    // `projects::run_context` is already closed by the time this
                    // hook runs. (`goal` DOES persist its own copy —
                    // `Goal.workspace` — so a goal's own continuation can
                    // rebuild it in the same project; `looping` has no such
                    // field, so a hook-less loop wake falls back to the agent
                    // workspace.) Without it an unattended continuation silently
                    // drops the project's CLAUDE.md / AGENTS.md and project
                    // skills, and its workspace_directive tells the model its cwd
                    // is the agent workspace.
                    let workspace = request.workspace_path();
                    super::goal_continuation::post_run(
                        cont_deps,
                        &self.session_manager,
                        &request.session_key,
                        &agent,
                        &policy_meta,
                        workspace,
                    )
                    .await;

                    // Loop continuation hook (see `loop_post_run`): the
                    // clock-gated sibling of the goal hook above.
                    loop_post_run(
                        cont_deps,
                        &self.session_manager,
                        &request.session_key,
                        &agent,
                        &policy_meta,
                        workspace,
                    )
                    .await;
                }

                Ok(())
            }
            Err(e) => {
                // No meta on this arm (see the release note above the match).
                drop(_run_slot);
                let task_status = match e {
                    ExecutionError::Cancelled => TaskStatus::Interrupted,
                    _ => TaskStatus::Failed,
                };
                if trace_task_persisted {
                    self.persist_run_task_status(&run_id, task_status).await;
                }

                // Render a user-facing receipt instead of the flattened
                // internal error chain: a stable code plus a short message that
                // tells the user whether retrying is worthwhile (rate-limited /
                // unreachable). The typed `e` is still returned below for
                // internal callers; only the channel presentation changes.
                // `ExecutionError::user_receipt` is the single source of truth,
                // shared with the bin-crate RPC handlers (agent.run / chat.send).
                if chat_cancellation.is_none() {
                    let (error_code, error_message) = e.user_receipt(
                        crate::gateway::i18n::Locale::from_run_metadata(&request.metadata),
                    );
                    if let Err(emit_err) = emitter
                        .emit(StreamEvent::RunError {
                            run_id: run_id.clone(),
                            seq: emitter.next_seq(),
                            error: error_message,
                            error_code: Some(error_code.to_string()),
                            // Post-admission: `RunAccepted` already seeded the index.
                            session_key: None,
                        })
                        .await
                    {
                        tracing::warn!(
                            run_id = %run_id,
                            error_code = %error_code,
                            error = %emit_err,
                            "failed to emit RunError stream event"
                        );
                    }
                }
                // The same terminal announcement the success arm makes. A run
                // that failed or was cancelled still MOVED the transcript: the
                // harness appended the user message before dispatch, and any
                // partial assistant text and the error receipt are persisted
                // too. Announcing only on success is what left every other
                // surface — a second Panel tab, a room peer, the sidebar row —
                // showing a session that visibly never changed.
                self.announce_turn_end(&request);
                // Same argument, one step further: the two FIRST-MESSAGE stamps
                // are keyed on a one-shot latch over an empty history, and the
                // harness appended this turn's user message before dispatch. So
                // a first turn that failed is not "a turn that will be retried"
                // — it is the only chance those stamps ever get. Skipping them
                // here left the conversation permanently untitled and
                // permanently unbound from the folder the user picked.
                self.settle_first_message(&request, is_first_message);
                // Preserve the typed variant so downstream callers (cron / heartbeat
                // executors) can dispatch on `ExecutionError::Timeout`,
                // `Cancelled`, etc. Collapsing to `Failed(string)` here made the
                // dedicated Timeout arms unreachable and misclassified timeouts as
                // permanent failures.
                Err(e)
            }
        };

        // Clear the session-level "running" marker now that the final assistant
        // message (or error receipt) has been persisted. This keeps the session
        // metadata from staying stuck in "running" after the turn ends.
        agent.set_session_idle(&request.session_key).await;

        // Remove from active runs after a short delay (for status queries)
        let runs_clone = active_runs.clone();
        let run_id_clone = run_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
            runs_clone.write().await.remove(&run_id_clone);
        });

        // codex `maybe_start_turn_for_pending_work` parity: a steering message
        // that landed after the harness's final follow-up check — but before
        // this run's state flipped out of `Running` above — was acknowledged
        // into the session log yet has no live loop left to answer it. The
        // state flip makes further injections impossible, so one bounded
        // re-read here closes the race: if an unanswered burst remains,
        // re-drive the loop over the existing log via the resume flow,
        // reusing this run's emitter so the answer reaches the same client.
        // Deliberately limited to `Completed` runs — a cancelled run means the
        // user asked the agent to stop, so pending messages wait for the next
        // interaction instead of restarting the loop they just killed.
        if matches!(final_state, RunState::Completed) {
            self.post_run_steering_rescue(&request, &agent, &emitter)
                .await;
        }

        final_result
    }
    /// Post-run steering rescue: when a steering burst landed after the
    /// harness's final follow-up check — but before this run's state flipped
    /// out of `Running` — it was acknowledged into the session log yet has no
    /// live loop left to answer it. One bounded re-read closes that race: if
    /// an unanswered burst remains, re-drive the loop over the existing log
    /// via the resume flow, reusing this run's emitter so the answer reaches
    /// the same client.
    ///
    /// Shared by the normal completion path and the slash fast-path
    /// completion: the fast path used to skip it, so a side question steered
    /// into a direct-tool slash command stayed unanswered until the next
    /// unrelated turn.
    ///
    /// The rescue's outcome never replaces the original run's result: the
    /// original message was already answered, and propagating e.g. a rescue
    /// `AgentBusy` (another run grabbed the freed slot — it reads the same log
    /// and covers the burst) would make the inbound router's busy/retry loop
    /// re-execute the already-answered original message. Log and swallow; the
    /// burst is never dropped — at worst it defers to the next interaction.
    /// Box::pin breaks the infinitely-sized recursive future.
    async fn post_run_steering_rescue<E: EventEmitter + Send + Sync + 'static>(
        &self,
        request: &RunRequest,
        agent: &Arc<AgentInstance>,
        emitter: &Arc<E>,
    ) {
        let Some(rescue) =
            super::steering::build_steering_rescue_request(self.orchestrator.as_ref(), request)
                .await
        else {
            return;
        };
        info!(
            session = %request.session_key.to_key_string(),
            rescue_run = %rescue.run_id,
            "post-run steering rescue: unanswered steering burst detected; re-driving loop",
        );
        let result = if let Some(receipt) =
            crate::gateway::inbound_router::current_ingress_receipt()
        {
            let cancellation = crate::gateway::execution_adapter::ChatRunCancellation::for_ingress(
                &receipt.cancellation,
            );
            Box::pin(self.execute_with_chat_cancellation(
                rescue,
                agent.clone(),
                emitter.clone(),
                Some(&cancellation),
            ))
            .await
        } else {
            Box::pin(self.execute(rescue, agent.clone(), emitter.clone())).await
        };
        if let Err(e) = result {
            warn!(
                session = %request.session_key.to_key_string(),
                error = %e,
                "post-run steering rescue run failed; burst defers to next interaction",
            );
        }
    }
}

/// Loop continuation hook, run after EVERY completed run in the session (user
/// turns included): the clock-gated sibling of `goal_continuation::post_run`.
///
/// The whole post-run decision - lazy token-baseline capture, in-flight-tick
/// dedupe, cap enforcement, counter bump - is ONE atomic registry call
/// (`try_claim_tick_bound`), so a stop/update racing this hook can never be
/// clobbered, and two completing runs can never each enqueue a parallel tick
/// chain. The snapshot read before the (awaited) token gate is only a hint;
/// the claim re-verifies the loop's identity and returns its live origin.
pub(super) async fn loop_post_run(
    cont_deps: &super::ContinuationDeps,
    session_manager: &Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
    session_key: &crate::routing::session_key::SessionKey,
    agent: &Arc<AgentInstance>,
    policy_meta: &std::collections::HashMap<String, String>,
    workspace: Option<&std::path::Path>,
) {
    if let Some(loop_reg) = crate::looping::global() {
        let session_key_str = session_key.to_key_string();
        if let Some(state) = loop_reg.get_active(&session_key_str) {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);

            // Live cumulative token total, read (await) BEFORE
            // the atomic claim; only needed when the loop
            // carries a budget — the common no-budget path
            // reads no session state. `None` → budget
            // unenforced this tick (iteration/deadline caps
            // still apply inside the claim).
            let tokens_total = if state.token_budget.is_some() {
                match session_manager.as_ref() {
                    Some(sm) => match sm.get_total_tokens(session_key).await {
                        Ok(total) => total,
                        Err(e) => {
                            warn!(error = %e, session = %session_key_str,
                                                    "loop: session token read failed; budget unenforced this tick");
                            None
                        }
                    },
                    None => None,
                }
            } else {
                None
            };

            // Bound claim: the `state` snapshot above is from
            // BEFORE the token await, and `stop`+`start` (or a
            // restart under another origin) can land inside it.
            // The registry compares the live loop's identity
            // with the snapshot's, claims, and hands back the
            // LIVE creator origin under one lock; a replaced
            // loop is dropped untouched, never claimed.
            let claimed = match loop_reg.try_claim_tick_bound(&state, tokens_total, now_ms) {
                crate::looping::BoundTick::Claimed {
                    decision,
                    origin,
                    instance,
                } => Some((decision, origin, instance)),
                crate::looping::BoundTick::Replaced => {
                    info!(session = %session_key_str,
                                        "loop: replaced/stopped during the post-run token \
                                         gate; tick dropped");
                    None
                }
            };
            if let Some((decision, live_origin, instance)) = claimed {
                match decision {
                    crate::looping::TickDecision::Fire {
                        delay_ms,
                        wake_ms,
                        prompt,
                    } => {
                        spawn_continuation_run(
                            cont_deps.registry.clone(),
                            cont_deps.adapter.clone(),
                            session_key.clone(),
                            session_key_str.clone(),
                            prompt,
                            policy_meta.clone(),
                            workspace.map(std::path::Path::to_path_buf),
                            cont_deps.event_bus.clone(),
                            session_manager.clone(),
                            Some(delay_ms),
                            ContinuationKind::Loop { wake_ms, instance },
                            // The LIVE loop CREATOR's origin as the
                            // claim returned it (never the pre-await
                            // snapshot's), not the completing run's:
                            // a later ordinary turn must not launder
                            // or narrow it.
                            live_origin,
                        );
                        info!(session = %session_key_str, delay_ms,
                                        "loop: enqueued next tick");
                    }
                    crate::looping::TickDecision::Exhausted { note } => {
                        // The claim already stored Stopped + the
                        // stop reason for loop(action='status').
                        // Mirror the tool-stop cleanup here too so
                        // the stale plan does not bleed into every
                        // later turn of this reused session (and a
                        // future start can re-plan).
                        clear_loop_welded_strategy(&session_key_str, "cap stop");
                        // Cap stops were the one silent ending —
                        // the failure path already notifies. Tell
                        // the origin channel (R5); Panel-only
                        // sessions rely on the stored stop_reason.
                        let origin =
                            match crate::gateway::event_emitter::origin_fanout::channel_registry() {
                                Some(reg) => agent
                                    .origin_route(session_key)
                                    .await
                                    .map(|(ch, conv)| (reg, ch, conv)),
                                None => None,
                            };
                        notify_origin(origin.as_ref(), format!("⏹ {note}")).await;
                        info!(session = %session_key_str, note = %note,
                                        "loop: safety cap reached, loop stopped");
                    }
                    crate::looping::TickDecision::Idle => {}
                }
            }
        }
    }
}

/// Which subsystem scheduled an autonomous continuation. Decides how a *run
/// failure* is routed: a goal continuation blocks the goal for user guidance,
/// a loop tick stops the clock-driven loop. Both leave a user-*cancelled* run
/// untouched so the next interaction resumes. Without this, the shared failure
/// path blocked only goals — a failed loop tick left the loop a stuck `Active`
/// that never re-fired (silent stall).
#[derive(Clone, Copy, Debug)]
pub(super) enum ContinuationKind {
    /// An autonomous goal continuation. Carries the wake stamped by
    /// `GoalStore::try_claim_continuation`; at fire time it must `confirm_fire`
    /// with it — a mismatch means the goal was cleared, completed or re-claimed
    /// while this continuation waited out an `AgentBusy` retry, and it must not
    /// execute (the ghost run this kills would burn a full stale LLM turn).
    Goal { wake_ms: u64 },
    /// A clock-driven loop tick. Carries the wake stamped by
    /// `LoopRegistry::try_claim_tick`; at fire time the tick must
    /// `confirm_fire` with it — a mismatch means the loop was stopped or
    /// replaced during the delay and the tick must not execute.
    Loop { wake_ms: u64, instance: u64 },
}

/// The session's bound origin channel: `(registry, channel_id, conversation_id)`.
/// Named so the continuation helpers do not each spell out the 3-tuple.
pub(super) type OriginRoute = (
    Arc<crate::gateway::channel_registry::ChannelRegistry>,
    String,
    String,
);

/// The policy-bearing subset of a run's metadata — the keys an autonomous
/// continuation MUST inherit from the conversation that spawned it.
///
/// `caller_role` drives the channel exec-tier clamp (`turn_permissions`) and the
/// config-tool operator gate (`tools/scoped/dispatch.rs`, via `TurnContext`);
/// [`CHANNEL_TOOL_PERMISSIONS_KEY`] is the originating channel's tool-permission
/// layer. Both are RESTRICTIVE inputs, and a continuation used to build its
/// metadata from scratch — so a Chat-tier Telegram conversation clamped to `Auto`
/// on its interactive turns spawned a goal continuation that ran at the
/// unclamped global tier with nobody watching. Invariant: a background run is
/// never MORE privileged than the conversation that spawned it — and, per P1
/// data isolation, never LESS situated either: [`crate::scope::OWNER_META_KEY`]
/// / [`crate::scope::SCOPE_META_KEY`] (the owner/scope attribution stamped at
/// the originating request) must inherit unchanged, so a continuation's
/// `memory.project_scoped` / retrieval / compaction reads never fall back to
/// the unscoped or wrong-owner namespace.
///
/// [`super::AUTHOR_USER_KEY`] is the fifth key (round 11, ruling R-b): the
/// ORIGINAL requester. In a project room the scope owner is the room's creator
/// and the author is whoever actually asked, so without it a continuation of
/// Bob's turn in Alice's room was charged, audited and — once
/// [`spawn_continuation_run`] resolves authority at fire time — judged as
/// Alice. Its role is still derived from that person's role AT FIRE TIME, not
/// copied from here.
///
/// Everything else is per-turn (locale / platform / busy-input mode / slash
/// mode) and is deliberately dropped. `channel_id` / `conversation_id` stay out
/// too: they are what make an approval routable, and an unattended run must keep
/// failing closed on approval-gated tools.
pub(super) fn carry_policy_metadata(
    src: &std::collections::HashMap<String, String>,
) -> std::collections::HashMap<String, String> {
    [
        "caller_role",
        super::CHANNEL_TOOL_PERMISSIONS_KEY,
        crate::scope::OWNER_META_KEY,
        crate::scope::SCOPE_META_KEY,
        super::AUTHOR_USER_KEY,
    ]
    .iter()
    .filter_map(|k| src.get(*k).map(|v| ((*k).to_string(), v.clone())))
    .collect()
}

/// Metadata of an autonomous continuation run: the inherited policy layer plus
/// the [`UNATTENDED_KEY`] marker and a `Queue` busy-input mode.
///
/// Both markers are written LAST and are therefore unconditional — an inherited
/// key can never demote a continuation to "attended" (which would let it park
/// on an approval card that nobody is there to answer) nor re-arm it as
/// `Steer`/`Interrupt`.
///
/// `Queue` is load-bearing: without it a continuation colliding with a live
/// same-session run fell into the default `Steer` mode and its machine prompt
/// (tick directive / goal AUDIT contract) was INJECTED into the user's attended
/// turn as if the user had typed it — while the designed collision path
/// (`AgentBusy` → `rearm_loop_after_busy` / `rearm_goal_after_busy`, which
/// retries the SAME claimed step without burning an iteration) sat unreachable.
/// `Queue` makes the gate return `AgentBusy` immediately, which
/// [`spawn_continuation_run`]'s failure routing turns into exactly that rearm.
///
/// [`UNATTENDED_KEY`]: super::UNATTENDED_KEY
fn continuation_metadata(
    policy_meta: std::collections::HashMap<String, String>,
) -> std::collections::HashMap<String, String> {
    let mut m = policy_meta;
    m.insert(super::UNATTENDED_KEY.to_string(), "true".to_string());
    m.insert(super::BUSY_INPUT_MODE_KEY.to_string(), "queue".to_string());
    m
}

/// The `RunRequest` one continuation fire hands the adapter, before the
/// fire-time authority gate ([`admit_continuation`]) stamps it.
fn continuation_request(
    session_key: &crate::routing::session_key::SessionKey,
    prompt: String,
    policy_meta: std::collections::HashMap<String, String>,
    workspace_override: Option<std::path::PathBuf>,
    telecom_public: Option<crate::gateway::telecom::TelecomPublicContext>,
) -> RunRequest {
    RunRequest {
        run_id: uuid::Uuid::new_v4().to_string(),
        input: prompt,
        session_key: session_key.clone(),
        timeout_secs: None,
        metadata: continuation_metadata(policy_meta),
        attachments: Vec::new(),
        pending_media: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        workspace_override: workspace_override
            .map(crate::sandbox::context::ExecWorkspace::Directory),
        max_iterations_override: None,
        model_override: None,
        // Inherited, never re-derived or widened: a continuation of a
        // public-telecom run stays under that run's public ceiling.
        telecom_public,
        telecom_authority: None,
    }
}

/// Why a continuation fire did not run: the two stopping arms of
/// [`crate::gateway::fire_gate::FireVerdict`], without its `Proceed` (which
/// [`admit_continuation`] returns as the admitted request instead).
#[derive(Debug)]
enum ContinuationStop {
    /// Deactivated / deleted — halt the pursuit and say why. `why` picks the
    /// remedy the user is told; `reason` is the verdict's own text.
    Refused {
        why: crate::scope::authority::RefusalReason,
        reason: String,
    },
    /// The users store errored (R-a) — re-arm the same step, never a failure.
    Unknown(String),
}

/// Apply the fire-time `authority` to the continuation `request` about to
/// execute (round 11, N4). `Ok` is that same request — stamped on `Granted`,
/// byte-identical on `Legacy`. The request goes in by value and comes back
/// out so the caller can only execute the admitted one: a stamp that landed
/// on any other map would be a stamp the run never sees (criterion §4).
fn admit_continuation(
    authority: crate::scope::authority::FireAuthority,
    mut request: RunRequest,
) -> Result<RunRequest, ContinuationStop> {
    use crate::gateway::fire_gate::FireVerdict;
    use crate::scope::authority::FireAuthority;
    let refusal = match &authority {
        FireAuthority::Refused(why) => Some(*why),
        _ => None,
    };
    match (
        crate::gateway::fire_gate::apply(authority, &mut request.metadata),
        refusal,
    ) {
        (FireVerdict::Proceed, _) => Ok(request),
        (FireVerdict::Refused(reason), Some(why)) => Err(ContinuationStop::Refused { why, reason }),
        (FireVerdict::Unknown(reason), _) => Err(ContinuationStop::Unknown(reason)),
        // `apply` answers Refused only for a Refused authority. Should that
        // ever stop holding, a refusal nobody can explain is "I do not know",
        // which re-arms rather than halts (criterion §8).
        (FireVerdict::Refused(reason), None) => Err(ContinuationStop::Unknown(reason)),
    }
}

/// Enqueue one autonomous continuation run (same session, same agent, given prompt).
/// Shared by goal continuations (`should_continue` / gate-failure) and loop-tick
/// continuations — eliminates the duplicate `RunRequest` construction and
/// `tokio::spawn` boilerplate. `kind` routes failure handling.
///
/// `policy_meta` is [`carry_policy_metadata`] of the originating request;
/// `workspace_override` is its project root (`None` = the agent's own
/// workspace). Both are inherited, not rebuilt: a continuation must be neither
/// more privileged NOR less situated than the conversation that spawned it —
/// dropping the root moved the run out of the project (no project CLAUDE.md /
/// AGENTS.md, no project skills) and told the model so in its
/// workspace_directive.
///
/// **Fire-time authority (round 11, N4).** After `confirm_fire`, the agent
/// lookup and the out-of-bounds check, the continuation asks
/// `scope::authority::resolve` about the person it acts for (the carried
/// author, else the carried owner). `Refused` (deactivated / deleted) halts
/// the pursuit through [`halt_on_refused_authority`]. `Unknown` (the users
/// store errored) re-arms the SAME claimed step through the busy-collision
/// re-arm, so no iteration is spent (ruling R-a). `Granted` re-stamps the
/// request (a demoted admin's continuation runs as `member`). `Legacy` is
/// byte-identical to before. The verdict-to-request step is
/// [`admit_continuation`].
///
/// `telecom_public` is the originating request's public-telecom provenance,
/// inherited verbatim (including on every busy / authority re-arm). Producers
/// that rebuild the run from storage (`goal_wait`'s hook-less wake) have none
/// to pass — see the Task 4 contract-fix report.
#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_continuation_run(
    registry: Arc<crate::gateway::agent_instance::AgentRegistry>,
    adapter: Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter>,
    session_key: crate::routing::session_key::SessionKey,
    session_key_str: String,
    prompt: String,
    policy_meta: std::collections::HashMap<String, String>,
    workspace_override: Option<std::path::PathBuf>,
    event_bus: Option<Arc<crate::gateway::event_bus::GatewayEventBus>>,
    // A clone of the engine's shared session-store handle — the SAME instance
    // every `AgentInstance::session_store` clones from (see `start`'s single
    // `session_store` variable). Threaded through so the agent-miss branch
    // below can resolve an origin channel WITHOUT a live agent, for the one
    // ending (Goal `OutOfBounds`) that must notify but has nothing else to
    // notify with once the agent is gone. `ContinuationKind::Loop` ignores it
    // — it has no analogous origin-resolution need on this path.
    session_manager: Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
    delay_ms: Option<u64>,
    kind: ContinuationKind,
    telecom_public: Option<crate::gateway::telecom::TelecomPublicContext>,
) {
    // Prompt cloned (not moved) so the AgentBusy retry below can re-enqueue
    // the SAME tick prompt without recomputing it.
    let cont_request = continuation_request(
        &session_key,
        prompt.clone(),
        policy_meta.clone(),
        workspace_override.clone(),
        telecom_public.clone(),
    );
    let cont_agent_id = session_key.agent_id().to_string();
    let receipt = crate::gateway::inbound_router::current_ingress_receipt();
    let inherited = receipt.clone();
    let continuation = async move {
        if receipt.as_ref().is_some_and(|receipt| !receipt.is_live()) {
            return;
        }
        // Loop cadence: wait the requested delay before this tick fires. Goal
        // continuations pass None (immediate); loop ticks pass Some(interval).
        if let Some(d) = delay_ms {
            tokio::time::sleep(std::time::Duration::from_millis(d)).await;
        }
        // Fire-time gate: the stored state may have changed during the delay —
        // loop(stop) / a cap stop / a fresh start supersede a tick; goal(clear),
        // a completion, or a stale-grace re-claim supersede a continuation.
        // Without the atomic confirm, a superseded run still burned one full
        // stale LLM turn (the ghost run).
        //
        // `goal_out_of_bounds_note` defers the OutOfBounds notice past the
        // agent lookup below: the common-path origin resolution goes through
        // `cont_agent`, which does not exist yet at this point, and
        // duplicating that lookup here would diverge from the single
        // agent-miss handling underneath (which has its own store-based
        // fallback for exactly the case where `cont_agent` never shows up).
        let mut goal_out_of_bounds_note: Option<String> = None;
        match kind {
            ContinuationKind::Loop { wake_ms, instance } => {
                let confirmed = crate::looping::global()
                    .is_some_and(|reg| reg.confirm_fire_for(&session_key_str, wake_ms, instance));
                if !confirmed {
                    info!(session = %session_key_str,
                        "loop: tick superseded during its delay (loop stopped or replaced); skipping");
                    return;
                }
            }
            ContinuationKind::Goal { wake_ms } => {
                let decision = crate::goal::global().map(|store| {
                    store.confirm_fire_for_origin(
                        &session_key_str,
                        wake_ms,
                        super::goal_continuation::now_ms(),
                        telecom_public.as_ref(),
                    )
                });
                match decision {
                    Some(Ok(crate::goal::FireDecision::Proceed)) => {}
                    Some(Ok(crate::goal::FireDecision::OutOfBounds { note })) => {
                        goal_out_of_bounds_note = Some(note);
                    }
                    _ => {
                        info!(session = %session_key_str,
                            "goal pursuit: continuation superseded (goal cleared, completed or re-claimed); skipping");
                        return;
                    }
                }
            }
        }
        let Some(cont_agent) = registry.get(&cont_agent_id).await else {
            // The agent was deleted between claim and fire. A bare skip would
            // leave the goal/loop Active-forever: the pending marker was just
            // cleared by confirm_fire, claims only happen post-run, and no run
            // can ever happen on this session again — so nothing re-claims,
            // `goal(action='list')` keeps showing a live pursuit from every
            // other session (dishonest), and the welded strategy row leaks.
            // Terminate honestly per kind instead. The stored stop reason /
            // blocked note is the surviving signal (R5) either way.
            //
            // Compound race: the wake also landed out of bounds. `confirm_fire`
            // already persisted the deadline note on the (now Blocked) goal, but
            // that note would otherwise vanish from THIS run entirely — the
            // generic warn below only names "agent no longer exists", and the
            // Goal-kind block below is a no-op once the goal is already Blocked
            // (`block_if_active` requires Active). Origin resolution normally
            // goes through `cont_agent`, which does not exist in this branch —
            // but the origin lives in the session STORE, not the agent, and
            // `session_manager` is a clone of that same shared store, so
            // `origin_of_via_store` still resolves and pushes it. Only when
            // that handle or the session's origin metadata itself is
            // unavailable does this fall back to a log line.
            if let Some(note) = &goal_out_of_bounds_note {
                // Through the shared ladder, which keeps its own named floor
                // when nothing is reachable. `registry` is handed to it even
                // though the lookup just missed: the ladder's shape is the
                // single source, and one extra miss on a terminal path is
                // cheaper than a fourth divergent copy of it.
                if super::goal_continuation::notify_goal_stop(
                    &registry,
                    session_manager.as_ref(),
                    &session_key_str,
                    note,
                )
                .await
                {
                    info!(session = %session_key_str, note = %note,
                        "goal pursuit: wake landed past the wall-clock bound; goal blocked \
                         (agent also gone — notified via the session-store origin)");
                }
            }
            warn!(
                agent_id = %cont_agent_id,
                session = %session_key_str,
                kind = ?kind,
                "continuation: agent no longer exists — terminating instead of skipping"
            );
            match kind {
                ContinuationKind::Loop { instance, .. } => {
                    halt_loop_on_agent_miss(&session_key_str, instance, &cont_agent_id);
                }
                ContinuationKind::Goal { .. } => {
                    if let Some(store) = crate::goal::global() {
                        let note = format!(
                            "Autonomous pursuit halted: agent '{cont_agent_id}' no longer \
                             exists. Re-set the goal in a session of an existing agent to \
                             continue."
                        );
                        match store.block_if_active(
                            &session_key_str,
                            &note,
                            super::goal_continuation::now_ms(),
                        ) {
                            Ok(true) => {
                                super::goal_continuation::clear_goal_welded_strategy(
                                    &session_key_str,
                                );
                            }
                            Ok(false) => {}
                            Err(e) => warn!(error = %e, session = %session_key_str,
                                "goal pursuit: failed to block goal after agent deletion"),
                        }
                    }
                }
            }
            return;
        };
        if let Some(note) = goal_out_of_bounds_note {
            // The bound elapsed while this continuation waited. The store
            // already Blocked the goal; push the same notice the `Exhausted`
            // claim decision would (R5 — an autonomous ending must never be
            // silent), and drop the welded plan like every other terminal end.
            super::goal_continuation::clear_goal_welded_strategy(&session_key_str);
            info!(session = %session_key_str, note = %note,
                "goal pursuit: wake landed past the wall-clock bound; goal blocked");
            let origin = super::goal_continuation::origin_of(&cont_agent, &session_key).await;
            notify_origin(origin.as_ref(), format!("⏹ {note}")).await;
            return;
        }
        // G1: resolve the session's bound origin channel once — used both to
        // fan the continuation's final reply out to it (Telegram/Slack) and,
        // on failure, to deliver the halt notice (G3). `None` for Panel-only
        // (`gui:chat`) sessions, which still get live event-bus streaming.
        let origin: Option<OriginRoute> =
            match crate::gateway::event_emitter::origin_fanout::channel_registry() {
                Some(reg) => cont_agent
                    .origin_route(&session_key)
                    .await
                    .map(|(ch, conv)| (reg, ch, conv)),
                None => None,
            };
        // Fire-time authority (round 11): the person this continuation acts
        // for may have been deactivated, deleted or demoted since the step
        // was claimed. Resolved HERE — after confirm_fire cleared the pending
        // marker, which is exactly the state the busy re-arm below needs. The
        // request is moved through `admit_continuation` and shadowed, so only
        // the admitted (stamped) request can reach the adapter.
        let authority = crate::scope::authority::resolve(
            &crate::gateway::fire_gate::subject_from_metadata(&policy_meta),
        );
        let cont_request = match admit_continuation(authority, cont_request) {
            Ok(admitted) => admitted,
            Err(ContinuationStop::Refused { why, reason }) => {
                warn!(session = %session_key_str, kind = ?kind, reason = %reason,
                    "continuation: authority refused at fire time; halting");
                halt_on_refused_authority(kind, &session_key_str, why, &reason, origin.as_ref())
                    .await;
                return;
            }
            Err(ContinuationStop::Unknown(reason)) => {
                // "I could not look" is not a failure (criteria §8 / §15): no
                // failure routing, no halt — re-arm the same claimed step.
                warn!(session = %session_key_str, kind = ?kind, reason = %reason,
                    "continuation: authority unknown at fire time; re-arming the same step");
                let rearmed = match kind {
                    ContinuationKind::Loop { instance, .. } => rearm_loop_after_busy(
                        &session_key_str,
                        instance,
                        origin.as_ref(),
                        "authority unknown",
                    )
                    .await
                    .map(|(d, w)| {
                        (
                            d,
                            ContinuationKind::Loop {
                                wake_ms: w,
                                instance,
                            },
                        )
                    }),
                    ContinuationKind::Goal { .. } => {
                        super::goal_continuation::rearm_goal_after_busy(
                            &session_key_str,
                            origin.as_ref(),
                            telecom_public.as_ref(),
                            "authority unknown",
                        )
                        .await
                        .map(|(d, w)| (d, ContinuationKind::Goal { wake_ms: w }))
                    }
                };
                if let Some((delay_ms, next_kind)) = rearmed {
                    // The UNSTAMPED policy map: the next fire resolves again
                    // from the carried facts.
                    spawn_continuation_run(
                        registry.clone(),
                        adapter.clone(),
                        session_key.clone(),
                        session_key_str.clone(),
                        prompt.clone(),
                        policy_meta.clone(),
                        workspace_override.clone(),
                        event_bus.clone(),
                        session_manager.clone(),
                        Some(delay_ms),
                        next_kind,
                        telecom_public.clone(),
                    );
                }
                return;
            }
        };
        // Kept for the AgentBusy retry re-spawn (the original is consumed by
        // the emitter construction just below). `policy_meta` must be carried
        // too — without it the FIRST busy-retry silently drops the inherited
        // clamp and channel permission layer. Same for the project root: a
        // busy-retried tick that rebuilds it as `None` lands outside the project
        // just as surely as the first spawn did.
        let retry_bus = event_bus.clone();
        let retry_policy_meta = policy_meta;
        let retry_workspace = workspace_override;
        let retry_telecom_public = telecom_public;
        // G1: broadcast the continuation live (Panel + `aleph watch`) via the
        // gateway event bus when one is wired; fall back to collect-and-drop in
        // tests / non-gateway contexts so those paths stay behavior-identical.
        let base: Arc<dyn EventEmitter + Send + Sync> = match event_bus {
            Some(bus) => Arc::new(crate::gateway::event_emitter::GatewayEventEmitter::new(bus)),
            None => Arc::new(crate::gateway::event_emitter::CollectingEventEmitter::new()),
        };
        // Mirror handlers::agent / subagent_announce: fan the final reply out to
        // the origin channel when one is bound (delivery errors are swallowed by
        // the decorator — a failed delivery must never mis-mark goal progress).
        let emitter: Arc<dyn EventEmitter + Send + Sync> = match &origin {
            Some((reg, ch, conv)) => Arc::new(
                crate::gateway::event_emitter::origin_fanout::OriginFanoutEmitter::new(
                    base,
                    reg.clone(),
                    ch.clone(),
                    conv.clone(),
                )
                .with_derived_origin(),
            ),
            None => base,
        };
        let result = if let Some(receipt) = receipt {
            let cancellation = crate::gateway::execution_adapter::ChatRunCancellation::for_ingress(
                &receipt.cancellation,
            );
            adapter
                .execute_chat_run(cont_request, cont_agent, emitter, cancellation)
                .await
        } else {
            adapter.execute(cont_request, cont_agent, emitter).await
        };
        if let Err(e) = result {
            // A cancelled run means the user interrupted — leave the goal/loop
            // as-is so the next interaction resumes (same rationale as the
            // post-run steering rescue's Completed-only guard). Any other
            // failure ends the silent stall: block the goal / stop the loop and
            // notify, so unattended work never dies as a stuck `Active`.
            // Set by whichever arm decided this continuation should fire again
            // after a wait — a busy-collision re-arm, or a transient-provider
            // park. Both go through the ONE `spawn_continuation_run` call at
            // the end of this block, so a second re-arm reason can never grow a
            // second, subtly different scheduler call.
            let mut respawn: Option<(u64, ContinuationKind)> = None;
            if matches!(e, ExecutionError::Cancelled) {
                info!(session = %session_key_str, kind = ?kind,
                    "continuation cancelled by user");
            } else if matches!(e, ExecutionError::AgentBusy(_)) {
                // A scheduling collision, not a pursuit failure: another run of
                // this session held the slot when this one fired (commonly a
                // queued user message that won the race for the just-freed
                // slot). The iteration was already spent at claim time, so
                // BOTH kinds re-arm the SAME claimed run with a short retry
                // delay (atomic in the store/registry, no second bump) and
                // re-enqueue. Dropping it instead — what goals used to do —
                // burned an autonomous step for zero work, and stalled the
                // pursuit outright whenever the colliding run then failed (a
                // failed run never reaches the continuation hook, so nothing
                // re-armed the goal).
                let (delay_ms, next_kind) = match kind {
                    ContinuationKind::Loop { instance, .. } => match rearm_loop_after_busy(
                        &session_key_str,
                        instance,
                        origin.as_ref(),
                        "agent busy",
                    )
                    .await
                    {
                        Some((delay_ms, wake_ms)) => {
                            (Some(delay_ms), ContinuationKind::Loop { wake_ms, instance })
                        }
                        None => (None, kind),
                    },
                    ContinuationKind::Goal { .. } => {
                        match super::goal_continuation::rearm_goal_after_busy(
                            &session_key_str,
                            origin.as_ref(),
                            retry_telecom_public.as_ref(),
                            "agent busy",
                        )
                        .await
                        {
                            Some((delay_ms, wake_ms)) => {
                                (Some(delay_ms), ContinuationKind::Goal { wake_ms })
                            }
                            None => (None, kind),
                        }
                    }
                };
                if let Some(delay_ms) = delay_ms {
                    respawn = Some((delay_ms, next_kind));
                }
            } else {
                match kind {
                    ContinuationKind::Goal { .. } => {
                        warn!(error = %e, session = %session_key_str,
                            "goal pursuit: continuation run failed; blocking goal for user guidance");
                        super::goal_continuation::block_goal_on_failure(
                            &session_key_str,
                            &e,
                            origin.as_ref(),
                        )
                        .await;
                    }
                    ContinuationKind::Loop { instance, .. } => {
                        match park_loop_on_transient_failure(
                            &session_key_str,
                            instance,
                            &e,
                            origin.as_ref(),
                        )
                        .await
                        {
                            TransientPark::Rearmed { delay_ms, wake_ms } => {
                                respawn =
                                    Some((delay_ms, ContinuationKind::Loop { wake_ms, instance }));
                            }
                            // The park path already ended (or found nothing to
                            // end) and said so — stopping again here would push
                            // a second, contradictory notice.
                            TransientPark::Ended => {}
                            TransientPark::NotTransient => {
                                warn!(error = %e, session = %session_key_str,
                                    "loop: tick run failed; stopping loop for user guidance");
                                stop_loop_on_failure(
                                    &session_key_str,
                                    instance,
                                    &e,
                                    origin.as_ref(),
                                )
                                .await;
                            }
                        }
                    }
                }
            }
            if let Some((delay_ms, next_kind)) = respawn {
                spawn_continuation_run(
                    registry.clone(),
                    adapter.clone(),
                    session_key.clone(),
                    session_key_str.clone(),
                    prompt.clone(),
                    retry_policy_meta.clone(),
                    retry_workspace.clone(),
                    retry_bus.clone(),
                    session_manager.clone(),
                    Some(delay_ms),
                    next_kind,
                    retry_telecom_public.clone(),
                );
            }
        }
    };
    tokio::spawn(crate::gateway::inbound_router::with_ingress_receipt(
        inherited,
        continuation,
    ));
}

/// Loop sibling of [`super::goal_continuation::rearm_goal_after_busy`]: a woken
/// tick could not run — it lost the session run-slot (`AgentBusy`), or its
/// authority could not be established (`cause`). Re-arm the SAME tick with a
/// short retry delay; or, when a cap tripped during the collision, clear the
/// loop-welded strategy and notify the origin — mirroring [`stop_loop_on_failure`]
/// — so a cap-trip during a busy collision never leaves the loop a silently
/// dormant `Active` that `loop(action='status')` then misreports. Returns
/// `(delay_ms, wake_ms)` to re-spawn, else `None`.
///
/// `instance` is the loop incarnation the tick was claimed for
/// ([`crate::looping::LoopState::instance`]): the re-arm runs only against that
/// incarnation (`rearm_after_busy_for`, checked under the registry lock). A
/// tick's pending marker is already cleared by the time it can be busy, so a
/// loop stopped+restarted - possibly under a different telecom origin - during
/// the busy window looks exactly like "ours, ready to re-arm" without it; the
/// re-spawned tick would then carry the OLD creator origin onto the NEW loop.
/// A mismatch is a [`crate::looping::RearmDecision::Drop`]: nothing written.
pub(super) async fn rearm_loop_after_busy(
    session_key_str: &str,
    instance: u64,
    origin: Option<&OriginRoute>,
    cause: &'static str,
) -> Option<(u64, u64)> {
    let reg = crate::looping::global()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    match reg.rearm_after_busy_for(session_key_str, now, instance) {
        crate::looping::RearmDecision::Retry { delay_ms, wake_ms } => {
            info!(session = %session_key_str, delay_ms, cause,
                "loop: tick could not run at fire; re-armed the tick with a retry delay");
            Some((delay_ms, wake_ms))
        }
        crate::looping::RearmDecision::Exhausted { note } => {
            // rearm_after_busy already marked the loop Stopped with `note`.
            // Mirror stop_loop_on_failure's cleanup: clear the loop-welded
            // Strategy so the stale plan neither bleeds into later turns nor
            // blocks a future re-plan, then tell the user (R5).
            clear_loop_welded_strategy(session_key_str, "cap-trip stop");
            notify_origin(origin, format!("⏹ {note}")).await;
            info!(session = %session_key_str, note = %note, cause,
                "loop: cap tripped while re-arming a tick that could not run; loop stopped");
            None
        }
        crate::looping::RearmDecision::Drop => {
            info!(session = %session_key_str, cause,
                "loop: tick could not run at fire; loop no longer active, re-claimed, or superseded — tick dropped");
            None
        }
    }
}

/// The agent-miss ending of a loop tick: stop the loop the tick was claimed
/// for and drop its welded strategy. Fenced to `instance` under the registry
/// lock (`transition_for`): the agent lookup is an await, so the loop may have
/// been stopped and restarted meanwhile, and a stale tick must not stop the
/// replacement. The strategy is cleared only when this call really stopped the
/// loop. Returns whether it did.
pub(super) fn halt_loop_on_agent_miss(
    session_key_str: &str,
    instance: u64,
    agent_id: &str,
) -> bool {
    let Some(reg) = crate::looping::global() else {
        return false;
    };
    let applied = matches!(
        reg.transition_for(
            session_key_str,
            instance,
            crate::looping::LoopStatus::Stopped,
            Some(format!("Halted: agent '{agent_id}' no longer exists")),
        ),
        crate::looping::TransitionOutcome::Applied { .. }
    );
    if applied {
        // Mirror the tool-stop cleanup: clear the welded strategy so the stale
        // plan cannot bleed into a future session under a recreated agent.
        clear_loop_welded_strategy(session_key_str, "agent-miss stop");
    }
    applied
}

/// Terminate a continuation whose person was DEFINITELY refused at fire time
/// (deactivated or deleted — `FireVerdict::Refused`). The same two
/// lifecycle writes as the agent-miss arm above, with two differences:
///
/// - a loop is PAUSED, not stopped — caps, tick count, prompt and cadence
///   survive, so reactivating the person plus `loop(action='resume')` brings
///   it back. The agent-miss arm stops because the agent will never return;
///   a person can.
/// - the welded strategy is kept for the same reason.
///
/// Both push the reason to the origin channel (R5 — an autonomous ending is
/// never silent), with the remedy that fits `why`: a deactivated person can be
/// reactivated; a deleted one cannot, and no verb reassigns a pursuit's pinned
/// author, so the only exit is to stop it and start a new one as a current
/// user (the dispatcher's `refusal_text` says the same).
pub(super) async fn halt_on_refused_authority(
    kind: ContinuationKind,
    session_key_str: &str,
    why: crate::scope::authority::RefusalReason,
    reason: &str,
    origin: Option<&OriginRoute>,
) {
    use crate::scope::authority::RefusalReason;
    match kind {
        ContinuationKind::Loop { instance, .. } => {
            let Some(reg) = crate::looping::global() else {
                return;
            };
            let note = match why {
                RefusalReason::Deactivated => format!(
                    "Paused: {reason}. An administrator must reactivate that person before \
                     this loop can resume."
                ),
                RefusalReason::Gone => format!(
                    "Paused: {reason}. That person no longer exists, so this loop can never run \
                     as them. Stop it and set a new loop as a current user."
                ),
            };
            if matches!(
                // Fenced to the claimed incarnation: the authority lookup is an
                // await, and a stale tick must not pause a replacement loop.
                reg.transition_for(
                    session_key_str,
                    instance,
                    crate::looping::LoopStatus::Paused,
                    Some(note.clone())
                ),
                crate::looping::TransitionOutcome::Applied { .. }
            ) {
                notify_origin(origin, format!("⏸ {note}")).await;
            }
        }
        ContinuationKind::Goal { .. } => {
            let Some(store) = crate::goal::global() else {
                return;
            };
            let note = match why {
                RefusalReason::Deactivated => format!(
                    "Autonomous pursuit halted: {reason}. An administrator must reactivate \
                     that person, then set the goal back to active, before it can continue."
                ),
                RefusalReason::Gone => format!(
                    "Autonomous pursuit halted: {reason}. That person no longer exists, so \
                     this goal can never run as them. Stop it and set a new goal as a current \
                     user."
                ),
            };
            match store.block_if_active(session_key_str, &note, super::goal_continuation::now_ms())
            {
                Ok(true) => notify_origin(origin, format!("⏹ {note}")).await,
                Ok(false) => {}
                Err(e) => warn!(error = %e, session = %session_key_str,
                    "goal pursuit: failed to block goal after an authority refusal"),
            }
        }
    }
}

/// What [`park_loop_on_transient_failure`] did with a failed tick, so the
/// caller neither double-notifies nor stops a loop the park path already ended.
enum TransientPark {
    /// Same tick re-armed; re-spawn it after `delay_ms` confirming `wake_ms`.
    Rearmed { delay_ms: u64, wake_ms: u64 },
    /// Handled and finished here: a cap tripped while the provider was down (the
    /// registry stopped the loop with its reason and the user was told), or
    /// there was no claimable loop left to park. Either way the caller must not
    /// stop it again.
    Ended,
    /// Not a transient provider failure — the caller owns the verdict.
    NotTransient,
}

/// Default park when a transient tick failure carries no `Retry-After`. Same
/// value the goal side uses (`goal_continuation::TRANSIENT_PARK_FALLBACK_MS`):
/// this is one question — "how long is it sane to wait out a provider the whole
/// fallback chain just failed on" — and the two continuation kinds must not
/// answer it differently.
const LOOP_TRANSIENT_PARK_FALLBACK_MS: u64 = 300_000;

/// Ceiling on a single transient park, even when the provider's own
/// `Retry-After` asks for more. See the goal sibling for the derivation
/// (`providers::failover::MAX_COOLDOWN`); must stay `>=`
/// [`LOOP_TRANSIENT_PARK_FALLBACK_MS`].
const LOOP_TRANSIENT_PARK_MAX_MS: u64 = 600_000;

/// A tick run failed with something that is not a cancellation and not a busy
/// collision. Route it by what KIND of failure it was, exactly as the goal side
/// does: [`ExecutionError::receipt_kind`] is already the single source three
/// user surfaces read, and its own doc records that a rate-limit or network
/// signature at THIS layer means every provider and model in the chain was
/// tried — so the failure is genuinely transient and "retry soon" is the right
/// answer, not `Stopped`.
///
/// Stopping was a verdict on a 429: a watch loop the user set for the week died
/// permanently on one minute of provider trouble, and `loop(action='status')`
/// reported "Halted by an error" as if the work itself had failed.
///
/// The park re-uses [`crate::looping::LoopRegistry::rearm_after_interruption`] —
/// the same atomic re-arm the busy collision takes, with the provider's own
/// backoff instead of the fixed 30 s — so a parked tick is bounded by the two
/// caps that already guard a re-armed tick (`exhausted` and, projected onto the
/// retry wake, `fires_out_of_bounds`) rather than by a new set of rules.
///
/// **New exposure this opens.** Two paths run for the first time here:
/// * `RearmDecision::Exhausted` is now reachable from a FAILURE, not only from
///   a busy collision. A loop whose deadline elapsed while its provider was
///   down now ends as "reached its time limit" — the true cause — instead of
///   "halted by an error".
/// * A multi-hour outage can park the SAME tick many times in a row (each park
///   costs no iteration: the tick was counted at claim). `fires_out_of_bounds`
///   is therefore load-bearing for the first time — it is what keeps that chain
///   from re-arming a tick that would wake past `timeout_minutes`. A loop with
///   NO deadline and no iteration cap left will retry for as long as the
///   provider stays down, which is the intended reading of an unbounded loop.
async fn park_loop_on_transient_failure(
    session_key_str: &str,
    instance: u64,
    error: &ExecutionError,
    origin: Option<&OriginRoute>,
) -> TransientPark {
    let kind = error.receipt_kind();
    if !kind.is_transient() {
        return TransientPark::NotTransient;
    }
    let Some(reg) = crate::looping::global() else {
        return TransientPark::NotTransient;
    };
    // The hint rides the flattened provider error chain, the same string the
    // classifier above read. Bounding it is not a second answer to the goal
    // side's question — it is literally the same function.
    let hint = crate::providers::llm_retry::extract_retry_after_str(&format!("{error}"));
    let delay_ms = crate::goal::pursuit::bound_transient_park_delay_ms(
        hint,
        LOOP_TRANSIENT_PARK_FALLBACK_MS,
        LOOP_TRANSIENT_PARK_MAX_MS,
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    match reg.rearm_after_interruption_for(session_key_str, now, delay_ms, instance) {
        crate::looping::RearmDecision::Retry { delay_ms, wake_ms } => {
            // Deliberately NOT clearing the welded strategy: a provider outage
            // did not invalidate the plan.
            info!(session = %session_key_str, code = kind.code(), delay_ms,
                "loop: transient provider failure at tick; parked for retry");
            notify_origin(
                origin,
                format!(
                    "⏸ Timer loop paused on a transient provider failure ({}); \
                     retrying in ~{}.",
                    kind.code(),
                    crate::looping::types::fmt_duration_ms(delay_ms)
                ),
            )
            .await;
            TransientPark::Rearmed { delay_ms, wake_ms }
        }
        crate::looping::RearmDecision::Exhausted { note } => {
            // The registry already marked the loop Stopped with `note`; mirror
            // the other authoritative endings' cleanup and tell the user (R5).
            clear_loop_welded_strategy(session_key_str, "transient-park cap-trip stop");
            notify_origin(origin, format!("⏹ {note}")).await;
            info!(session = %session_key_str, note = %note,
                "loop: cap tripped while parking a transient failure; loop stopped");
            TransientPark::Ended
        }
        crate::looping::RearmDecision::Drop => {
            // No claimable loop left — stopped by the user, gone, or already
            // re-claimed. Stopping it again would clobber nothing but the
            // notice would be a false alarm, so stay silent (the goal side's
            // `Ok(false)` arm reads the same way).
            info!(session = %session_key_str,
                "loop: transient tick failure but the loop is no longer claimable — dropped");
            TransientPark::Ended
        }
    }
}

/// Loop sibling of [`block_goal_on_failure`]: when a clock-driven loop tick run
/// fails (non-cancellation, non-busy, and not one of the transient provider
/// failures [`park_loop_on_transient_failure`] parks), mark the loop `Stopped`
/// and best-effort notify the origin channel. Without this, a failed tick left
/// the loop a stuck `Active` in the registry that the continuation hook never
/// re-fired (it only runs on a run's success path) — a silent stall where
/// `loop(action='status')` lies.
pub(super) async fn stop_loop_on_failure(
    session_key_str: &str,
    instance: u64,
    error: &ExecutionError,
    origin: Option<&OriginRoute>,
) {
    let reason: String = format!("{error}").chars().take(300).collect();
    let Some(reg) = crate::looping::global() else {
        return;
    };
    // `transition_for` is fenced to the incarnation the failed tick was claimed
    // for (the run is an await, so the loop may have been stopped and restarted
    // since) and, like `transition`, refuses a move out of the terminal
    // `Stopped`. Only a stop THIS call performed clears the strategy and
    // notifies: a replacement loop, or one the user already stopped, gets
    // neither a stale "halted on an error" notice nor a cleared plan. The
    // stored reason explains the halt to loop(action='status') even for
    // Panel-only sessions with no origin channel to receive the notice.
    if matches!(
        reg.transition_for(
            session_key_str,
            instance,
            crate::looping::LoopStatus::Stopped,
            Some(format!("Halted by an error: {reason}")),
        ),
        crate::looping::TransitionOutcome::Applied { .. }
    ) {
        // Mirror the tool-stop cleanup (loop_manage stop): clear the
        // loop-welded Strategy so the stale plan neither bleeds into
        // later turns nor blocks a future start from re-planning.
        clear_loop_welded_strategy(session_key_str, "failure stop");
        notify_origin(
            origin,
            format!("⚠️ Your timer loop halted on an error and was stopped: {reason}"),
        )
        .await;
    }
}

/// Best-effort deliver a continuation stop/halt notice to the session's bound
/// origin channel (R5). Shared by both the loop endings (failure stop +
/// cap-exhaustion stop) and the goal endings (failure block + cap/deadline/
/// budget exhaustion block) so every unattended ending is equally visible;
/// Panel-only sessions have no origin and rely on the stored stop reason
/// (loop) / blocked note (goal).
pub(super) async fn notify_origin(origin: Option<&OriginRoute>, text: String) {
    if let Some((reg, ch, conv)) = origin {
        // The THIRD unattended-output leg. Two are wrapped in `run_loop::inner`
        // — `RedactingEmitter` (the event/channel leg) and
        // `UnattendedRedactingSink` (the trace leg) — and they agree byte for
        // byte. This one bypassed both: it calls `ChannelRegistry::send`
        // directly, and its callers push run-derived error text
        // (`goal_continuation` formats the raw provider error, truncates it to
        // 300 chars, and sends "⚠️ Autonomous pursuit of your standing goal
        // halted: {reason}" to Telegram or Slack).
        //
        // That this string class carries secrets is not a new judgement: the
        // emitter leg already masks `RunError.error` / `RunRetrying.reason`,
        // with the comment "Provider failures do echo request material, so this
        // is not identifier-only." Same class of string, same destination, one
        // leg masked and two not — §5.1's recurrence shape, second occurrence.
        //
        // Masked HERE rather than at the five call sites: every caller of this
        // function is a continuation notice, i.e. unattended by construction,
        // so there is no attended path to charge for it.
        //
        // The class is closed too, as of `[[security.mask_patterns]]`: the
        // vendor list is still a fixed floor, but an operator's own
        // non-vendor-shaped credential can now be named in config and is
        // installed onto the TYPE, so this leg picks it up without this call
        // site being touched.
        let masker = crate::exec::masker::SecretMasker::new();
        let msg = crate::gateway::channel::OutboundMessage::text(conv.clone(), masker.mask(&text));
        if let Err(e) = reg
            .send_derived_origin_reported(
                &crate::gateway::channel::ChannelId::new(ch.clone()),
                msg,
                crate::gateway::inbound_router::current_ingress_receipt(),
            )
            .await
            .result
        {
            warn!(channel = %ch, error = %e, "continuation: failed to deliver origin notice");
        }
    }
}

/// Clear the loop-welded Strategy for a session (best-effort). Gateway-side
/// single source for every authoritative loop ending here — cap-exhaustion
/// stop, cap-trip during a busy rearm, and failure stop — so the stale plan
/// neither bleeds into later plain turns of this reused session nor blocks a
/// future `start` from re-planning. The tool-side endings (`loop stop`, and
/// `start` claiming a fresh plan slot) clear the same key in
/// `builtin_tools/loop_manage.rs`. Mirrors
/// `goal_continuation::clear_goal_welded_strategy` (the continuation siblings
/// keep parity).
pub(super) fn clear_loop_welded_strategy(session: &str, context: &str) {
    if let Some(strat) = crate::strategy::global() {
        if let Err(e) = strat.delete(&crate::strategy::loop_key(session)) {
            info!(session = %session, error = %e, context,
                "loop: failed to delete welded strategy (ignored)");
        }
    }
}

#[cfg(test)]
mod naked_loop_planner_tests {
    use super::*;
    use crate::routing::session_key::SessionKey;

    #[test]
    fn gate_fires_for_human_first_message() {
        let k = SessionKey::main("a");
        assert!(naked_loop_planner_should_fire(
            &k,
            true,
            false,
            "research X and email Bob"
        ));
    }

    #[test]
    fn gate_excludes_slash_command_input() {
        // `/loop`·`/goal` fall through the fast path on purpose (their first
        // tick/pursuit is scheduled by the completion hook) — the naked-loop
        // planner must not plan over raw slash syntax; they run their own
        // planners, and double-planning would weld a stale session Strategy.
        let k = SessionKey::main("a");
        assert!(!naked_loop_planner_should_fire(
            &k,
            true,
            false,
            "/loop watch CI every 5m"
        ));
        assert!(!naked_loop_planner_should_fire(
            &k,
            true,
            false,
            "  /goal x"
        ));
    }

    #[test]
    fn gate_excludes_non_first_message() {
        let k = SessionKey::main("a");
        assert!(!naked_loop_planner_should_fire(&k, false, false, "hi"));
    }

    #[test]
    fn gate_excludes_automated_origins() {
        // cron + group-chat member runs use Task keys; subagent/ephemeral too.
        let cron = SessionKey::task("a", "cron", "job-1");
        let team = SessionKey::task("a", "team_chat", "team-1");
        let eph = SessionKey::ephemeral("a");
        let sub = SessionKey::subagent(SessionKey::main("a"), "s");
        assert!(!naked_loop_planner_should_fire(
            &cron,
            true,
            false,
            "do a thing"
        ));
        assert!(!naked_loop_planner_should_fire(
            &team,
            true,
            false,
            "do a thing"
        ));
        assert!(!naked_loop_planner_should_fire(
            &eph,
            true,
            false,
            "do a thing"
        ));
        assert!(!naked_loop_planner_should_fire(
            &sub,
            true,
            false,
            "do a thing"
        ));
    }

    #[test]
    fn gate_excludes_resume_and_empty() {
        let k = SessionKey::main("a");
        assert!(!naked_loop_planner_should_fire(&k, true, true, "x")); // resume
        assert!(!naked_loop_planner_should_fire(&k, true, false, "   ")); // whitespace
    }

    #[test]
    fn continuation_metadata_is_unattended_and_queues_on_collision() {
        // LOOP4-STEER-1 contract: an autonomous continuation must never steer
        // (inject its machine prompt into a live attended run) nor interrupt —
        // a collision must surface as AgentBusy so the rearm path retries the
        // same claimed step. Both markers must also override inherited values.
        let mut inherited = std::collections::HashMap::new();
        inherited.insert(
            crate::gateway::execution_engine::BUSY_INPUT_MODE_KEY.to_string(),
            "interrupt".to_string(),
        );
        let m = continuation_metadata(inherited);
        assert_eq!(
            crate::gateway::execution_engine::BusyInputMode::from_metadata(&m),
            crate::gateway::execution_engine::BusyInputMode::Queue,
        );
        assert_eq!(
            m.get(crate::gateway::execution_engine::UNATTENDED_KEY)
                .map(String::as_str),
            Some("true"),
        );
    }

    #[test]
    fn bounded_objective_caps_utf8_safely() {
        let long = "字".repeat(5000); // multi-byte chars
        let out = bounded_objective(&long);
        assert_eq!(out.chars().count(), 4000);
        assert!(out.is_char_boundary(out.len()));
    }
}

#[cfg(test)]
mod carry_policy_metadata_tests {
    use super::{carry_policy_metadata, continuation_metadata};
    use crate::gateway::execution_engine::{CHANNEL_TOOL_PERMISSIONS_KEY, UNATTENDED_KEY};
    use std::collections::HashMap;

    fn meta(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    /// The two RESTRICTIVE inputs cross into the continuation; the per-turn
    /// keys do not. A Telegram chat-tier conversation used to spawn goal
    /// continuations that ran unclamped because `caller_role` was dropped here.
    #[test]
    fn only_the_policy_bearing_keys_are_carried() {
        let carried = carry_policy_metadata(&meta(&[
            ("caller_role", "guest"),
            (CHANNEL_TOOL_PERMISSIONS_KEY, r#"{"default":"deny"}"#),
            ("locale", "zh-CN"),
            ("platform", "telegram"),
            ("busy_input_mode", "queue"),
            ("channel_id", "telegram"),
            ("conversation_id", "42"),
        ]));
        assert_eq!(carried.len(), 2);
        assert_eq!(
            carried.get("caller_role").map(String::as_str),
            Some("guest")
        );
        assert_eq!(
            carried
                .get(CHANNEL_TOOL_PERMISSIONS_KEY)
                .map(String::as_str),
            Some(r#"{"default":"deny"}"#)
        );
        // An unattended run must keep failing closed on approval-gated tools:
        // carrying the origin route would make its approvals look deliverable.
        assert!(!carried.contains_key("channel_id"));
        assert!(!carried.contains_key("conversation_id"));
    }

    /// Panel / CLI turns carry no role and no channel layer — nothing to inherit.
    #[test]
    fn a_panel_turn_carries_nothing() {
        assert!(carry_policy_metadata(&meta(&[("platform", "webchat")])).is_empty());
    }

    /// P1 data isolation: a continuation must inherit the owner/scope
    /// attribution stamped on the originating request, exactly like
    /// `caller_role` — otherwise a background run's memory reads fall back
    /// to the unscoped namespace.
    #[test]
    fn continuation_inherits_owner_and_scope_keys() {
        use crate::scope::ScopeAttribution;

        let mut src = HashMap::new();
        crate::scope::stamp_metadata(&mut src, &ScopeAttribution::personal("u-alice"));
        src.insert("caller_role".into(), "member".into());

        let out = carry_policy_metadata(&src);

        assert_eq!(
            out.get(crate::scope::OWNER_META_KEY).map(String::as_str),
            Some("u-alice")
        );
        assert_eq!(
            out.get(crate::scope::SCOPE_META_KEY).map(String::as_str),
            Some("personal:u-alice")
        );
    }

    /// R-b: the 5th carried key. Without it every goal/loop continuation in a
    /// room answers "who is asking" with the room's CREATOR (the scope owner),
    /// and the fire-time authority check below judges the wrong person.
    #[test]
    fn continuation_carries_the_original_requester() {
        let mut src = HashMap::new();
        crate::scope::stamp_metadata(
            &mut src,
            &crate::scope::ScopeAttribution {
                owner_user_id: "u-alice".into(),
                scope: crate::scope::ScopeId::Project("p-room".into()),
            },
        );
        src.insert(super::super::AUTHOR_USER_KEY.to_string(), "u-bob".into());

        let out = carry_policy_metadata(&src);

        assert_eq!(
            out.get(super::super::AUTHOR_USER_KEY).map(String::as_str),
            Some("u-bob")
        );
    }

    /// The composed invariant, end to end: a Chat-tier Telegram turn's clamp and
    /// channel permission layer reach the continuation, AND the continuation is
    /// still unattended. This is the bug — a continuation used to build its
    /// metadata from scratch, so a conversation clamped to `Auto` on every
    /// interactive turn spawned a background run at the unclamped global tier.
    #[test]
    fn a_continuation_inherits_the_clamp_and_stays_unattended() {
        let source = meta(&[
            ("caller_role", "guest"),
            (CHANNEL_TOOL_PERMISSIONS_KEY, r#"{"default":"deny"}"#),
            ("platform", "telegram"),
        ]);
        let cont = continuation_metadata(carry_policy_metadata(&source));

        assert_eq!(cont.get("caller_role").map(String::as_str), Some("guest"));
        assert_eq!(
            cont.get(CHANNEL_TOOL_PERMISSIONS_KEY).map(String::as_str),
            Some(r#"{"default":"deny"}"#)
        );
        assert_eq!(cont.get(UNATTENDED_KEY).map(String::as_str), Some("true"));
        // `continuation_metadata` also writes the load-bearing Queue busy-input
        // marker (LOOP4-STEER-1), so the map carries 4 keys: the two inherited
        // policy keys + the two continuation markers.
        assert_eq!(
            cont.get(crate::gateway::execution_engine::BUSY_INPUT_MODE_KEY)
                .map(String::as_str),
            Some("queue"),
        );
        assert_eq!(cont.len(), 4);
    }

    /// The marker is written LAST and is unconditional: a source map that somehow
    /// carries `unattended=false` cannot demote a continuation to attended and
    /// park it on an approval card nobody is there to answer.
    #[test]
    fn the_unattended_marker_cannot_be_overridden_by_an_inherited_key() {
        // `carry_policy_metadata` does not forward the marker at all …
        let carried = carry_policy_metadata(&meta(&[
            (UNATTENDED_KEY, "false"),
            ("caller_role", "operator"),
        ]));
        assert!(!carried.contains_key(UNATTENDED_KEY));

        // … and even a policy map that does carry it loses to the insert-last.
        let cont = continuation_metadata(meta(&[(UNATTENDED_KEY, "false")]));
        assert_eq!(cont.get(UNATTENDED_KEY).map(String::as_str), Some("true"));
    }
}

#[cfg(test)]
mod transient_loop_park_tests {
    use super::*;
    use crate::looping::types::{Cadence, LoopState, LoopStatus};

    /// The registry is a process global shared by the whole test binary, so
    /// every test here keys its own session and never enumerates.
    fn registry() -> crate::sync_primitives::Arc<crate::looping::LoopRegistry> {
        crate::looping::global().unwrap_or_else(|| {
            crate::looping::init_global(crate::sync_primitives::Arc::new(
                crate::looping::LoopRegistry::default(),
            ));
            crate::looping::global().expect("loop registry installed")
        })
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    /// A claimed tick that has already fired: `confirm_fire` clears the pending
    /// marker before the run executes, which is the state every tick failure
    /// lands in.
    /// The incarnation a claimed tick of `session` would carry.
    fn inst_of(session: &str) -> u64 {
        registry().get(session).expect("loop registered").instance
    }

    fn fired_tick(session: &str) -> LoopState {
        LoopState::new(
            session,
            "watch CI",
            Cadence::Fixed {
                interval_ms: 300_000,
            },
            now_ms(),
        )
        .spent_iteration()
        .with_pending_tick(None)
    }

    fn rate_limited() -> ExecutionError {
        ExecutionError::Failed(
            "flow: harness: llm error: Rate limit error: Anthropic API rate limited (429); \
             retry after 60 seconds"
                .to_string(),
        )
    }

    /// Before this arm existed ANY non-cancellation error was a verdict: one
    /// 429 marked a week-long watch loop `Stopped` forever and pushed "halted
    /// on an error". The classifier that says otherwise was already in the
    /// crate — `ExecutionError::receipt_kind`.
    #[tokio::test]
    async fn a_rate_limited_tick_parks_the_loop_instead_of_stopping_it() {
        let reg = registry();
        let session = "transient-park/rate-limited";
        reg.put(fired_tick(session));

        let (delay_ms, wake_ms) =
            match park_loop_on_transient_failure(session, inst_of(session), &rate_limited(), None)
                .await
            {
                TransientPark::Rearmed { delay_ms, wake_ms } => (delay_ms, wake_ms),
                _ => panic!("a 429 is transient — the tick must be re-armed, not judged"),
            };
        assert_eq!(
            delay_ms, 60_000,
            "the provider's own Retry-After decides the wait"
        );

        let state = reg.get(session).expect("the loop must still be registered");
        assert_eq!(
            state.status,
            LoopStatus::Active,
            "a transient provider failure pauses a loop, it does not end it"
        );
        assert_eq!(
            state.pending_tick_wake_ms,
            Some(wake_ms),
            "the re-armed tick must be pending, or nothing wakes it"
        );
        assert!(
            state.stop_reason.is_none(),
            "nothing stopped, so nothing may claim a stop reason"
        );
        assert_eq!(
            state.iterations_used, 1,
            "a park costs no iteration — the tick was already counted at claim"
        );
    }

    /// The other half: a genuine failure must still stop the loop. Only the two
    /// transient buckets get a park.
    #[tokio::test]
    async fn a_non_transient_failure_is_left_to_the_caller_to_stop() {
        let reg = registry();
        let session = "transient-park/hard-failure";
        reg.put(fired_tick(session));

        let outcome = park_loop_on_transient_failure(
            session,
            inst_of(session),
            &ExecutionError::Failed("tool 'shell' is not registered for this agent".to_string()),
            None,
        )
        .await;
        assert!(
            matches!(outcome, TransientPark::NotTransient),
            "an unclassified failure is a verdict the caller owns"
        );
        let state = reg.get(session).expect("still registered");
        assert_eq!(
            state.status,
            LoopStatus::Active,
            "the park path must not touch a loop it declined to handle"
        );
        assert_eq!(state.pending_tick_wake_ms, None, "and must not re-arm it");
    }

    /// G11 — a spend-ceiling denial must not park a loop for automatic
    /// retry: the ceiling does not lift until the period resets, so parking
    /// it would spin the same tick against the same wall forever. Unlike a
    /// genuine provider hiccup, a park here would cost NO iteration
    /// (`a_rate_limited_tick_parks_the_loop_instead_of_stopping_it` proves
    /// that's true even for the transient buckets), so nothing would ever
    /// bound the retry count — an infinite billing-denial loop, not a
    /// bounded one.
    #[tokio::test]
    async fn a_spend_exhausted_failure_is_left_to_the_caller_to_stop() {
        let reg = registry();
        let session = "transient-park/spend-exhausted";
        reg.put(fired_tick(session));

        let outcome = park_loop_on_transient_failure(
            session,
            inst_of(session),
            &ExecutionError::SpendExhausted {
                limit: crate::spend::Limit::Total,
                reset_ms: 1_000,
            },
            None,
        )
        .await;
        assert!(
            matches!(outcome, TransientPark::NotTransient),
            "a spend ceiling denial is terminal, not a provider hiccup to retry"
        );
        let state = reg.get(session).expect("still registered");
        assert_eq!(state.status, LoopStatus::Active);
        assert_eq!(state.pending_tick_wake_ms, None, "must not be re-armed");
    }

    /// The new exposure surface: `Exhausted` now enters from the FAILURE arm.
    /// A loop whose wall-clock bound elapsed while the provider was down ends
    /// with the true cause ("time limit"), and the caller must not then stop it
    /// a second time with "halted by an error".
    #[tokio::test]
    async fn a_park_past_the_wall_clock_bound_ends_with_the_deadline_reason() {
        let reg = registry();
        let session = "transient-park/deadline";
        let now = now_ms();
        reg.put(fired_tick(session).with_deadline_ms(Some(now + 1_000)));

        let outcome =
            park_loop_on_transient_failure(session, inst_of(session), &rate_limited(), None).await;
        assert!(
            matches!(outcome, TransientPark::Ended),
            "the registry already stopped it; a second stop would contradict the notice"
        );
        let state = reg.get(session).expect("still registered");
        assert_eq!(state.status, LoopStatus::Stopped);
        let reason = state.stop_reason.unwrap_or_default();
        assert!(
            reason.contains("time limit"),
            "the binding bound is the deadline, not the error: {reason}"
        );
    }

    /// A loop the user stopped while the failing tick was in flight must not be
    /// resurrected by the park — and must not draw a "paused, retrying" notice
    /// for something that is over.
    #[tokio::test]
    async fn a_stopped_loop_is_never_re_armed_by_a_park() {
        let reg = registry();
        let session = "transient-park/user-stopped";
        reg.put(fired_tick(session).with_status(LoopStatus::Stopped));

        let outcome =
            park_loop_on_transient_failure(session, inst_of(session), &rate_limited(), None).await;
        assert!(matches!(outcome, TransientPark::Ended));
        let state = reg.get(session).expect("still registered");
        assert_eq!(state.status, LoopStatus::Stopped);
        assert_eq!(state.pending_tick_wake_ms, None);
    }
}

#[cfg(test)]
mod fire_authority_tests {
    use super::*;
    use crate::looping::types::{Cadence, LoopState, LoopStatus};
    use std::collections::HashMap;

    fn registry() -> crate::sync_primitives::Arc<crate::looping::LoopRegistry> {
        crate::looping::global().unwrap_or_else(|| {
            crate::looping::init_global(crate::sync_primitives::Arc::new(
                crate::looping::LoopRegistry::default(),
            ));
            crate::looping::global().expect("loop registry installed")
        })
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    /// The shape every tick is in at the gate: claimed (iteration spent),
    /// confirmed (pending cleared).
    /// The incarnation a claimed tick of `session` would carry.
    fn inst_of(session: &str) -> u64 {
        registry().get(session).expect("loop registered").instance
    }

    fn fired_tick(session: &str) -> LoopState {
        LoopState::new(
            session,
            "watch CI",
            Cadence::Fixed {
                interval_ms: 300_000,
            },
            now_ms(),
        )
        .spent_iteration()
        .with_pending_tick(None)
    }

    /// A refused loop is PAUSED, not stopped: every cap, tick count, prompt
    /// and cadence survives, so an administrator reactivating the person
    /// plus `loop(action='resume')` brings it back.
    #[tokio::test]
    async fn a_refused_loop_tick_pauses_the_loop_with_the_reason() {
        let reg = registry();
        let session = "fire-authority/refused-loop";
        reg.put(fired_tick(session));

        halt_on_refused_authority(
            ContinuationKind::Loop {
                wake_ms: 0,
                instance: reg.get(session).expect("seeded").instance,
            },
            session,
            crate::scope::authority::RefusalReason::Deactivated,
            "principal deactivated",
            None,
        )
        .await;

        let state = reg.get(session).expect("still registered");
        assert_eq!(state.status, LoopStatus::Paused);
        assert!(
            state
                .stop_reason
                .as_deref()
                .is_some_and(|r| r.contains("principal deactivated")),
            "the reason must be on the row: {:?}",
            state.stop_reason
        );
        assert!(
            state
                .stop_reason
                .as_deref()
                .is_some_and(|r| r.contains("reactivate")),
            "a deactivated person's remedy is reactivation: {:?}",
            state.stop_reason
        );
    }

    /// R-a: "authority unknown" re-arms the SAME claimed tick — no iteration
    /// spent, pending re-stamped inside the stale grace.
    #[tokio::test]
    async fn an_unknown_authority_rearms_the_same_tick_without_spending_one() {
        let reg = registry();
        let session = "fire-authority/unknown-loop";
        reg.put(fired_tick(session));
        let used_before = reg.get(session).unwrap().iterations_used;

        let (delay_ms, wake_ms) =
            rearm_loop_after_busy(session, inst_of(session), None, "authority unknown")
                .await
                .expect("an Active, confirmed tick must re-arm");

        let state = reg.get(session).unwrap();
        assert_eq!(state.status, LoopStatus::Active);
        assert_eq!(
            state.iterations_used, used_before,
            "no second iteration may be spent"
        );
        assert_eq!(state.pending_tick_wake_ms, Some(wake_ms));
        assert_eq!(delay_ms, 30_000);
    }

    /// Bob (member) continuing his own turn in Alice's (admin) room: the
    /// policy map `carry_policy_metadata` hands a continuation.
    fn bobs_room_continuation_policy() -> HashMap<String, String> {
        let mut src = HashMap::new();
        crate::scope::stamp_metadata(
            &mut src,
            &crate::scope::ScopeAttribution {
                owner_user_id: "u-alice".into(),
                scope: crate::scope::ScopeId::Project("p-room".into()),
            },
        );
        src.insert(super::super::AUTHOR_USER_KEY.to_string(), "u-bob".into());
        src.insert("platform".into(), "telegram".into());
        carry_policy_metadata(&src)
    }

    fn users() -> crate::gateway::security::store::SecurityStore {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        let store = SecurityStore::in_memory().expect("in-memory security store");
        store
            .create_user("u-alice", "Alice", UserRole::Admin)
            .unwrap();
        store.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        store
    }

    /// Criterion §4 (controller ruling b): the Granted the resolver returned
    /// is the one on the request the adapter executes. Bob's continuation
    /// carried no `caller_role` (read as operator), so the only way it reaches
    /// the adapter as `member` is through the resolved grant's ceiling. A
    /// production swap to `Granted::legacy`, a stamp into a copy of the map,
    /// or a request rebuilt after the gate all leave the role absent here.
    #[test]
    fn the_resolved_grant_reaches_the_continuation_request() {
        let store = users();
        let policy_meta = bobs_room_continuation_policy();
        let authority = crate::scope::authority::resolve_with(
            Some(&store),
            &crate::gateway::fire_gate::subject_from_metadata(&policy_meta),
        );
        let request = continuation_request(
            &crate::routing::session_key::SessionKey::main("fire-authority-admit"),
            "keep going".to_string(),
            policy_meta,
            None,
            None,
        );

        let Ok(admitted) = admit_continuation(authority, request) else {
            panic!("an active member's continuation must be admitted");
        };

        let meta = &admitted.metadata;
        assert_eq!(meta.get("caller_role").map(String::as_str), Some("member"));
        assert_eq!(
            meta.get(super::super::AUTHOR_USER_KEY).map(String::as_str),
            Some("u-bob")
        );
        assert_eq!(
            meta.get(super::super::UNATTENDED_KEY).map(String::as_str),
            Some("true"),
            "the gate stamps onto the continuation request, it does not rebuild it"
        );
    }

    /// A continuation of a public-telecom run keeps that run's provenance —
    /// through the request builder AND the fire-time gate (which stamps the
    /// request in place) — and an ordinary run's continuation stays `None`.
    #[test]
    fn the_continuation_request_inherits_the_originating_public_telecom_context() {
        let ctx = crate::gateway::telecom::TelecomPublicContext::from_admitted_sms(
            &crate::gateway::telecom::SmsInboundMeta {
                region: "r".into(),
                binding_ref: "b".into(),
                provider_account_id: "a".into(),
                provider_message_id: "m".into(),
                envelope_event_id: "e".into(),
                connection_generation: 5,
                service_address: "+15550001111".into(),
                peer_address: "+15552223333".into(),
                encoding: aleph_protocol::telecom_relay::SmsEncoding::Gsm7,
                segment_count: 1,
                created_at: chrono::Utc::now(),
                expires_at: chrono::Utc::now(),
            },
        );
        let key = crate::routing::session_key::SessionKey::main("fire-telecom-public");
        let request = continuation_request(
            &key,
            "keep going".to_string(),
            std::collections::HashMap::new(),
            None,
            Some(ctx.clone()),
        );
        assert_eq!(request.telecom_public.as_ref(), Some(&ctx));
        let Ok(admitted) =
            admit_continuation(crate::scope::authority::FireAuthority::Legacy, request)
        else {
            panic!("a legacy-authority continuation must be admitted");
        };
        assert_eq!(
            admitted.telecom_public.as_ref(),
            Some(&ctx),
            "the fire-time gate must not drop the public ceiling"
        );

        let plain = continuation_request(
            &key,
            "keep going".to_string(),
            std::collections::HashMap::new(),
            None,
            None,
        );
        assert!(plain.telecom_public.is_none(), "an ordinary run stays None");
    }

    /// R-a at the continuation's own seam: "authority unknown" is a stop that
    /// is NOT a refusal — the caller re-arms instead of halting.
    #[test]
    fn an_unknown_authority_admits_no_continuation_and_is_not_a_refusal() {
        let request = continuation_request(
            &crate::routing::session_key::SessionKey::main("fire-authority-unknown"),
            "keep going".to_string(),
            bobs_room_continuation_policy(),
            None,
            None,
        );
        match admit_continuation(
            crate::scope::authority::FireAuthority::Unknown("disk I/O error".into()),
            request,
        ) {
            Err(ContinuationStop::Unknown(reason)) => assert!(reason.contains("disk I/O error")),
            Err(ContinuationStop::Refused { reason, .. }) => {
                panic!("an unknown authority must not read as refused: {reason}")
            }
            Ok(_) => panic!("an unknown authority must not run the continuation"),
        }
    }
}
