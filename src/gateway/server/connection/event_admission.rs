//! The one event-admission decision every connection kind shares.
//!
//! The global event bus is process-wide; this function decides, for one
//! connection and one bus frame, whether the frame is dropped, sent (and in
//! which exact wire form), or whether the connection must close. Legacy `/ws`,
//! Desktop IPC and Web `/v1/ws` all call it, so there is one filter, one
//! ownership rule and one projection — never a per-transport copy.
//!
//! Moved verbatim out of the legacy `/ws` event arm; only control flow changed
//! (`continue` → [`EventVerdict::Skip`], socket writes → returned verdicts).

use aleph_protocol::{
    chat_transcript::CHAT_TOOL_TOPIC,
    system_hello::Feature,
    thought::THOUGHT_TRANSLATION_TOPIC,
    workbench::answer::{ChatAnswer, CHAT_ANSWER_TOPIC},
};
use serde_json::Value;
use tokio::sync::broadcast::{self, error::RecvError};
use tracing::{debug, info, warn};

use super::{
    device_revoked_id, device_revoked_should_close, event_wire_form, extract_topic_and_data,
    is_token_rotated_frame, overflow_warning_frame, ui_display_admits_connection, v1_event_wire,
    visibility_payload, wall_admits, ConnectionContext,
};

use crate::gateway::event_bus::{DELETED_SESSION_OWNERSHIP, DELETED_TEAM_OWNERSHIP};
use crate::gateway::event_emitter::workbench::DirectoryKind;
use crate::gateway::event_visibility::SessionOwnership;
use crate::gateway::handlers::chat_presentation::{is_tool_source_topic, project_live_tool};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct DirectoryGrants {
    design_review: bool,
    application: bool,
}

impl DirectoryGrants {
    fn new(features: &[Feature]) -> Self {
        Self {
            design_review: aleph_protocol::system_hello::admits_design_review(features),
            application: aleph_protocol::system_hello::admits_workspace_apps(features),
        }
    }

    fn allows(self, kind: DirectoryKind) -> bool {
        match kind {
            DirectoryKind::DesignReview => self.design_review,
            DirectoryKind::Application => self.application,
        }
    }
}

/// Only a negotiated, bare directory invalidation can create this write guard.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct DirectoryAdmission {
    source: String,
    directories: DirectoryGrants,
    desktop_ipc: bool,
    device: Option<String>,
    connection: tokio_util::sync::CancellationToken,
    grant: Option<tokio_util::sync::CancellationToken>,
}

impl DirectoryAdmission {
    pub(super) async fn still_admitted(self, ctx: &ConnectionContext, conn_id: &str) -> bool {
        // Replay the original publication, never the JSON-RPC projection. Only
        // workspace and directory negotiation apply to this exact event kind.
        let verdict = admit_with_presentation(
            ctx,
            conn_id,
            self.device.as_deref(),
            self.source,
            false,
            self.desktop_ipc,
            true,
            false,
            false,
            self.directories,
            Default::default(),
        )
        .await;
        matches!(verdict, EventVerdict::DirectoryInvalidation(_, current)
            if current.connection == self.connection && current.grant == self.grant)
    }
}

/// What a connection does with one bus frame.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum EventVerdict {
    /// Not for this connection.
    Skip,
    /// Send these exact wire bytes (projection and wrapping already applied).
    Send(String),
    /// A V1 projection that requires a fresh bound credential at the write edge.
    ChatPresentation(String),
    DirectoryInvalidation(String, Box<DirectoryAdmission>),
    /// Close the connection; the reason is the WebSocket close reason
    /// (`token_rotated` / `device_revoked`, close code 4001 on `/ws`).
    Close(&'static str),
}

/// Decide what connection `conn_id` does with one bus frame.
///
/// `session_device_id` is the device the connection authenticated with, used
/// by the per-device revocation kick. Identity, role, permissions and channel
/// kind are read from the shared `connections` row, so a live restamp is seen
/// here in the same instant the request path sees it.
pub(super) async fn admit_event(
    ctx: &ConnectionContext,
    conn_id: &str,
    session_device_id: Option<&str>,
    event_json: String,
) -> EventVerdict {
    admit_with_presentation(
        ctx,
        conn_id,
        session_device_id,
        event_json,
        false,
        false,
        false,
        false,
        false,
        DirectoryGrants::default(),
        Default::default(),
    )
    .await
}

// The wire form is a projection. Only a typed publication may enter this path.
fn answer_publication(
    raw: &str,
    parsed: Option<&Value>,
    negotiated: bool,
) -> Result<Option<ChatAnswer>, ()> {
    let Some(frame) = parsed else {
        return if raw.starts_with(crate::gateway::event_bus::ANSWER_PREFIX) {
            Err(())
        } else {
            Ok(None)
        };
    };
    let (topic, data) = extract_topic_and_data(frame);
    if topic == CHAT_ANSWER_TOPIC {
        if !negotiated || !raw.starts_with(crate::gateway::event_bus::ANSWER_PREFIX) {
            return Err(());
        }
        let payload: ChatAnswer =
            serde_json::from_value(data.ok_or(())?.clone()).map_err(|_| ())?;
        return payload.is_valid().then_some(Some(payload)).ok_or(());
    }
    if frame["method"] == CHAT_ANSWER_TOPIC
        || frame["params"]["type"] == "chat_answer"
        || frame["params"]["topic"] == CHAT_ANSWER_TOPIC
        || frame["topic"] == CHAT_ANSWER_TOPIC
    {
        return Err(());
    }
    Ok(None)
}

async fn admit_with_presentation(
    ctx: &ConnectionContext,
    conn_id: &str,
    session_device_id: Option<&str>,
    event_json: String,
    chat_transcript: bool,
    desktop_ipc: bool,
    workspace_v1: bool,
    documents: bool,
    trade: bool,
    directories: DirectoryGrants,
    catalog: crate::workbench::CatalogAccess,
) -> EventVerdict {
    // Shared-token rotation closes remote network sessions. Desktop IPC
    // continues to derive its identity from the OS and the local owner.
    if is_token_rotated_frame(&event_json) {
        if !desktop_ipc && !ctx.client_is_local {
            info!("token rotated — closing remote session {}", conn_id);
            return EventVerdict::Close("token_rotated");
        }
        return EventVerdict::Skip;
    }
    // Per-device revocation kick: close only the sessions bound
    // to the revoked device. `gateway.devices.revoke` already
    // downgraded this connection to the login wall synchronously
    // (`invalidate_device_sessions`), so anything pipelined ahead
    // of this frame is refused rather than served; this closes the
    // socket so the client stops holding a dead session open.
    if device_revoked_should_close(&event_json, session_device_id) {
        info!("device revoked — closing session {}", conn_id);
        return EventVerdict::Close("device_revoked");
    }
    // Everyone else: the revocation names another device (or none
    // of ours). Never forwarded — it carries a device id and no
    // client renders it.
    if device_revoked_id(&event_json).is_some() {
        return EventVerdict::Skip;
    }
    // Parse ONCE. This value is what the filter chain reads
    // and what the wire-form step below rewrites/wraps —
    // it used to be parsed a second time purely to decide
    // whether to wrap, which is what paid for the payload
    // projection now folded in here.
    let mut parsed = serde_json::from_str::<serde_json::Value>(&event_json).ok();
    let answer = match answer_publication(
        &event_json,
        parsed.as_ref(),
        chat_transcript && catalog.v2 && workspace_v1 && ctx.session_store.is_some(),
    ) {
        Ok(value) => value,
        Err(()) => return EventVerdict::Skip,
    };
    let directory = parsed.as_ref().and_then(|frame| {
        use serde::Deserialize;
        let (topic, data) = extract_topic_and_data(frame);
        if topic != crate::gateway::event_emitter::workbench::TOPIC {
            return None;
        }
        let data = data?;
        let kind = DirectoryKind::deserialize(&data["kind"]).ok()?;
        Some((frame, data, kind))
    });
    let directory = if let Some((frame, data, kind)) = directory {
        // Accept only a bare directory invalidation. The topic extractor also
        // accepts params.data for other events, so require both top-level keys.
        if !data["kind"].is_string()
            || !directories.allows(kind)
            || frame.get("topic").is_none()
            || frame.get("data").is_none()
            || !frame["timestamp"].is_u64()
            || frame.as_object().map(|o| o.len()) != Some(3)
            || data.as_object().map(|o| o.len()) != Some(3)
        {
            return EventVerdict::Skip;
        }
        let Some(key) = data["session_key"]
            .as_str()
            .and_then(crate::gateway::router::SessionKey::from_key_string)
            .filter(|key| key.is_interactive())
        else {
            return EventVerdict::Skip;
        };
        let Some(instance) = data["session_instance"].as_str() else {
            return EventVerdict::Skip;
        };
        Some((kind, key, instance.to_owned()))
    } else {
        None
    };
    let catalog_version = parsed
        .as_mut()
        .filter(|frame| {
            frame.get("topic").and_then(Value::as_str)
                == Some(crate::gateway::event_emitter::workbench::TOPIC)
        })
        .and_then(Value::as_object_mut)
        .and_then(|frame| frame.remove("catalog_version"));
    let receipt_user = parsed
        .as_mut()
        .and_then(Value::as_object_mut)
        .and_then(|frame| frame.remove(crate::gateway::event_bus::RECEIPT_USER));
    let (session, team) = parsed
        .as_mut()
        .and_then(Value::as_object_mut)
        .map(|frame| {
            (
                frame.remove(DELETED_SESSION_OWNERSHIP),
                frame.remove(DELETED_TEAM_OWNERSHIP),
            )
        })
        .unwrap_or_default();
    if session.is_some() && team.is_some() {
        return EventVerdict::Skip;
    }
    let deleted_team = team.is_some();
    let deleted_ownership = session.or(team);
    let deleted_ownership = match deleted_ownership {
        Some(ownership) => match serde_json::from_value::<SessionOwnership>(ownership) {
            Ok(ownership) => Some(ownership),
            Err(_) => return EventVerdict::Skip,
        },
        None => None,
    };
    let mut directory_admission = None;
    // Try to extract topic from event for filtering
    let (should_forward, projected_payload) = if let Some(event_obj) = parsed.as_ref() {
        let (topic, event_data) = extract_topic_and_data(event_obj);
        let worktree = topic == aleph_protocol::worktrees::WORKTREES_CHANGED;
        // The terminal manager validates this stamp against the live session or exit record.
        let private_pty = matches!(
            topic,
            aleph_protocol::pty::PTY_SCREEN_TOPIC | aleph_protocol::pty::PTY_EXIT_TOPIC
        ) && event_data.is_some_and(|data| data.get("worktree_id").is_some());
        let workspace = topic == crate::gateway::event_emitter::workbench::TOPIC;
        let admits_answer = |state: &super::ConnectionState| {
            if answer.is_none() {
                return true;
            }
            let verified = if desktop_ipc {
                Some(crate::gateway::security::store::OWNER_USER_ID)
            } else {
                state.verified_user.as_deref()
            };
            !state.first_message
                && !state.disconnected.is_cancelled()
                && state.device_id.as_deref() == session_device_id
                && (desktop_ipc || {
                    let features = &state.remote_workspace.features;
                    features.contains(&Feature::ChatTranscript)
                        && features.contains(&Feature::LiveEvents)
                        && crate::gateway::panel_project_context::catalog_access(features).v2
                })
                && crate::gateway::caller_identity::verified_caller_user(
                    Some(&state.caller_role),
                    state.caller_user.as_deref(),
                    verified,
                )
                .is_some_and(|user| event_obj["answer_owner"] == user)
        };
        let admits_workspace = |state: &super::ConnectionState| {
            use aleph_protocol::system_hello::Feature;
            let remote = &state.remote_workspace.features;
            let kind = event_data
                .and_then(|data| data.get("kind"))
                .and_then(Value::as_str);
            (workspace_v1
                || (remote.contains(&Feature::WorkspaceV1)
                    && state.verified_device_token_id.is_some()
                    && state.device_id.as_deref() == session_device_id
                    && state.verified_user.is_some()
                    && state.verified_user == state.caller_user))
                && if let Some((directory_kind, ..)) = &directory {
                    let verified = if desktop_ipc {
                        Some(crate::gateway::security::store::OWNER_USER_ID)
                    } else {
                        state.verified_user.as_deref()
                    };
                    !state.first_message
                        && !state.disconnected.is_cancelled()
                        && state.verified_device_token_id.is_none()
                        && state.device_id.as_deref() == session_device_id
                        && if desktop_ipc {
                            state.verified_user.is_none() && session_device_id.is_none()
                        } else {
                            session_device_id.is_some()
                                && DirectoryGrants::new(remote).allows(*directory_kind)
                                && state
                                    .remote_workspace
                                    .lifetime
                                    .as_ref()
                                    .is_some_and(|grant| !grant.is_cancelled())
                        }
                        && crate::gateway::caller_identity::verified_caller_user(
                            Some(&state.caller_role),
                            state.caller_user.as_deref(),
                            verified,
                        )
                        .is_some()
                } else {
                    match kind {
                        Some("surface") => {
                            let access = if workspace_v1 {
                                catalog
                            } else {
                                crate::gateway::panel_project_context::catalog_access(remote)
                            };
                            catalog_version
                                .as_ref()
                                .and_then(Value::as_u64)
                                .and_then(|v| u32::try_from(v).ok())
                                .is_some_and(|v| access.allows(v))
                        }
                        Some("simulation") => trade || remote.contains(&Feature::WorkspaceTradeV1),
                        Some("document") => {
                            documents || remote.contains(&Feature::WorkspaceDocumentV1)
                        }
                        _ => true,
                    }
                }
        };
        let delegation = topic == "pr.delegation.changed";
        let receipt = topic == "stream.session_receipt_changed";
        if receipt != receipt_user.is_some()
            || ((receipt || delegation) && ctx.session_store.is_none())
        {
            return EventVerdict::Skip;
        }
        if deleted_team {
            if topic != "team.changed"
                || !event_data.is_some_and(|data| {
                    data["change"] == "deleted"
                        && data["team_id"].as_str().is_some_and(|id| !id.is_empty())
                })
            {
                return EventVerdict::Skip;
            }
        } else if deleted_ownership.is_some() && topic != "stream.session_updated" {
            return EventVerdict::Skip;
        }
        let presenting_tool = chat_transcript && is_tool_source_topic(topic);
        // A tool presentation is produced here, never by the process-wide bus.
        if topic == CHAT_TOOL_TOPIC || (presenting_tool && ctx.session_store.is_none()) {
            return EventVerdict::Skip;
        }
        if !ctx
            .event_visibility
            .terminal_frame_admits(topic, event_data)
        {
            return EventVerdict::Skip;
        }
        // The event bus is process-wide; enforce UI ownership at
        // this transport boundary before the generic subscriber
        // receives the payload. Panel surface-id filtering is only
        // a second line of defense.
        if topic == THOUGHT_TRANSLATION_TOPIC
            && event_data
                .and_then(|data| data.get("connection_id"))
                .and_then(Value::as_str)
                != Some(conn_id)
        {
            return EventVerdict::Skip;
        }
        if !ui_display_admits_connection(topic, event_data, conn_id)
            || (topic == "capabilities.ui.display"
                && !crate::gateway::capability_ui::display_mount_admits(event_data, conn_id))
        {
            return EventVerdict::Skip;
        }

        // The login wall + permission-based scope guard check +
        // surface audience + caller identity for the owner-scoped
        // event filter (P1, spec §5.4). All four read the same
        // ConnectionState under one lock — extend the tuple, don't
        // take the lock twice.
        let (wall_ok, scope_allowed, channel_kind, event_caller_user, event_caller_role) = {
            let conns = ctx.connections.read().await;
            if directory.is_some() {
                let Some(state) = conns.get(conn_id) else {
                    return EventVerdict::Skip;
                };
                directory_admission = Some(Box::new(DirectoryAdmission {
                    source: event_json.clone(),
                    directories,
                    desktop_ipc,
                    device: session_device_id.map(str::to_owned),
                    connection: state.disconnected.clone(),
                    grant: state.remote_workspace.lifetime.clone(),
                }));
            }
            match conns.get(conn_id) {
                Some(s) => (
                    // 0th term: the login wall, the same predicate
                    // and the same `caller_role` field the request
                    // arm evaluates at the top of the dispatch loop
                    // — so a live demotion through
                    // `restamp_live_connections` closes the event
                    // plane in the same instant it closes the RPC
                    // plane. The method argument is `""`: there is
                    // no `connect` exemption to grant here, because
                    // an event is never the frame that authorizes a
                    // connection.
                    wall_admits(Some(s.caller_role.as_str()), "")
                        && (!workspace || admits_workspace(s))
                        && admits_answer(s),
                    ctx.event_scope_guard.can_receive(topic, &s.permissions),
                    s.channel_kind,
                    s.caller_user.clone(),
                    // The 5th term reads the role too: a
                    // fleet-scoped frame has no owner to
                    // compare against, and the topic-prefix
                    // term above cannot tell it apart from
                    // its session-scoped siblings.
                    s.caller_role.clone(),
                ),
                None => (false, false, None, None, String::new()),
            }
        };

        if (topic == "sessions.directory.changed" || worktree || private_pty)
            && (ctx.session_store.is_none()
                || !crate::gateway::caller_identity::caller_may_choose_directory_as(
                    Some(&event_caller_role),
                    desktop_ipc || ctx.client_is_local,
                ))
        {
            return EventVerdict::Skip;
        }
        let visibility_payload = visibility_payload(event_obj, event_data);
        // The removed member may have subscribed only to worktrees.changed. Purge
        // their targeted filters before considering the project event's audience.
        if topic == "projects.changed" {
            if let (Some(actor), Some(data), Some(store)) = (
                event_caller_user.as_deref(),
                visibility_payload,
                crate::projects::ProjectStore::opened(),
            ) {
                if let Some(project) = data.get("project_id").and_then(Value::as_str) {
                    if data.get("affected_user").and_then(Value::as_str) == Some(actor)
                        && !crate::gateway::visibility::project_visible_to(project, Some(actor))
                    {
                        if let Ok(ids) = store.worktree_ids_for(actor, project) {
                            ctx.subscription_manager
                                .revoke_worktrees(conn_id, &ids)
                                .await;
                        }
                    }
                }
            }
        }

        // `note_frame` runs unconditionally, before the filter —
        // every connection's loop keeps the shared, process-wide
        // index warm (first writer wins) regardless of whether
        // THIS connection ends up receiving the frame.
        ctx.event_visibility
            .note_frame(topic, visibility_payload)
            .await;

        let mut admits = wall_ok
            && scope_allowed
            && crate::gateway::surface::delivery::audience_allows(event_data, channel_kind)
            && ctx
                .subscription_manager
                .should_receive(conn_id, topic, event_data)
                .await
            && match (deleted_ownership.as_ref(), ctx.session_store.as_ref()) {
                (Some(ownership), _) => event_caller_user
                    .as_deref()
                    .is_some_and(|caller| ownership.visible_to(caller)),
                (None, _) if topic == "team.changed" => {
                    use crate::gateway::event_visibility::{session_identity_of, SessionIdentity};
                    match (
                        session_identity_of(topic, visibility_payload),
                        ctx.team_store.as_ref(),
                        event_caller_user.as_deref(),
                    ) {
                        (SessionIdentity::ByTeamId(id), Some(store), Some(caller)) => {
                            // Directory events can outlive the row cached for team chat.
                            matches!(store.get_team(&id).await, Ok(Some(team)) if SessionOwnership::from(&team).visible_to(caller))
                        }
                        _ => false,
                    }
                }
                (None, Some(store)) => {
                    ctx.event_visibility
                        .event_admits_for(
                            topic,
                            visibility_payload,
                            event_caller_user.as_deref(),
                            Some(event_caller_role.as_str()),
                            store,
                            ctx.team_store.as_ref(),
                        )
                        .await
                }
                // Operator-only events need the connection role but no store lookup.
                (None, None)
                    if topic.starts_with("team.")
                        || topic == aleph_protocol::plan::PLAN_CHANGED_TOPIC
                        || topic == crate::gateway::event_emitter::workbench::TOPIC
                        || topic == crate::gateway::event_emitter::research::TOPIC =>
                {
                    false
                }
                (None, None)
                    if crate::gateway::event_visibility::session_identity_of(
                        topic,
                        visibility_payload,
                    ) == crate::gateway::event_visibility::SessionIdentity::OperatorOnly =>
                {
                    crate::tools::turn_context::role_is_operator(Some(event_caller_role.as_str()))
                }
                // Keep the existing storeless behavior for other event classes.
                (None, None) => !matches!(
                    topic,
                    "exec.native.changed"
                        | "capability.event"
                        | "capability.event.status"
                        | "capabilities.ui.display"
                ),
            };
        if admits {
            if let Some((_, key, instance)) = &directory {
                let Some(store) = ctx.session_store.as_ref() else {
                    return EventVerdict::Skip;
                };
                if store.workbench_instance(key).await.ok().as_ref() != Some(instance)
                    || !ctx
                        .subscription_manager
                        .should_receive(conn_id, topic, event_data)
                        .await
                {
                    return EventVerdict::Skip;
                }
            }
            if let Some(payload) = &answer {
                let Some(key) =
                    crate::gateway::router::SessionKey::from_key_string(&payload.session_key)
                else {
                    return EventVerdict::Skip;
                };
                let Some(store) = ctx.session_store.as_ref() else {
                    return EventVerdict::Skip;
                };
                if !key.is_interactive()
                    || store.workbench_instance(&key).await.ok().as_ref()
                        != Some(&payload.answer.session_instance)
                {
                    return EventVerdict::Skip;
                }
            }
        }
        if admits
            && (answer.is_some()
                || receipt
                || worktree
                || private_pty
                || delegation
                || deleted_ownership.is_some()
                || topic == aleph_protocol::plan::PLAN_CHANGED_TOPIC
                || topic == crate::gateway::event_emitter::workbench::TOPIC
                || topic == crate::gateway::event_emitter::research::TOPIC
                || topic == "team.changed"
                || matches!(topic, "presence.joined" | "presence.left")
                || presenting_tool
                || topic == THOUGHT_TRANSLATION_TOPIC
                || matches!(
                    topic,
                    "capability.event" | "capability.event.status" | "capabilities.ui.display"
                ))
        {
            // Session I/O cannot bless an identity restamped while
            // it was in flight. Selection and authority stay separate.
            admits = ctx
                .connections
                .read()
                .await
                .get(conn_id)
                .is_some_and(|state| {
                    !state.first_message
                        && directory_admission.as_ref().is_none_or(|original| {
                            original.connection == state.disconnected
                                && original.grant == state.remote_workspace.lifetime
                        })
                        && admits_answer(state)
                        && (!workspace || admits_workspace(state))
                        && (!(worktree || private_pty) || {
                            let verified = if desktop_ipc {
                                Some(crate::gateway::security::store::OWNER_USER_ID)
                            } else {
                                state.verified_user.as_deref()
                            };
                            crate::gateway::caller_identity::verified_caller_user(
                                Some(&state.caller_role),
                                state.caller_user.as_deref(),
                                verified,
                            )
                            .is_some_and(|user| {
                                // ByPtySession already checked the owner for this same caller.
                                ctx.security_store.as_ref().is_some_and(|users| {
                                    crate::projects::authz::is_active_principal(users, &user)
                                }) && (private_pty || crate::gateway::event_visibility::session_identity_of(
                                    topic, event_data,
                                )
                                    == crate::gateway::event_visibility::SessionIdentity::ByUserId(
                                        user,
                                    ))
                            })
                        })
                        && (!(receipt || delegation) || {
                            let verified = if desktop_ipc {
                                Some(crate::gateway::security::store::OWNER_USER_ID)
                            } else {
                                state.verified_user.as_deref()
                            };
                            crate::gateway::caller_identity::verified_caller_user(
                                Some(&state.caller_role),
                                state.caller_user.as_deref(),
                                verified,
                            )
                            .is_some_and(|principal| {
                                delegation
                                    || receipt_user.as_ref().and_then(Value::as_str)
                                        == Some(principal.as_str())
                            })
                        })
                        && state.caller_user == event_caller_user
                        && state.caller_role == event_caller_role
                        && wall_admits(Some(&state.caller_role), "")
                        && (!presenting_tool || state.device_id.as_deref() == session_device_id)
                        && ctx.event_scope_guard.can_receive(topic, &state.permissions)
                        && crate::gateway::surface::delivery::audience_allows(
                            event_data,
                            state.channel_kind,
                        )
                        && (topic != THOUGHT_TRANSLATION_TOPIC
                            || ctx.thought_translation.as_ref().is_some_and(|service| {
                                service.event_admits(event_data, conn_id, state)
                            }))
                })
                && (topic != "capabilities.ui.display"
                    || crate::gateway::capability_ui::display_mount_admits(event_data, conn_id));
        }

        if delegation {
            // The routing identity stays on the bus, never on the wire.
            return if admits {
                EventVerdict::Send(
                    serde_json::to_string(&aleph_protocol::JsonRpcRequest::notification(
                        aleph_protocol::jsonrpc::TOPIC_EVENT_METHOD,
                        Some(serde_json::json!({"topic":topic,"data":{}})),
                    ))
                    .expect("static delegation refresh"),
                )
            } else {
                EventVerdict::Skip
            };
        }
        // 5th term, and the only one that is not pass/fail:
        // one frame (`stream.running_set_changed`) carries a
        // set spanning every user, so it is admitted whole and
        // its ARRAY is narrowed for this connection instead.
        // `None` for every other topic — see
        // `EventVisibilityIndex::project_for`, including why a
        // narrowed-to-empty frame must still be SENT.
        let projected = match (admits, ctx.session_store.as_ref()) {
            (true, Some(store)) => {
                ctx.event_visibility
                    .project_for(
                        topic,
                        visibility_payload,
                        event_caller_user.as_deref(),
                        store,
                    )
                    .await
            }
            _ => None,
        };
        (admits, projected)
    } else {
        // Can't parse event, forward by default
        (true, None)
    };

    if !should_forward {
        return EventVerdict::Skip;
    }
    // Subscription/visibility checks await; revalidate at transport admission.
    if parsed.as_ref().is_some_and(|event| {
        let (topic, data) = extract_topic_and_data(event);
        !ctx.event_visibility.terminal_frame_admits(topic, data)
    }) {
        return EventVerdict::Skip;
    }
    if let Some(ChatAnswer {
        session_key,
        answer,
    }) = answer
    {
        let params = aleph_protocol::StreamEvent::ChatAnswer {
            session_key,
            answer: Box::new(answer),
        };
        return EventVerdict::ChatPresentation(
            serde_json::json!({"jsonrpc":"2.0", "method":CHAT_ANSWER_TOPIC, "params":params})
                .to_string(),
        );
    }
    if chat_transcript {
        if let Some(frame) = parsed.as_ref() {
            let (topic, data) = extract_topic_and_data(frame);
            if is_tool_source_topic(topic) {
                return data
                    .or_else(|| frame.get("params"))
                    .and_then(|payload| project_live_tool(topic, payload))
                    .map_or(EventVerdict::Skip, EventVerdict::ChatPresentation);
            }
        }
    }
    debug!("Forwarding event to {}", conn_id);
    // Apply the projection (if any) and wrap the bare
    // TopicEvent form — see `event_wire_form`.
    let wire = match parsed {
        Some(event_obj) => {
            let original = if deleted_ownership.is_some()
                || receipt_user.is_some()
                || catalog_version.is_some()
            {
                event_obj.to_string()
            } else {
                event_json
            };
            event_wire_form(event_obj, projected_payload, original)
        }
        None => event_json,
    };
    if let Some(admission) = directory_admission {
        EventVerdict::DirectoryInvalidation(wire, admission)
    } else {
        EventVerdict::Send(wire)
    }
}

/// What a v1 endpoint does with one received bus frame.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum V1Event {
    /// Write this frame and keep serving.
    Send(String),
    /// Keep the session and subscription payload intact until writer admission.
    Plan(String),
    /// Revalidate bound authority immediately before writing this projection.
    ChatPresentation(String),
    DirectoryInvalidation(String, Box<DirectoryAdmission>),
    /// Write this warning, then end the connection: frames were lost and the
    /// client must resynchronize from a snapshot.
    Lost(String),
    /// End the connection without writing (revocation kick, bus closed).
    Close(&'static str),
}

/// The live event plane of ONE v1 connection (Desktop IPC or Web `/v1/ws`)
/// that negotiated `live_events`.
///
/// It subscribes to the bus directly — one hop, so every lost frame surfaces
/// as `Lagged` on this receiver; legacy `/ws`'s bus→buffer forwarder needs a
/// ping-tick watchdog for losses on its first hop, this does not. Every frame
/// goes through the shared [`admit_event`], then the v1 topic list, then the
/// endpoint's frame limit.
///
/// Use: select on `receiver.recv()` (cancel-safe) and pass the result to
/// [`V1EventFeed::admit`] in the branch body, never inside the select — the
/// admission awaits, and a cancelled admission would drop a frame silently.
pub(super) struct V1EventFeed {
    workspace: bool,
    documents: bool,
    trade: bool,
    directories: DirectoryGrants,
    catalog: crate::workbench::CatalogAccess,
    pub(super) receiver: broadcast::Receiver<String>,
    conn_id: String,
    device_id: Option<String>,
    max_frame_bytes: usize,
    chat_transcript: bool,
    pub(super) desktop_ipc: bool,
    overflow: u64,
}

impl V1EventFeed {
    pub(super) fn subscribe(
        ctx: &ConnectionContext,
        conn_id: String,
        device_id: Option<String>,
        max_frame_bytes: usize,
        features: &[Feature],
    ) -> Self {
        Self {
            workspace: features.contains(&Feature::WorkspaceV1),
            trade: features.contains(&Feature::WorkspaceTradeV1),
            directories: DirectoryGrants::new(features),
            catalog: crate::gateway::panel_project_context::catalog_access(features),
            documents: features.contains(&Feature::WorkspaceDocumentV1),
            receiver: ctx.event_bus.subscribe(),
            conn_id,
            device_id,
            max_frame_bytes,
            chat_transcript: features.contains(&Feature::LiveEvents)
                && features.contains(&Feature::ChatTranscript),
            desktop_ipc: false,
            overflow: 0,
        }
    }

    /// Decide one received frame. `None`: nothing to write for it.
    pub(super) async fn admit(
        &mut self,
        ctx: &ConnectionContext,
        received: Result<String, RecvError>,
    ) -> Option<V1Event> {
        let event_json = match received {
            Ok(event_json) => event_json,
            Err(RecvError::Lagged(dropped)) => {
                self.overflow += dropped;
                warn!(conn_id = %self.conn_id, dropped, "v1 event receiver lagged; closing");
                return Some(V1Event::Lost(overflow_warning_frame(
                    dropped,
                    self.overflow,
                )));
            }
            Err(RecvError::Closed) => return Some(V1Event::Close("event bus closed")),
        };
        let verdict = admit_with_presentation(
            ctx,
            &self.conn_id,
            self.device_id.as_deref(),
            event_json,
            self.chat_transcript,
            self.desktop_ipc,
            self.workspace,
            self.documents,
            self.trade,
            self.directories,
            self.catalog,
        )
        .await;
        let (wire, chat_presentation, directory) = match verdict {
            EventVerdict::Skip => return None,
            EventVerdict::Close(reason) => return Some(V1Event::Close(reason)),
            EventVerdict::Send(wire) => (wire, false, None),
            EventVerdict::ChatPresentation(wire) => (wire, true, None),
            EventVerdict::DirectoryInvalidation(wire, admission) => (wire, false, Some(admission)),
        };
        let wire = v1_event_wire(wire, ctx.session_store.is_some(), &self.conn_id)?;
        // A frame the client cannot accept is one lost frame on a live
        // connection: say so (the client marks its view stale and refetches)
        // and keep serving. Same shape bounds the receiver enforces.
        // Only directory writes retain a second, unprojected publication for replay.
        let Some(Ok(frame)) = (wire.len() <= self.max_frame_bytes
            && directory
                .as_ref()
                .is_none_or(|guard| guard.source.len() <= self.max_frame_bytes))
        .then(|| aleph_client::local_ipc::parse_payload(&wire)) else {
            self.overflow += 1;
            return Some(V1Event::Send(overflow_warning_frame(1, self.overflow)));
        };
        let (topic, _) = extract_topic_and_data(&frame);
        Some(if let Some(admission) = directory {
            V1Event::DirectoryInvalidation(wire, admission)
        } else if topic == aleph_protocol::plan::PLAN_CHANGED_TOPIC {
            V1Event::Plan(wire)
        } else if chat_presentation {
            V1Event::ChatPresentation(wire)
        } else {
            V1Event::Send(wire)
        })
    }
}

/// The next received bus frame of a connection's feed, or never when the
/// connection did not negotiate `live_events`. Cancel-safe: it only awaits
/// `broadcast::Receiver::recv`.
pub(super) async fn next_received(feed: &mut Option<V1EventFeed>) -> Result<String, RecvError> {
    match feed {
        Some(feed) => feed.receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// Characterization of the legacy `/ws` event arm, pinned against the shared
/// function it was moved into. Each case is a behavior the arm had before the
/// move; a change here is a change for every connection kind at once.
#[cfg(test)]
mod tests {
    use super::{admit_event, admit_with_presentation, EventVerdict};
    use crate::gateway::handlers::HandlerRegistry;
    use crate::gateway::lane::ChannelClass;
    use crate::gateway::middleware::MiddlewareChain;
    use crate::gateway::rate_limiter::RateLimiter;
    use crate::gateway::router::SessionKey;
    use crate::gateway::server::connection::{
        v1_event_admitted, ConnectionContext, ConnectionState,
    };
    use crate::gateway::server::GatewayServer;
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use crate::gateway::session_store::SessionStore;
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tempfile::TempDir;
    use tokio::sync::RwLock;

    fn member(user: &str) -> ConnectionState {
        let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
        state.first_message = false;
        state.caller_role = "member".into();
        state.caller_user = Some(user.into());
        state.verified_user = Some(user.into());
        state.device_id = Some(format!("device-{user}"));
        state
    }

    #[tokio::test]
    async fn web_chat_presentation_rechecks_device_at_dequeue() {
        use super::super::{
            dispatch::{CallerSnapshot, DispatchPeer},
            reply_writer::Writes,
        };

        for changed in [true, false] {
            let f = fixture(false);
            let connections = &f.ctx.connections;
            let start = CallerSnapshot::read(connections, "alice", false).await;
            let peer = DispatchPeer::bound(connections.clone(), "alice".into(), start);
            let (writes, mut replies) = Writes::queue(1);
            assert!(peer.snapshot().await.is_some());
            let ack = writes.enqueue_chat_presentation("presentation").unwrap();
            if changed {
                let mut table = connections.write().await;
                table.get_mut("alice").unwrap().device_id = Some("replacement".into());
            }
            drop(writes);
            let admitted =
                Writes::next_frame(&mut replies, &f.ctx, "alice", &peer, |_| unreachable!()).await;
            if changed {
                assert!(admitted.is_none(), "stale frame reached the Web sink");
                assert!(ack.await.is_err());
            } else {
                let (frame, sent) = admitted.unwrap();
                assert_eq!(frame, "presentation");
                sent.send(()).unwrap();
                ack.await.unwrap();
            }
        }
    }

    struct Fixture {
        ctx: ConnectionContext,
        store: Arc<dyn SessionStore>,
        _root: TempDir,
    }

    /// Two members, `alice` and `bob`, each on a connection named after them.
    fn fixture(client_is_local: bool) -> Fixture {
        fixture_with_store(client_is_local, |root, bus| {
            Arc::new(
                FileSessionStore::new(FileSessionStoreConfig {
                    base_dir: root.path().join("sessions"),
                    ..Default::default()
                })
                .unwrap()
                .with_event_bus(bus),
            )
        })
    }

    fn fixture_with_store(
        client_is_local: bool,
        store: impl FnOnce(
            &TempDir,
            Arc<crate::gateway::event_bus::GatewayEventBus>,
        ) -> Arc<dyn SessionStore>,
    ) -> Fixture {
        let root = TempDir::new().unwrap();
        let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let store = store(&root, gateway.event_bus.clone());
        let connections = Arc::new(RwLock::new(HashMap::from([
            ("alice".to_owned(), member("alice")),
            ("bob".to_owned(), member("bob")),
        ])));
        let limiter = Arc::new(RateLimiter::new(Default::default()));
        let ctx = ConnectionContext {
            middleware_chain: MiddlewareChain::new(Arc::new(HandlerRegistry::new()), limiter),
            event_bus: gateway.event_bus.clone(),
            connections,
            subscription_manager: gateway.subscription_manager.clone(),
            presence: gateway.presence.clone(),
            state_versions: gateway.state_versions.clone(),
            rate_limiter: gateway.rate_limiter.clone(),
            lane_manager: gateway.lane_manager.clone(),
            idempotency_guard: gateway.idempotency_guard.clone(),
            event_scope_guard: gateway.event_scope_guard.clone(),
            channel_class: ChannelClass::Desktop,
            ping_interval_secs: 15,
            idle_timeout_secs: 60,
            require_idempotency_key: true,
            authorization: Default::default(),
            security_store: None,
            device_token_mgr: None,
            client_ip: "127.0.0.1".parse().unwrap(),
            client_is_local,
            node_registry: gateway.node_registry.clone(),
            exec_approval_manager: None,
            audit_log: None,
            thought_translation: None,
            session_store: Some(store.clone()),
            team_store: None,
            event_visibility: gateway.event_visibility.clone(),
        };
        Fixture {
            ctx,
            store,
            _root: root,
        }
    }

    #[tokio::test]
    async fn deleted_team_frame_retains_only_its_original_audience() {
        use crate::gateway::{
            events::{ChangeKind, GatewayEventFrame},
            handlers::teams::{handle_delete, handle_delete_basic},
            protocol::JsonRpcRequest,
        };
        use crate::scope::{with_scope, ScopeAttribution, ScopeId};
        use crate::teams::{ScopedTeamStore, SqliteTeamStore};
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        let db = || rusqlite::Connection::open_in_memory().unwrap();
        let projects = crate::projects::ProjectStore::new(db());
        projects.create_schema().unwrap();
        let room = projects.create("shared", Some("alice"), None).unwrap();
        projects.add_member(&room.id, "bob").unwrap();
        let raw = SqliteTeamStore::new(db());
        raw.migrate().await.unwrap();
        let teams = ScopedTeamStore::wrap(Arc::new(raw));
        let mut fixture = fixture(true);
        fixture.ctx.session_store = None;
        fixture.ctx.team_store = Some(teams.clone());
        let bus = fixture.ctx.event_bus.clone();
        let mut events = bus.subscribe();
        for shared in [false, true] {
            let mut scope = ScopeAttribution::personal("alice");
            if shared {
                scope.scope = ScopeId::Project(room.id.clone());
            }
            let team = with_scope(
                Some(scope),
                teams.create_team(crate::teams::NewTeam {
                    name: format!("team-{shared}"),
                    description: String::new(),
                    leader_id: "agent-main".into(),
                }),
            )
            .await
            .unwrap();
            let id = team.id;
            for change in [ChangeKind::Created, ChangeKind::Updated] {
                bus.publish_frame(&GatewayEventFrame::TeamChanged {
                    team_id: id.clone(),
                    change,
                })
                .unwrap();
                let frame: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
                assert!(matches!(
                    admit(&fixture, "alice", &frame).await,
                    EventVerdict::Send(_)
                ));
                assert_eq!(
                    matches!(admit(&fixture, "bob", &frame).await, EventVerdict::Send(_)),
                    shared
                );
            }
            teams.disband_team(&id).await.unwrap();
            let mut handlers = HandlerRegistry::new();
            let (store, publisher) = (teams.clone(), bus.clone());
            handlers.register("teams.delete", move |request| {
                let (store, publisher) = (store.clone(), publisher.clone());
                async move {
                    if !shared {
                        return handle_delete_basic(request, store, publisher).await;
                    }
                    let coord = Arc::new(
                        crate::tasks::coordination::store::SqliteCoordTaskStore::new(db()),
                    );
                    coord.migrate().await.unwrap();
                    let snap = Arc::new(crate::teams::SqliteSnapshotStore::new_from_shared(
                        coord.connection_handle(),
                    ));
                    handle_delete(
                        request,
                        store,
                        coord,
                        Arc::new(
                            crate::teams::messages::store::SqliteMessageStore::new_in_memory()
                                .await,
                        ),
                        Arc::new(crate::teams::SqliteEventLogStore::new_in_memory().await),
                        Arc::new(
                            crate::teams::artifacts::SqliteArtifactStore::new_in_memory().await,
                        ),
                        snap,
                        publisher,
                    )
                    .await
                }
            });
            let request = JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: "teams.delete".into(),
                params: Some(json!({"team_id":id})),
                id: Some(json!(1)),
            };
            let delete_as = |user: &str| {
                with_scope(
                    Some(ScopeAttribution::personal(user)),
                    handlers.handle(&request),
                )
            };
            let denied = delete_as("eve").await.error.unwrap();
            assert!(teams.get_team(&id).await.unwrap().is_some());
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
            assert!(delete_as("alice").await.error.is_none());
            assert!(teams.get_team(&id).await.unwrap().is_none());
            let frame: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
            let missing = delete_as("eve").await.error.unwrap();
            assert_eq!(
                (denied.code, denied.message),
                (missing.code, missing.message)
            );
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
            assert_eq!(
                matches!(admit(&fixture, "bob", &frame).await, EventVerdict::Send(_)),
                shared
            );
            let EventVerdict::Send(wire) = admit(&fixture, "alice", &frame).await else {
                panic!("owner lost deletion")
            };
            let mut wire: Value = serde_json::from_str(&wire).unwrap();
            assert_eq!(
                wire["params"],
                json!({"topic":"team.changed","data":{"type":"team_changed","team_id":id,"change":"deleted"}})
            );
            assert_eq!(admit(&fixture, "alice", &wire).await, EventVerdict::Skip);
            wire["params"]["data"]["change"] = json!("updated");
            assert_eq!(admit(&fixture, "alice", &wire).await, EventVerdict::Skip);
        }
    }

    async fn admit(fixture: &Fixture, conn_id: &str, frame: &Value) -> EventVerdict {
        let device = format!("device-{conn_id}");
        admit_event(&fixture.ctx, conn_id, Some(&device), frame.to_string()).await
    }

    fn stream(method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "method": method, "params": params})
    }

    #[tokio::test]
    async fn guided_changes_fail_closed_without_session_store() {
        let mut fixture = fixture(false);
        let frame = json!({"topic":"exec.native.changed", "data":{
            "user_id":"alice", "session_key":SessionKey::main("guided").to_key_string(),
            "id":uuid::Uuid::new_v4(), "revision":1
        }});
        assert!(matches!(
            admit(&fixture, "alice", &frame).await,
            EventVerdict::Send(_)
        ));
        assert_eq!(admit(&fixture, "bob", &frame).await, EventVerdict::Skip);
        fixture.ctx.session_store = None;
        assert_eq!(admit(&fixture, "bob", &frame).await, EventVerdict::Skip);
        assert_eq!(admit(&fixture, "alice", &frame).await, EventVerdict::Skip);
    }

    #[tokio::test]
    async fn operator_notifications_obey_connection_role_with_or_without_session_store() {
        let mut fixture = fixture(false);
        fixture
            .ctx
            .connections
            .write()
            .await
            .get_mut("bob")
            .unwrap()
            .caller_role = "operator".into();
        let frames = [
            json!({
                "topic": crate::gateway::event_bus::RUNTIME_INSTALL_PROGRESS_TOPIC,
                "data": {"name": "git", "status": "started"}
            }),
            json!({
                "topic": "cron.job.changed",
                "data": {"job_id": "fixture-job", "change": "updated"}
            }),
            json!({
                "topic": crate::capability::group::TOPIC,
                "data": {"id": "local-work", "member": "terminal"}
            }),
            json!({
                "topic": "memory.reembed.progress",
                "data": {"task_id": "fixture-task", "completed": 1, "total": 2}
            }),
            json!({
                "topic": "memory.reembed.completed",
                "data": {"task_id": "fixture-task", "facts_updated": 2}
            }),
        ];
        for store in [Some(fixture.store.clone()), None] {
            fixture.ctx.session_store = store;
            for frame in &frames {
                assert!(v1_event_admitted(
                    &frame.to_string(),
                    fixture.ctx.session_store.is_some()
                ));
                assert_eq!(admit(&fixture, "alice", frame).await, EventVerdict::Skip);
                assert!(matches!(
                    admit(&fixture, "bob", frame).await,
                    EventVerdict::Send(_)
                ));
            }
        }
    }

    #[tokio::test]
    async fn pr_delegation_changed_only_refreshes_the_verified_owner() {
        let mut f = fixture(false);
        let frame = json!({"topic":"pr.delegation.changed","data":{"owner_user_id":"alice"}});
        let EventVerdict::Send(wire) = admit(&f, "alice", &frame).await else {
            panic!("owner missed refresh")
        };
        assert!(v1_event_admitted(&wire, true));
        assert_eq!(
            serde_json::from_str::<Value>(&wire).unwrap()["params"],
            json!({"topic":"pr.delegation.changed","data":{}})
        );
        f.ctx
            .connections
            .write()
            .await
            .get_mut("bob")
            .unwrap()
            .caller_role = "operator".into();
        assert_eq!(admit(&f, "bob", &frame).await, EventVerdict::Skip);
        assert_eq!(
            admit(
                &f,
                "alice",
                &json!({"topic":"pr.delegation.changed","data":{}})
            )
            .await,
            EventVerdict::Skip
        );
        f.ctx
            .connections
            .write()
            .await
            .get_mut("alice")
            .unwrap()
            .verified_user = None;
        assert_eq!(admit(&f, "alice", &frame).await, EventVerdict::Skip);
        f.ctx.session_store = None;
        assert_eq!(admit(&f, "bob", &frame).await, EventVerdict::Skip);
    }

    #[tokio::test]
    async fn pr_delegation_changed_desktop_ipc_uses_local_owner_only() {
        use super::{Feature, V1Event, V1EventFeed};
        use crate::gateway::security::store::OWNER_USER_ID;
        let f = fixture(true);
        let mut local = member(OWNER_USER_ID);
        local.verified_user = None;
        f.ctx
            .connections
            .write()
            .await
            .insert("desktop".into(), local);
        let mut feed =
            V1EventFeed::subscribe(&f.ctx, "desktop".into(), None, 4096, &[Feature::LiveEvents]);
        feed.desktop_ipc = true;
        let frame = |owner: &str| {
            Ok(json!({"topic":"pr.delegation.changed","data":{"owner_user_id":owner}}).to_string())
        };
        assert!(feed.admit(&f.ctx, frame("bob")).await.is_none());
        let Some(V1Event::Send(wire)) = feed.admit(&f.ctx, frame(OWNER_USER_ID)).await else {
            panic!("desktop missed refresh")
        };
        assert_eq!(
            serde_json::from_str::<Value>(&wire).unwrap()["params"],
            json!({"topic":"pr.delegation.changed","data":{}})
        );
        feed.desktop_ipc = false;
        assert!(feed.admit(&f.ctx, frame(OWNER_USER_ID)).await.is_none());
    }

    #[tokio::test]
    async fn heartbeat_notifications_reach_authenticated_readers_in_v1() {
        let fixture = fixture(false);
        let frame = json!({
            "topic": "heartbeat.task.changed",
            "data": {"task_id": "fixture-task", "change": "updated"}
        });
        assert!(v1_event_admitted(&frame.to_string(), true));
        assert!(matches!(
            admit(&fixture, "alice", &frame).await,
            EventVerdict::Send(_)
        ));
        assert_eq!(admit(&fixture, "missing", &frame).await, EventVerdict::Skip);
    }

    #[tokio::test]
    async fn token_rotation_closes_remote_and_preserves_loopback_and_desktop_ipc() {
        let frame = json!({"topic": "gateway.token.rotated", "data": {"type": "token_rotated"}});
        let remote = fixture(false);
        assert_eq!(
            admit(&remote, "alice", &frame).await,
            EventVerdict::Close("token_rotated")
        );
        let loopback = fixture(true);
        assert_eq!(admit(&loopback, "alice", &frame).await, EventVerdict::Skip);
        assert_eq!(
            admit_with_presentation(
                &remote.ctx,
                "alice",
                None,
                frame.to_string(),
                false,
                true,
                false,
                false,
                false,
                Default::default(),
                Default::default()
            )
            .await,
            EventVerdict::Skip
        );
    }

    #[tokio::test]
    async fn device_revocation_closes_only_the_named_device() {
        let fixture = fixture(false);
        let frame = json!({
            "topic": "gateway.device.revoked",
            "data": {"type": "device_revoked", "device_id": "device-alice"},
        });
        assert_eq!(
            admit(&fixture, "alice", &frame).await,
            EventVerdict::Close("device_revoked")
        );
        assert_eq!(admit(&fixture, "bob", &frame).await, EventVerdict::Skip);
    }

    #[tokio::test]
    async fn a_connection_without_a_row_or_behind_the_login_wall_receives_nothing() {
        let fixture = fixture(false);
        let frame = json!({"topic": "characterization.global", "data": {}});
        assert_eq!(admit(&fixture, "ghost", &frame).await, EventVerdict::Skip);
        fixture
            .ctx
            .connections
            .write()
            .await
            .get_mut("bob")
            .unwrap()
            .caller_role = "guest".into();
        assert_eq!(admit(&fixture, "bob", &frame).await, EventVerdict::Skip);
        assert!(matches!(
            admit(&fixture, "alice", &frame).await,
            EventVerdict::Send(_)
        ));
    }

    #[tokio::test]
    async fn a_bare_topic_event_is_wrapped_as_an_event_notification() {
        let fixture = fixture(false);
        let frame = json!({"topic": "characterization.global", "data": {"n": 1}});
        let EventVerdict::Send(wire) = admit(&fixture, "alice", &frame).await else {
            panic!("a global topic reaches a member");
        };
        let wire: Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(wire["jsonrpc"], "2.0");
        assert_eq!(wire["method"], "event");
        assert_eq!(wire["params"], frame);
    }

    #[tokio::test]
    async fn an_unparsable_frame_is_forwarded_verbatim() {
        let fixture = fixture(false);
        let verdict = admit_event(&fixture.ctx, "alice", None, "not json".into()).await;
        assert_eq!(verdict, EventVerdict::Send("not json".into()));
    }

    /// v1 narrows by the topic of the frame AS SENT: the bare stream form and
    /// the wrapped `event` form are both read through `extract_topic_and_data`,
    /// and anything off the list — or unnameable — stays off the v1 wire.
    #[test]
    fn v1_topics_narrow_by_the_wire_frames_own_topic() {
        use crate::gateway::server::connection::{overflow_warning_frame, v1_event_admitted};
        let chunk = stream("stream.response_chunk", json!({"run_id": "r"}));
        assert!(v1_event_admitted(&chunk.to_string(), true));
        assert!(v1_event_admitted(&overflow_warning_frame(1, 1), false));
        for topic in ["stream.ask_user", "stream.clarification_ended"] {
            let frame = stream(topic, json!({"session_key": "session"}));
            assert!(v1_event_admitted(&frame.to_string(), true), "{topic}");
        }
        for topic in [
            aleph_protocol::pty::PTY_SCREEN_TOPIC,
            aleph_protocol::pty::PTY_EXIT_TOPIC,
            "workspace.changed",
            "node.connected",
            "node.disconnected",
        ] {
            let frame = json!({"jsonrpc": "2.0", "method": "event", "params": {"topic": topic, "data": {}}});
            assert!(v1_event_admitted(&frame.to_string(), true), "{topic}");
        }
        for scope in [Some("skills"), Some("mcp"), None] {
            let frame = json!({"jsonrpc": "2.0", "method": "event", "params": {
                "topic": "tools.changed", "data": {"scope": scope}
            }});
            assert_eq!(
                v1_event_admitted(&frame.to_string(), true),
                scope == Some("skills")
            );
        }
        let workers = json!({"jsonrpc": "2.0", "method": "event", "params": {
            "topic": "acp.sessions.changed", "data": null
        }});
        assert!(v1_event_admitted(&workers.to_string(), true));
        let reasoning = stream("stream.reasoning", json!({"run_id": "r"}));
        assert!(!v1_event_admitted(&reasoning.to_string(), true));
        let wrapped = json!({"jsonrpc": "2.0", "method": "event", "params": {"topic": "session.created", "data": {}}});
        assert!(!v1_event_admitted(&wrapped.to_string(), true));
        assert!(!v1_event_admitted("not json", true));

        for topic in ["stream.agent_trace", "stream.model_resolved"] {
            let frame = stream(topic, json!({"run_id": "r"})).to_string();
            assert!(v1_event_admitted(&frame, true));
            assert!(!v1_event_admitted(&frame, false));
            for payload in [json!({}), json!({"run_id": ""}), json!({"run_id": 4})] {
                assert!(!v1_event_admitted(
                    &stream(topic, payload).to_string(),
                    true
                ));
            }
        }
    }

    #[tokio::test]
    async fn chat_answer_requires_trusted_owner_live_v2_transcript_and_same_instance() {
        use super::{V1Event, V1EventFeed};
        use crate::gateway::security::store::OWNER_USER_ID;
        use aleph_protocol::{system_hello::Feature, workbench::answer::ChatAnswer};
        for desktop in [false, true] {
            let mut f = fixture(desktop);
            let owner = if desktop { OWNER_USER_ID } else { "alice" };
            let key = SessionKey::main("answer-admission");
            crate::scope::with_scope(
                Some(crate::scope::ScopeAttribution::personal(owner)),
                f.store.get_or_create(&key),
            )
            .await
            .unwrap();
            let instance = f.store.workbench_instance(&key).await.unwrap();
            let mut data: ChatAnswer = serde_json::from_value(json!({
                "session_key": key.to_key_string(), "answer": {"run_id":"r", "session_instance": instance,"revision":"1",
                "block":{"catalog_version":2,"id":"answer","fallback":"ok","complete":true,"layout":[{"id":"t"}],
                "components":[{"type":"text","id":"t","text":"ok"}],"inputs":{},"series":[]}}
            })).unwrap();
            let features = [
                Feature::LiveEvents,
                Feature::WorkspaceV1,
                Feature::WorkspaceCatalogV1,
                Feature::WorkspaceCatalogV2,
                Feature::ChatTranscript,
            ];
            let device = (!desktop).then(|| "device-alice".to_owned());
            {
                let mut table = f.ctx.connections.write().await;
                let state = table.get_mut("alice").unwrap();
                state.caller_user = Some(owner.into());
                state.caller_role = "operator".into();
                state.permissions = crate::gateway::event_scope::scope_for_role("operator");
                state.verified_user = (!desktop).then(|| owner.to_owned());
                state.device_id.clone_from(&device);
                if !desktop {
                    state.replace_remote_workspace(features.to_vec());
                }
            }
            let bus = f.ctx.event_bus.clone();
            let mut rx = bus.subscribe();
            let mut publish = |user: &str, payload: &ChatAnswer| {
                bus.publish_chat_answer(user, payload);
                rx.try_recv().unwrap()
            };
            let raw = publish(owner, &data);
            assert_eq!(bus.publish(&raw), 0);
            assert_eq!(
                admit_event(&f.ctx, "alice", device.as_deref(), raw.clone()).await,
                EventVerdict::Skip
            );
            for missing in &features {
                let granted: Vec<_> = features.iter().filter(|f| *f != missing).cloned().collect();
                let mut feed =
                    V1EventFeed::subscribe(&f.ctx, "alice".into(), device.clone(), 65536, &granted);
                feed.desktop_ipc = desktop;
                assert_eq!(feed.admit(&f.ctx, Ok(raw.clone())).await, None);
            }
            let mut feed = V1EventFeed::subscribe(&f.ctx, "alice".into(), device, 65536, &features);
            feed.desktop_ipc = desktop;
            let Some(V1Event::ChatPresentation(wire)) = feed.admit(&f.ctx, Ok(raw.clone())).await
            else {
                panic!("owner missing answer")
            };
            assert!(!wire.contains("answer_owner"));
            let frame: Value = serde_json::from_str(&wire).unwrap();
            assert_eq!(frame["method"], "stream.chat_answer");
            assert_eq!(frame["params"]["session_instance"], instance);
            assert_eq!(feed.admit(&f.ctx, Ok(wire)).await, None);
            assert_eq!(feed.admit(&f.ctx, Ok(format!(" {raw}"))).await, None);
            assert_eq!(feed.admit(&f.ctx, Ok(publish("bob", &data))).await, None);
            data.answer.block.catalog_version = 3;
            assert_eq!(feed.admit(&f.ctx, Ok(publish(owner, &data))).await, None);
            data.answer.block.catalog_version = 2;
            data.answer.session_instance = "stale".into();
            assert_eq!(feed.admit(&f.ctx, Ok(publish(owner, &data))).await, None);
            data.session_key = SessionKey::main("other").to_key_string();
            assert_eq!(feed.admit(&f.ctx, Ok(publish(owner, &data))).await, None);
            f.ctx.session_store = None;
            assert_eq!(feed.admit(&f.ctx, Ok(raw.clone())).await, None);
            f.ctx.session_store = Some(f.store.clone());
            f.ctx
                .connections
                .write()
                .await
                .get_mut("alice")
                .unwrap()
                .first_message = true;
            assert_eq!(feed.admit(&f.ctx, Ok(raw)).await, None);
        }
    }

    #[tokio::test]
    async fn design_review_invalidation_requires_live_managed_feed_and_current_instance() {
        check_directory_invalidation(
            crate::gateway::event_emitter::workbench::DirectoryKind::DesignReview,
            "design_review",
        )
        .await;
    }

    #[tokio::test]
    async fn application_invalidation_requires_live_managed_feed_and_current_instance() {
        check_directory_invalidation(
            crate::gateway::event_emitter::workbench::DirectoryKind::Application,
            "application",
        )
        .await;
    }

    async fn check_directory_invalidation(
        kind: crate::gateway::event_emitter::workbench::DirectoryKind,
        wire_kind: &str,
    ) {
        use super::{V1Event, V1EventFeed};
        use crate::gateway::{event_emitter::workbench, security::store::OWNER_USER_ID};
        use aleph_protocol::system_hello::Feature::*;
        for desktop in [false, true] {
            let f = fixture(desktop);
            let owner = if desktop { OWNER_USER_ID } else { "alice" };
            let key = SessionKey::main("directory-admission");
            let create = || {
                crate::scope::with_scope(
                    Some(crate::scope::ScopeAttribution::personal(owner)),
                    f.store.get_or_create(&key),
                )
            };
            create().await.unwrap();
            let instance = f.store.workbench_instance(&key).await.unwrap();
            let mut features = vec![
                LiveEvents,
                WorkspaceV1,
                WorkspaceCatalogV1,
                WorkspaceCatalogV2,
            ];
            let mut other = features.clone();
            let (apps, reviews) = match kind {
                workbench::DirectoryKind::DesignReview => (&mut other, &mut features),
                workbench::DirectoryKind::Application => (&mut features, &mut other),
            };
            apps.push(WorkspaceAppsV1);
            reviews.extend([WorkspaceDesignV1, WorkspaceDesignReviewV1]);
            let device = (!desktop).then(|| "device-alice".to_owned());
            {
                let mut table = f.ctx.connections.write().await;
                let state = table.get_mut("alice").unwrap();
                state.caller_user = Some(owner.into());
                state.caller_role = "operator".into();
                state.permissions = crate::gateway::event_scope::scope_for_role("operator");
                state.verified_user = (!desktop).then(|| owner.to_owned());
                state.device_id.clone_from(&device);
                if !desktop {
                    state.replace_remote_workspace(features.clone());
                }
            }
            let subscribe = |granted: &[_]| {
                let mut feed =
                    V1EventFeed::subscribe(&f.ctx, "alice".into(), device.clone(), 65536, granted);
                feed.desktop_ipc = desktop;
                feed
            };
            let mut feed = subscribe(&features);
            let event = workbench::directory_event(kind, &key.to_key_string(), &instance);
            f.ctx.event_bus.publish_json(&event).unwrap();
            let raw = feed.receiver.try_recv().unwrap();
            assert_eq!(
                admit_event(&f.ctx, "alice", device.as_deref(), raw.clone()).await,
                EventVerdict::Skip
            );
            assert_eq!(subscribe(&other).admit(&f.ctx, Ok(raw.clone())).await, None);
            for missing in &features {
                let granted: Vec<_> = features.iter().filter(|f| *f != missing).cloned().collect();
                assert_eq!(
                    subscribe(&granted).admit(&f.ctx, Ok(raw.clone())).await,
                    None
                );
            }
            let Some(V1Event::DirectoryInvalidation(wire, _)) =
                feed.admit(&f.ctx, Ok(raw.clone())).await
            else {
                panic!("directory invalidation must use the live-peer queue")
            };
            let mut bounded = subscribe(&features);
            bounded.max_frame_bytes = wire.len().max(raw.len());
            let padded = format!("{raw}{}", " ".repeat(bounded.max_frame_bytes));
            assert_eq!(
                bounded.admit(&f.ctx, Ok(padded)).await,
                Some(V1Event::Send(super::overflow_warning_frame(1, 1)))
            );
            assert!(matches!(
                bounded.admit(&f.ctx, Ok(raw.clone())).await,
                Some(V1Event::DirectoryInvalidation(_, _))
            ));
            let frame: Value = serde_json::from_str(&wire).unwrap();
            assert_eq!(frame["params"]["topic"], "workbench.changed");
            assert_eq!(
                frame["params"]["data"],
                json!({"kind":wire_kind, "session_key":key.to_key_string(), "session_instance":instance})
            );
            assert_eq!(feed.admit(&f.ctx, Ok(wire.clone())).await, None);
            let bare = serde_json::to_value(&event).unwrap();
            for field in ["review_id", "id", "revision", "fields"] {
                let mut extra = bare.clone();
                extra["data"][field] = json!("private");
                assert_eq!(feed.admit(&f.ctx, Ok(extra.to_string())).await, None);
            }
            let mut missing = bare.clone();
            missing["data"]
                .as_object_mut()
                .unwrap()
                .remove("session_instance");
            let mut ordinary = missing.clone();
            ordinary["data"]["id"] = json!("private");
            ordinary["data"]["revision"] = json!(1);
            let mut extra = bare.clone();
            extra["catalog_version"] = json!(2);
            let wrapped = json!({"topic":bare["topic"], "timestamp":bare["timestamp"], "params":{"data":bare["data"]}});
            for invalid in [missing, ordinary, extra, wrapped] {
                assert_eq!(feed.admit(&f.ctx, Ok(invalid.to_string())).await, None);
            }
            let task = SessionKey::task("directory-admission", "cron", "job");
            let automated = workbench::directory_event(kind, &task.to_key_string(), &instance);
            assert_eq!(
                feed.admit(&f.ctx, Ok(serde_json::to_string(&automated).unwrap()))
                    .await,
                None
            );
            f.ctx
                .connections
                .write()
                .await
                .get_mut("alice")
                .unwrap()
                .caller_user = Some("bob".into());
            assert_eq!(feed.admit(&f.ctx, Ok(raw.clone())).await, None);
            f.ctx
                .connections
                .write()
                .await
                .get_mut("alice")
                .unwrap()
                .caller_user = Some(owner.into());
            use super::super::{
                dispatch::{CallerSnapshot, DispatchPeer},
                reply_writer::Writes,
            };
            let connections = &f.ctx.connections;
            let start = CallerSnapshot::read(connections, "alice", false).await;
            let peer = DispatchPeer::bound(connections.clone(), "alice".into(), start);
            for change in [
                "none",
                "subscription",
                "managed",
                "other_grant",
                "grant",
                "connection",
                "device",
                "during_revalidation",
                "session",
            ] {
                if desktop && matches!(change, "grant" | "other_grant") {
                    continue;
                }
                let Some(V1Event::DirectoryInvalidation(frame, admission)) =
                    feed.admit(&f.ctx, Ok(raw.clone())).await
                else {
                    panic!("expected live directory notification before {change}");
                };
                let (writes, mut replies) = Writes::queue(2);
                let ack = writes
                    .enqueue_directory_invalidation(frame, admission)
                    .unwrap();
                let next = writes.enqueue("next".to_owned()).unwrap();
                drop(writes);
                match change {
                    "during_revalidation" => {
                        // Queue a writer behind the initial snapshot and ahead of the
                        // admission read. The second snapshot must catch the change.
                        let lock = connections.write().await;
                        let pending =
                            Writes::next_frame(&mut replies, &f.ctx, "alice", &peer, Some);
                        tokio::pin!(pending);
                        assert!(futures_util::poll!(&mut pending).is_pending());
                        let replace = connections.write();
                        tokio::pin!(replace);
                        assert!(futures_util::poll!(&mut replace).is_pending());
                        drop(lock);
                        assert!(futures_util::poll!(&mut pending).is_pending());
                        replace.await.get_mut("alice").unwrap().device_id = Some("changed".into());
                        assert!(pending.await.is_none());
                    }
                    "subscription" => {
                        f.ctx
                            .subscription_manager
                            .add_patterns("alice", vec!["other.topic".into()])
                            .await
                    }
                    "session" => {
                        f.store.delete_session(&key).await.unwrap();
                        create().await.unwrap();
                    }
                    "none" => {}
                    _ => {
                        let mut table = connections.write().await;
                        let state = table.get_mut("alice").unwrap();
                        match change {
                            "managed" => state.verified_device_token_id = Some("paired".into()),
                            "other_grant" => state.replace_remote_workspace(other.clone()),
                            "grant" => state.replace_remote_workspace(features.clone()),
                            "connection" => state.disconnected = Default::default(),
                            "device" => state.device_id = desktop.then(|| "changed".into()),
                            _ => unreachable!(),
                        }
                    }
                }
                if (!desktop && change == "device")
                    || matches!(
                        change,
                        "managed" | "session" | "subscription" | "other_grant"
                    )
                {
                    assert_eq!(feed.admit(&f.ctx, Ok(raw.clone())).await, None);
                }
                if change != "during_revalidation" {
                    let mut written = Vec::new();
                    while let Some((out, sent)) =
                        Writes::next_frame(&mut replies, &f.ctx, "alice", &peer, Some).await
                    {
                        written.push(out);
                        sent.send(()).unwrap();
                    }
                    let expected = match change {
                        "device" => vec![],
                        "none" => vec![wire.as_str(), "next"],
                        _ => vec!["next"],
                    };
                    assert_eq!(written, expected, "dequeue after {change}");
                }
                drop(replies);
                if matches!(change, "device" | "during_revalidation") {
                    assert!(ack.await.is_err());
                    assert!(next.await.is_err());
                    connections
                        .write()
                        .await
                        .get_mut("alice")
                        .unwrap()
                        .device_id
                        .clone_from(&device);
                } else {
                    ack.await.unwrap();
                    next.await.unwrap();
                }
                if change == "other_grant" {
                    connections
                        .write()
                        .await
                        .get_mut("alice")
                        .unwrap()
                        .replace_remote_workspace(features.clone());
                }
                if change == "managed" {
                    connections
                        .write()
                        .await
                        .get_mut("alice")
                        .unwrap()
                        .verified_device_token_id = None;
                }
                if change == "subscription" {
                    f.ctx.subscription_manager.remove_connection("alice").await;
                }
            }
            assert_ne!(f.store.workbench_instance(&key).await.unwrap(), instance);
            assert_eq!(feed.admit(&f.ctx, Ok(raw)).await, None);
            let fresh = workbench::directory_event(
                kind,
                &key.to_key_string(),
                &f.store.workbench_instance(&key).await.unwrap(),
            );
            let fresh = serde_json::to_string(&fresh).unwrap();
            let Some(V1Event::DirectoryInvalidation(frame, admission)) =
                feed.admit(&f.ctx, Ok(fresh.clone())).await
            else {
                panic!("new session instance must be eligible");
            };
            let (writes, mut replies) = Writes::queue(2);
            let ack = writes
                .enqueue_directory_invalidation(frame, admission)
                .unwrap();
            drop(writes);
            f.ctx
                .connections
                .write()
                .await
                .get_mut("alice")
                .unwrap()
                .disconnected
                .cancel();
            assert_eq!(feed.admit(&f.ctx, Ok(fresh)).await, None);
            assert!(
                Writes::next_frame(&mut replies, &f.ctx, "alice", &peer, Some)
                    .await
                    .is_none()
            );
            ack.await.unwrap();
        }
    }

    #[tokio::test]
    async fn workbench_events_require_negotiation_even_for_the_same_owner() {
        use super::{V1Event, V1EventFeed};
        use aleph_protocol::system_hello::Feature;
        let fixture = fixture(false);
        let key = SessionKey::main("workbench-admission");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            fixture.store.get_or_create(&key),
        )
        .await
        .unwrap();
        let frame = json!({"topic":"workbench.changed","data":{"session_key":key.to_key_string(),"kind":"sheet","id":"s","revision":"1"}});
        assert_eq!(admit(&fixture, "alice", &frame).await, EventVerdict::Skip);
        for v2 in [false, true] {
            let mut features = vec![
                Feature::LiveEvents,
                Feature::WorkspaceV1,
                Feature::WorkspaceCatalogV1,
            ];
            if v2 {
                features.push(Feature::WorkspaceCatalogV2);
            }
            let mut feed = V1EventFeed::subscribe(
                &fixture.ctx,
                "alice".into(),
                Some("device-alice".into()),
                64 * 1024,
                &features,
            );
            for version in [None, Some(1), Some(2), Some(92)] {
                let mut surface = frame.clone();
                surface["data"]["kind"] = json!("surface");
                surface["catalog_version"] = json!(version);
                let sent = feed.admit(&fixture.ctx, Ok(surface.to_string())).await;
                assert_eq!(
                    matches!(sent, Some(V1Event::Send(_))),
                    version == Some(1) || (version == Some(2) && v2)
                );
                if let Some(V1Event::Send(wire)) = sent {
                    assert!(!wire.contains("catalog_version"));
                }
            }
        }
        for negotiated in [false, true] {
            let mut features = vec![Feature::LiveEvents];
            if negotiated {
                features.extend([
                    Feature::WorkspaceV1,
                    Feature::WorkspaceDocumentV1,
                    Feature::WorkspaceTradeV1,
                ]);
            }
            let mut feed = V1EventFeed::subscribe(
                &fixture.ctx,
                "alice".into(),
                Some("device-alice".into()),
                64 * 1024,
                &features,
            );
            assert_eq!(
                matches!(
                    feed.admit(&fixture.ctx, Ok(frame.to_string())).await,
                    Some(V1Event::Send(_))
                ),
                negotiated
            );
            let mut application = frame.clone();
            application["data"]["kind"] = json!("application");
            assert!(!matches!(
                feed.admit(&fixture.ctx, Ok(application.to_string())).await,
                Some(V1Event::Send(_))
            ));
            let mut surface = frame.clone();
            surface["data"]["kind"] = json!("surface");
            assert!(!matches!(
                feed.admit(&fixture.ctx, Ok(surface.to_string())).await,
                Some(V1Event::Send(_))
            ));
        }
        {
            let mut table = fixture.ctx.connections.write().await;
            let remote = table.get_mut("alice").unwrap();
            remote.replace_remote_workspace(vec![Feature::WorkspaceV1, Feature::WorkspaceSheetV1]);
        }
        assert_eq!(admit(&fixture, "alice", &frame).await, EventVerdict::Skip);
        {
            let mut table = fixture.ctx.connections.write().await;
            table.get_mut("alice").unwrap().verified_device_token_id = Some("token-id".into());
        }
        assert!(matches!(
            admit(&fixture, "alice", &frame).await,
            EventVerdict::Send(_)
        ));
        for kind in ["document", "simulation", "surface", "application"] {
            let mut restricted = frame.clone();
            restricted["data"]["kind"] = json!(kind);
            assert_eq!(
                admit(&fixture, "alice", &restricted).await,
                EventVerdict::Skip
            );
        }
        let mut surface = frame.clone();
        surface["data"]["kind"] = json!("surface");
        surface["catalog_version"] = json!(2);
        for v2 in [false, true] {
            let mut features = vec![Feature::WorkspaceV1, Feature::WorkspaceCatalogV1];
            if v2 {
                features.push(Feature::WorkspaceCatalogV2);
            }
            fixture
                .ctx
                .connections
                .write()
                .await
                .get_mut("alice")
                .unwrap()
                .replace_remote_workspace(features);
            let verdict = admit(&fixture, "alice", &surface).await;
            assert_eq!(matches!(verdict, EventVerdict::Send(_)), v2);
            if let EventVerdict::Send(wire) = verdict {
                assert!(!wire.contains("catalog_version"));
            }
        }
        fixture
            .ctx
            .connections
            .write()
            .await
            .get_mut("alice")
            .unwrap()
            .verified_user = None;
        assert_eq!(admit(&fixture, "alice", &surface).await, EventVerdict::Skip);
        assert_eq!(admit(&fixture, "alice", &frame).await, EventVerdict::Skip);
    }

    #[tokio::test]
    async fn plan_revoked_while_queued_and_plan_v1_matches_classic() {
        use super::{V1Event, V1EventFeed};
        use aleph_protocol::{plan::PLAN_CHANGED_TOPIC, system_hello::Feature};
        let mut fixture = fixture(false);
        let key = SessionKey::main("plan-admission");
        let frame = json!({"topic": PLAN_CHANGED_TOPIC, "data": {
            "session_key": key.to_key_string(), "plan_stamp":{"instance_id":"core","revision":"1"},"plan": null
        }});
        assert_eq!(admit(&fixture, "alice", &frame).await, EventVerdict::Skip);
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            fixture.store.get_or_create(&key),
        )
        .await
        .unwrap();
        let mut feed = V1EventFeed::subscribe(
            &fixture.ctx,
            "alice".into(),
            Some("device-alice".into()),
            64 * 1024,
            &[Feature::LiveEvents],
        );
        let EventVerdict::Send(classic) = admit(&fixture, "alice", &frame).await else {
            panic!("classic denied")
        };
        let Some(V1Event::Plan(v1)) = feed.admit(&fixture.ctx, Ok(frame.to_string())).await else {
            panic!("v1 denied")
        };
        assert_eq!(
            serde_json::from_str::<Value>(&classic).unwrap(),
            serde_json::from_str::<Value>(&v1).unwrap()
        );
        assert_eq!(admit(&fixture, "bob", &frame).await, EventVerdict::Skip);
        let mut invalid = frame.clone();
        invalid["data"]["session_key"] = json!("bad");
        assert_eq!(admit(&fixture, "alice", &invalid).await, EventVerdict::Skip);
        feed.max_frame_bytes = 8;
        assert!(
            matches!(feed.admit(&fixture.ctx,Ok(frame.to_string())).await,Some(V1Event::Send(msg)) if msg.contains("overflow") && !msg.contains("plan_stamp"))
        );
        feed.max_frame_bytes = 64 * 1024;
        let queued = Ok(frame.to_string());
        assert!(fixture.store.delete_session(&key).await.unwrap().deleted);
        assert!(feed.admit(&fixture.ctx, queued).await.is_none());
        fixture.ctx.session_store = None;
        assert_eq!(admit(&fixture, "alice", &frame).await, EventVerdict::Skip);
    }

    #[tokio::test]
    async fn activity_projected_event_checks_identity_and_strips_private_routing() {
        let fixture = fixture(false);
        let key = SessionKey::main("receipt");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            fixture.store.get_or_create(&key),
        )
        .await
        .unwrap();
        let mut frame = stream(
            "stream.session_receipt_changed",
            json!({
                "type":"session_receipt_changed", "session_key":key.to_key_string()
            }),
        );
        let deliver = |id, data| admit_event(&fixture.ctx, id, None, data);
        assert_eq!(
            deliver("alice", frame.to_string()).await,
            EventVerdict::Skip
        );
        frame["_receipt_user"] = json!("alice");
        let EventVerdict::Send(bytes) = deliver("alice", frame.to_string()).await else {
            panic!("verified reader missed receipt")
        };
        assert!(!bytes.contains("_receipt_user"));
        assert!(v1_event_admitted(&bytes, true));
        assert_eq!(deliver("bob", frame.to_string()).await, EventVerdict::Skip);
        frame["_receipt_user"] = json!("bob");
        assert_eq!(deliver("bob", frame.to_string()).await, EventVerdict::Skip);
        fixture
            .ctx
            .connections
            .write()
            .await
            .get_mut("bob")
            .unwrap()
            .caller_role = "operator".into();
        frame["_receipt_user"] = json!("alice");
        assert_eq!(deliver("bob", frame.to_string()).await, EventVerdict::Skip);
        fixture
            .ctx
            .connections
            .write()
            .await
            .get_mut("alice")
            .unwrap()
            .verified_user = None;
        assert_eq!(
            deliver("alice", frame.to_string()).await,
            EventVerdict::Skip
        );
    }

    #[tokio::test]
    async fn v1_session_updates_reach_the_session_owner_only() {
        use super::{V1Event, V1EventFeed};
        use aleph_protocol::system_hello::Feature;

        let fixture = fixture(false);
        let key = SessionKey::main("rename-from-another-window");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            fixture.store.get_or_create(&key),
        )
        .await
        .unwrap();
        let frame = stream(
            "stream.session_updated",
            json!({"type": "session_updated", "session_key": key.to_key_string()}),
        )
        .to_string();

        let mut alice = V1EventFeed::subscribe(
            &fixture.ctx,
            "alice".into(),
            Some("device-alice".into()),
            64 * 1024,
            &[Feature::LiveEvents],
        );
        let mut bob = V1EventFeed::subscribe(
            &fixture.ctx,
            "bob".into(),
            Some("device-bob".into()),
            64 * 1024,
            &[Feature::LiveEvents],
        );
        let event = alice.admit(&fixture.ctx, Ok(frame.clone())).await;
        assert!(matches!(event, Some(V1Event::Send(wire)) if wire == frame));
        assert!(bob.admit(&fixture.ctx, Ok(frame)).await.is_none());
    }

    #[tokio::test]
    async fn v1_presence_is_operator_only_and_omits_connection_identity() {
        use super::{V1Event, V1EventFeed};
        use aleph_protocol::system_hello::Feature;

        let fixture = fixture(false);
        {
            let mut connections = fixture.ctx.connections.write().await;
            let mut operator = member("operator");
            operator.caller_role = "operator".into();
            operator.permissions = crate::gateway::event_scope::scope_for_role("operator");
            connections.insert("operator".into(), operator);
        }
        let subscribe = |id: &str| {
            V1EventFeed::subscribe(
                &fixture.ctx,
                id.into(),
                Some(format!("device-{id}")),
                64 * 1024,
                &[Feature::LiveEvents],
            )
        };
        let mut operator = subscribe("operator");
        let mut member = subscribe("alice");
        for topic in ["presence.joined", "presence.left"] {
            fixture
                .ctx
                .event_bus
                .publish_json(&crate::gateway::event_bus::TopicEvent::new(
                    topic,
                    json!({"conn_id": "another-connection", "secret": "never-on-v1"}),
                ))
                .unwrap();
            let operator_frame = operator.receiver.recv().await.unwrap();
            let member_frame = member.receiver.recv().await.unwrap();
            let Some(V1Event::Send(wire)) = operator.admit(&fixture.ctx, Ok(operator_frame)).await
            else {
                panic!("operator must receive {topic}");
            };
            let sent: Value = serde_json::from_str(&wire).unwrap();
            assert_eq!(sent["method"], "event");
            assert_eq!(sent["params"]["topic"], topic);
            assert!(sent["params"]["data"]["timestamp"].as_u64().is_some());
            assert!(sent["params"].get("timestamp").is_none());
            assert!(!wire.contains("another-connection"));
            assert!(!wire.contains("never-on-v1"));
            assert!(member.admit(&fixture.ctx, Ok(member_frame)).await.is_none());
        }
    }

    #[tokio::test]
    async fn cold_file_session_delete_reaches_only_its_owner_without_exposing_attribution() {
        assert_cold_session_delete_visibility(fixture(false)).await;
    }

    #[tokio::test]
    async fn cold_sqlite_session_delete_reaches_only_its_owner_without_exposing_attribution() {
        use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};

        let fixture = fixture_with_store(false, |root, bus| {
            Arc::new(
                SessionManager::new(SessionManagerConfig {
                    db_path: root.path().join("sessions.db"),
                    ..Default::default()
                })
                .unwrap()
                .with_event_bus(bus),
            )
        });
        assert_cold_session_delete_visibility(fixture).await;
    }

    async fn assert_cold_session_delete_visibility(fixture: Fixture) {
        use super::{V1Event, V1EventFeed};
        use aleph_protocol::system_hello::Feature;

        let key = SessionKey::main("old-conversation");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            fixture.store.get_or_create(&key),
        )
        .await
        .unwrap();

        // Start both feeds after creating the session. The visibility index
        // has never processed a frame for this key, as after a restart.
        let subscribe = |user: &str| {
            V1EventFeed::subscribe(
                &fixture.ctx,
                user.into(),
                Some(format!("device-{user}")),
                64 * 1024,
                &[Feature::LiveEvents],
            )
        };
        let mut alice = subscribe("alice");
        let mut bob = subscribe("bob");
        assert!(fixture.store.delete_session(&key).await.unwrap().deleted);
        assert!(fixture.store.get_metadata(&key).await.unwrap().is_none());

        let expected = stream(
            "stream.session_updated",
            json!({"type": "session_updated", "session_key": key.to_key_string()}),
        );
        let deleted = |frames: &mut tokio::sync::broadcast::Receiver<String>| loop {
            let frame = frames.try_recv().unwrap();
            let parsed: Value = serde_json::from_str(&frame).unwrap();
            if parsed["method"] == "stream.session_updated" {
                break frame;
            }
        };
        let bob_frame = deleted(&mut bob.receiver);
        let alice_frame = deleted(&mut alice.receiver);
        assert!(bob.admit(&fixture.ctx, Ok(bob_frame)).await.is_none());
        let Some(V1Event::Send(wire)) = alice.admit(&fixture.ctx, Ok(alice_frame)).await else {
            panic!("the owner did not receive the delete notification");
        };
        assert_eq!(serde_json::from_str::<Value>(&wire).unwrap(), expected);
    }

    #[tokio::test]
    async fn v1_projects_tool_frames_only_after_run_admission() {
        let fixture = fixture(false);
        let key = SessionKey::main("rich-chat");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            fixture.store.get_or_create(&key),
        )
        .await
        .unwrap();
        let accepted = stream(
            "stream.run_accepted",
            json!({"type":"run_accepted", "run_id":"run", "session_key":key.to_key_string(), "accepted_at":"t"}),
        );
        let tool = stream(
            "stream.tool_start",
            json!({"type":"tool_start", "run_id":"run", "seq":7, "tool_id":"call", "tool_name":"plugin", "params":{"path":"not-for-panel"}}),
        );
        assert!(matches!(
            admit(&fixture, "alice", &accepted).await,
            EventVerdict::Send(_)
        ));
        assert_eq!(
            admit(&fixture, "alice", &tool).await,
            EventVerdict::Send(tool.to_string())
        );
        let features = [super::Feature::LiveEvents, super::Feature::ChatTranscript];
        let feed = |user: &str, features: &[super::Feature]| {
            super::V1EventFeed::subscribe(
                &fixture.ctx,
                user.into(),
                Some(format!("device-{user}")),
                65536,
                features,
            )
        };
        let mut owner = feed("alice", &features);
        let mut foreign = feed("bob", &features);
        let mut old_client = feed("alice", &features[..1]);
        for topic in ["stream.agent_trace", "stream.model_resolved"] {
            let frame = stream(topic, json!({"run_id":"run", "seq":7})).to_string();
            assert_eq!(foreign.admit(&fixture.ctx, Ok(frame.clone())).await, None);
            assert_eq!(
                owner.admit(&fixture.ctx, Ok(frame.clone())).await,
                Some(super::V1Event::Send(frame))
            );
        }
        assert_eq!(
            foreign.admit(&fixture.ctx, Ok(tool.to_string())).await,
            None
        );
        assert_eq!(
            old_client.admit(&fixture.ctx, Ok(tool.to_string())).await,
            None
        );

        // Ownership alone does not admit a project room; membership does.
        let project = SessionKey::main("rich-chat-foreign-project");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution {
                owner_user_id: "alice".into(),
                scope: crate::scope::ScopeId::Project("p-chat-foreign-fixture".into()),
            }),
            fixture.store.get_or_create(&project),
        )
        .await
        .unwrap();
        let project_accepted = stream(
            "stream.run_accepted",
            json!({"type":"run_accepted", "run_id":"room-run", "session_key":project.to_key_string(), "accepted_at":"t"}),
        );
        assert_eq!(
            owner
                .admit(&fixture.ctx, Ok(project_accepted.to_string()))
                .await,
            None
        );
        let mut project_tool = tool.clone();
        project_tool["params"]["run_id"] = json!("room-run");
        assert_eq!(
            owner
                .admit(&fixture.ctx, Ok(project_tool.to_string()))
                .await,
            None
        );

        let reasoning = stream(
            "stream.reasoning",
            json!({"run_id": "run", "content": "private"}),
        );
        assert_eq!(
            owner.admit(&fixture.ctx, Ok(reasoning.to_string())).await,
            None
        );
        let chunk = |seq| {
            stream(
                "stream.response_chunk",
                json!({"run_id": "run", "seq": seq}),
            )
            .to_string()
        };
        assert_eq!(
            owner.admit(&fixture.ctx, Ok(chunk(6))).await,
            Some(super::V1Event::Send(chunk(6)))
        );
        let Some(super::V1Event::ChatPresentation(wire)) =
            owner.admit(&fixture.ctx, Ok(tool.to_string())).await
        else {
            panic!("the owner should receive a V1 tool presentation");
        };
        let frame: Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(frame["method"], "stream.chat_tool");
        assert_eq!(frame["params"]["run_id"], "run");
        assert_eq!(frame["params"]["seq"], 7);
        assert_eq!(frame["params"]["tool_call_id"], "call");
        assert!(frame["params"].get("params").is_none());
        assert!(!wire.contains("not-for-panel"));
        assert_eq!(
            owner.admit(&fixture.ctx, Ok(chunk(8))).await,
            Some(super::V1Event::Send(chunk(8)))
        );
        assert_eq!(
            owner.admit(&fixture.ctx, Ok(wire)).await,
            None,
            "never accept a pre-projected bus frame"
        );

        let progress = stream(
            "stream.tool_update",
            json!({
                "type": "tool_update", "run_id": "run", "seq": 9, "tool_id": "call", "progress": "raw progress"
            }),
        );
        let Some(super::V1Event::ChatPresentation(wire)) =
            owner.admit(&fixture.ctx, Ok(progress.to_string())).await
        else {
            panic!("tool progress should disclose only a status");
        };
        assert!(!wire.contains("raw progress"));
        assert_eq!(
            serde_json::from_str::<Value>(&wire).unwrap()["params"]["change"],
            json!({"kind":"working"})
        );
        fixture
            .ctx
            .connections
            .write()
            .await
            .get_mut("alice")
            .unwrap()
            .caller_role = "guest".into();
        assert_eq!(owner.admit(&fixture.ctx, Ok(tool.to_string())).await, None);
    }

    #[tokio::test]
    async fn stream_frames_reach_the_session_owner_byte_for_byte_and_nobody_else() {
        let fixture = fixture(false);
        let key = SessionKey::main("s3-characterization");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            fixture.store.get_or_create(&key),
        )
        .await
        .unwrap();
        let accepted = stream(
            "stream.run_accepted",
            json!({
                "type": "run_accepted",
                "run_id": "r-1",
                "session_key": key.to_key_string(),
                "accepted_at": "t",
            }),
        );
        let chunk = stream(
            "stream.response_chunk",
            json!({"type": "response_chunk", "run_id": "r-1", "seq": 1, "delta": "hi", "content": "hi"}),
        );
        for frame in [&accepted, &chunk] {
            assert_eq!(
                admit(&fixture, "alice", frame).await,
                EventVerdict::Send(frame.to_string())
            );
            assert_eq!(admit(&fixture, "bob", frame).await, EventVerdict::Skip);
        }
        let unseeded = stream(
            "stream.response_chunk",
            json!({"type": "response_chunk", "run_id": "r-unknown", "seq": 1, "delta": "x"}),
        );
        assert_eq!(
            admit(&fixture, "alice", &unseeded).await,
            EventVerdict::Skip
        );
    }
}
