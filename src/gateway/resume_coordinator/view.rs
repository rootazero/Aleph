//! Projection and version checks for explicit continuation. Reading never
//! acquires a dispatch lease or tries an external receipt query.
use super::*;
use crate::gateway::{
    caller_identity, fire_gate, session_store::types::SessionMetadata, visibility,
};
use crate::session::replay::RecoveryCut;
use aleph_protocol::sessions::{MemberPosition, RecoveryRevision, RecoveryRun, RecoveryView};

/// Public history can be readable even when a private protocol block is lost.
/// Replay policy comes from the mounted catalog, never from a new provider.
fn replayable(events: &[SessionEventRecord], reduction: &RunReduction) -> bool {
    use crate::providers::protocols::AnthropicProtocol;
    use crate::providers::reasoning_replay::{ReasoningReplay, ThinkingOrigin};

    let catalog = crate::providers::session_model_handle::selectable_models();
    // The interrupted run's reduced envelope includes its last matching model
    // binding. This target projects the entire history on the next request.
    let target_policy = reduction.open_run.as_ref().and_then(|run| {
        let target = snapshot_model(None, run.envelope.as_ref()?)?;
        catalog
            .as_ref()?
            .replay_policy(target.provider()?, Some(target.model()))
    });
    let strips_prior_thinking = matches!(
        target_policy,
        Some(ReasoningReplay::Drop)
            | Some(ReasoningReplay::AnthropicSigned {
                strip_earlier_turns: true
            })
    );
    // Only a matching binding changes the route from this point onward. The
    // last open run's settings do not describe earlier assistant messages.
    let mut anchor = None;
    let mut run_provider = None;
    let mut run_model = None;
    let mut level = None;
    let current_turn = events.iter().rev().find_map(|row| match &row.event {
        SessionEvent::TurnStarted { turn_id, .. } => Some(*turn_id),
        _ => None,
    });
    events.iter().all(|row| {
        let (turn_id, content, model_provider, model) = match &row.event {
            SessionEvent::RunStarted {
                run_id, envelope, ..
            } => {
                anchor = Some((row.seq, run_id));
                let env = envelope.as_ref();
                run_provider = env.and_then(|e| e.model_provider.as_deref());
                run_model = env.and_then(|e| e.model.as_deref());
                level = env.and_then(|e| e.think_level.as_deref());
                return true;
            }
            SessionEvent::RunModelBound {
                target,
                run_id,
                provider,
                model,
            } if anchor == Some((*target, run_id)) => {
                run_provider = Some(provider.as_str());
                run_model = model.as_deref();
                return true;
            }
            SessionEvent::RunFinished { .. } => {
                anchor = None;
                run_provider = None;
                run_model = None;
                level = None;
                return true;
            }
            SessionEvent::AssistantMessage {
                turn_id,
                content,
                model_provider,
                model,
                ..
            } => (turn_id, content, model_provider, model),
            _ => return true,
        };
        let mut tool_turn = false;
        for block in &content.blocks {
            if block.get("type").and_then(|s| s.as_str()) == Some("tool_use") {
                if crate::harness::agent::prompt::parse_tool_use_block(block).is_none() {
                    return false;
                }
                tool_turn = true;
            }
        }
        if !tool_turn {
            return true;
        }
        let provider = model_provider.as_deref().or(run_provider);
        let model = model.as_deref().or(if provider == run_provider {
            run_model
        } else {
            None
        });
        let source_policy = provider.and_then(|p| catalog.as_ref()?.replay_policy(p, model));
        let signed = matches!(source_policy, Some(ReasoningReplay::AnthropicSigned { .. }));
        let earlier = current_turn.map_or_else(
            || reduction.run_anchor.is_some_and(|seq| row.seq < seq),
            |current| current != *turn_id,
        );
        if earlier && signed && strips_prior_thinking {
            return true;
        }
        let signature = content
            .thinking_signature
            .as_deref()
            .filter(|sig| !sig.trim().is_empty());
        let origin = ThinkingOrigin::of(signature);
        if content.thinking.is_none() && content.thinking_signature.is_none() {
            if !signed {
                return true;
            }
            let required = match level {
                Some("off") => model.is_some_and(|m| {
                    AnthropicProtocol::requires_thinking(
                        &crate::providers::model_catalog::canonicalize_model_id(m),
                    )
                }),
                Some(_) => true,
                None => model.is_some_and(AnthropicProtocol::supports_adaptive_thinking),
            };
            return !required;
        }
        if matches!(
            source_policy,
            Some(ReasoningReplay::ReasoningContent { .. })
        ) && origin == ThinkingOrigin::Unsigned
        {
            return true;
        }
        if origin == ThinkingOrigin::ResponsesEncrypted {
            return !signed;
        }
        origin == ThinkingOrigin::AnthropicSigned
            && content.thinking.as_ref().is_some_and(|t| !t.is_empty())
    })
}

pub(super) fn readiness(
    events: &crate::session::store::RecoveryEvents,
    reduction: &RunReduction,
) -> Readiness {
    let history_complete = !events.history_gap && reduction.contradictions.is_empty();
    let intact = !events.history_gap && replayable(&events.events, reduction);
    Readiness {
        history_complete,
        authority_complete: intact,
        protocol_ready: intact
            && reduction.recovery_cut.is_some()
            && reduction
                .open_run
                .as_ref()
                .is_none_or(|r| r.envelope.is_some()),
    }
}

enum ResumeAction {
    Unavailable,
    AlreadyFinished,
    Refuse(ResumeRefusal),
    Continue(RecoveryCut),
}

pub(crate) struct Snapshot {
    pub(crate) view: RecoveryView,
    #[cfg(unix)]
    pub(crate) head: crate::session::continuity::view::Head,
    #[cfg(unix)]
    pub(crate) workspace: Option<crate::session::events::WorkspaceEvidence>,
    action: ResumeAction,
}

pub(crate) async fn recovery_view(meta: &SessionMetadata) -> Option<RecoveryView> {
    visible_snapshot(meta).await.map(|s| s.view)
}

pub(crate) async fn visible_snapshot(meta: &SessionMetadata) -> Option<Snapshot> {
    let coordinator = global_resume_coordinator();
    let mut result = snapshot(coordinator.as_deref(), meta, ResumeSurface::Connected).await?;
    #[cfg(unix)]
    {
        let id = &result.head.scope.session;
        let view = &mut result.view;
        let incomplete = !view.history_complete || !view.authority_complete || !view.protocol_ready;
        let eligible = match view.reason.as_deref() {
            Some("incomplete" | "protocol_unavailable" | "unverified" | "workspace_unverified") => {
                true
            }
            Some("model_unavailable" | "capability_unavailable") => incomplete,
            _ => false,
        };
        if eligible
            && session_owner(id) == RecoveryKind::Chat
            && !coordinator.as_ref().is_some_and(|c| c.is_running(id))
        {
            view.actions.push("rescue".into());
        }
    }
    Some(result)
}

fn public_run(run: &crate::session::reduction::RunStartFacts) -> RecoveryRun {
    let env = run.envelope.clone().unwrap_or_default();
    RecoveryRun {
        run_id: run.run_id.clone(),
        model: env.model,
        model_provider: env.model_provider,
        session_mode: env.session_mode,
        think_level: env.think_level,
        exec_tier: env.exec_tier,
        memory_mode: env.memory_mode,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ResumeSurface {
    Connected,
    Admin,
}

async fn snapshot(
    coordinator: Option<&ResumeCoordinator>,
    meta: &SessionMetadata,
    surface: ResumeSurface,
) -> Option<Snapshot> {
    // Only the bearer-authenticated route can request an operator snapshot.
    // Do not manufacture a verified WS caller from session metadata.
    let actor = match surface {
        ResumeSurface::Connected => caller_identity::current_session_control_user()?,
        ResumeSurface::Admin => meta.owner_user_id.clone()?,
    };
    if meta.owner_user_id.as_deref() != Some(&actor)
        || !visibility::session_visible(meta)
        || crate::research::is_private_session(&meta.key)
    {
        return None;
    }
    let id = SessionId::from_key_string(&meta.key)?;
    let store = match coordinator {
        Some(c) => c.event_store.clone(),
        None => crate::session::store::global_session_event_store()?,
    };
    let db = store.recovery_store()?;
    let head = db.recovery_head(&id).await?;
    if head.scope.owner != actor || Some(&head.scope.workspace) != meta.scope_id.as_ref() {
        return None;
    }
    let read = head.clone();
    let instance = db.subagents_instance.get().copied();
    let mut facts = tokio::task::spawn_blocking(move || read.facts(instance))
        .await
        .ok()??;
    let events = store.load_recovery_events(&id).await.ok();
    let reduction = events
        .as_ref()
        .and_then(|snapshot| reduce_recovery_run(snapshot).ok());
    let seed = reduction.as_ref().and_then(|r| match r.disposition {
        RunDisposition::Unanswered { user_seq, .. } if unanswered_eligible(&id) => {
            unanswered_run(&events.as_ref()?.events, user_seq)
        }
        _ => None,
    });
    let active = reduction
        .as_ref()
        .and_then(|r| r.open_run.as_ref())
        .or(seed.as_ref());
    #[cfg(unix)]
    let workspace = active.and_then(|run| run.workspace_evidence.clone());
    let run = active.map(public_run);
    for attempt in facts.attempts {
        let task = &mut facts.tasks[attempt.index];
        if let Some(member) = crate::teams::dispatcher::schedule::member_run(
            store.as_ref(),
            &attempt.agent,
            &task.task_id,
            &attempt.run,
        )
        .await
        {
            if let Some(cut) = member.recovery_cut {
                facts.revision.members.push(MemberPosition {
                    task_id: task.task_id.clone(),
                    head: u64::try_from(cut.head).ok()?.to_string(),
                    visibility: cut.retirement_generation.to_string(),
                });
            }
            task.run = member.open_run.as_ref().map(public_run);
        }
    }
    let agent_allowed = match coordinator {
        Some(c) => match c.agent_registry.get_allowed_users(&meta.agent_id).await {
            Some(allowed) if !caller_identity::caller_may_act_as_agent(allowed.as_deref()) => {
                return None
            }
            allowed => allowed.is_some(),
        },
        None => false,
    };
    if db.recovery_head(&id).await? != head {
        return None;
    }
    let mut readiness = events
        .as_ref()
        .zip(reduction.as_ref())
        .map(|(events, run)| readiness(events, run))
        .unwrap_or_default();
    readiness.authority_complete &= !facts.incomplete;
    // A gap may be the very record that superseded this model binding.
    let run = run.filter(|_| readiness.history_complete);
    let mut view = RecoveryView {
        incarnation: head.scope.incarnation,
        revision: facts.revision,
        history_complete: readiness.history_complete,
        authority_complete: readiness.authority_complete,
        protocol_ready: readiness.protocol_ready,
        reason: None,
        actions: vec!["inspect".into()],
        lag: facts.lag,
        run,
        children: facts.children,
        tasks: facts.tasks,
    };
    let mut action = ResumeAction::Unavailable;
    if !visibility::session_visible(meta)
        || !matches!(
            fire_gate::session_may_act(Some(meta)),
            fire_gate::FireVerdict::Proceed
        )
    {
        return None;
    }
    let reason = match (coordinator, reduction.as_ref()) {
        (_, None) => Some(HoldReason::Incomplete),
        (Some(c), _) if c.is_running(&id) => {
            if agent_allowed {
                view.actions.push("stop".into());
            }
            None
        }
        (_, Some(r)) if matches!(r.disposition, RunDisposition::Clean) => {
            // A clean log without a run marker is not a completed run.
            if matches!(surface, ResumeSurface::Admin)
                && r.run_anchor.is_some()
                && view.history_complete
            {
                action = ResumeAction::AlreadyFinished;
            }
            None
        }
        (None, _) => Some(HoldReason::CapabilityUnavailable),
        (Some(c), Some(r)) => {
            // A list read must not walk project directories. The coordinator
            // verifies workspace evidence and current access before execution.
            let plan = plan_resume(
                active,
                crate::providers::session_model_handle::pinnable_providers().as_ref(),
                &|_| true,
            );
            if active.is_some_and(|facts| {
                verify_workspace_history(
                    &events.as_ref().expect("reduction requires events").events,
                    facts,
                )
                .is_err()
                    || require_workspace_proof(&plan, Some(meta)).is_err()
            }) {
                view.reason = Some("workspace_unverified".into());
                return Some(Snapshot {
                    view,
                    #[cfg(unix)]
                    head,
                    #[cfg(unix)]
                    workspace: None,
                    action: ResumeAction::Unavailable,
                });
            }
            let kind = session_owner(&id);
            let mode = c.config.mode(kind);
            let disposition = if r.dangling.iter().any(|call| {
                matches!(
                    effect_decision(call.execution, &EffectEvidence::Missing, mode),
                    Decision::Hold(_)
                )
            }) {
                Disposition::NeedsVerification
            } else {
                Disposition::Safe
            };
            let attempts = match r.disposition {
                RunDisposition::Interrupted { attempts }
                | RunDisposition::Unanswered { attempts, .. } => attempts,
                _ => 0,
            };
            let decision = decide(
                &c.config,
                &RecoveryInput {
                    kind,
                    parent_mode: None,
                    parent_paused: false,
                    readiness,
                    authorized: true,
                    capability_generation_current: agent_allowed,
                    lease_valid: true,
                    disposition,
                    age_secs: 0,
                    attempts,
                    manual: true,
                    paused: false,
                    budget_available: plan.budget_available(Some(meta)),
                },
            );
            if kind != RecoveryKind::Chat {
                Some(HoldReason::Stopped)
            } else if matches!(r.disposition, RunDisposition::Unanswered { .. }) && seed.is_none() {
                Some(HoldReason::SeedConfirmationRequired)
            } else if !plan.model_available() {
                Some(HoldReason::ModelUnavailable)
            } else if (seed.is_some() && !r.dangling.is_empty())
                || gate_provenance(plan.telecom_restore.as_ref()).is_err()
                || r.unverified_tool_error
                || r.dangling.iter().any(|d| d.denied || d.parked.is_some())
            {
                Some(HoldReason::Unverified)
            } else {
                match decision {
                    Decision::Hold(reason) => Some(reason),
                    Decision::Observe => Some(HoldReason::Stopped),
                    Decision::Continue | Decision::Verify => {
                        let anchor = match r.disposition {
                            RunDisposition::Unanswered { user_seq, .. } => Some(user_seq),
                            _ => r.run_anchor,
                        };
                        if let Some(refusal) =
                            anchor.and_then(|seq| selection_refusal(&events.as_ref()?.events, seq))
                        {
                            action = ResumeAction::Refuse(refusal);
                        } else {
                            action = ResumeAction::Continue(r.recovery_cut?);
                            view.actions.push("continue".into());
                        }
                        None
                    }
                }
            }
        }
    };
    view.reason = match &action {
        ResumeAction::Refuse(refusal) => Some(refusal.reason().into()),
        _ => reason.map(|r| r.as_str().into()),
    };
    Some(Snapshot {
        view,
        action,
        #[cfg(unix)]
        head,
        #[cfg(unix)]
        workspace,
    })
}

impl ResumeCoordinator {
    pub(super) async fn sources_available(&self, id: &SessionId) -> bool {
        let Some(db) = self.event_store.recovery_store() else {
            return true;
        };
        let Some(head) = db.recovery_head(id).await else {
            return true;
        };
        if !head.has_sources() {
            return true;
        }
        let instance = db.subagents_instance.get().copied();
        tokio::task::spawn_blocking(move || head.facts(instance).is_some_and(|f| !f.incomplete))
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn admin_confirmation(
        &self,
        id: &SessionId,
    ) -> Option<(uuid::Uuid, RecoveryRevision)> {
        let meta = self.session_store.get_metadata(id).await.ok()??;
        let current = snapshot(Some(self), &meta, ResumeSurface::Admin).await?;
        Some((current.view.incarnation, current.view.revision))
    }

    pub(crate) async fn resume_checked(
        &self,
        id: &SessionId,
        incarnation: uuid::Uuid,
        revision: &RecoveryRevision,
        surface: ResumeSurface,
    ) -> Option<ResumeReport> {
        let _permit = self.semaphore.clone().acquire_owned().await.ok()?;
        let Some(_slot) = self.try_claim_resume(id) else {
            return Some(ResumeReport {
                busy: 1,
                ..Default::default()
            });
        };
        // Re-read under the same per-session claim as boot. A second connection
        // must observe the durable attempt stamp even if it queued before it.
        let meta = self.session_store.get_metadata(id).await.ok()??;
        let current = snapshot(Some(self), &meta, surface).await?;
        if current.view.incarnation != incarnation || &current.view.revision != revision {
            return None;
        }
        let mut report = ResumeReport {
            scanned: 1,
            ..Default::default()
        };
        match current.action {
            ResumeAction::Unavailable => return None,
            ResumeAction::Refuse(refusal) => report.refused.push((id.clone(), refusal)),
            ResumeAction::AlreadyFinished => {
                report.skipped = 1;
                return Some(report);
            }
            ResumeAction::Continue(cut) => {
                self.handle_interrupted(id, true, Some(cut), &mut report)
                    .await;
            }
        }
        if report.effects_confirmed > 0 || report.resumed > 0 || report.abandoned > 0 {
            let event = crate::gateway::event_bus::TopicEvent::new(
                "sessions.changed",
                serde_json::json!({"session_key":id.to_key_string()}),
            );
            let _ = self.event_bus.publish_json(&event);
        }
        Some(report)
    }
}
