use crate::sync_primitives::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};

use crate::exec::approval::types::ApprovalRequest;
use crate::exec::socket::ApprovalDecisionType;
use crate::exec::ApprovalBridge;
use crate::gateway::channel::{
    Channel, ChannelResult, ConversationId, InlineKeyboard, OutboundMessage, UserId,
};
use crate::gateway::channel_approval::{
    ApprovalAction, AuthorizationResult, ChannelApprovalCapability, PendingApproval,
    RenderedApproval,
};
use crate::gateway::interfaces::telegram::{AccessController, TelegramChannel};

pub struct TelegramChannelApprovalCapability {
    channel: Arc<TelegramChannel>,
    access: Arc<AccessController>,
}

impl TelegramChannelApprovalCapability {
    #[must_use]
    pub const fn new(channel: Arc<TelegramChannel>, access: Arc<AccessController>) -> Self {
        Self { channel, access }
    }

    fn render_approval_text(request: &ApprovalRequest) -> String {
        match request {
            ApprovalRequest::Command(cmd) => {
                let locale = crate::gateway::i18n::delivery_locale();
                let default = aleph_i18n::notifications::approval_default(locale);
                let mut text = aleph_i18n::notifications::approval_command(
                    locale,
                    &cmd.command,
                    cmd.cwd.as_deref().unwrap_or(&default),
                );
                if let Some(reason) = cmd.reason.as_deref().filter(|r| !r.is_empty()) {
                    text.push_str(&aleph_i18n::notifications::approval_reason(locale, reason));
                }
                text
            }
        }
    }

    /// Build the inline keyboard for `request` via the shared risk-aware
    /// builder ([`ApprovalBridge::build_approval_keyboard`]) instead of a
    /// hand-rolled Approve/Deny pair, so the rendered decision tiers follow
    /// the request's [`allowed_decisions`] set (the session tier appears only
    /// when permitted).
    fn approval_keyboard(request: &ApprovalRequest, approval_id: &str) -> InlineKeyboard {
        let allowed: Vec<ApprovalDecisionType> = match request {
            ApprovalRequest::Command(cmd) => cmd.allowed_decisions.clone(),
        };
        ApprovalBridge::build_approval_keyboard(approval_id, &allowed)
    }
}

#[async_trait]
impl ChannelApprovalCapability for TelegramChannelApprovalCapability {
    async fn deliver_approval(
        &self,
        conversation_id: &ConversationId,
        request: &ApprovalRequest,
        approval_id: &str,
    ) -> ChannelResult<PendingApproval> {
        let expires_at = Utc::now() + Duration::minutes(5);
        let text = Self::render_approval_text(request);

        let keyboard = Self::approval_keyboard(request, approval_id);

        let mut message = OutboundMessage::text(conversation_id.as_str(), text);
        message.inline_keyboard = Some(keyboard);

        let result = self.channel.send(message).await?;

        Ok(PendingApproval::new(
            approval_id,
            request.clone(),
            self.channel.id().as_str(),
            conversation_id.clone(),
            expires_at,
        )
        .with_message_id(result.message_id.as_str()))
    }

    async fn authorize_actor(
        &self,
        actor_user_id: &UserId,
        _action: ApprovalAction,
    ) -> AuthorizationResult {
        let user_id = actor_user_id.0.parse::<i64>().ok();
        match user_id {
            // Approval authority stays with the statically-configured allowlist.
            // Runtime pairing is owned by the router's `pairing_store`; a paired
            // chat user is not implicitly granted tool-approval authority.
            Some(uid) => {
                if self.access.config().allowed_users.contains(&uid) {
                    AuthorizationResult::Authorized
                } else {
                    AuthorizationResult::Denied
                }
            }
            None => AuthorizationResult::NotAuthenticated,
        }
    }

    async fn render_approval(
        &self,
        conversation_id: &ConversationId,
        request: &ApprovalRequest,
    ) -> ChannelResult<RenderedApproval> {
        let approval_id = format!("tg-{}", uuid::Uuid::new_v4());
        let text = Self::render_approval_text(request);

        let keyboard = Self::approval_keyboard(request, &approval_id);

        let mut message = OutboundMessage::text(conversation_id.as_str(), text);
        message.inline_keyboard = Some(keyboard);

        Ok(RenderedApproval {
            message,
            callback_prefix: "approval".to_string(),
        })
    }

    async fn resolve_approval(
        &self,
        pending: &PendingApproval,
        action: ApprovalAction,
    ) -> ChannelResult<()> {
        let Some(msg_id) = pending.message_id.as_deref() else {
            return Ok(());
        };
        // The trait contract asks the channel to clean up the card's state.
        // Leaving the buttons live would let a second click re-resolve an
        // already-decided approval, so the resolving edit both retires the
        // keyboard and turns the card into a terminal message.
        let text = match action {
            ApprovalAction::Approve => {
                aleph_i18n::notifications::approval_granted(crate::gateway::i18n::delivery_locale())
            }
            ApprovalAction::Deny => {
                aleph_i18n::notifications::approval_rejected(crate::gateway::i18n::delivery_locale())
            }
        };
        let delivery = match self.channel.delivery_for(&pending.conversation_id) {
            Ok(delivery) => delivery,
            Err(error) => {
                tracing::debug!(
                    approval_id = %pending.approval_id,
                    error = %error,
                    "approval card cleanup skipped: no live transport for the conversation"
                );
                return Ok(());
            }
        };
        // Best-effort: the decision is already taken upstream, so a failed
        // edit (message deleted, too old to edit) must not fail the resolve.
        if let Err(error) = crate::gateway::interfaces::telegram::delivery::edit_message(
            &delivery.bot,
            pending.conversation_id.as_str(),
            &crate::gateway::channel::MessageId::new(msg_id.to_string()),
            Some(&text),
            None,
        )
        .await
        {
            tracing::debug!(
                approval_id = %pending.approval_id,
                error = %error,
                "approval card cleanup failed"
            );
        }
        Ok(())
    }

    async fn render_approval_for_actor(
        &self,
        conversation_id: &ConversationId,
        request: &ApprovalRequest,
        actor_user_id: &UserId,
        approval_id: &str,
    ) -> ChannelResult<RenderedApproval> {
        let auth_result = self
            .authorize_actor(actor_user_id, ApprovalAction::Approve)
            .await;

        let text = Self::render_approval_text(request);

        match auth_result {
            AuthorizationResult::Authorized => {
                let keyboard = Self::approval_keyboard(request, approval_id);

                let mut message = OutboundMessage::text(conversation_id.as_str(), text);
                message.inline_keyboard = Some(keyboard);

                Ok(RenderedApproval {
                    message,
                    callback_prefix: "approval".to_string(),
                })
            }
            AuthorizationResult::Denied | AuthorizationResult::NotAuthenticated => {
                let message = OutboundMessage::text(conversation_id.as_str(), text);

                Ok(RenderedApproval {
                    message,
                    callback_prefix: "approval".to_string(),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::approval::types::CommandApprovalRequest;

    fn command_request(command: &str, allowed: Vec<ApprovalDecisionType>) -> ApprovalRequest {
        ApprovalRequest::Command(CommandApprovalRequest {
            command: command.to_string(),
            cwd: None,
            reason: Some("escalation: first execution".to_string()),
            allowed_decisions: allowed,
        })
    }

    #[test]
    fn keyboard_renders_allowed_tiers_and_parses_back() {
        let request = command_request(
            "ls -la",
            vec![
                ApprovalDecisionType::AllowOnce,
                ApprovalDecisionType::AllowSession,
                ApprovalDecisionType::AllowAlways,
                ApprovalDecisionType::Deny,
            ],
        );
        let kb = TelegramChannelApprovalCapability::approval_keyboard(&request, "rec-123");
        let json = serde_json::to_string(&kb).unwrap();
        // Every tier the request permits is rendered — including `always`,
        // which the gate offers only to an operator-tier turn outside the
        // declared-confirmation floor. This assertion used to be its negation
        // ("no tier promises permanence — nothing persists an allow-always
        // grant"), which was true until `sandbox::exec_approval::grants` gave
        // the tier something to write to; a channel that kept suppressing the
        // button would have made the Panel and Telegram disagree about what the
        // same card offers.
        for decision in ["once", "session", "always", "deny"] {
            let data = format!("approve:rec-123:{decision}");
            assert!(json.contains(&data), "missing button {data}: {json}");
            // Must be bidirectionally consistent with RPC-side ApprovalBridge::parse_callback
            let (id, _) = ApprovalBridge::parse_callback(&data).expect("parses");
            assert_eq!(id, "rec-123");
        }
    }

    #[test]
    fn keyboard_for_danger_set_omits_always() {
        let request = command_request(
            "rm -rf ./build",
            vec![
                ApprovalDecisionType::AllowOnce,
                ApprovalDecisionType::AllowSession,
                ApprovalDecisionType::Deny,
            ],
        );
        let kb = TelegramChannelApprovalCapability::approval_keyboard(&request, "danger-1");
        let json = serde_json::to_string(&kb).unwrap();
        assert!(!json.contains("approve:danger-1:always"));
        assert!(json.contains("approve:danger-1:session"));
    }

    #[test]
    fn i18n_delivery_telegram_escapes_command_markup_only_at_render_time() {
        use crate::gateway::formatter::{MarkupFormat, MessageFormatter};
        let request = command_request("echo <b>{count}</b>", vec![ApprovalDecisionType::AllowOnce]);
        let text = TelegramChannelApprovalCapability::render_approval_text(&request);
        assert!(text.contains("<b>{count}</b>"));
        let html = MessageFormatter::format(&text, MarkupFormat::TelegramHtml);
        assert!(html.contains("&lt;b&gt;{count}&lt;/b&gt;"));
        assert!(!html.contains("&amp;lt;"));
    }

    #[test]
    fn reason_is_rendered_in_command_approval_text() {
        let request = command_request("git push", vec![ApprovalDecisionType::AllowOnce]);
        let text = TelegramChannelApprovalCapability::render_approval_text(&request);
        assert!(text.contains("git push"));
        assert!(
            text.contains("escalation: first execution"),
            "reason must reach the user-facing message: {text}"
        );

        // No reason → no dangling "Why:" label.
        let bare = ApprovalRequest::Command(CommandApprovalRequest {
            command: "git push".to_string(),
            cwd: None,
            reason: None,
            allowed_decisions: vec![ApprovalDecisionType::AllowOnce],
        });
        let text = TelegramChannelApprovalCapability::render_approval_text(&bare);
        assert!(!text.contains("Why:"));
    }
}
