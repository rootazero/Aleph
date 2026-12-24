//! Embedded PTY terminal handlers.
//!
//! JSON-RPC surface over the [`crate::gateway::pty`] subsystem. Most of these
//! handlers resolve the server-mounted terminal capability source
//! accessor (the same pattern user-hooks admin uses) so no boot-time closure
//! wiring is needed. The gateway event bus is attached to the manager once in
//! `GatewayServer::build_router`; live output is streamed to subscribers on the
//! `pty.screen` / `pty.exit` topics (subscribe via `events.subscribe` with
//! pattern `pty.*`).
//!
//! [`handle_spawn_with_source`] is the one exception: its refusal and
//! configuration decisions live in
//! [`TerminalCapabilitySource`](crate::capability::tool_adapters::TerminalCapabilitySource),
//! which owns the live `Config` it was built with and reads
//! `[policies.terminal]` (the session gate, and the scrollback/session-cap
//! values) there; the handler is registered with that source rather than
//! stateless — see [`GatewayServer::register_terminal_handlers`](crate::gateway::GatewayServer::register_terminal_handlers).
//!
//! ## Operator-only, on BOTH faces
//!
//! A PTY is a raw shell: the command policy does not see it and the exec tier
//! does not gate it. `"pty."` is therefore in
//! [`ADMIN_PREFIXES`](crate::gateway::method_admin), and — since 2026-08-08 —
//! also in [`EventScopeGuard::default_rules`](crate::gateway::event_scope::EventScopeGuard::default_rules).
//!
//! The second half was missing for a whole multi-user arc, and this paragraph
//! is why the omission survived: it used to read *"under the LAN-trust model
//! every connection is the implicit owner/operator, so the `pty.*` surface is
//! open to all connections."* That was true when it was written and became
//! false the day roles landed, but it went on describing the subscribe face
//! accurately — because nobody had changed the subscribe face. **A sentence
//! about who may reach a surface has a copy on every face that surface has;
//! closing one face and leaving the sentence is how the other face stays open.**

use crate::capability::tool_adapters::TerminalCapabilitySource;
use aleph_protocol::capability::PtyToolParams;
use aleph_protocol::worktrees::WorktreeId;
use serde::Deserialize;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::super::protocol::{
    JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, PERMISSION_DENIED,
    SERVICE_UNAVAILABLE,
};
use crate::sync_primitives::Arc;
pub use aleph_protocol::capability::{PtySpawnParams, SpawnParams};

#[cfg(test)]
type HandlerHandoffHook = (
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
);

#[cfg(test)]
fn handler_handoff_hook() -> &'static std::sync::Mutex<Option<HandlerHandoffHook>> {
    static HOOK: std::sync::OnceLock<std::sync::Mutex<Option<HandlerHandoffHook>>> =
        std::sync::OnceLock::new();
    HOOK.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(test)]
pub(crate) struct HandlerHandoffGuard;

#[cfg(test)]
impl Drop for HandlerHandoffGuard {
    fn drop(&mut self) {
        *handler_handoff_hook()
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }
}

#[cfg(test)]
pub(crate) fn install_handler_handoff_hook() -> (
    HandlerHandoffGuard,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
    Arc<tokio::sync::Notify>,
) {
    let hook = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    *handler_handoff_hook()
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(hook.clone());
    (HandlerHandoffGuard, hook.0, hook.1, hook.2)
}

#[cfg(test)]
async fn wait_for_handler_handoff() {
    let hook = handler_handoff_hook()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    if let Some((captured, release, _)) = hook {
        captured.notify_one();
        release.notified().await;
    }
}

#[cfg(test)]
fn observe_stale_provider(
    result: &Result<
        serde_json::Value,
        crate::capability::special_dispatch::CapabilityInvocationError,
    >,
) {
    if matches!(
        result,
        Err(
            crate::capability::special_dispatch::CapabilityInvocationError::Resolve(
                crate::capability::facade::ResolveError::StaleProvider,
            )
        )
    ) {
        if let Some((_, _, stale)) = handler_handoff_hook()
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
        {
            stale.notify_one();
        }
    }
}

/// Typed domain failures for all owned terminal operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PtyCapabilityError {
    #[error("terminal session was not found")]
    NotFound,
    #[error("terminal provider is unavailable")]
    Unavailable,
    #[error("invalid terminal input: {0}")]
    InvalidInput(String),
    #[error("terminal I/O failed: {0}")]
    Io(String),
}

/// The only capture a terminal operation may carry across an async boundary.
/// The session id and provider generation are private so callers cannot mint a
/// lease from wire data or reuse a prior provider incarnation.
#[derive(Clone)]
pub(crate) struct OwnedPtySession {
    worktree_id: Option<WorktreeId>,
    session_id: String,
    provider_generation: u64,
    provider: crate::capability::provider::ProviderHandle,
    source: Option<Arc<crate::capability::tool_adapters::TerminalCapabilitySource>>,
}

impl OwnedPtySession {
    pub(crate) fn worktree_id(&self) -> Option<&WorktreeId> {
        self.worktree_id.as_ref()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.provider_generation
    }

    pub(crate) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub(crate) fn provider_matches(
        &self,
        provider: &crate::capability::provider::ProviderHandle,
        generation: u64,
    ) -> bool {
        self.provider.same_instance(provider) && self.provider_generation == generation
    }

    pub(crate) fn source(
        &self,
    ) -> Option<Arc<crate::capability::tool_adapters::TerminalCapabilitySource>> {
        self.source.clone()
    }

    pub(crate) fn with_source(
        mut self,
        source: Arc<crate::capability::tool_adapters::TerminalCapabilitySource>,
    ) -> Self {
        self.source = Some(source);
        self
    }
}

pub(crate) fn terminal_actor(
    worktree_id: Option<&WorktreeId>,
) -> Result<Option<String>, PtyCapabilityError> {
    if let Some(id) = worktree_id {
        let actor = crate::gateway::caller_identity::current_session_control_user()
            .ok_or(PtyCapabilityError::NotFound)?;
        if !crate::gateway::pty::manager::worktree_authorized(
            Some(&actor),
            Some(id),
            crate::projects::authz::WorktreeAction::Terminal,
        ) {
            return Err(PtyCapabilityError::NotFound);
        }
        return Ok(Some(actor));
    }
    Ok(crate::capability::special_dispatch::DOMAIN_TOOL_CALL
        .try_with(|call| call.owner_actor.clone())
        .unwrap_or_else(|_| crate::gateway::visibility::ambient_actor()))
}

pub(crate) fn capture_owned_session(
    session_id: &str,
    worktree_id: Option<&WorktreeId>,
    source: &crate::capability::tool_adapters::TerminalCapabilitySource,
) -> Result<OwnedPtySession, PtyCapabilityError> {
    if session_id.trim().is_empty() {
        return Err(PtyCapabilityError::InvalidInput(
            "session_id must not be empty".into(),
        ));
    }
    let actor = terminal_actor(worktree_id)?;
    let manager = source.manager().ok_or(PtyCapabilityError::Unavailable)?;
    let provider_generation = manager
        .owned_generation(session_id, actor.as_deref(), worktree_id)
        .ok_or(PtyCapabilityError::NotFound)?;
    Ok(OwnedPtySession {
        worktree_id: worktree_id.cloned(),
        session_id: session_id.to_owned(),
        provider_generation,
        provider: manager.provider_handle(),
        source: None,
    })
}

/// The largest terminal geometry `pty.spawn` / `pty.resize` will accept, per
/// axis.
///
/// `Grid` allocates `rows * cols` cells of 16 bytes each in a single `vec!`,
/// twice over on a resize (a whole second grid is built before the swap), and
/// `rows`/`cols` arrive on the wire as bare `u16`. At the type's ceiling that
/// is 65535 x 65535 x 16 B ~= 68 GB in one allocation — and a Rust allocation
/// failure calls `handle_alloc_error`, which **aborts the process**. It does
/// not unwind, so there is no `catch_unwind` and no failed-request arm: the
/// whole daemon goes, including the vault it holds. `pty.resize` is the
/// cheaper way to reach it, because unlike `pty.spawn` it never consults
/// `[policies.terminal] enabled`.
///
/// 1000 because 1000 x 1000 = 10^6 cells = 16 MB, which is a grid a host can
/// lose without noticing, and because a 1000-COLUMN terminal needs a window
/// roughly 7000 px wide at any legible monospace advance — wider than an 8K
/// display, let alone a Panel pane inside one. No real terminal has ever
/// asked for it. The number is deliberately far below "the largest value that
/// would still work": this is a floor against a malformed request, not a
/// capacity plan, and the failure it prevents is unrecoverable while the
/// failure it causes is a legible error message.
///
/// **Refused, never silently clamped.** A client that sends nonsense has to
/// learn it did; a clamp would leave it rendering against dimensions the
/// server never agreed to. Note what the shipped client does and do not copy
/// it: `render::viewport_cells` clamps its own measurement to
/// `f64::from(u16::MAX)` — the largest value this server will *parse*, not one
/// it survives. Client-side clamping is not the enforcement point and cannot
/// be: the bound has to hold for a caller that never ran our JavaScript.
pub const MAX_TERMINAL_DIMENSION: u16 = 1000;

/// The one geometry predicate, shared by `pty.spawn` and `pty.resize`.
///
/// One body rather than a check at each call site: these are the two faces of
/// the same question, and a bound enforced on one face is not a bound. `0` is
/// admitted on purpose — it is the wire's "unset", which `PtySession::spawn`
/// substitutes 24/80 for and `note_viewport` raises with `.max(1)`; refusing
/// it here would break every client that omits the fields.
pub(crate) fn check_dimensions(rows: u16, cols: u16) -> Result<(), String> {
    if rows > MAX_TERMINAL_DIMENSION || cols > MAX_TERMINAL_DIMENSION {
        return Err(format!(
            "terminal geometry {rows}x{cols} exceeds the maximum of \
             {MAX_TERMINAL_DIMENSION}x{MAX_TERMINAL_DIMENSION} (rows x cols)"
        ));
    }
    Ok(())
}

/// What a caller sees when `[policies.terminal] enabled = false`.
///
/// The gate itself is enforced in `TerminalCapabilitySource::invoke_spawn`
/// (`crate::capability::tool_adapters`), and this text travels with the refusal
/// from there: a refusal that only says "unavailable" leaves the operator with
/// no lever, while the setting that turns the feature back on is one line away
/// in `config.toml`. Kept here next to the other `pty` wire texts so the gate
/// and its explanation have one owner.
pub(crate) const TERMINAL_DISABLED_HINT: &str =
    "the embedded terminal is disabled: set `[policies.terminal] enabled = true` \
     in config.toml to turn it on";

#[derive(Debug, Deserialize)]
struct ListParams {
    worktree_id: Option<WorktreeId>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryParams {
    worktree_id: Option<WorktreeId>,
    #[serde(flatten)]
    request: aleph_protocol::pty::PtyHistoryRequest,
}

#[derive(Debug, Deserialize)]
pub struct InputParams {
    pub session_id: String,
    pub worktree_id: Option<WorktreeId>,
    /// Bytes to send to the child's stdin.
    pub data: String,
    /// When true, `data` is base64-decoded before writing (binary-safe paste);
    /// otherwise it is sent as raw UTF-8 (the common keystroke case).
    #[serde(default)]
    pub base64: bool,
}

#[derive(Debug, Deserialize)]
pub struct ResizeParams {
    pub session_id: String,
    pub worktree_id: Option<WorktreeId>,
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug, Deserialize)]
pub struct CloseParams {
    pub session_id: String,
    pub worktree_id: Option<WorktreeId>,
}

#[derive(Debug, Deserialize)]
pub struct AttachParams {
    pub session_id: String,
    pub worktree_id: Option<WorktreeId>,
}

/// `pty.spawn` — open a new terminal session, returning its id.
///
/// Every decision behind this call — the `[policies.terminal] enabled` gate,
/// the workspace-root jail, and the `scrollback_lines`/`max_sessions` values
/// handed to the manager — is made in `TerminalCapabilitySource::invoke_spawn`,
/// against the single live `Config` the `source` was built with. This handler
/// parses the request and maps the source's typed response onto JSON-RPC.
pub async fn handle_spawn_with_source(
    request: JsonRpcRequest,
    source: Arc<crate::capability::tool_adapters::TerminalCapabilitySource>,
) -> JsonRpcResponse {
    let id = request.id.clone();
    let params: SpawnParams = match request.params {
        Some(mut params) => {
            // Gateway deduplication handles the transport key before dispatch.
            // Keep the provider payload strict after removing that field.
            if let Some(fields) = params.as_object_mut() {
                fields.remove("idempotency_key");
            }
            match serde_json::from_value(params) {
                Ok(value) => value,
                Err(error) => {
                    return JsonRpcResponse::error(
                        id,
                        INVALID_PARAMS,
                        format!("invalid params: {error}"),
                    );
                }
            }
        }
        None => SpawnParams::default(),
    };
    gateway_response(
        id.clone(),
        source
            .invoke_legacy_gateway(
                aleph_protocol::capability::PtyToolParams::Spawn { params },
                format!(
                    "pty.spawn:{}",
                    id.as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "notification".into())
                ),
                CancellationToken::new(),
                None,
            )
            .await,
    )
}

fn gateway_response(
    id: Option<serde_json::Value>,
    result: Result<
        serde_json::Value,
        crate::capability::special_dispatch::CapabilityInvocationError,
    >,
) -> JsonRpcResponse {
    use crate::capability::special::CapabilityDispatchError;
    use crate::capability::special_dispatch::CapabilityInvocationError;
    match result {
        Ok(value) => JsonRpcResponse::success(id, value),
        Err(CapabilityInvocationError::Policy(error)) => {
            JsonRpcResponse::error(id, PERMISSION_DENIED, error.to_string())
        }
        // Unavailability that names its own remedy ("the embedded terminal is
        // disabled: set `[policies.terminal] enabled = true` …") keeps the
        // service-unavailable class — the client's retry/disable handling is
        // still right — but not the opaque literal: a refusal the operator can
        // act on has to say what to act on.
        Err(CapabilityInvocationError::Handler(CapabilityDispatchError::UnavailableReason(
            message,
        ))) => JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, message),
        Err(CapabilityInvocationError::Unavailable)
        | Err(CapabilityInvocationError::Resolve(_))
        | Err(CapabilityInvocationError::Cancelled) => {
            JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, "terminal capability unavailable")
        }
        // A request this call refuses on its own terms — an out-of-jail cwd, a
        // geometry past the allocation ceiling — is the caller's to correct,
        // and the reason is the useful part: collapse it into INTERNAL_ERROR
        // and the client learns only that the server broke.
        Err(CapabilityInvocationError::Handler(CapabilityDispatchError::InvalidInput(message))) => {
            JsonRpcResponse::error(id, INVALID_PARAMS, message)
        }
        Err(CapabilityInvocationError::Handler(CapabilityDispatchError::NotFound(_))) => {
            JsonRpcResponse::error(id, INVALID_PARAMS, "terminal session was not found")
        }
        Err(CapabilityInvocationError::Handler(error)) => {
            JsonRpcResponse::error(id, INTERNAL_ERROR, error.to_string())
        }
    }
}

async fn session_request<T: serde::de::DeserializeOwned>(
    request: JsonRpcRequest,
    source: Arc<TerminalCapabilitySource>,
    method: &str,
    convert: impl FnOnce(T) -> (Option<WorktreeId>, PtyToolParams),
) -> JsonRpcResponse {
    let (tree, params) = match parse(request.params, &request.id) {
        Ok(value) => convert(value),
        Err(response) => return response,
    };
    let id = request.id;
    let Some(session_id) = params.session_id() else {
        return JsonRpcResponse::error(id, INVALID_PARAMS, "expected a terminal session");
    };
    let owned = match capture_gateway_session(&id, session_id, tree.as_ref(), &source) {
        Ok(owned) => owned,
        Err(response) => return response,
    };
    #[cfg(test)]
    let reads = matches!(
        params,
        PtyToolParams::History { .. } | PtyToolParams::Attach { .. }
    );
    #[cfg(test)]
    if reads {
        wait_for_handler_handoff().await;
    }
    let call_id = id
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_else(|| "notification".into());
    let result = source
        .invoke_legacy_gateway(
            params,
            format!("{method}:{call_id}"),
            CancellationToken::new(),
            Some(owned),
        )
        .await;
    #[cfg(test)]
    if reads {
        observe_stale_provider(&result);
    }
    gateway_response(id, result)
}

pub async fn handle_input_with_source(
    request: JsonRpcRequest,
    source: Arc<TerminalCapabilitySource>,
) -> JsonRpcResponse {
    session_request(request, source, "pty.input", |params: InputParams| {
        (
            params.worktree_id,
            PtyToolParams::Input {
                session_id: params.session_id,
                data: params.data,
                base64: params.base64,
            },
        )
    })
    .await
}

pub async fn handle_history_with_source(
    request: JsonRpcRequest,
    source: Arc<TerminalCapabilitySource>,
) -> JsonRpcResponse {
    session_request(
        request,
        source,
        "pty.history",
        |HistoryParams {
             worktree_id,
             request,
         }| {
            (
                worktree_id,
                PtyToolParams::History {
                    session_id: request.session_id,
                    before: request.before,
                    limit: request.limit,
                },
            )
        },
    )
    .await
}

pub async fn handle_attach_with_source(
    request: JsonRpcRequest,
    source: Arc<TerminalCapabilitySource>,
) -> JsonRpcResponse {
    session_request(
        request,
        source,
        "pty.attach",
        |AttachParams {
             worktree_id,
             session_id,
         }| { (worktree_id, PtyToolParams::Attach { session_id }) },
    )
    .await
}

pub async fn handle_resize_with_source(
    request: JsonRpcRequest,
    source: Arc<TerminalCapabilitySource>,
) -> JsonRpcResponse {
    session_request(request, source, "pty.resize", |params: ResizeParams| {
        (
            params.worktree_id,
            PtyToolParams::Resize {
                session_id: params.session_id,
                rows: params.rows,
                cols: params.cols,
            },
        )
    })
    .await
}

pub async fn handle_close_with_source(
    request: JsonRpcRequest,
    source: Arc<TerminalCapabilitySource>,
) -> JsonRpcResponse {
    session_request(
        request,
        source,
        "pty.close",
        |CloseParams {
             worktree_id,
             session_id,
         }| { (worktree_id, PtyToolParams::Close { session_id }) },
    )
    .await
}

pub async fn handle_list_with_source(
    request: JsonRpcRequest,
    source: Arc<crate::capability::tool_adapters::TerminalCapabilitySource>,
) -> JsonRpcResponse {
    let worktree_id = match request.params {
        None | Some(serde_json::Value::Null) => None,
        params => match parse::<ListParams>(params, &request.id) {
            Ok(params) => params.worktree_id,
            Err(response) => return response,
        },
    };
    let id = request.id;
    let mut response = gateway_response(
        id.clone(),
        source
            .invoke_legacy_gateway(
                aleph_protocol::capability::PtyToolParams::List { worktree_id },
                format!(
                    "pty.list:{}",
                    id.as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| "notification".into())
                ),
                CancellationToken::new(),
                None,
            )
            .await,
    );
    if let Some(result) = response
        .result
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    {
        result.insert(
            "appearance".into(),
            serde_json::json!(source.terminal_appearance().await),
        );
    }
    response
}

#[allow(clippy::result_large_err)]
fn capture_gateway_session(
    id: &Option<serde_json::Value>,
    session_id: &str,
    worktree_id: Option<&WorktreeId>,
    source: &Arc<crate::capability::tool_adapters::TerminalCapabilitySource>,
) -> Result<OwnedPtySession, JsonRpcResponse> {
    use crate::builtin_tools::process_journal;
    use crate::gateway::pty::{owner_admits, SessionOwner};

    let error = match capture_owned_session(session_id, worktree_id, source) {
        Ok(owned) => return Ok(owned.with_source(Arc::clone(source))),
        Err(error) => error,
    };
    let owner_unknown = source
        .manager()
        .is_none_or(|manager| matches!(manager.owner_of(session_id), SessionOwner::Unknown));
    let actor = crate::gateway::visibility::ambient_actor();
    let tombstone = (error == PtyCapabilityError::NotFound
        && worktree_id.is_none()
        && owner_unknown
        && !session_id.starts_with(crate::gateway::pty::manager::PRIVATE_PTY_PREFIX))
    .then(|| process_journal::lookup_pty(session_id))
    .flatten()
    .filter(|job| owner_admits(Some(job.record.owner.as_str()), actor.as_deref()))
    .and_then(|job| process_journal::tombstone_report(&job));
    let message = tombstone.map_or_else(|| error.to_string(), |report| report.text_with_output());
    Err(JsonRpcResponse::error(id.clone(), INVALID_PARAMS, message))
}

/// Parse typed params, mapping a missing/invalid body to `INVALID_PARAMS`.
#[allow(clippy::result_large_err)]
fn parse<T: serde::de::DeserializeOwned>(
    params: Option<serde_json::Value>,
    id: &Option<serde_json::Value>,
) -> Result<T, JsonRpcResponse> {
    let params = params
        .ok_or_else(|| JsonRpcResponse::error(id.clone(), INVALID_PARAMS, "missing params"))?;
    serde_json::from_value(params).map_err(|error| {
        JsonRpcResponse::error(
            id.clone(),
            INVALID_PARAMS,
            format!("invalid params: {error}"),
        )
    })
}

#[cfg(test)]
#[test]
fn worktree_pty_ownership_history_keeps_the_provider_request_strict() {
    use serde_json::json;
    let legacy = serde_json::from_value::<HistoryParams>(json!({"session_id":"s"})).unwrap();
    let scoped =
        serde_json::from_value::<HistoryParams>(json!({"session_id":"s","worktree_id":"a"}))
            .unwrap();
    assert_eq!(legacy.worktree_id, None);
    assert_eq!(scoped.worktree_id, Some(WorktreeId("a".into())));
    assert_eq!(legacy.request, scoped.request);
    assert!(serde_json::from_value::<HistoryParams>(
        json!({"session_id":"s","creator_id":"alice"})
    )
    .is_err());
}
