//! A single read-modify-commit boundary for the file, its session binding and the receipt.
use super::*;
use crate::error::AlephError;
use crate::memory::scratchpad::{generate_scratchpad, DEFAULT_TEMPLATE};

use super::version::{record, visible};

impl ScratchpadTool {
    pub(super) async fn commit(&self, args: ScratchpadArgs) -> Result<ScratchpadOutput> {
        use ScratchpadAction::*;
        let session = if matches!(args.action, Read) {
            self.current_session_key().await
        } else {
            let turn = crate::tools::turn_context::current_turn_context()
                .filter(|turn| !turn.run_id.trim().is_empty())
                .ok_or_else(|| {
                    AlephError::tool(
                        "Scratchpad changes require an authorized run bound to this session",
                    )
                })?;
            turn.session_key.to_key_string()
        };
        let project = match args.project_id.as_deref().filter(|p| !p.trim().is_empty()) {
            Some(p) if p.contains("..") || p.contains(['/', '\\', '\0']) || p.starts_with('.') => {
                return Err(AlephError::tool("Invalid project_id: must not contain path separators, '..', null bytes, or start with '.'"));
            }
            Some(p) => namespace_explicit_project_id(p),
            None => derive_default_project_id(&session),
        };
        let manager = ScratchpadManager::new(&project, &session);
        let guards = scratchpad_registry::lock(&session, Some(&project)).await;
        if matches!(args.action, RequestApproval) {
            let snapshot = manager.snapshot().await?;
            let binding = scratchpad_registry::active(&session);
            drop(guards);
            let (decision, feedback) = self
                .approve_snapshot(&snapshot, args.value.as_deref())
                .await?;
            let plan = plan_snapshot_dto(&snapshot);
            let stamp = {
                let _guards = scratchpad_registry::lock(&session, Some(&project)).await;
                if binding != scratchpad_registry::active(&session)
                    || snapshot != manager.snapshot().await?
                {
                    return Err(AlephError::tool(
                        "Plan changed during approval. Review the current plan again.",
                    ));
                }
                if binding.as_deref() != Some(project.as_str()) {
                    scratchpad_registry::try_bind(&session, Some(&project)).map_err(|e| {
                        AlephError::other(format!("Failed to persist scratchpad binding: {e}"))
                    })?;
                    record(self.event_bus.as_deref(), &session, Some(&plan))?;
                }
                version::stamp(&session)
            };
            let handoff = self.release_plan_gate(&decision).await;
            return Ok(ScratchpadOutput {
                success: true,
                message: approval_message(&decision, feedback.as_deref(), handoff.as_deref()),
                content: None,
                progress: None,
                snapshot: Some(plan),
                plan_stamp: Some(stamp),
                decision: Some(decision),
                feedback,
            });
        }
        let old = manager.read_optional().await?;
        let (before, last) = ScratchpadManager::numbered(old.as_deref().unwrap_or_default())?;
        let mut output = ScratchpadOutput {
            success: true,
            message: String::new(),
            content: None,
            progress: None,
            snapshot: None,
            plan_stamp: None,
            decision: None,
            feedback: None,
        };
        let value = args.value.as_deref().unwrap_or_default();
        let (message, document) = match args.action {
            Read => {
                output.message = if old.is_some() {
                    "Scratchpad content loaded"
                } else {
                    "No scratchpad exists for this project"
                }
                .into();
                output.content = old;
                output.snapshot = visible(&before);
                return Ok(output);
            }
            Initialize => {
                let message = if old.is_some() {
                    "Scratchpad already exists, returning current content"
                } else {
                    "Scratchpad initialized"
                };
                (
                    message.into(),
                    old.clone()
                        .unwrap_or_else(|| generate_scratchpad(args.value.as_deref(), &session)),
                )
            }
            SetObjective => (
                format!("Objective updated: {value}"),
                manager.with_objective(old.as_deref(), value)?,
            ),
            SetPlan => {
                let items =
                    resolve_plan_items(args.items.as_deref().unwrap_or_default(), &before.items);
                let objective = args
                    .value
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut message = format!("Plan set with {} item(s)", items.len());
                if objective.is_none() && before.objective.is_none() && !items.is_empty() {
                    message.push_str(", but no objective is set — so this plan is NOT re-surfaced to you next turn and does NOT hold the session open. Pass `value` (the objective) on set_plan, or call action='set_objective'.");
                }
                (
                    message,
                    manager.with_plan(old.as_deref(), objective, &items, &before, last)?,
                )
            }
            StartItem | CompleteItem => {
                let index = require_item_index(args.item_index, &args.action.to_string())?;
                let (status, label) = if matches!(args.action, StartItem) {
                    (PlanItemStatus::InProgress, "in progress (current step)")
                } else {
                    (PlanItemStatus::Done, "as complete")
                };
                (
                    format!("Item {index} marked {label}"),
                    manager.with_status(old.as_deref().unwrap_or_default(), index, status)?,
                )
            }
            AppendNote => (
                "Note appended".into(),
                manager.with_note(old.as_deref(), value)?,
            ),
            Clear => ("Scratchpad cleared".into(), DEFAULT_TEMPLATE.into()),
            RequestApproval => unreachable!("handled before locking"),
        };
        output.message = message;
        let after = ScratchpadManager::decode(&document)?;
        match args.action {
            Initialize => {
                output.content = Some(document.clone());
                output.snapshot = visible(&after);
            }
            SetObjective | SetPlan | StartItem | CompleteItem => {
                output.progress = Some(if after.is_objective_complete() {
                    after.render_completion()
                } else {
                    after.render_progress()
                });
                output.snapshot = Some(plan_snapshot_dto(&after));
            }
            _ => {}
        }
        let clear = matches!(args.action, Clear);
        let previous = scratchpad_registry::active(&session);
        let target = (!clear).then_some(project.as_str());
        let rebound = previous.as_deref() != target;
        let visible_change = before != after;
        let bus = self.event_bus.clone();
        // The owned guards stay with the commit even when the caller drops its future.
        tokio::spawn(async move {
            let _guards = guards;
            let changed = old.as_deref() != Some(&document);
            if changed { manager.replace(old.as_deref(), &document).await?; }
            if let Err(error) = scratchpad_registry::try_bind(&session, (!clear).then_some(project.as_str())) {
                if changed {
                    let path = manager.scratchpad_path();
                    let restore = match old.as_ref() {
                        Some(content) => crate::utils::atomic_write::atomic_write_file(&path, content).await,
                        None => tokio::fs::remove_file(&path).await.map_err(|e| AlephError::other(e.to_string())),
                    };
                    if let Err(rollback) = restore {
                        if let Ok(actual) = manager.snapshot().await {
                            let plan = visible(&actual);
                            for owner in scratchpad_registry::sharing(&project) {
                                record(bus.as_deref(), &owner, plan.as_ref())?;
                            }
                        }
                        return Err(AlephError::other(format!("Partial scratchpad commit: {error}. Rollback failed: {rollback}. Reload session history.")));
                    }
                }
                return Err(AlephError::other(format!("Failed to persist scratchpad binding: {error}")));
            }
            if visible_change || rebound {
                let current = visible(&after);
                if rebound || (visible_change && !clear) {
                    record(bus.as_deref(), &session, current.as_ref())?;
                }
                if visible_change {
                    for owner in scratchpad_registry::sharing(&project) {
                        if owner != session {record(bus.as_deref(), &owner, current.as_ref())?;}
                    }
                }
            }
            if rebound && !clear && output.snapshot.is_none() {
                output.snapshot = Some(plan_snapshot_dto(&after));
            }
            if clear || output.snapshot.is_some() {
                output.plan_stamp = Some(version::stamp(&session));
            }
            Ok(output)
        }).await.map_err(|e| AlephError::other(format!("Scratchpad commit interrupted: {e}")))?
    }
}
