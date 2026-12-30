//! Command confirmation and capability elevation for the workspace sandbox.

use std::path::Path;

use crate::sandbox::capabilities::SandboxCapabilities;
use crate::sandbox::exec_approval::denial_ledger::{self, DenialReason};
use crate::sandbox::exec_approval::gate::{ApprovalGate, ApprovalOutcome};
use crate::sandbox::exec_approval::ApprovalAction;
use crate::sandbox::{SandboxCommand, SandboxError};
use crate::session::{call_log::emit_for_ambient_call, events};

use super::{SessionWorkspace, WorkspaceSandbox};

impl WorkspaceSandbox {
    pub(super) async fn approve_elevation(
        &self,
        cmd: &SandboxCommand,
        ws: &SessionWorkspace,
        authorization: Option<uuid::Uuid>,
    ) -> Result<(), SandboxError> {
        if cmd.capabilities.is_within(&ws.baseline) {
            return Ok(());
        }
        let normalized_caps = cmd.capabilities.normalized();
        let already_granted = {
            let granted = ws.granted_elevations.read().await;
            granted
                .iter()
                .any(|(source, g)| *source == authorization && normalized_caps.is_within(g))
        };
        if already_granted {
            return Ok(());
        }

        let reason = format_capability_request(&cmd.program, &cmd.capabilities);
        // Denial ledger: a prior refusal of this exact elevation — or a
        // session past the denial threshold — auto-denies without
        // re-prompting (blind-retry guard + circuit breaker). The
        // fingerprint keys on the deterministic capability SUMMARY
        // (`format_capability_summary` over the NORMALIZED caps) — never
        // on `reason`, which appends the model-controlled `justification`:
        // folding that in would let the model mint a fresh fingerprint for
        // the same escalation just by rewording its reason, defeating this
        // guard. Path order is neutralized by `normalized_caps`.
        // `denial_ledger::ledger_key`, NOT `session_key_to_filename`:
        // the latter names this session's workspace *directory*, and
        // keying the ledger with it put this gate in a different bucket
        // from the tool confirm gate, so neither saw the other's
        // refusals. A filename encoder is not an identity.
        let led_key = denial_ledger::ledger_key(&cmd.session_id);
        let fingerprint = denial_ledger::action_fingerprint(
            &cmd.program,
            &format_capability_summary(&cmd.program, &normalized_caps),
        );
        if let Some(reason_kind) = denial_ledger::global().is_blocked(&led_key, &fingerprint) {
            tracing::info!(
                program = %cmd.program,
                denial = ?reason_kind,
                "capability elevation auto-denied by denial ledger: {}",
                reason_kind.agent_hint()
            );
            return Err(SandboxError::CapabilityDenied {
                reason: format!(
                    "elevated capability previously denied this session. {}",
                    reason_kind.agent_hint()
                ),
            });
        }
        // The card shows the real command line (redacted), not just the
        // program: `python` says nothing about what it is about to do
        // with the network capability it is asking for.
        let action =
            ApprovalAction::for_command(&cmd.program, &cmd.args, cmd.cwd.as_deref(), &reason);
        // §6.1: the park is a fact BEFORE the park. Same writer and
        // same anchor as the tool-confirm gate: this card is raised
        // inside the shell tool's own `execute`, after its
        // `ToolCallRequested`, under the `CallIdentity` the harness
        // scoped around that call (`bash_exec::spawn_background`
        // re-enters it for a detached job, whose card then lands after
        // the spawning call's receipt — the reducer reads that shape
        // as nothing to mark). Awaited to the store before the
        // requester is entered; the park proceeds without its stamp
        // (a lost stamp reads "outcome unknown", U3's safe direction).
        emit_for_ambient_call(
            &cmd.session_id,
            &cmd.tool_name,
            "capability elevation park",
            |turn_id, call_id| events::SessionEvent::ToolCallParked {
                turn_id,
                call_id,
                reason: events::ParkReason::Approval,
            },
        )
        .await;
        // From here the call is parked on a person: the card can sit on
        // a screen for minutes, and everything the earlier cwd check
        // observed goes stale the moment we yield.
        let response = self
            .approval_gate
            .request_approval_for_action(&action)
            .await;
        // The approval ledger and the grant lock may both suspend. Never
        // publish a session elevation using an earlier admission check.
        let outcome = if response.outcome.is_approved() {
            let mut granted = ws.granted_elevations.write().await;
            crate::sandbox::context::with_shell_submission(|| {
                super::prepare::check_budget()?;
                granted.insert((authorization, normalized_caps));
                Ok::<_, SandboxError>(response.outcome)
            })
            .transpose()?
            .unwrap_or(ApprovalOutcome::Unavailable)
        } else {
            response.outcome
        };
        match outcome {
            // Every grant flavour elevates; this path already caches the
            // grant per-session in `granted_elevations`, so a one-shot
            // `Approved` and a session-scoped `ApprovedForSession` are
            // equivalent here.
            //
            // `ApprovedAlways` is listed for exhaustiveness and is
            // unreachable: `ApprovalAction::for_command` raises this
            // card at the session ceiling, so the resolver narrows an
            // "always" before it can get here. There is no persistent
            // tier for capability elevations — `granted_elevations` is
            // per-workspace and per-session — and honouring one here
            // would persist an elevation nothing can list or revoke.
            ApprovalOutcome::Approved
            | ApprovalOutcome::ApprovedForSession
            | ApprovalOutcome::ApprovedAlways => {
                // A yes ends the run of consecutive refusals the
                // brute-force breaker counts. Both gates share one
                // session bucket (`led_key`), so the reset belongs at
                // both — omitting it here would leave the breaker
                // counting refusals across an approval, which is the
                // cumulative behaviour that made "consecutive" a lie.
                denial_ledger::global().record_approval(&led_key);
                // §6.1, the release. The park above told the log
                // "this call never ran"; from here the command is
                // about to be spawned, so a crash after this point is
                // OUTCOME UNKNOWN again — the reducer clears `parked`
                // only on this row (or a `ToolCallDenied` / a receipt).
                // Without it an approved-and-executed elevation read
                // "NOT EXECUTED … call it again" after a restart: the
                // confident direction, inviting a second `git push`.
                // Same writer, same anchor and same best-effort rule as
                // the park: awaited before the spawn, never allowed to
                // overturn the human's yes. `User`, not `Trusted`: a
                // person answered this card (a standing elevation grant
                // never reaches this block — `already_granted` above).
                emit_for_ambient_call(
                    &cmd.session_id,
                    &cmd.tool_name,
                    "capability elevation approval",
                    |turn_id, call_id| events::SessionEvent::ToolCallApproved {
                        turn_id,
                        call_id,
                        by: events::ApprovalSource::User,
                        at: events::now_ms(),
                    },
                )
                .await;
            }
            ApprovalOutcome::Denied | ApprovalOutcome::Timeout | ApprovalOutcome::Unavailable => {
                // Remember the refusal so the next blind retry of this
                // exact elevation is short-circuited above. A `Timeout`
                // (an expired card) and an `Unavailable` (nobody was
                // ever asked) are passed but dropped by the ledger —
                // see `DenialLedger::record_denial`. The mapping is the
                // confirm gate's, not a second copy: spelling it inline
                // is how both gates ended up filing "the transport
                // failed" as "the user said no".
                let reason_kind =
                    DenialReason::for_refusal(outcome).unwrap_or(DenialReason::UserRejected);
                // Capture the circuit-breaker trip edge and mirror the
                // tool-confirm gate's anti-reference-bypass purge: when
                // this refusal is the one that crosses the brute-force
                // denial threshold, wipe THIS session's offloaded
                // tool-result cache so a now-paused adversarial session
                // cannot mine results cached under an earlier, more
                // permissive moment via `ctx_search` / `read_file`. Both
                // gates share one session bucket (same `led_key`), so the
                // breaker can trip here too; the sandbox layer holds no
                // injected `result_store`, so it purges via the
                // process-global one — `led_key` is the read path's scope
                // string byte-for-byte.
                let just_paused =
                    denial_ledger::global().record_denial(&led_key, &fingerprint, reason_kind);
                if just_paused {
                    if let Some(store) = crate::tools::result_store::global_tool_result_store() {
                        crate::tools::result_store::ToolResultStore::for_session(
                            &store,
                            led_key.as_str(),
                        )
                        .purge_all()
                        .await;
                        tracing::warn!(
                            session = %led_key,
                            "denial circuit-breaker tripped at elevation gate — \
                             purged offloaded tool-result cache (anti-reference-bypass)"
                        );
                    }
                }
                // Relay the human's stated reason (if any) so the model
                // re-plans on it instead of a bare "denied".
                let user_reason = response
                    .deny_reason
                    .as_deref()
                    .map(|r| format!(" The user said: \"{r}\"."))
                    .unwrap_or_default();
                // Only say "user denied" when a user actually did. This
                // sentence reaches the model, which relays it to the
                // person it is talking to; on an unwired requester, a
                // failed delivery or an unattended run it named a
                // decision nobody had made.
                let lead = if reason_kind.is_a_human_decision() {
                    "user denied elevated capability request."
                } else {
                    "elevated capability request was not authorized — nobody was asked."
                };
                // The deny arm speaks too (the twin of the release
                // above): the `CapabilityDenied` below becomes the
                // call's `ToolError` receipt, but a crash between this
                // refusal and that receipt would otherwise still read
                // "parked" — a card nobody is looking at any more. The
                // trail is the confirm gate's sentence, not a second
                // spelling of it.
                let trail = reason_kind.refusal_trail(outcome);
                emit_for_ambient_call(
                    &cmd.session_id,
                    &cmd.tool_name,
                    "capability elevation refusal",
                    |turn_id, call_id| events::SessionEvent::ToolCallDenied {
                        turn_id,
                        call_id,
                        reason: trail,
                        at: events::now_ms(),
                    },
                )
                .await;
                return Err(SandboxError::CapabilityDenied {
                    reason: format!("{lead}{user_reason} {}", reason_kind.agent_hint()),
                });
            }
        }
        Ok(())
    }
}

pub(super) async fn confirm_command(
    gate: &ApprovalGate,
    command: &SandboxCommand,
    cwd: &Path,
    reason: String,
    publication: Option<&dyn crate::sandbox::exec_approval::gate::ApprovalPublication>,
) -> Result<(), SandboxError> {
    let mut action =
        ApprovalAction::for_tool_call(&command.tool_name, &serde_json::Value::Null, &reason)
            .offering(crate::exec::allowed_decisions::once_only());
    action.grant_key = None;
    use crate::builtin_tools::partial_output::{publish_bounded, with_global_policy};
    let text = crate::sandbox::command_policy::command_text(command);
    let normalized = crate::sandbox::command_policy::normalize::normalize_for_matching(&text);
    let (published, published_cwd) = with_global_policy(|policy| {
        (
            publish_bounded(normalized.as_bytes(), false, policy),
            publish_bounded(cwd.to_string_lossy().as_bytes(), false, policy),
        )
    });
    action.summary = crate::sandbox::exec_approval::action::redact_and_cap(&published);
    action.cwd = Some(crate::sandbox::exec_approval::action::redact_and_cap(
        &published_cwd,
    ));
    emit_for_ambient_call(
        &command.session_id,
        &command.tool_name,
        "destructive shell command approval",
        |turn_id, call_id| events::SessionEvent::ToolCallParked {
            turn_id,
            call_id,
            reason: events::ParkReason::Approval,
        },
    )
    .await;
    let outcome = gate.request_approval_at(&action, publication).await.outcome;
    emit_for_ambient_call(
        &command.session_id,
        &command.tool_name,
        "destructive shell command approval",
        |turn_id, call_id| match outcome {
            ApprovalOutcome::Approved => events::SessionEvent::ToolCallApproved {
                turn_id,
                call_id,
                by: events::ApprovalSource::User,
                at: events::now_ms(),
            },
            _ => events::SessionEvent::ToolCallDenied {
                turn_id,
                call_id,
                reason: DenialReason::for_refusal(outcome).map_or_else(
                    || format!("not authorized — single-use approval required ({outcome:?})"),
                    |reason| reason.refusal_trail(outcome),
                ),
                at: events::now_ms(),
            },
        },
    )
    .await;
    if outcome != ApprovalOutcome::Approved {
        return Err(SandboxError::CapabilityDenied {
            reason: format!("{reason}. This execution requires explicit approval."),
        });
    }
    Ok(())
}

/// Format a user-facing capability elevation request string. Used as the
/// `reason` argument to `ApprovalGate::request_approval_for_tool`.
///
/// The capability portion is unchanged (WHAT is requested). When the model
/// supplied a `justification` for this exec call (carried via the
/// [`EXEC_JUSTIFICATION`](crate::sandbox::context::EXEC_JUSTIFICATION)
/// task-local), we append a `— justification: …` clause so the human approver
/// also sees WHY — codex `justification` / hermes reason parity. Absent a
/// justification the string is byte-identical to its pre-feature form.
pub(crate) fn format_capability_request(program: &str, caps: &SandboxCapabilities) -> String {
    let base = format_capability_summary(program, caps);
    match crate::sandbox::context::current_justification().and_then(sanitize_justification) {
        Some(why) => format!("{base}\n— justification: {why}"),
        None => base,
    }
}

/// The capability portion of the request — deterministic, and free of the
/// model-controlled `justification`. This is what the denial ledger / grant
/// fingerprint MUST key on: folding the justification into the key would let the
/// model mint a fresh fingerprint for the same escalation just by rewording its
/// reason, defeating the blind-retry guard. Pass a `normalized()` capability set
/// so `fs_read`/`fs_write` path order does not perturb the key.
pub(crate) fn format_capability_summary(program: &str, caps: &SandboxCapabilities) -> String {
    let mut parts = Vec::new();
    if !caps.fs_read.is_empty() {
        parts.push(format!("fs_read={:?}", caps.fs_read));
    }
    if !caps.fs_write.is_empty() {
        parts.push(format!("fs_write={:?}", caps.fs_write));
    }
    match &caps.network {
        crate::sandbox::capabilities::NetworkPolicy::None => {}
        crate::sandbox::capabilities::NetworkPolicy::AllowHosts { hosts } => {
            // Sort the hosts so the fingerprint is order-independent — the
            // network sibling of `normalized()`'s fs_read/fs_write sort, which
            // does NOT touch the host list. Without this, a reordered AllowHosts
            // set renders a different summary and mints a fresh denial-ledger
            // fingerprint, letting the model re-prompt the user for an elevation
            // already denied this session (blind-retry / fatigue-loop bypass).
            let mut sorted = hosts.clone();
            sorted.sort();
            parts.push(format!(
                "network={:?}",
                crate::sandbox::capabilities::NetworkPolicy::AllowHosts { hosts: sorted }
            ));
        }
        other => parts.push(format!("network={other:?}")),
    }
    if caps.spawn_subprocess {
        parts.push("spawn=true".into());
    }
    format!(
        "{program} requests elevated capabilities: {}",
        parts.join(", ")
    )
}

/// Longest model justification we surface in an approval prompt. The reason is
/// a hint for the human, not a contract — a runaway string is clamped.
pub(crate) const JUSTIFICATION_MAX_CHARS: usize = 240;

/// Clean a model-supplied justification for display in the approval prompt.
/// The text is untrusted model output, so collapse control characters /
/// newlines to single spaces (keep the prompt one logical line) and clamp the
/// length. Returns `None` when nothing meaningful remains, so the caller falls
/// back to the byte-identical capabilities-only string.
pub(crate) fn sanitize_justification(raw: String) -> Option<String> {
    let mut out = String::new();
    let mut char_count = 0;
    for word in raw.split(|c: char| c.is_whitespace() || c.is_control()) {
        if word.is_empty() {
            continue;
        }
        if char_count > 0 {
            if char_count >= JUSTIFICATION_MAX_CHARS {
                break;
            }
            out.push(' ');
            char_count += 1;
        }
        for ch in word.chars() {
            if char_count >= JUSTIFICATION_MAX_CHARS {
                break;
            }
            out.push(ch);
            char_count += 1;
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::capabilities::NetworkPolicy;
    use crate::sandbox::context::EXEC_JUSTIFICATION;

    fn net_caps() -> SandboxCapabilities {
        SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        }
    }

    #[tokio::test]
    async fn summary_excludes_justification_that_request_includes() {
        let caps = net_caps();
        EXEC_JUSTIFICATION
            .scope("fetch the changelog".to_string(), async {
                let request = format_capability_request("curl", &caps);
                let summary = format_capability_summary("curl", &caps);
                // Human-facing request surfaces WHY, for the approver.
                assert!(
                    request.contains("fetch the changelog"),
                    "request must surface the justification: {request}"
                );
                // The fingerprint input must NOT — else rewording the reason
                // mints a fresh key and defeats the denial ledger.
                assert!(
                    !summary.contains("fetch the changelog"),
                    "summary must be justification-free: {summary}"
                );
            })
            .await;
    }
}
