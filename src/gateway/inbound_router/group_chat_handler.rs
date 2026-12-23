//! Group chat command and session handling

use crate::sync_primitives::Arc;
use tracing::{error, info};

use crate::gateway::channel::{InboundMessage, OutboundMessage};
use crate::gateway::handlers::group_chat::SharedOrchestrator;
use crate::group_chat::{
    DefaultGroupChatCommandParser, GroupChatExecutor, GroupChatRequest, GroupChatSession,
    GroupChatStatus,
};

use super::types::RoutingError;
use super::InboundMessageRouter;

impl InboundMessageRouter {
    /// Handle /groupchat command: dispatch to group chat orchestrator
    ///
    /// The router intercepts every `/groupchat …` message, so this function
    /// must answer in one of three ways: handle it, report an error, or
    /// report the usage. It used to answer only the first two, and an
    /// unrecognised spelling — including the one the tool's own usage hint
    /// advertised — was swallowed with no reply at all.
    pub(super) async fn handle_groupchat_command(
        &self,
        msg: &InboundMessage,
    ) -> Result<(), RoutingError> {
        let locale = self.resolve_locale().await.0;
        if self.group_chat_orch.is_none() || self.group_chat_executor.is_none() {
            let reply = OutboundMessage::text(
                msg.conversation_id.as_str(),
                aleph_i18n::notifications::group_unconfigured(locale),
            );
            let _ = self.send_inbound_reply(&msg.channel_id, reply).await;
            return Ok(());
        }
        if let Some(handled) = self.try_handle_group_chat(msg).await {
            match handled {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let error_msg = OutboundMessage::text(
                        msg.conversation_id.as_str(),
                        aleph_i18n::notifications::group_error(locale, &e.to_string()),
                    );
                    let _ = self.send_inbound_reply(&msg.channel_id, error_msg).await;
                    return Ok(());
                }
            }
        }
        // Neither a group-chat command nor a message in an active session:
        // say so instead of dropping the message on the floor.
        let usage_msg = OutboundMessage::text(
            msg.conversation_id.as_str(),
            aleph_i18n::notifications::group_commands(locale),
        );
        let _ = self.send_inbound_reply(&msg.channel_id, usage_msg).await;
        Ok(())
    }

    /// Try to handle the message as a group chat command or active session message.
    ///
    /// Returns:
    /// - `Some(Ok(()))` if the message was handled by group chat
    /// - `Some(Err(...))` if group chat handling failed
    /// - `None` if the message is not group-chat-related (proceed to normal agent)
    pub(super) async fn try_handle_group_chat(
        &self,
        msg: &InboundMessage,
    ) -> Option<Result<(), String>> {
        let locale = self.resolve_locale().await.0;
        if let Some(config) = &self.app_config {
            let config = config.read().await;
            if !config.execution.group_chat_enabled
                || !config.commands.builtin_is_enabled("builtin:groupchat")
            {
                return DefaultGroupChatCommandParser
                    .parse_group_chat_command(&msg.text)
                    .map(|_| Err(aleph_i18n::notifications::group_disabled(locale)));
            }
        }
        let work = self.run_group_chat(msg);
        if let Some(host) = crate::capability::projection_host::projection_host() {
            let guard = match crate::capability::collaboration::CallGuard::acquire(
                &host.facade(),
                ["group_chat"],
            ) {
                Ok(guard) => guard,
                Err(_) => {
                    return DefaultGroupChatCommandParser
                        .parse_group_chat_command(&msg.text)
                        .map(|_| Err(aleph_i18n::notifications::group_unavailable(locale)))
                }
            };
            return guard
                .run(work)
                .await
                .unwrap_or_else(|_| Some(Err(aleph_i18n::notifications::group_stopped(locale))));
        }
        work.await
    }

    async fn run_group_chat(&self, msg: &InboundMessage) -> Option<Result<(), String>> {
        let orch = self.group_chat_orch.as_ref()?;
        let executor = self.group_chat_executor.as_ref()?;

        let conversation_key = format!(
            "{}:{}",
            msg.channel_id.as_str(),
            msg.conversation_id.as_str()
        );
        let parser = DefaultGroupChatCommandParser;

        // 1. Check for /groupchat command
        if let Some(request) = parser.parse_group_chat_command(&msg.text) {
            match request {
                GroupChatRequest::Start {
                    personas,
                    topic,
                    initial_message,
                } => {
                    return Some(
                        self.handle_group_chat_start(
                            orch,
                            executor,
                            msg,
                            &conversation_key,
                            personas,
                            topic,
                            initial_message,
                        )
                        .await,
                    );
                }
                GroupChatRequest::End { session_id } => {
                    return Some(
                        self.handle_group_chat_end(orch, msg, &conversation_key, &session_id)
                            .await,
                    );
                }
                GroupChatRequest::Continue {
                    session_id,
                    message,
                } => {
                    return Some(
                        self.handle_group_chat_continue(
                            orch,
                            executor,
                            msg,
                            &session_id,
                            &message,
                            &[],
                        )
                        .await,
                    );
                }
                GroupChatRequest::Mention {
                    session_id,
                    message,
                    targets,
                } => {
                    return Some(
                        self.handle_group_chat_continue(
                            orch,
                            executor,
                            msg,
                            &session_id,
                            &message,
                            &targets,
                        )
                        .await,
                    );
                }
            }
        }

        // 2. Check if conversation has an active group chat session
        let session_id = {
            let sessions = self.active_group_sessions.lock().await;
            sessions.get(&conversation_key).cloned()
        };

        if let Some(session_id) = session_id {
            // Verify session is still active
            let session_handle = {
                let orch_guard = orch.lock().await;
                orch_guard.get_session(&session_id)
            };

            if let Some(handle) = session_handle {
                let is_active = {
                    let session = handle.lock().await;
                    session.status == GroupChatStatus::Active
                };

                if is_active {
                    return Some(
                        self.handle_group_chat_continue(
                            orch,
                            executor,
                            msg,
                            &session_id,
                            &msg.text,
                            &[],
                        )
                        .await,
                    );
                } else {
                    // Session ended, clean up tracking
                    let mut sessions = self.active_group_sessions.lock().await;
                    sessions.remove(&conversation_key);
                }
            } else {
                // Session gone, clean up tracking
                let mut sessions = self.active_group_sessions.lock().await;
                sessions.remove(&conversation_key);
            }
        }

        // Not a group chat message
        None
    }

    /// Handle `/groupchat start` command
    #[allow(clippy::too_many_arguments)]
    async fn handle_group_chat_start(
        &self,
        orch: &SharedOrchestrator,
        executor: &Arc<GroupChatExecutor>,
        msg: &InboundMessage,
        conversation_key: &str,
        personas: Vec<crate::group_chat::PersonaSource>,
        topic: String,
        initial_message: String,
    ) -> Result<(), String> {
        let locale = self.resolve_locale().await.0;
        let channel_id = msg.channel_id.as_str().to_string();
        let conversation_id = msg.conversation_id.as_str().to_string();

        // Create session via orchestrator
        let (session_id, session_handle) = {
            let mut orch_guard = orch.lock().await;
            orch_guard
                .create_session(
                    personas,
                    if topic.is_empty() {
                        None
                    } else {
                        Some(topic.clone())
                    },
                    channel_id.clone(),
                    conversation_key.to_string(),
                )
                .await
                .map_err(|e| e.to_string())?
        };

        // Track the active session for this conversation
        {
            let mut sessions = self.active_group_sessions.lock().await;
            sessions.insert(conversation_key.to_string(), session_id.clone());
        }

        // Send session start notification
        let participant_names: Vec<String> = {
            let session = session_handle.lock().await;
            session
                .participants
                .iter()
                .map(|p| p.name.clone())
                .collect()
        };
        let topic_line = if topic.is_empty() {
            String::new()
        } else {
            aleph_i18n::notifications::group_topic(locale, &topic)
        };
        let start_msg = aleph_i18n::notifications::group_started(
            locale,
            &participant_names.join(", "),
            &session_id.to_string(),
            &topic_line,
        );
        let outbound = OutboundMessage::text(&conversation_id, start_msg);
        let _ = self.send_inbound_reply(&msg.channel_id, outbound).await;

        // Execute first round if initial_message is not empty
        if !initial_message.is_empty() {
            let mut session = session_handle.lock().await;
            match executor
                .execute_round(&mut session, &initial_message, &[])
                .await
            {
                Ok(messages) => {
                    self.send_group_chat_messages(msg, &messages).await;
                }
                Err(e) => {
                    let err_msg = OutboundMessage::text(
                        &conversation_id,
                        aleph_i18n::notifications::group_failed(locale, &e.to_string()),
                    );
                    let _ = self.send_inbound_reply(&msg.channel_id, err_msg).await;
                }
            }
        }

        info!(
            subsystem = "group_chat",
            event = "session_started_via_channel",
            session_id = %session_id,
            channel = %channel_id,
            "group chat session started from channel"
        );

        Ok(())
    }

    /// Handle `/groupchat end` command
    async fn handle_group_chat_end(
        &self,
        orch: &SharedOrchestrator,
        msg: &InboundMessage,
        conversation_key: &str,
        session_id_hint: &str,
    ) -> Result<(), String> {
        let locale = self.resolve_locale().await.0;
        // Determine which session to end: explicit session_id or the active one
        let session_id = if session_id_hint.is_empty() {
            let sessions = self.active_group_sessions.lock().await;
            sessions
                .get(conversation_key)
                .cloned()
                .ok_or_else(|| aleph_i18n::notifications::group_inactive(locale))?
        } else {
            session_id_hint.to_string()
        };

        // An addressed session id is a bearer token: check it belongs to this
        // conversation BEFORE ending it — `end_session` removes the session
        // from the orchestrator, so the check has to come first.
        {
            let handle = {
                let orch_guard = orch.lock().await;
                orch_guard.get_session(&session_id).ok_or_else(|| {
                    aleph_i18n::notifications::group_missing(locale, &session_id.to_string())
                })?
            };
            let session = handle.lock().await;
            if !session_visible_to_conversation(&session, msg) {
                return Err(aleph_i18n::notifications::group_missing(
                    locale,
                    &session_id.to_string(),
                ));
            }
        }

        // End the session via orchestrator (removes from map + persists)
        let session_handle = {
            let mut orch_guard = orch.lock().await;
            orch_guard.end_session(&session_id).await
        };

        if let Some(handle) = session_handle {
            let mut session = handle.lock().await;
            session.end();
        } else {
            return Err(aleph_i18n::notifications::group_missing(
                locale,
                &session_id.to_string(),
            ));
        }

        // Remove from active tracking
        {
            let mut sessions = self.active_group_sessions.lock().await;
            sessions.remove(conversation_key);
        }

        // Send end notification
        let outbound = OutboundMessage::text(
            msg.conversation_id.as_str(),
            aleph_i18n::notifications::group_ended(locale),
        );
        let _ = self.send_inbound_reply(&msg.channel_id, outbound).await;

        info!(
            subsystem = "group_chat",
            event = "session_ended_via_channel",
            session_id = %session_id,
            "group chat session ended from channel"
        );

        Ok(())
    }

    /// Handle a continuation message for an active group chat session
    async fn handle_group_chat_continue(
        &self,
        orch: &SharedOrchestrator,
        executor: &Arc<GroupChatExecutor>,
        msg: &InboundMessage,
        session_id: &str,
        user_message: &str,
        targets: &[String],
    ) -> Result<(), String> {
        let locale = self.resolve_locale().await.0;
        let (session_handle, max_rounds) = {
            let orch_guard = orch.lock().await;
            let handle = orch_guard.get_session(session_id).ok_or_else(|| {
                aleph_i18n::notifications::group_missing(locale, &session_id.to_string())
            })?;
            (handle, orch_guard.max_rounds())
        };

        let mut session = session_handle.lock().await;

        // An addressed session id is a bearer token: it has to prove that the
        // session belongs to THIS conversation and that its owner is visible
        // to the sender. Checked before the round-limit branch — that branch
        // ENDS the session, so an unchecked foreign id could kill somebody
        // else's group chat and learn from the distinct error that it existed.
        if !session_visible_to_conversation(&session, msg) {
            return Err(aleph_i18n::notifications::group_missing(
                locale,
                &session_id.to_string(),
            ));
        }

        // Check round limit
        if session.current_round >= max_rounds {
            let conversation_key = format!(
                "{}:{}",
                msg.channel_id.as_str(),
                msg.conversation_id.as_str()
            );
            session.end();
            drop(session);

            // Remove from orchestrator and tracking
            {
                let mut orch_guard = orch.lock().await;
                orch_guard.end_session(session_id).await;
            }
            {
                let mut sessions = self.active_group_sessions.lock().await;
                sessions.remove(&conversation_key);
            }
            let outbound = OutboundMessage::text(
                msg.conversation_id.as_str(),
                aleph_i18n::notifications::group_limit(locale, &max_rounds.to_string()),
            );
            let _ = self.send_inbound_reply(&msg.channel_id, outbound).await;
            return Ok(());
        }

        // Execute the round
        match executor
            .execute_round(&mut session, user_message, targets)
            .await
        {
            Ok(messages) => {
                drop(session);
                self.send_group_chat_messages(msg, &messages).await;
            }
            Err(e) => {
                let err_msg = OutboundMessage::text(
                    msg.conversation_id.as_str(),
                    aleph_i18n::notifications::group_round_error(locale, &e.to_string()),
                );
                let _ = self.send_inbound_reply(&msg.channel_id, err_msg).await;
            }
        }

        Ok(())
    }

    /// Send group chat persona messages back to the channel
    pub(super) async fn send_group_chat_messages(
        &self,
        msg: &InboundMessage,
        messages: &[crate::group_chat::GroupChatMessage],
    ) {
        let locale = self.resolve_locale().await.0;
        for gc_msg in messages {
            let text = format!("**[{}]**: {}", gc_msg.speaker.name(), gc_msg.content);
            let outbound = OutboundMessage::text(msg.conversation_id.as_str(), text);
            if let Err(e) = self.send_inbound_reply(&msg.channel_id, outbound).await {
                error!("Failed to send group chat message: {}", e);
            }

            // Dropped-mention feedback: the executor puts the personas that
            // were mentioned but left out of the coordinator's plan on the
            // final message of the round. Without this the mentioner's only
            // trace was a log line — the mention silently reached nobody.
            if !gc_msg.dropped_targets.is_empty() {
                let note = aleph_i18n::notifications::group_dropped(
                    locale,
                    &gc_msg.dropped_targets.join(", "),
                );
                let outbound = OutboundMessage::text(msg.conversation_id.as_str(), note);
                if let Err(e) = self.send_inbound_reply(&msg.channel_id, outbound).await {
                    error!("Failed to send group chat dropped-mention notice: {}", e);
                }
            }
        }
    }
}

/// Whether `session` may be driven from the conversation `msg` came from.
///
/// Two things have to hold. The session has to belong to THIS conversation —
/// its `source_session_key` is the creator's `channel:conversation` key — and
/// the sender has to be allowed to see it, which is the same owner predicate
/// the RPC path uses (`crate::gateway::visibility`), not a second inlined
/// membership check.
fn session_visible_to_conversation(session: &GroupChatSession, msg: &InboundMessage) -> bool {
    let expected_key = format!(
        "{}:{}",
        msg.channel_id.as_str(),
        msg.conversation_id.as_str()
    );
    session.source_session_key == expected_key
        && crate::gateway::visibility::stamped_owner_visible(session.owner_user_id.as_deref())
}
