//! Input JSON → `SubagentAction` parsing.
//!
//! Supports an explicit `action` discriminator plus legacy heuristics
//! (`request_id` → `check_status`, task → run). Validates field shape but
//! does no execution.

use serde_json::Value;

/// Render a [`serde_json::Value`] as a short kind tag (for parser error
/// messages — 'object', 'array', 'string', 'number', 'bool', 'null').
fn value_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

use crate::media::processor::delegation::AttachmentRef;

use super::types::{
    max_run_timeout_secs, BatchTask, RunArgs, SubagentAction, ACCEPTED_ARG_KEYS,
    DEFAULT_RUN_TIMEOUT_SECS, DEFAULT_WAIT_TIMEOUT_SECS, MAX_WAIT_TIMEOUT_SECS,
};

/// Reject keys that an object does not accept.
///
/// The hand-rolled parser reads the keys it knows and ignored everything else,
/// so a near-miss (`agent` for `agent_type`, `prompt` for `task`,
/// `background` for `run_in_background`) ran with a *different* meaning than the
/// caller asked for — the default role instead of the requested one, the
/// parent's model instead of the pinned one — and reported success. Rejecting is
/// the honest answer: the model reads the accepted set and retries correctly on
/// the next turn. This is what `#[serde(deny_unknown_fields)]` gives codex's V2
/// handlers for free; here it is explicit, with a drift guard against the
/// advertised schema.
///
/// An explicit JSON `null` counts as absent — schema-completing providers emit
/// `"key": null` for properties they are not using, and those carry no intent
/// (same rule as the `name` / `team_name` rejection below).
fn reject_unknown_object_keys(
    obj: &serde_json::Map<String, Value>,
    accepted_keys: &[&str],
    scope: &str,
) -> Result<(), String> {
    let mut unknown: Vec<&str> = obj
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, _)| k.as_str())
        .filter(|k| !accepted_keys.contains(k))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let prefix = if scope.is_empty() {
        "unknown argument(s)".to_string()
    } else {
        format!("{scope} unknown argument(s)")
    };
    Err(format!(
        "{prefix}: {}. Accepted arguments: {}",
        unknown.join(", "),
        accepted_keys.join(", ")
    ))
}

/// Reject top-level keys the tool does not accept.
fn reject_unknown_keys(input: &Value) -> Result<(), String> {
    let Some(obj) = input.as_object() else {
        return Ok(());
    };
    reject_unknown_object_keys(obj, ACCEPTED_ARG_KEYS, "")
}

const BATCH_TASK_ARG_KEYS: &[&str] = &[
    "task",
    "agent_type",
    "model",
    "attachment_refs",
    "timeout_secs",
];

fn attachment_refs(
    value: Option<&Value>,
) -> Result<Vec<AttachmentRef>, String> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let refs: Vec<AttachmentRef> =
        serde::Deserialize::deserialize(value)
            .map_err(|_| "attachment_refs must be an array of attachment IDs".to_owned())?;
    let mut seen = std::collections::HashSet::new();
    if !refs.iter().all(|id| seen.insert(id)) {
        return Err("attachment_refs must be unique".to_owned());
    }
    Ok(refs)
}

/// Read an optional string argument, rejecting a wrong-typed value.
///
/// A wrong-typed value is not an absent one: defaulting it turns the
/// caller's request into a *different* request that reports success
/// (`"agent_type": 7` silently ran the default role, `"model": {}` silently
/// ran the parent's model) — exactly the outcome `reject_unknown_object_keys`
/// exists to prevent. An explicit JSON `null` counts as absent, the same
/// rule the unknown-key rejection uses.
fn optional_string(value: Option<&Value>, key: &str) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .map(|s| Some(s.to_string()))
            .ok_or_else(|| format!("'{key}' must be a string (got {})", value_kind(v))),
    }
}

/// Read an optional whole-number argument, rejecting a wrong-typed value
/// (a float, a negative number, or a string).
fn optional_u64(value: Option<&Value>, key: &str) -> Result<Option<u64>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| {
            format!(
                "'{key}' must be a non-negative whole number (got {})",
                value_kind(v)
            )
        }),
    }
}

/// Read an optional boolean argument, rejecting a wrong-typed value.
fn optional_bool(value: Option<&Value>, key: &str) -> Result<Option<bool>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_bool()
            .map(Some)
            .ok_or_else(|| format!("'{key}' must be a boolean (got {})", value_kind(v))),
    }
}

/// Parse the input JSON into a [`SubagentAction`].
pub(super) fn parse_args(input: &Value) -> Result<SubagentAction, String> {
    reject_unknown_keys(input)?;

    // Determine action from explicit field, falling back to legacy heuristics.
    let action = match input.get("action") {
        Some(Value::String(s)) => s.as_str(),
        Some(_) => return Err("'action' must be a string".to_string()),
        None => "",
    };

    match action {
        "send_message" => {
            let to = input
                .get("to")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "send_message requires 'to' field".to_string())?;
            let text = input
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "send_message requires 'text' field".to_string())?;
            let team_name = input
                .get("team_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "send_message requires 'team_name' field".to_string())?;
            return Ok(SubagentAction::SendMessage {
                to: to.to_string(),
                text: text.to_string(),
                team_name: team_name.to_string(),
            });
        }
        "read_inbox" => {
            let team_name = input
                .get("team_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "read_inbox requires 'team_name' field".to_string())?;
            return Ok(SubagentAction::ReadInbox {
                team_name: team_name.to_string(),
            });
        }
        // "result" is a defensive alias: older announce prompts coached the
        // model into a non-existent 'result' action; it reads the same way as
        // check_status. Deliberately not advertised in the schema/error text.
        "check_status" | "result" => {
            let rid = input
                .get("request_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "check_status requires 'request_id' field".to_string())?;
            return Ok(SubagentAction::CheckStatus(rid.to_string()));
        }
        "wait" => {
            // Accept a single `request_id` (string) or `request_ids` (array).
            // Many ids → wait for whichever finishes first.
            //
            // A non-string entry is REJECTED, not dropped: the old
            // `filter_map(as_str)` shape silently shrank the wait set, so the
            // caller waited for fewer children than it asked for and never
            // learned which ids were lost. Blank entries are still dropped —
            // a blank carries no id, and the wait set is what the caller
            // polls.
            let mut request_ids: Vec<String> = match input.get("request_ids") {
                None | Some(Value::Null) => Vec::new(),
                Some(v) => {
                    let arr = v.as_array().ok_or_else(|| {
                        format!(
                            "'request_ids' must be an array of strings (got {})",
                            value_kind(v)
                        )
                    })?;
                    let mut ids = Vec::with_capacity(arr.len());
                    for (idx, item) in arr.iter().enumerate() {
                        let Some(s) = item.as_str() else {
                            return Err(format!(
                                "request_ids[{idx}] must be a string (got {})",
                                value_kind(item)
                            ));
                        };
                        let s = s.trim();
                        if s.is_empty() {
                            continue;
                        }
                        ids.push(s.to_string());
                    }
                    ids
                }
            };
            if request_ids.is_empty() {
                if let Some(s) = input.get("request_id").and_then(|v| v.as_str()) {
                    let s = s.trim();
                    if !s.is_empty() {
                        request_ids.push(s.to_string());
                    }
                }
            }
            if request_ids.is_empty() {
                return Err(
                    "wait requires 'request_id' (string) or a non-empty 'request_ids' array"
                        .to_string(),
                );
            }
            // Bounded window: default when omitted, clamped to [1, MAX] so a
            // single wait can never hang the turn past the tool budget.
            let timeout_secs = optional_u64(input.get("timeout_secs"), "timeout_secs")?
                .unwrap_or(DEFAULT_WAIT_TIMEOUT_SECS)
                .clamp(1, MAX_WAIT_TIMEOUT_SECS);
            return Ok(SubagentAction::Wait {
                request_ids,
                timeout_secs,
            });
        }
        "cancel" => {
            let rid = input
                .get("request_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "cancel requires 'request_id' field".to_string())?;
            return Ok(SubagentAction::Cancel(rid.to_string()));
        }
        "list" => {
            return Ok(SubagentAction::List);
        }
        // "run" or "" (default) — fall through to legacy run/check_status logic
        "run" | "" => {}
        other => {
            return Err(format!("unknown action '{other}'. Expected one of: run, check_status, wait, cancel, list, send_message, read_inbox"));
        }
    }

    // Legacy heuristic: request_id without task → check_status
    let request_id = optional_string(input.get("request_id"), "request_id")?;

    let task = input
        .get("task")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    if let Some(rid) = request_id {
        if task.is_none() || task.as_ref().is_some_and(|t| t.trim().is_empty()) {
            return Ok(SubagentAction::CheckStatus(rid));
        }
    }

    // Parse batch_tasks early — when present, top-level `task` is optional
    // since each sub-task carries its own.
    //
    // B3-01: every entry that is not an object with a non-empty string
    // `task` must error, not silently drop. `reject_unknown_keys` exists
    // precisely because a near-miss that runs with a different meaning than
    // the caller asked for, and reports success, is the worst possible
    // outcome — yet the old `filter_map` shape did exactly that on every
    // entry. The two failure modes a silent drop enables are unacceptable:
    //   1. Partial drop — a 5-row request runs 4 children; renumbering from 0
    //      hides the loss.
    //   2. Total collapse — every entry malformed collapses the fan-out
    //      into a single ordinary sub-agent via `task`, reported as success.
    let max_run_timeout = max_run_timeout_secs();
    let batch_tasks: Option<Vec<BatchTask>> = match input.get("batch_tasks") {
        Some(v) if !v.is_null() => {
            let arr = v.as_array().ok_or_else(|| {
                format!(
                    "batch_tasks must be an array of objects (got {})",
                    value_kind(v)
                )
            })?;
            let mut rows = Vec::with_capacity(arr.len());
            for (idx, item) in arr.iter().enumerate() {
                let obj = item.as_object().ok_or_else(|| {
                    format!(
                        "batch_tasks[{idx}] must be an object with a non-empty string 'task' (got {})",
                        value_kind(item)
                    )
                })?;
                reject_unknown_object_keys(
                    obj,
                    BATCH_TASK_ARG_KEYS,
                    &format!("batch_tasks[{idx}]"),
                )?;
                let task = obj
                    .get("task")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        format!("batch_tasks[{idx}] requires a non-empty string 'task'")
                    })?
                    .to_string();
                if task.trim().is_empty() {
                    return Err(format!("batch_tasks[{idx}]: 'task' must not be empty"));
                }
                rows.push(BatchTask {
                    task,
                    attachment_refs: attachment_refs(obj.get("attachment_refs"))
                        .map_err(|e| format!("batch_tasks[{idx}]: {e}"))?,
                    // A wrong-typed per-entry override is rejected with the
                    // same rule as the top-level value: a silently dropped
                    // `agent_type`/`model`/`timeout_secs` would run the
                    // entry under different conditions than requested and
                    // report success.
                    agent_type: optional_string(obj.get("agent_type"), "agent_type")
                        .map_err(|e| format!("batch_tasks[{idx}]: {e}"))?,
                    model: optional_string(obj.get("model"), "model")
                        .map_err(|e| format!("batch_tasks[{idx}]: {e}"))?,
                    // Clamped like the top-level value below — a per-entry
                    // override must not escape the tool-budget ordering
                    // either.
                    timeout_secs: optional_u64(obj.get("timeout_secs"), "timeout_secs")
                        .map_err(|e| format!("batch_tasks[{idx}]: {e}"))?
                        .map(|t| t.clamp(1, max_run_timeout)),
                });
            }
            Some(rows)
        }
        _ => None,
    };
    let has_batch = batch_tasks.as_ref().is_some_and(|v| !v.is_empty());
    let attachment_refs = attachment_refs(input.get("attachment_refs"))?;
    if has_batch && !attachment_refs.is_empty() {
        return Err("set attachment_refs on individual batch_tasks only".to_owned());
    }

    // Run action — top-level `task` is required UNLESS batch_tasks supplies
    // the actual sub-task descriptions.
    let task =
        match task {
            Some(t) if !t.trim().is_empty() => t,
            _ if has_batch => String::new(),
            Some(_) => return Err("task must not be empty".to_string()),
            None => return Err(
                "missing required field: task (or provide request_id to check background status)"
                    .to_string(),
            ),
        };

    // Optional scalars are read through the strict helpers above: a
    // wrong-typed value is an error, not a default. Defaulting it would run
    // the child under different conditions than the caller asked for (the
    // default role, the parent's model, a different timeout) and report
    // success — the near-miss failure mode this parser rejects elsewhere.
    let agent_type = optional_string(input.get("agent_type"), "agent_type")?;

    let model = optional_string(input.get("model"), "model")?;

    // Bounded window: default when omitted, clamped to [1, MAX] so the child's
    // own wall-clock timeout always fires before the `subagent` tool budget
    // (and a `0` can never mean "die before the first turn").
    let timeout_secs = optional_u64(input.get("timeout_secs"), "timeout_secs")?
        .unwrap_or(DEFAULT_RUN_TIMEOUT_SECS)
        .clamp(1, max_run_timeout);

    let run_in_background =
        optional_bool(input.get("run_in_background"), "run_in_background")?.unwrap_or(false);

    let context_summary = optional_string(input.get("context_summary"), "context_summary")?;

    // `context` — where this child starts from. Omitted defers to the target
    // agent's declared `context_mode`, which is what every call made before the
    // knob existed does, so their behaviour is unchanged.
    //
    // A misspelling is REJECTED, never quietly defaulted. Falling back would
    // hand the caller a child running under a context policy it did not choose
    // and cannot observe — and the case that matters is precisely the one where
    // it matters most: a reviewer the caller believes is isolated, silently
    // reading the parent's framing.
    let spawn_context = match input.get("context") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => {
            let raw = v.as_str().ok_or_else(|| {
                format!(
                    "'context' must be a string, one of {:?}",
                    crate::agents::SpawnContext::ACCEPTED
                )
            })?;
            Some(crate::agents::SpawnContext::parse(raw).ok_or_else(|| {
                format!(
                    "unknown context '{raw}' — expected one of {:?}",
                    crate::agents::SpawnContext::ACCEPTED
                )
            })?)
        }
    };

    // `fork_turns` bounds a fork. It is meaningless anywhere else, and a
    // silently-ignored argument is how a caller ends up believing it bounded
    // something it did not — so mismatched pairs are rejected rather than
    // dropped.
    let spawn_context = match (spawn_context, input.get("fork_turns")) {
        (ctx, None | Some(serde_json::Value::Null)) => ctx,
        (Some(crate::agents::SpawnContext::Fork { .. }), Some(v)) => {
            let turns = v.as_u64().ok_or_else(|| {
                "'fork_turns' must be a positive integer number of parent turns".to_string()
            })?;
            let turns = usize::try_from(turns)
                .ok()
                .filter(|t| *t > 0)
                .ok_or_else(|| {
                    "'fork_turns' must be at least 1 — to carry nothing, use \
                     context=\"isolated\""
                        .to_string()
                })?;
            Some(crate::agents::SpawnContext::Fork { turns: Some(turns) })
        }
        (_, Some(_)) => {
            return Err(
                "'fork_turns' only applies to context=\"fork\"; set context=\"fork\" or drop \
                 fork_turns"
                    .to_string(),
            )
        }
    };

    // Honest-trim: spawned sub-agents are NOT addressable teammates. The old
    // `name`/`team_name` run options registered a roster row the child could
    // never read (the SubAgent-mode recursion guard denies it the tool hosting
    // `read_inbox`, and the name never reached the child) — a silent
    // dead-letter trap. Reject loudly instead of silently ignoring. An
    // explicit JSON `null` counts as absent — schema-completing providers
    // emit `"team_name": null` on every call.
    if input.get("name").is_some_and(|v| !v.is_null())
        || input.get("team_name").is_some_and(|v| !v.is_null())
    {
        return Err(
            "'name'/'team_name' are not supported when spawning: sub-agents are not \
             addressable teammates (their results return to you, and background \
             completions are announced to you). For durable, addressable members use \
             the teams tools instead."
                .to_string(),
        );
    }

    // batch_tasks honors `run_in_background` exactly as the user provides it:
    // - false (default / explicit): run all sub-tasks in parallel, await all,
    //   return aggregated results. This matches the natural Think→Act loop
    //   expectation that a tool call returns its result.
    // - true: fire-and-forget — spawn all sub-tasks in background and return
    //   a list of request_ids. The caller is then responsible for polling
    //   `check_status` on each one. (Useful for very long-running batches.)

    Ok(SubagentAction::Run(RunArgs {
        task,
        agent_type,
        model,
        attachment_refs,
        timeout_secs,
        run_in_background,
        context_summary,
        spawn_context,
        batch_tasks,
    }))
}
