//! Tools Invoke Handler
//!
//! Provides `tools.invoke` JSON-RPC method for direct execution of a builtin
//! tool by name, bypassing the LLM agent loop. Intended for E2E tests and
//! deterministic tool exercising — production callers should still go through
//! the agent loop (R8 LLM Sovereignty).
//!
//! ## Request
//! ```json
//! {"tool_name": "memory_search", "arguments": {"query": "foo"}, "agent_id": "main"}
//! ```
//!
//! ## Response (success)
//! ```json
//! {"ok": true, "tool_name": "memory_search", "result": {...}}
//! ```
//!
//! ## Response (tool error)
//! Returns RPC error with `INTERNAL_ERROR` code and the tool's error message.
//!
//! Direct tool invocation through the generic `ToolRegistry`. PTY interaction
//! remains on the dedicated `pty.*` capability surface.

use crate::sync_primitives::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::super::protocol::{
    JsonRpcRequest, JsonRpcResponse, AUTH_REQUIRED, INTERNAL_ERROR, INVALID_PARAMS,
};
use super::parse_params;
use crate::agents::AgentRegistry;
use crate::executor::ToolRegistry;
use crate::tools::scoped::ScopedToolService;
use crate::tools::service::{ToolError, ToolService};

/// Private ingress data: only the fixed RPC scopes this value around registry dispatch.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RosterCreateArgs {
    pub leader_id: String,
    pub member_ids: Vec<String>,
    pub team_name: Option<String>,
    pub idempotency_key: String,
}

tokio::task_local! {
    pub(crate) static ROSTER_INGRESS: RosterCreateArgs;
}

pub(crate) fn roster_ingress() -> Option<RosterCreateArgs> {
    ROSTER_INGRESS.try_with(Clone::clone).ok()
}

pub(crate) async fn validate_roster_agents(
    registry: &crate::gateway::agent_instance::AgentRegistry,
    args: &RosterCreateArgs,
) -> crate::error::Result<()> {
    let mut seen = std::collections::HashSet::new();
    if args.idempotency_key.trim().is_empty() || args.member_ids.is_empty() {
        return Err(crate::error::AlephError::invalid_input(
            "idempotency_key and members must not be empty",
        ));
    }
    for id in std::iter::once(&args.leader_id).chain(&args.member_ids) {
        if id.trim().is_empty() || !seen.insert(id) {
            return Err(crate::error::AlephError::invalid_input(
                "empty or duplicate roster agent",
            ));
        }
        // Exact config lookup: never fall back to the default agent for a spoofed ID.
        let config = registry.get_config(id).await.ok_or_else(|| {
            crate::error::AlephError::invalid_input(format!("unavailable roster agent: {id}"))
        })?;
        if !crate::gateway::caller_identity::caller_may_act_as_agent(
            config.allowed_users.as_deref(),
        ) {
            return Err(crate::error::AlephError::invalid_input(format!(
                "roster agent is not admitted: {id}"
            )));
        }
        if id == &args.leader_id
            && !crate::gateway::agent_instance::tool_allowed_by(
                "team_create",
                &config.tool_whitelist,
                &config.tool_blacklist,
            )
        {
            return Err(crate::error::AlephError::invalid_input(
                "team_create not allowed for leader",
            ));
        }
    }
    Ok(())
}

pub fn group_tool_ingress(
    registry: Arc<crate::tools::ToolHandlerRegistry>,
    facade: Arc<crate::capability::zahir_facade::ZahirFacade>,
    policy: Arc<crate::capability::policy::PolicyEngine>,
) -> Arc<ScopedToolService> {
    use crate::capability::group::TOOL_NAME;

    const GROUP_TOOLS: &[&str] = &[TOOL_NAME];
    let mut tools = crate::tools::runtime::LoopToolRegistry::new();
    tools.bind_canonical_registry(registry, Arc::new(|_| false));
    tools.bind_canonical_facade(facade);
    Arc::new(
        ScopedToolService::new(Arc::new(tools), [TOOL_NAME.to_owned()].into())
            .with_live_builtin_allowlist(GROUP_TOOLS)
            .with_exec_tier(crate::config::types::policies::ExecTier::Auto)
            .with_capability_policy(policy)
            .with_structured_rpc_transport(),
    )
}

/// Tool names explicitly permitted for non-operator (member) callers on this
/// surface (P1 member hardening, Task 9 review fix round 1).
///
/// (a) Why it exists: `tools.invoke` was blanket-gated to operators by
/// `method_admin.rs` until this task narrowly carved it open, because the
/// Panel's `create_from_template` (`interfaces/webchat/src/api/teams.rs`)
/// calls `tools.invoke{tool_name: "team_from_template"}` to materialize a
/// team from a template — a member-facing feature with no other RPC path.
///
/// (b) Why every addition is load-bearing: `tools.invoke` does NOT route
/// through `ScopedToolService` for ordinary tools — so
/// nothing on this surface gets exec-tier approval, `tool_permissions`, hooks, or the
/// operation ledger. A name added here executes IMMEDIATELY for every
/// member with none of those gates, regardless of what the tool actually
/// does. This is why `OPERATOR_TOOLS` (a narrow curated self-config/cluster
/// list — see the third hard floor below) is NOT used as this allowlist:
/// most of this surface's tools, including the entire desktop-action family
/// and `channel_message`, are not in `OPERATOR_TOOLS` either, and letting
/// "not operator-tier" stand in for "safe for a member to invoke ungated"
/// was the actual hole this round closes.
///
/// (c) Widen-on-demand rule: add a name here ONLY with a named production
/// consumer (like `create_from_template` above) AND a test. Do not add a
/// tool "because it seems harmless" — prove it with a consumer and pin it
/// with a regression test the way `member_role_may_invoke_the_allowed_tool`
/// and `member_role_is_denied_a_tool_not_on_the_allowlist` do below.
const MEMBER_ALLOWED_TOOLS: &[&str] = &["team_from_template"];

/// Parameters for `tools.invoke`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct InvokeParams {
    /// Tool name as registered in the `BuiltinToolRegistry` (e.g. "`memory_search`", "`note_manage`").
    pub tool_name: String,
    /// Arguments forwarded to the tool. Schema depends on the tool.
    #[serde(default)]
    pub arguments: Value,
    /// Optional `agent_id`; merged into `arguments.agent_id` when present and the
    /// arguments object doesn't already carry one. Tools that read `agent_id`
    /// (e.g. `note_manage`) pick it up automatically.
    #[serde(default)]
    pub agent_id: Option<String>,
}

/// The V1 Teams creation surface accepts only template materialization inputs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateFromTemplateParams {
    template: String,
    team_name: String,
    goal: Option<String>,
    idempotency_key: String,
}

/// Reuse the production direct-tool path, including its caller, agent,
/// capability-policy and execution-journal checks, without exposing that
/// generic path to V1 clients.
pub async fn handle_create_from_template<R>(
    request: JsonRpcRequest,
    registry: Arc<R>,
    agents: Option<Arc<AgentRegistry>>,
    policy: Arc<crate::capability::policy::PolicyEngine>,
) -> JsonRpcResponse
where
    R: ToolRegistry + ?Sized + 'static,
{
    let params: CreateFromTemplateParams = match parse_params(&request) {
        Ok(params) => params,
        Err(error) => return error,
    };
    if params.template.trim().is_empty()
        || params.team_name.trim().is_empty()
        || params.idempotency_key.trim().is_empty()
    {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "template, team_name and idempotency_key must not be empty",
        );
    }
    let arguments = json!({
        "template": params.template,
        "team_name": params.team_name,
        "goal": params.goal,
    });
    let invocation = JsonRpcRequest::new(
        "tools.invoke",
        Some(json!({"tool_name": "team_from_template", "arguments": arguments})),
        request.id,
    );
    let mut response = handle_invoke(invocation, registry, agents, policy).await;
    let team_id = response
        .result
        .as_ref()
        .and_then(|value| value.get("result"))
        .and_then(|result| result.get("team_id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if response.result.is_some() {
        match team_id {
            Some(team_id) => response.result = Some(json!({"team_id": team_id})),
            None => {
                response.result = None;
                response.error = JsonRpcResponse::error(
                    response.id.clone(),
                    INTERNAL_ERROR,
                    "team_from_template returned no team_id",
                )
                .error;
            }
        }
    }
    response
}

/// Narrow roster-only ingress. The private task-local selects the registry branch;
/// no JSON argument can select it through generic tool invocation.
pub async fn handle_create_from_roster<R>(
    request: JsonRpcRequest,
    registry: Arc<R>,
    agents: Arc<crate::gateway::agent_instance::AgentRegistry>,
    policy: Arc<crate::capability::policy::PolicyEngine>,
) -> JsonRpcResponse
where
    R: ToolRegistry + ?Sized + 'static,
{
    let params: RosterCreateArgs = match parse_params(&request) {
        Ok(params) => params,
        Err(error) => return error,
    };
    if let Err(error) = validate_roster_agents(&agents, &params).await {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, error.to_string());
    }
    let capability = crate::capability::descriptor::CapabilityId {
        namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
        name: "team_create".into(),
    };
    if policy.is_configured(&capability) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "team_create capability requires controlled dispatch",
        );
    }
    let journal = match crate::tools::execution_journal::ExecutionJournal::start_operation(
        "team_create",
        crate::gateway::caller_identity::current_caller_verified_user(),
    )
    .await
    {
        Ok(journal) => journal,
        Err(error) => return journal_failure(request.id, error),
    };
    let arguments = match serde_json::to_value(&params) {
        Ok(arguments) => arguments,
        Err(error) => return JsonRpcResponse::error(request.id, INVALID_PARAMS, error.to_string()),
    };
    let cancel = tokio_util::sync::CancellationToken::new();
    let _interest = cancel.clone().drop_guard();
    let owner = tokio::spawn(crate::memory::runtime::carry(async move {
        let result = ROSTER_INGRESS
            .scope(params.clone(), async {
                if let Err(error) = validate_roster_agents(&agents, &params).await {
                    return Ok(Err(ToolError::PermissionDenied {
                        name: "team_create".into(),
                        reason: error.to_string(),
                    }));
                }
                journal
                    .clone()
                    .invoke_registry(registry.as_ref(), "team_create", arguments, || {
                        if cancel.is_cancelled() || policy.is_configured(&capability) {
                            return Err(ToolError::PermissionDenied {
                                name: "team_create".into(),
                                reason: "roster creation admission revoked".into(),
                            });
                        }
                        Ok(())
                    })
                    .await
            })
            .await?;
        journal.finish_operation(result.is_ok()).await?;
        Ok::<_, crate::session::SessionError>(result)
    }));
    match owner.await {
        Ok(Ok(Ok(result))) if result.get("team_id").and_then(Value::as_str).is_some() => {
            JsonRpcResponse::success(request.id, json!({"team_id": result["team_id"]}))
        }
        Ok(Ok(Ok(_))) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            "team_create returned no team_id",
        ),
        Ok(Ok(Err(error))) => JsonRpcResponse::error(request.id, INTERNAL_ERROR, error.to_string()),
        Ok(Err(error)) => journal_failure(request.id, error),
        Err(error) => journal_failure(
            request.id,
            crate::session::SessionError::Other(error.to_string()),
        ),
    }
}

/// Real handler — executes the tool directly via the registry trait.
///
/// `agents` is optional: when present, the request's `agent_id` (default
/// `"main"`) must resolve to an `AgentDef` and the requested `tool_name`
/// must pass `AgentDef::is_tool_allowed`. When `None` the allowlist gate
/// is skipped (test mode / legacy callers). The production boot path
/// always supplies the live registry — see `agent_init.rs`.
pub async fn handle_invoke<R>(
    request: JsonRpcRequest,
    registry: Arc<R>,
    agents: Option<Arc<AgentRegistry>>,
    policy: Arc<crate::capability::policy::PolicyEngine>,
) -> JsonRpcResponse
where
    R: ToolRegistry + ?Sized + 'static,
{
    handle_invoke_with_group(request, registry, agents, policy, None).await
}

pub async fn handle_invoke_with_group<R>(
    request: JsonRpcRequest,
    registry: Arc<R>,
    agents: Option<Arc<AgentRegistry>>,
    policy: Arc<crate::capability::policy::PolicyEngine>,
    group_tool: Option<Arc<ScopedToolService>>,
) -> JsonRpcResponse
where
    R: ToolRegistry + ?Sized + 'static,
{
    let params: InvokeParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if params.tool_name.trim().is_empty() {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "tool_name must not be empty");
    }

    // Transport hard floor. This handler dispatches straight off the raw
    // `ToolRegistry`, so most of the loop's gates (exec tier, tool_permissions,
    // the confirmation card) do not run here — and this surface has no
    // approval transport to raise a card with. Two classes are therefore
    // refused outright: RCE / host-mutation / self-reconfiguration tools
    // (openclaw `dangerous-tools` parity) and tools that self-declare
    // `requires_confirmation`. Production agents reach both through the agent
    // loop, which does have the gates. Re-enable a specific tool via the
    // `ALEPH_GATEWAY_TOOLS_ALLOW` env var. (The operator-tier gate and the
    // member allowlist are the two exceptions — see the third and fourth
    // hard floors below, P1 Task 9.)
    if crate::security::dangerous_tools::is_denied_on_gateway_surface(
        &params.tool_name,
        &params.arguments,
    ) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "tool '{}' is denied on the gateway tools.invoke surface \
                 (dangerous, confirmation-gated, or an argument-level approval \
                 this surface cannot raise; set {} to override)",
                params.tool_name,
                crate::security::dangerous_tools::GATEWAY_TOOLS_ALLOW_ENV
            ),
        );
    }

    // The goal tool's first pursuit still requires the post-run hook.
    if crate::gateway::execution_engine::is_continuation_driven_slash(&params.tool_name)
        && !crate::security::dangerous_tools::gateway_surface_override(&params.tool_name)
    {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "tool '{}' is continuation-driven and denied on the gateway \
                 tools.invoke surface: this surface returns before the post-run \
                 hook that schedules the first pursuit. \
                 Drive it through the agent loop (set {} to override)",
                params.tool_name,
                crate::security::dangerous_tools::GATEWAY_TOOLS_ALLOW_ENV
            ),
        );
    }

    // `caller_role` is already ambient here with no new stamping needed:
    // `scope::with_scope`/`CALLER_ROLE`/`CALLER_USER` are scoped around
    // EVERY dispatched request (`server::connection::dispatch::dispatch_with_caller_context`,
    // P0/Task 3), and `tools.invoke` dispatches through `process_request`
    // like any other RPC. Computed once and shared by the two floors below.
    let caller_role = crate::gateway::caller_identity::current_caller_role();
    let caller_is_operator = crate::tools::turn_context::role_is_operator(caller_role.as_deref());

    // Third hard floor: operator-tier tools (`OPERATOR_TOOLS`,
    // `method_authz.rs` — self-config, cron, agent identity, cluster
    // membership, …). This handler dispatches straight off the raw
    // `ToolRegistry` (see the module doc above) and never reaches
    // `ScopedToolService::check_operator_gate`, so without this check a
    // member-authorized Panel connection could invoke e.g. `cron_manage`
    // directly — the exact C2 escalation `method_admin.rs` used to fend off
    // by blanket-gating the whole `tools.` family at the RPC layer. That
    // blanket gate is now narrowed to carve `tools.invoke` open (P1 member
    // hardening, Task 9); this is the enforcement that makes the carve-out
    // safe. Reuses the SAME predicate the agent loop's own gate uses —
    // `method_authz::tool_requires_operator` +
    // `turn_context::role_is_operator`. Absent role (no gateway connection
    // — cron/internal/local no-auth daemon) is trusted, exactly like every
    // other operator gate in this codebase.
    if crate::gateway::method_authz::tool_requires_operator(&params.tool_name)
        && !caller_is_operator
    {
        return JsonRpcResponse::error(
            request.id,
            AUTH_REQUIRED,
            format!(
                "tool '{}' changes Aleph's own configuration and requires an \
                 operator-authorized connection; this caller is not operator-tier. \
                 Do not retry.",
                params.tool_name
            ),
        );
    }

    // Fourth hard floor (review fix, P1 Task 9 round 1): a member allowlist.
    // `OPERATOR_TOOLS` above is a NARROW curated self-config/cluster list —
    // it is NOT a general destructive-tool gate, and most of this surface's
    // tools (including the entire desktop-action family — `gui_click`,
    // `type_text`, `key_button`, `desktop_action`, … — and `channel_message`)
    // are in none of `OPERATOR_TOOLS` / `dangerous_tools`'s deny list /
    // `requires_confirmation`. Because this handler dispatches straight off
    // the raw `ToolRegistry`, NOTHING on this surface gets exec-tier
    // approval, `tool_permissions`, hooks, or the operation ledger — so a
    // member reaching any of those tools here would act immediately with
    // NONE of the gates the `chat.send`/`agent.run` path enforces for that
    // same caller, and members were fully walled off `tools.` before this
    // task. "Carve open everything except OPERATOR_TOOLS" was never the
    // intent — the plan's own text says the carve-out exists because "Panel
    // `team_from_template` needs only invoke; widen later on demand." So a
    // non-operator caller may invoke ONLY a tool named in
    // `MEMBER_ALLOWED_TOOLS`, independent of whether it also passed the
    // `OPERATOR_TOOLS` check above (defense in depth — both floors stay).
    // WIDEN-ON-DEMAND RULE: add a name here only with a named production
    // consumer AND a test proving the specific escalation it does or does
    // not enable — each addition is a load-bearing security decision, not a
    // convenience.
    if !caller_is_operator && !MEMBER_ALLOWED_TOOLS.contains(&params.tool_name.as_str()) {
        return JsonRpcResponse::error(
            request.id,
            AUTH_REQUIRED,
            format!(
                "tool '{}' is not on the member allowlist for the gateway \
                 tools.invoke surface (this surface bypasses exec-tier \
                 approval, tool_permissions, and hooks — only explicitly \
                 reviewed tools are open to non-operator callers). \
                 Do not retry.",
                params.tool_name
            ),
        );
    }

    let resolved_id = params.agent_id.as_deref().unwrap_or("main");
    // Allowlist gate — applied only when caller supplied an agent registry.
    if let Some(ref agents) = agents {
        let agent_def = match agents.get(resolved_id) {
            Some(d) => d,
            None => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("unknown agent_id: {resolved_id}"),
                );
            }
        };
        if !agent_def.is_tool_allowed(&params.tool_name) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!(
                    "tool '{}' not allowed for agent '{}'",
                    params.tool_name, resolved_id
                ),
            );
        }
    }

    // This raw surface has no captured lease, source facts, or owned-operation
    // guard. Existing gateway overrides cannot grant capability admission.
    // Raw dispatch is exact-name; do not invent an alias authorization here.
    let capability_id = crate::capability::descriptor::CapabilityId {
        namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
        name: params.tool_name.clone(),
    };
    if policy.is_configured(&capability_id) {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, format!(
            "tool '{}' has capability policy restrictions unsupported by raw tools.invoke; use the controlled agent or dedicated capability ingress",
            params.tool_name,
        ));
    }

    let is_group_tool = params.tool_name == crate::capability::group::TOOL_NAME;
    let arguments = if is_group_tool {
        params.arguments
    } else {
        merge_agent_id(params.arguments, params.agent_id.as_deref())
    };

    let journal = match crate::tools::execution_journal::ExecutionJournal::start_operation(
        &params.tool_name,
        crate::gateway::caller_identity::current_caller_verified_user(),
    )
    .await
    {
        Ok(journal) => journal,
        Err(error) => return journal_failure(request.id, error),
    };
    let name = params.tool_name.clone();
    let cancel = tokio_util::sync::CancellationToken::new();
    let _caller_interest = cancel.clone().drop_guard();
    let owner = tokio::spawn(crate::memory::runtime::carry(
        crate::skill::provider::scope_explicit_invocation(
            matches!(
                name.as_str(),
                "skill_list" | "skill_read" | "skill_status" | "skill_manage" | "skill_install"
            )
            .then_some(resolved_id),
            async move {
                let validate = || {
                    if cancel.is_cancelled() {
                        return Err(crate::tools::service::ToolError::Cancelled {
                            name: name.clone(),
                        });
                    }
                    if policy.is_configured(&capability_id) {
                        return Err(crate::tools::service::ToolError::PermissionDenied {
                            name: name.clone(),
                            reason: "the capability now requires controlled dispatch".into(),
                        });
                    }
                    Ok(())
                };
                let result = if is_group_tool {
                    crate::tools::execution_journal::ExecutionJournal::scope(
                        Some(journal.clone()),
                        async {
                            validate()?;
                            let service = group_tool.ok_or_else(|| ToolError::Execution {
                                name: name.clone(),
                                cause: format!("Unknown tool: {name}"),
                            })?;
                            service
                                .execute_with_cancel(&name, arguments, cancel.clone())
                                .await
                                .map(|output| output.value)
                        },
                    )
                    .await?
                } else {
                    journal
                        .clone()
                        .invoke_registry(registry.as_ref(), &name, arguments, validate)
                        .await?
                };
                journal.finish_operation(result.is_ok()).await?;
                Ok(result)
            },
        ),
    ));
    let outcome = match owner.await {
        Ok(Ok(outcome)) => outcome.map_err(|error| match error {
            crate::tools::service::ToolError::Execution { cause, .. } => cause,
            error => error.to_string(),
        }),
        Ok(Err(error)) => return journal_failure(request.id, error),
        Err(error) => {
            return journal_failure(
                request.id,
                crate::session::SessionError::Other(error.to_string()),
            )
        }
    };

    match outcome {
        Ok(mut result) => {
            mask_presentation_in_place(&mut result);
            JsonRpcResponse::success(
                request.id,
                json!({
                    "ok": true,
                    "tool_name": params.tool_name,
                    "result": result,
                }),
            )
        }
        Err(err) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("tool '{}' failed: {}", params.tool_name, err),
        ),
    }
}

/// Mask the `_presentation` side-channel in a tool result this surface is
/// about to return **verbatim**.
///
/// The third face of the presentation. The other two — the live `tool_end`
/// frame (`event_emitter::RedactingEmitter`) and the replayed
/// `tool_call_completed` (`handlers::trace_replay`) — reach a human through
/// `exec::masker::mask_presentation`, and the contract on that function is
/// that every face shares ONE derivation. This handler dispatches straight
/// off the raw `ToolRegistry` (see the module doc), so it never passes
/// `ScopedToolService::apply_layer_two`: the key is not hoisted out and,
/// until this call existed, nothing masked it. What arrives at the caller is
/// up to `MAX_HUNK_LINES` lines of file content — including a deleted file's
/// pre-image — in the clear.
///
/// **Not an escalation** (`file_write`'s caller supplied the content;
/// `file_edit` already returns a post-edit snippet; anyone who can invoke
/// `apply_patch` can invoke `file_read`), which is why it is masked here
/// rather than refused. The point is that a second, unmasked copy of file
/// content must not exist on a door the "one derivation, two faces" story
/// does not cover.
///
/// **The registry is deliberately not changed**: `presentation_census`
/// (`tools::presentation_census`) runs `reg.execute_tool` and asserts the key
/// IS present, so the producer's contract is "attach it"; hoisting/masking is
/// the consumer's job, and this is a consumer.
///
/// A value under the key that does not parse as a `Presentation` (a foreign
/// shape from some future tool) gets `mask_json_strings` instead — every
/// string leaf, no shape knowledge needed. That is weaker than the typed walk
/// (it cannot run the multi-line join pass that degrades to
/// `Unavailable::Redacted`), and it is used ONLY where the typed walk has
/// nothing to walk.
fn mask_presentation_in_place(result: &mut Value) {
    let Some(obj) = result.as_object_mut() else {
        return;
    };
    let Some(raw) = obj.get(aleph_protocol::PRESENTATION_KEY).cloned() else {
        return;
    };
    let masker = crate::exec::masker::SecretMasker::new();
    match serde_json::from_value::<aleph_protocol::Presentation>(raw.clone()) {
        Ok(mut presentation) => {
            crate::exec::masker::mask_presentation(&masker, &mut presentation);
            match serde_json::to_value(presentation) {
                Ok(masked) => {
                    obj.insert(aleph_protocol::PRESENTATION_KEY.to_string(), masked);
                }
                // Unreachable in practice (the type is plain data). If it
                // ever happens, drop the key — shipping the unmasked
                // original because re-serialization failed is the one
                // outcome this function exists to prevent.
                Err(e) => {
                    tracing::warn!(error = %e, "tools.invoke: could not re-serialize a masked presentation; dropping it");
                    obj.remove(aleph_protocol::PRESENTATION_KEY);
                }
            }
        }
        Err(_) => {
            let mut foreign = raw;
            crate::exec::masker::mask_json_strings(&masker, &mut foreign);
            obj.insert(aleph_protocol::PRESENTATION_KEY.to_string(), foreign);
        }
    }
}

/// If the caller supplied a top-level `agent_id`, fold it into the JSON
/// arguments object under the `agent_id` key. Existing values win so the
/// caller can still override per-call. Non-object arguments pass through
/// unchanged (the tool will reject them on its own schema check).
fn merge_agent_id(mut arguments: Value, agent_id: Option<&str>) -> Value {
    let Some(agent_id) = agent_id else {
        return arguments;
    };
    if let Value::Object(ref mut map) = arguments {
        map.entry("agent_id".to_string())
            .or_insert(Value::String(agent_id.to_string()));
    }
    arguments
}

fn journal_failure(
    id: Option<serde_json::Value>,
    error: crate::session::SessionError,
) -> JsonRpcResponse {
    tracing::error!(%error, "tools.invoke could not persist operation");
    JsonRpcResponse::error(id, INTERNAL_ERROR, "tool operation could not be persisted")
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn handle_invoke<R>(
        request: JsonRpcRequest,
        registry: Arc<R>,
        agents: Option<Arc<AgentRegistry>>,
        policy: Arc<crate::capability::policy::PolicyEngine>,
    ) -> JsonRpcResponse
    where
        R: ToolRegistry + ?Sized + 'static,
    {
        crate::session::in_process::install_test_session_service();
        super::handle_invoke(request, registry, agents, policy).await
    }
    use crate::error::Result as AlephResult;
    use crate::sync_primitives::Mutex;
    use crate::tool_metadata::UnifiedTool;
    use std::collections::HashMap;

    fn empty_policy() -> Arc<crate::capability::policy::PolicyEngine> {
        crate::capability::production_init::build_capability_policy(
            &crate::Config::default(),
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        )
        .unwrap()
    }

    async fn roster_fixture() -> (
        tempfile::TempDir,
        Arc<crate::gateway::agent_instance::AgentRegistry>,
        Arc<crate::teams::SqliteTeamStore>,
        Arc<crate::executor::BuiltinToolRegistry>,
    ) {
        use crate::gateway::session_store::sqlite_backend::{
            SqliteSessionStore, SqliteSessionStoreConfig,
        };
        crate::session::in_process::install_test_session_service();
        let temp = tempfile::tempdir().unwrap();
        let sessions = Arc::new(
            SqliteSessionStore::new(SqliteSessionStoreConfig {
                db_path: temp.path().join("sessions.db"),
                ..Default::default()
            })
            .unwrap(),
        );
        let agents = Arc::new(crate::gateway::agent_instance::AgentRegistry::new());
        for id in ["leader", "member", "foreign"] {
            agents
                .register_config(
                    crate::gateway::agent_instance::AgentInstanceConfig {
                        agent_id: id.into(),
                        workspace: temp.path().join(id),
                        agent_dir: temp.path().join("agents").join(id),
                        allowed_users: Some(vec![
                            if id == "foreign" { "bob" } else { "alice" }.into()
                        ]),
                        ..Default::default()
                    },
                    sessions.clone(),
                )
                .await;
        }
        let store = Arc::new(crate::teams::SqliteTeamStore::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        ));
        store.migrate().await.unwrap();
        let scoped = crate::teams::ScopedTeamStore::wrap(store.clone());
        let coord = Arc::new(
            crate::agents::swarm::tasks::store::SqliteCoordTaskStore::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            ),
        );
        coord.migrate().await.unwrap();
        let registry =
            crate::executor::BuiltinToolRegistry::with_config(crate::executor::BuiltinToolConfig {
                team_store: Some(scoped),
                coord_task_store: Some(coord),
                session_manager: Some(sessions),
                agent_registry: Some(agents.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        (temp, agents, store, Arc::new(registry))
    }

    fn roster_request(params: Value) -> JsonRpcRequest {
        JsonRpcRequest::with_id("teams.create_from_roster", Some(params), json!(1))
    }

    #[tokio::test]
    async fn roster_creation_fixed_handler_readback_and_soul_untouched() {
        use crate::teams::TeamStore;
        let (temp, agents, store, registry) = roster_fixture().await;
        let soul = temp.path().join("agents/leader/SOUL.md");
        std::fs::create_dir_all(soul.parent().unwrap()).unwrap();
        std::fs::write(&soul, "original leader identity").unwrap();
        crate::gateway::caller_identity::CALLER_USER.scope(Some("alice".into()), async {
            let response = handle_create_from_roster(roster_request(json!({
                "leader_id": "leader", "member_ids": ["member"], "team_name": "  ", "idempotency_key": "roster-1"
            })), registry, agents, empty_policy()).await;
            assert!(response.is_success(), "{response:?}");
            let id = response.result.unwrap()["team_id"].as_str().unwrap().to_owned();
            let scoped = crate::teams::ScopedTeamStore::wrap(store.clone());
            assert!(scoped.get_team(&id).await.unwrap().is_some());
            let members = scoped.get_members(&id).await.unwrap();
            assert_eq!(members.len(), 2);
            assert!(members.iter().any(|m| m.agent_id == "leader" && m.role == "leader"));
            assert!(members.iter().any(|m| m.agent_id == "member" && m.role == "member"));
            crate::gateway::caller_identity::CALLER_USER.scope(Some("bob".into()), async {
                assert!(scoped.get_team(&id).await.unwrap().is_none());
                assert!(scoped.get_members(&id).await.is_err());
            }).await;
            assert!(store.take_auto_name_flag(&id).await.unwrap());
            assert!(!store.take_auto_name_flag(&id).await.unwrap());
            assert_eq!(std::fs::read_to_string(&soul).unwrap(), "original leader identity");
        }).await;
        assert!(
            roster_ingress().is_none(),
            "private ingress must not escape its scope"
        );
    }

    #[tokio::test]
    async fn roster_creation_rejects_mixed_owner_spoofed_duplicate_and_unknown_fields() {
        use crate::teams::TeamStore;
        let (_temp, agents, store, registry) = roster_fixture().await;
        crate::gateway::caller_identity::CALLER_USER.scope(Some("alice".into()), async {
            for params in [
                json!({"leader_id":"leader","member_ids":["foreign"],"idempotency_key":"1"}),
                json!({"leader_id":"foreign","member_ids":["member"],"idempotency_key":"2"}),
                json!({"leader_id":"spoofed","member_ids":["member"],"idempotency_key":"3"}),
                json!({"leader_id":"leader","member_ids":["spoofed"],"idempotency_key":"4"}),
                json!({"leader_id":"leader","member_ids":["member","member"],"idempotency_key":"5"}),
                json!({"leader_id":"leader","member_ids":["leader"],"idempotency_key":"6"}),
                json!({"leader_id":"leader","member_ids":["member"],"idempotency_key":"7","protocol":"spoof"}),
                json!({"leader_id":"leader","member_ids":[],"idempotency_key":"8"}),
                json!({"leader_id":"leader","member_ids":["member"],"idempotency_key":""}),
            ] {
                let response = handle_create_from_roster(roster_request(params.clone()), registry.clone(), agents.clone(), empty_policy()).await;
                assert!(!response.is_success(), "accepted {params}");
                assert!(store.list_teams().await.unwrap().is_empty());
            }
        }).await;
    }

    #[tokio::test]
    async fn roster_creation_json_cannot_select_private_registry_branch() {
        use crate::teams::TeamStore;
        let (_temp, _agents, store, registry) = roster_fixture().await;
        let params = json!({"leader_id":"leader","member_ids":["member"],"idempotency_key":"forged","roster_only":true});
        assert!(registry.execute_tool("team_create", params).await.is_err());
        assert!(store.list_teams().await.unwrap().is_empty());
        assert!(roster_ingress().is_none());
    }

    #[tokio::test]
    async fn roster_creation_leader_tool_denial_has_zero_writes() {
        use crate::teams::TeamStore;
        let (temp, agents, store, registry) = roster_fixture().await;
        let mut config = agents.get_config("leader").await.unwrap();
        config.tool_blacklist = vec!["team_create".into()];
        let sessions = Arc::new(
            crate::gateway::session_store::sqlite_backend::SqliteSessionStore::new(
                crate::gateway::session_store::sqlite_backend::SqliteSessionStoreConfig {
                    db_path: temp.path().join("denied-sessions.db"),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        agents.register_config(config, sessions).await;
        crate::gateway::caller_identity::CALLER_USER
            .scope(Some("alice".into()), async {
                let response = handle_create_from_roster(
                    roster_request(json!({
                        "leader_id":"leader","member_ids":["member"],"idempotency_key":"tool-denied"
                    })),
                    registry,
                    agents,
                    empty_policy(),
                )
                .await;
                assert!(!response.is_success());
                assert!(store.list_teams().await.unwrap().is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn roster_creation_policy_denial_has_zero_writes() {
        use crate::teams::TeamStore;
        let (_temp, agents, store, registry) = roster_fixture().await;
        let config: crate::Config = toml::from_str(
            "[policies.capability_constraints.\"aleph/tools/team_create\"]\nrequired_conditions = { provider_ready = true }\n"
        ).unwrap();
        let policy = crate::capability::production_init::build_capability_policy(
            &config,
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        )
        .unwrap();
        crate::gateway::caller_identity::CALLER_USER
            .scope(Some("alice".into()), async {
                let response = handle_create_from_roster(
                    roster_request(json!({
                        "leader_id":"leader","member_ids":["member"],"idempotency_key":"denied"
                    })),
                    registry,
                    agents,
                    policy,
                )
                .await;
                assert!(!response.is_success());
                assert!(store.list_teams().await.unwrap().is_empty());
            })
            .await;
    }

    #[tokio::test]
    async fn raw_invoke_override_cannot_bypass_configured_policy() {
        const TEST_NAME: &str =
            "gateway::handlers::tools_invoke::tests::raw_invoke_override_cannot_bypass_configured_policy";
        const CHILD_ENV: &str = "ALEPH_RAW_INVOKE_POLICY_TEST_CHILD";
        let key = crate::security::dangerous_tools::GATEWAY_TOOLS_ALLOW_ENV;

        // Set the override only in a child process. Other tests in this binary
        // and security::dangerous_tools use the same process-wide key, so an
        // in-process restore/lock would still race their writers.
        if std::env::var(CHILD_ENV).ok().as_deref() != Some(TEST_NAME) {
            let output =
                std::process::Command::new(std::env::current_exe().expect("test executable"))
                    .args(["--exact", TEST_NAME, "--nocapture", "--test-threads=1"])
                    .env(CHILD_ENV, TEST_NAME)
                    .env(key, "file_write")
                    .output()
                    .expect("spawn isolated raw-invoke policy test");
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                output.status.success(),
                "isolated raw-invoke test failed: {}\n{stdout}\n{stderr}",
                output.status
            );
            assert!(
                stdout.contains("1 passed; 0 failed"),
                "isolated raw-invoke test did not execute: {stdout}\n{stderr}"
            );
            println!("isolated raw-invoke policy receipt:\n{stdout}");
            return;
        }

        let config: crate::Config = toml::from_str(
            "[policies.capability_constraints.\"aleph/tools/file_write\"]\nrequired_conditions = { provider_ready = true }\n",
        )
        .unwrap();
        let tree = Arc::new(crate::capability::ownership::OwnershipTree::new());
        let policy =
            crate::capability::production_init::build_capability_policy(&config, tree.clone())
                .unwrap();
        let reg = Arc::new(StubRegistry::new().with_ok("file_write", json!({"written":true})));
        let request = || {
            JsonRpcRequest::with_id(
                "tools.invoke",
                Some(json!({"tool_name":"file_write","arguments":{}})),
                json!("raw-policy"),
            )
        };
        let denied = handle_invoke(request(), reg.clone(), None, policy).await;
        assert!(
            !denied.is_success(),
            "raw configured target must be explicitly refused"
        );
        assert!(denied.error.unwrap().message.contains("capability"));
        assert!(reg.last_call().is_none(), "raw override produced an effect");
        let unconfigured = crate::capability::production_init::build_capability_policy(
            &crate::Config::default(),
            tree,
        )
        .unwrap();
        assert!(handle_invoke(request(), reg.clone(), None, unconfigured)
            .await
            .is_success());
        assert_eq!(reg.last_call().unwrap().0, "file_write");
    }

    /// Minimal in-test ToolRegistry returning canned values keyed by tool name.
    /// Returns an error for unknown tools so we can exercise the error path.
    struct StubRegistry {
        results: Mutex<HashMap<String, AlephResult<Value>>>,
        last_args: Mutex<Option<(String, Value)>>,
    }

    impl StubRegistry {
        fn new() -> Self {
            Self {
                results: Mutex::new(HashMap::new()),
                last_args: Mutex::new(None),
            }
        }
        fn with_ok(self, name: &str, value: Value) -> Self {
            self.results
                .lock()
                .unwrap()
                .insert(name.to_string(), Ok(value));
            self
        }
        fn last_call(&self) -> Option<(String, Value)> {
            self.last_args
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    impl ToolRegistry for StubRegistry {
        fn get_tool(&self, _name: &str) -> Option<&UnifiedTool> {
            None
        }
        fn execute_tool(
            &self,
            tool_name: &str,
            arguments: Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = AlephResult<Value>> + Send + '_>>
        {
            *self.last_args.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((tool_name.to_string(), arguments.clone()));
            let canned = self
                .results
                .lock()
                .unwrap()
                .get(tool_name)
                .map(|r| match r {
                    Ok(v) => Ok(v.clone()),
                    Err(e) => Err(crate::error::AlephError::tool(e.to_string())),
                })
                .unwrap_or_else(|| {
                    Err(crate::error::AlephError::tool(format!(
                        "unknown tool: {tool_name}"
                    )))
                });
            Box::pin(async move { canned })
        }
    }

    #[tokio::test]
    async fn rejects_missing_params() {
        let reg = Arc::new(StubRegistry::new());
        let req = JsonRpcRequest::with_id("tools.invoke", None, json!(1));
        let resp = handle_invoke(req, reg, None, empty_policy()).await;
        assert!(!resp.is_success(), "expected error response");
        assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
    }

    #[tokio::test]
    async fn rejects_empty_tool_name() {
        let reg = Arc::new(StubRegistry::new());
        let params = json!({"tool_name": "  ", "arguments": {}});
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg, None, empty_policy()).await;
        assert!(!resp.is_success());
        assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
    }

    #[tokio::test]
    async fn denies_dangerous_tool_on_gateway_surface() {
        // Transport hard floor: an RCE tool is refused before the registry
        // is ever touched, even with no agent allowlist supplied.
        std::env::remove_var(crate::security::dangerous_tools::GATEWAY_TOOLS_ALLOW_ENV);
        let reg = Arc::new(StubRegistry::new().with_ok("bash", json!({"ok": true})));
        let params = json!({"tool_name": "bash", "arguments": {}});
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
        assert!(!resp.is_success(), "dangerous tool must be denied");
        assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
        assert!(
            reg.last_call().is_none(),
            "registry must not be touched when the hard floor denies"
        );
    }

    /// The direct Gateway tool surface must leave the goal tool to its
    /// continuation-aware entry point.
    #[tokio::test]
    async fn denies_continuation_driven_tools_on_gateway_surface() {
        std::env::remove_var(crate::security::dangerous_tools::GATEWAY_TOOLS_ALLOW_ENV);
        let tool = "goal";
        let reg = Arc::new(StubRegistry::new().with_ok(tool, json!({"ok": true})));
        let params = json!({"tool_name": tool, "arguments": {"action": "status"}});
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
        assert!(!resp.is_success());
        assert!(resp.error.unwrap().message.contains("continuation-driven"));
        assert!(reg.last_call().is_none());
    }

    /// `agent_delete` DECLARES `requires_confirmation`, and the loop answers
    /// that declaration with an approval card. This surface has no approval
    /// transport, so it must refuse rather than delete an agent with no card
    /// at any tier — including `ask`.
    #[tokio::test]
    async fn denies_confirmation_gated_tool_on_gateway_surface() {
        std::env::remove_var(crate::security::dangerous_tools::GATEWAY_TOOLS_ALLOW_ENV);
        for tool in ["vault_store", "team_disband"] {
            let reg = Arc::new(StubRegistry::new().with_ok(tool, json!({"ok": true})));
            let params = json!({"tool_name": tool, "arguments": {}});
            let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
            let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
            assert!(!resp.is_success(), "{tool} must be denied");
            assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
            assert!(
                reg.last_call().is_none(),
                "{tool} must not reach the registry: it needs a card this surface cannot raise"
            );
        }
    }

    #[tokio::test]
    async fn returns_internal_error_when_tool_fails() {
        let reg = Arc::new(StubRegistry::new());
        let params = json!({"tool_name": "missing_tool", "arguments": {}});
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg, None, empty_policy()).await;
        assert!(!resp.is_success());
        let err = resp.error.unwrap();
        assert_eq!(err.code, INTERNAL_ERROR);
        assert!(
            err.message.contains("missing_tool"),
            "error should mention tool name: {}",
            err.message
        );
    }

    #[tokio::test]
    async fn forwards_arguments_and_returns_tool_result() {
        let reg = Arc::new(StubRegistry::new().with_ok(
            "memory_search",
            json!({"hits": [{"id": "n1", "snippet": "hello"}]}),
        ));
        let params = json!({
            "tool_name": "memory_search",
            "arguments": {"query": "hello"},
        });
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
        assert!(resp.is_success(), "expected success: {:?}", resp.error);
        let result = resp.result.unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["tool_name"], "memory_search");
        assert_eq!(result["result"]["hits"][0]["id"], "n1");
        let (called_name, called_args) = reg.last_call().expect("execute_tool was called");
        assert_eq!(called_name, "memory_search");
        assert_eq!(called_args["query"], "hello");
    }

    #[tokio::test]
    async fn folds_top_level_agent_id_into_arguments() {
        let reg = Arc::new(StubRegistry::new().with_ok("note_manage", json!({"status": "ok"})));
        let params = json!({
            "tool_name": "note_manage",
            "arguments": {"action": "list"},
            "agent_id": "research",
        });
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
        assert!(resp.is_success());
        let (_, called_args) = reg.last_call().unwrap();
        assert_eq!(called_args["agent_id"], "research");
        assert_eq!(called_args["action"], "list");
    }

    #[tokio::test]
    async fn merges_agent_id_into_arguments_when_absent() {
        let merged = merge_agent_id(json!({"query": "x"}), Some("research"));
        assert_eq!(merged["agent_id"], "research");
    }

    #[tokio::test]
    async fn does_not_overwrite_existing_agent_id() {
        let merged = merge_agent_id(json!({"agent_id": "explicit"}), Some("ignored"));
        assert_eq!(merged["agent_id"], "explicit");
    }

    #[tokio::test]
    async fn passes_through_non_object_arguments() {
        let merged = merge_agent_id(json!("plain string"), Some("any"));
        assert_eq!(merged, json!("plain string"));
    }

    // ---------------------------------------------------------------------
    // D2/P3 — allowlist-gate tests (Some(agents) path)
    // ---------------------------------------------------------------------

    use crate::agents::{AgentDef, AgentMode};

    fn registry_with_restricted_agent() -> Arc<AgentRegistry> {
        let r = AgentRegistry::new();
        r.register(
            AgentDef::new("restricted", AgentMode::SubAgent)
                .with_allowed_tools(vec!["allowed_one".into()]),
        );
        Arc::new(r)
    }

    #[tokio::test]
    async fn blocks_tool_outside_agent_allowlist() {
        let tool_reg = Arc::new(StubRegistry::new().with_ok("blocked_one", json!({})));
        let agents = registry_with_restricted_agent();

        let params = json!({
            "tool_name": "blocked_one",
            "agent_id": "restricted",
            "arguments": {}
        });
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, tool_reg.clone(), Some(agents), empty_policy()).await;

        assert!(
            !resp.is_success(),
            "expected error for out-of-allowlist tool"
        );
        assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
        assert!(
            tool_reg.last_call().is_none(),
            "registry must not be touched when allowlist denies"
        );
    }

    #[tokio::test]
    async fn permits_tool_inside_agent_allowlist() {
        let tool_reg = Arc::new(StubRegistry::new().with_ok("allowed_one", json!({"hits": 1})));
        let agents = registry_with_restricted_agent();

        let params = json!({
            "tool_name": "allowed_one",
            "agent_id": "restricted",
            "arguments": {}
        });
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, tool_reg, Some(agents), empty_policy()).await;

        assert!(resp.is_success(), "expected success: {:?}", resp.error);
    }

    #[tokio::test]
    async fn skips_allowlist_when_agents_none() {
        // Pre-gate behavior preserved when caller passes None — used by the
        // existing tests above and by simulated-mode wiring.
        let tool_reg = Arc::new(StubRegistry::new().with_ok("anything", json!({})));
        let params = json!({
            "tool_name": "anything",
            "arguments": {}
        });
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, tool_reg, None, empty_policy()).await;
        assert!(resp.is_success());
    }

    // ---------------------------------------------------------------------
    // P1 member hardening (Task 9): the operator-tier tool gate + the member
    // allowlist (review fix round 1).
    //
    // `tools.invoke` dispatches straight off the raw `ToolRegistry` and never
    // passes through `ScopedToolService::check_operator_gate` — verified by
    // reading `execute_inner`/`dispatch.rs`, which this handler simply does
    // not call. The C2 escalation: a member-authorized Panel connection
    // (P0 identity, `CALLER_ROLE == "member"`) could invoke `cron_manage`
    // (an `OPERATOR_TOOLS` entry, `method_authz.rs`) directly, bypassing the
    // gate the agent loop already enforces for that same tool. The fix
    // reuses the identical predicate the loop's gate uses
    // (`method_authz::tool_requires_operator` +
    // `turn_context::role_is_operator`) against the `caller_role` already
    // ambient here (scoped around every dispatched request by
    // `server::connection::dispatch::dispatch_with_caller_context` — P0/Task 3, nothing
    // new to stamp), so `tools.invoke` can be carved open in
    // `method_admin::MEMBER_CARVE_OUTS` without reopening the escalation.
    //
    // Round-1 review found `OPERATOR_TOOLS` alone was not enough: it is a
    // narrow curated self-config/cluster list, not a general destructive-
    // tool gate, so `channel_message` and the desktop-action family
    // (`gui_click`, `type_text`, …) would have executed immediately for any
    // member with zero exec-tier approval / `tool_permissions` / hooks — a
    // NEW member-reachable escalation members never had before this task
    // (they were previously walled off `tools.` entirely). The round-1 fix
    // adds `MEMBER_ALLOWED_TOOLS`, an explicit allowlist checked independent
    // of the `OPERATOR_TOOLS` floor — see the tests below including the
    // deliberate tightening of `memory_search` from allowed to denied.
    // ---------------------------------------------------------------------

    #[tokio::test]
    async fn member_role_is_denied_an_operator_tier_tool() {
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(Some("member".to_string()), async {
                let reg = Arc::new(StubRegistry::new().with_ok("cron_manage", json!({"ok": true})));
                let params = json!({"tool_name": "cron_manage", "arguments": {"action": "list"}});
                let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
                let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
                assert!(
                    !resp.is_success(),
                    "a member must be denied an operator-tier tool"
                );
                assert_eq!(resp.error.unwrap().code, AUTH_REQUIRED);
                assert!(
                    reg.last_call().is_none(),
                    "registry must not be touched when the operator gate denies"
                );
            })
            .await;
    }

    /// Round-1 tightening: `memory_search` used to be allowed for a member
    /// (round 0, before `MEMBER_ALLOWED_TOOLS` existed — any tool not in
    /// `OPERATOR_TOOLS` passed). It is NOT on the member allowlist, so it is
    /// now denied. This is a deliberate narrowing, not a regression: the
    /// round-0 gate's "everything except OPERATOR_TOOLS" shape was the hole
    /// review found (`channel_message`/desktop-action tools would have
    /// passed the same way `memory_search` did).
    #[tokio::test]
    async fn member_role_is_denied_a_tool_not_on_the_allowlist() {
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(Some("member".to_string()), async {
                let reg =
                    Arc::new(StubRegistry::new().with_ok("memory_search", json!({"hits": []})));
                let params = json!({"tool_name": "memory_search", "arguments": {"query": "x"}});
                let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
                let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
                assert!(
                    !resp.is_success(),
                    "memory_search is not on MEMBER_ALLOWED_TOOLS — must be denied"
                );
                assert_eq!(resp.error.unwrap().code, AUTH_REQUIRED);
                assert!(
                    reg.last_call().is_none(),
                    "registry must not be touched when the allowlist floor denies"
                );
            })
            .await;
    }

    /// The stated reason `tools.invoke` was carved open at all: the Panel's
    /// `create_from_template` calls this for a member. Must still work.
    #[tokio::test]
    async fn member_role_may_invoke_the_allowed_tool() {
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(Some("member".to_string()), async {
                let reg = Arc::new(
                    StubRegistry::new().with_ok("team_from_template", json!({"team_id": "t1"})),
                );
                let params =
                    json!({"tool_name": "team_from_template", "arguments": {"template": "x"}});
                let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
                let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
                assert!(resp.is_success(), "expected success: {:?}", resp.error);
                assert!(reg.last_call().is_some());
            })
            .await;
    }

    #[tokio::test]
    async fn v1_template_creation_forwards_only_the_named_tool_and_returns_team_id() {
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(Some("member".to_string()), async {
                let reg = Arc::new(StubRegistry::new().with_ok(
                    "team_from_template",
                    json!({"team_id": "team-1", "leader_id": "private"}),
                ));
                let req = JsonRpcRequest::with_id(
                    "teams.create_from_template",
                    Some(json!({"template":"software-dev", "team_name":"Demo", "goal":"Ship", "idempotency_key":"k1"})),
                    json!(1),
                );
                let resp = handle_create_from_template(req, reg.clone(), None, empty_policy()).await;
                assert_eq!(resp.result, Some(json!({"team_id":"team-1"})));
                let (name, args) = reg.last_call().expect("tool executed");
                assert_eq!(name, "team_from_template");
                assert_eq!(args, json!({"template":"software-dev", "team_name":"Demo", "goal":"Ship"}));
            })
            .await;
    }

    #[tokio::test]
    async fn v1_template_creation_rejects_extra_inputs_and_missing_key_before_execution() {
        let reg = Arc::new(StubRegistry::new());
        for params in [
            json!({"template":"x", "team_name":"Demo", "idempotency_key":"k", "tool_name":"file_write"}),
            json!({"template":"x", "team_name":"Demo"}),
            json!({"template":"x", "team_name":"Demo", "idempotency_key":" "}),
        ] {
            let req = JsonRpcRequest::with_id("teams.create_from_template", Some(params), json!(1));
            let resp = handle_create_from_template(req, reg.clone(), None, empty_policy()).await;
            assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
        }
        assert!(reg.last_call().is_none());
    }

    /// `channel_message` is in none of `OPERATOR_TOOLS` / `dangerous_tools`'s
    /// deny list / `requires_confirmation` — the exact class of tool the
    /// round-0 gate would have let a member fire immediately, with no
    /// exec-tier approval, no `tool_permissions`, no hooks. Must be denied
    /// by the member allowlist floor.
    #[tokio::test]
    async fn member_role_is_denied_channel_message() {
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(Some("member".to_string()), async {
                let reg =
                    Arc::new(StubRegistry::new().with_ok("channel_message", json!({"ok": true})));
                let params = json!({
                    "tool_name": "channel_message",
                    "arguments": {"conversation_id": "c1", "text": "hi"}
                });
                let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
                let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
                assert!(!resp.is_success(), "channel_message must be denied");
                assert_eq!(resp.error.unwrap().code, AUTH_REQUIRED);
                assert!(reg.last_call().is_none());
            })
            .await;
    }

    /// Same shape as `channel_message`: a desktop-action tool is not in
    /// `OPERATOR_TOOLS` either, so the round-0 gate alone would have let a
    /// member drive the desktop directly through this surface. Denied by
    /// the member allowlist floor.
    #[tokio::test]
    async fn member_role_is_denied_a_desktop_action_tool() {
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(Some("member".to_string()), async {
                let reg = Arc::new(StubRegistry::new().with_ok("gui_click", json!({"ok": true})));
                let params = json!({"tool_name": "gui_click", "arguments": {"x": 1, "y": 1}});
                let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
                let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
                assert!(!resp.is_success(), "gui_click must be denied");
                assert_eq!(resp.error.unwrap().code, AUTH_REQUIRED);
                assert!(reg.last_call().is_none());
            })
            .await;
    }

    #[tokio::test]
    async fn operator_role_may_invoke_an_operator_tier_tool() {
        crate::gateway::caller_identity::CALLER_ROLE
            .scope(Some("operator".to_string()), async {
                let reg = Arc::new(StubRegistry::new().with_ok("cron_manage", json!({"ok": true})));
                let params = json!({"tool_name": "cron_manage", "arguments": {"action": "list"}});
                let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
                let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
                assert!(
                    resp.is_success(),
                    "operator must be allowed: {:?}",
                    resp.error
                );
                assert!(reg.last_call().is_some());
            })
            .await;
    }

    #[tokio::test]
    async fn absent_role_is_treated_as_operator_for_the_gate() {
        let reg = Arc::new(StubRegistry::new().with_ok("cron_manage", json!({"ok": true})));
        let params = json!({"tool_name": "cron_manage", "arguments": {"action": "list"}});
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg.clone(), None, empty_policy()).await;
        assert!(resp.is_success(), "expected success: {:?}", resp.error);
    }

    #[tokio::test]
    async fn rejects_unknown_agent_id() {
        let tool_reg = Arc::new(StubRegistry::new());
        let agents = registry_with_restricted_agent();

        let params = json!({
            "tool_name": "allowed_one",
            "agent_id": "no_such_agent",
            "arguments": {}
        });
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, tool_reg, Some(agents), empty_policy()).await;
        assert!(!resp.is_success());
        assert_eq!(resp.error.unwrap().code, INVALID_PARAMS);
    }

    /// The third face. This surface returns the registry's value verbatim —
    /// no `apply_layer_two`, so `_presentation` is still on the object — and
    /// the diff lines inside it carry file content. They go through the same
    /// `mask_presentation` the live frame and the replay leg use.
    ///
    /// The tool is deliberately NOT one of today's three producers: all of
    /// `file_write` / `file_edit` / `apply_patch` are in `DANGEROUS_TOOLS`,
    /// so on this surface they are refused by the first hard floor unless an
    /// operator sets `ALEPH_GATEWAY_TOOLS_ALLOW`. That makes today's door
    /// narrow (the escape hatch, or a future non-dangerous tool that attaches
    /// a presentation) — it does not make it closed, and the masking belongs
    /// to the surface rather than to the current membership of a denylist.
    #[tokio::test]
    async fn a_presentation_returned_verbatim_is_masked_like_the_other_two_faces() {
        const KEY: &str = "sk-abcdefghijklmnopqrstuvwxyz123456789012345678";
        let reg = Arc::new(StubRegistry::new().with_ok(
            "a_presentation_attaching_tool",
            json!({
                "success": true,
                "path": "/tmp/a.rs",
                "_presentation": {
                    "kind": "file_changes",
                    "changes": [{
                        "path": "/tmp/a.rs",
                        "kind": "modified",
                        "hunks": [{
                            "old_start": 1,
                            "new_start": 1,
                            "lines": [{"tag": "add", "text": format!("let k = \"{KEY}\";")}]
                        }],
                        "added": 1,
                        "removed": 0
                    }]
                }
            }),
        ));
        let params = json!({"tool_name": "a_presentation_attaching_tool", "arguments": {}});
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg, None, empty_policy()).await;
        assert!(resp.is_success(), "expected success: {:?}", resp.error);

        let body = serde_json::to_string(&resp.result.unwrap()).unwrap();
        assert!(
            !body.contains("abcdefghijklmnopqrstuvwxyz"),
            "the secret reached the caller in the clear: {body}"
        );
        assert!(
            body.contains("REDACTED"),
            "expected the masked form: {body}"
        );
    }

    /// A shape nothing can type-walk still gets every string leaf masked,
    /// rather than being returned untouched because it did not parse.
    #[tokio::test]
    async fn a_foreign_presentation_shape_is_still_masked_leaf_by_leaf() {
        const KEY: &str = "sk-abcdefghijklmnopqrstuvwxyz123456789012345678";
        let reg = Arc::new(StubRegistry::new().with_ok(
            "some_future_tool",
            json!({"_presentation": {"kind": "table", "rows": [format!("k={KEY}")]}}),
        ));
        let params = json!({"tool_name": "some_future_tool", "arguments": {}});
        let req = JsonRpcRequest::with_id("tools.invoke", Some(params), json!(1));
        let resp = handle_invoke(req, reg, None, empty_policy()).await;
        assert!(resp.is_success(), "expected success: {:?}", resp.error);

        let body = serde_json::to_string(&resp.result.unwrap()).unwrap();
        assert!(
            !body.contains("abcdefghijklmnopqrstuvwxyz"),
            "an unparseable presentation was returned unmasked: {body}"
        );
    }
}
