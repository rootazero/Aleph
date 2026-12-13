//! Capability approval request formatting for the workspace sandbox.

use std::path::Path;

use crate::sandbox::capabilities::SandboxCapabilities;
use crate::sandbox::exec_approval::denial_ledger::DenialReason;
use crate::sandbox::exec_approval::gate::{ApprovalGate, ApprovalOutcome};
use crate::sandbox::exec_approval::ApprovalAction;
use crate::sandbox::{SandboxCommand, SandboxError};
use crate::session::{call_log::emit_for_ambient_call, events};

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
