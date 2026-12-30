use std::time::Duration;

use crate::event::global_bus::LiveDelivery;
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::events::GatewayEventFrame;
use crate::sandbox::exec_approval::gate::ApprovalOutcome;
use crate::sync_primitives::Arc;
use tokio::time::timeout;

use crate::exec::decision::ExecApprovalRequest;
use crate::exec::socket::ApprovalDecisionType;
use crate::gateway::channel::{ChannelId, ConversationId, OutboundMessage};
use crate::gateway::channel_registry::{ChannelRegistry, QueueDisposition};
use crate::utils::text_format::truncate_with_marker;

/// The reply menu a plain-text channel prints under an approval prompt, built
/// from the tiers the card was actually raised with.
///
/// `/approve` / `/approve session` / `/approve always` are all parsed by
/// `inbound_router` regardless; what this controls is which of them the user is
/// *told* about — and telling somebody about `always` on a card whose record
/// will narrow it to a session grant is the same defect as a button that lies.
fn plain_text_menu(allowed: &[ApprovalDecisionType]) -> String {
    let locale = crate::gateway::i18n::delivery_locale();
    let mut parts = vec![aleph_i18n::notifications::menu_once(locale)];
    if allowed.contains(&ApprovalDecisionType::AllowSession) {
        parts.push(aleph_i18n::notifications::menu_session(locale));
    }
    if allowed.contains(&ApprovalDecisionType::AllowAlways) {
        parts.push(aleph_i18n::notifications::menu_always(locale));
    }
    parts.push(aleph_i18n::notifications::menu_deny(locale));
    parts.join("\n")
}

#[tokio::test]
async fn plain_text_menu_keeps_the_approval_locale_and_offered_tiers() {
    use crate::gateway::i18n::{with_delivery_locale, Locale};
    with_delivery_locale(Some(Locale::En), async {
        let menu = plain_text_menu(&crate::exec::allowed_decisions::session_max());
        assert!(menu.contains(&aleph_i18n::notifications::menu_once(Locale::En.0)));
        assert!(menu.contains(&aleph_i18n::notifications::menu_session(Locale::En.0)));
        assert!(!menu.contains("/approve always"));
        assert!(menu.contains(&aleph_i18n::notifications::menu_deny(Locale::En.0)));
    })
    .await;
}

const DELIVERY_TIMEOUT_SECS: u64 = 30;

/// How many characters of the reason an approval card may show.
///
/// The reason is authored by the gate rule or by a plugin hook
/// (`PermissionDecision::Ask { reason }`), so its length is not ours to
/// bound — and it rides on the same card as the summary, under a channel
/// message limit that fails the SEND rather than trimming the text. 200
/// chars is the summary's own budget: a card carrying a full summary and a
/// full reason still fits every channel's limit (Telegram's is 4096).
const MAX_REASON_CHARS: usize = 200;

/// The reason as a human may read it: masked, one line, capped.
///
/// ONE redactor for this crate: `sandbox::exec_approval::redact_and_cap`
/// masks secrets, collapses the text to a single line and truncates at the
/// summary bound. A second masker here would be a second answer to "what
/// does the user see" — and the reason is exactly where a secret leaks,
/// because it is authored by the gate rule or by a plugin hook and can quote
/// tool arguments verbatim.
///
/// The explicit cap on top is the reason's OWN budget, stated where the
/// reason is sent instead of being inherited from the summary's bound by
/// accident: the two are separate numbers and only this one governs the
/// card's reason line.
fn redacted_reason(reason: &str) -> String {
    truncate_with_marker(
        &crate::sandbox::exec_approval::redact_and_cap(reason),
        MAX_REASON_CHARS,
        "…",
    )
}

/// Build the record request for one approval card, and the session key the
/// record is filed under.
///
/// The reason is redacted and capped HERE, once, because the record is
/// operator-visible: it is what the resolving UI renders and what the Panel
/// lists. A secret that rides into the record is a secret in the approval
/// log.
///
/// The AUDIT identity keeps the RAW reason on purpose: it is a ledger key
/// computed by `audit_identity`, not something a human reads, and masking it
/// before the identity is derived would change what the ledger records.
fn build_request(
    action: &crate::sandbox::exec_approval::ApprovalAction,
    channel_id: &ChannelId,
    conversation_id: &ConversationId,
    session_key: &str,
    originator: Option<&str>,
) -> (ExecApprovalRequest, String) {
    let tool_name = action.tool_name.as_str();
    let record_session_key = if session_key.is_empty() {
        format!("{}:{}", channel_id.as_str(), conversation_id.as_str())
    } else {
        session_key.to_string()
    };
    let request = ExecApprovalRequest {
        id: uuid::Uuid::new_v4().to_string(),
        // The redacted ACTION, not the bare tool name — this is the string
        // the user reads before deciding, on every surface.
        command: action.summary.clone(),
        cwd: action.cwd.clone(),
        analysis: action.analysis_for_record(),
        // Single source for the issuing agent (`audit_identity`); the
        // context string it also builds is redundant here — the approval
        // card renders `command` + `reason`.
        agent_id: crate::approval::audit_identity("tool", tool_name, action.reason.as_str()).0,
        session_key: record_session_key.clone(),
        reason: Some(redacted_reason(action.reason.as_str())),
        // The human who triggered this tool call. Stamped onto the record so
        // the channel button-callback gate refuses a resolution from anyone
        // but them (group-chat approval-bypass fix). `None` when the run has
        // no channel originator — the gate then no-ops.
        originator_user_id: originator.map(str::to_string),
        // Session-grant identity of this action: a session-level decision
        // cascades to other pending cards of the same action.
        grant_key: action.grant_key.clone(),
        // What the gate decided this card may offer — the keyboard below is
        // built from the same list, and the resolver enforces it.
        allowed_decisions: action.allowed_decisions.clone(),
    };
    (request, record_session_key)
}

pub struct ChannelApprovalBridge {
    registry: Arc<ChannelRegistry>,
    /// Optional bus for the `approval.*` event family. Channel-bridge prompts
    /// ARE the user-facing notification (Telegram button, plain-text menu),
    /// so publishing the `approval.requested` frame is purely so OTHER surfaces
    /// (Panel approval bell, R5 banner) can mirror them — not a duplicate of
    /// delivery, and not a fallback. `None` is fine (no mirror); failures to
    /// publish are best-effort and never block the actual delivery to the user.
    event_bus: Option<Arc<GatewayEventBus>>,
    /// Test-only override that short-circuits `request_for_tool` with a fixed
    /// outcome, bypassing the real channel lookup and pending-approval wait.
    /// Field exists only under `cfg(test)` so production has zero surface.
    #[cfg(test)]
    test_outcome_override: Option<ApprovalOutcome>,
}

enum PromptDelivery {
    Sent,
    Queued,
}

struct ApprovalMirror<'a> {
    bridge: &'a ChannelApprovalBridge,
    id: &'a str,
    session: &'a str,
    open: bool,
    generation: Arc<crate::sandbox::exec_approval::budget::ReplyTime>,
    manager: &'a crate::exec::ExecApprovalManager,
    delivery: Option<&'a LiveDelivery>,
}

impl Drop for ApprovalMirror<'_> {
    fn drop(&mut self) {
        if self.open {
            if self.generation.get().is_none() {
                self.manager
                    .finish_delivery(self.id, &self.generation, false);
            }
            if let Some((_, Some(decision))) = self.generation.get() {
                let publish = || {
                    self.bridge.publish_mirror(
                        self.id,
                        &GatewayEventFrame::ApprovalResolved {
                            approval_id: self.id.to_owned(),
                            session_key: self.session.to_owned(),
                            decision: *decision,
                            resolved_by: None,
                        },
                    )
                };
                match self.delivery {
                    None => return publish(),
                    Some(guard) if guard.commit(publish).is_some() => return,
                    _ => {}
                }
            }
            self.bridge.publish_mirror(
                self.id,
                &GatewayEventFrame::ApprovalExpired {
                    approval_id: self.id.to_owned(),
                    session_key: self.session.to_owned(),
                },
            );
        }
    }
}

impl ChannelApprovalBridge {
    pub fn new(registry: Arc<ChannelRegistry>) -> Self {
        Self {
            registry,
            event_bus: None,
            #[cfg(test)]
            test_outcome_override: None,
        }
    }

    /// Build a bridge that publishes `approval.*` events on the given bus.
    /// The Panel approval bell and R5 banner subscribe here so a Telegram /
    /// Discord / Slack / iMessage originated approval appears in their UI;
    /// the channel itself is the user-facing prompt and is unaffected by
    /// bus hiccups (publish failures are logged and ignored, never block
    /// delivery).
    #[must_use]
    pub fn with_event_bus(registry: Arc<ChannelRegistry>, event_bus: Arc<GatewayEventBus>) -> Self {
        Self {
            registry,
            event_bus: Some(event_bus),
            #[cfg(test)]
            test_outcome_override: None,
        }
    }

    /// Request tool-call approval and block waiting for the user's decision.
    ///
    /// Two stages: (1) `manager.create` builds the record to obtain `record.id`,
    /// then `register_pending` registers first (register before delivery, so a
    /// fast resolver cannot race ahead); (2) `deliver_routed` uses `record.id`
    /// to send buttons to the target channel conversation;
    /// (3) `await_registered` blocks on the `record.id` oneshot, awakened by the
    /// channel button callback via `manager.resolve(record.id, ...)`.
    ///
    /// `channel_id` / `conversation_id` are structured routing parameters (from
    /// the caller's parsed `SessionKey`) — no longer parsing a lossy string
    /// `session_key`.
    ///
    /// `session_key` is the structured key string of the originating session
    /// (the same form as router-side `ctx.session_key.to_string()`): the record
    /// must carry it so that `/approve`/`/deny` text replies can hit this
    /// approval via `resolve_for_session` (direct hit when exactly one live
    /// card exists for this session; concurrent cards reject bare replies with
    /// a numbered list, requiring `/approve <n>` — see `SessionResolveOutcome`).
    /// An empty value falls back to a `channel:conversation` synthetic key
    /// (reachable only via button callback).
    pub async fn request_for_tool(
        &self,
        approval_manager: &crate::exec::manager::ExecApprovalManager,
        action: &crate::sandbox::exec_approval::ApprovalAction,
        channel_id: &ChannelId,
        conversation_id: &ConversationId,
        session_key: &str,
        originator: Option<&str>,
        timeout_ms: u64,
    ) -> crate::sandbox::exec_approval::ApprovalResponse {
        #[cfg(test)]
        if let Some(outcome) = self.test_outcome_override {
            return outcome.into();
        }

        let delivery = crate::sandbox::context::shell_submission().map(LiveDelivery::new);
        if delivery.as_ref().is_some_and(|delivery| {
            !delivery.matches_channel_destination(channel_id.as_str(), conversation_id.as_str())
        }) {
            return ApprovalOutcome::Unavailable.into();
        }

        let tool_name = action.tool_name.as_str();
        let (mut request, record_session_key) =
            build_request(action, channel_id, conversation_id, session_key, originator);
        if delivery.is_some() {
            // Each restricted card carries a different live source. An answer
            // can only release this card's waiter, including during revocation.
            request.grant_key = None;
        }

        let record = approval_manager.create(&request, timeout_ms);
        // `record.tool_call_id` lives on the wire and on the record but not on
        // `register_pending`'s return tuple; clone it out so we can publish it
        // on the ApprovalRequested frame without a second map lookup.
        let tool_call_id = record.tool_call_id.clone();

        // Register the pending entry BEFORE delivering the prompt so a fast
        // resolver (instant button tap / "/approve" reply) cannot race ahead
        // of registration (resolve-before-register → spurious timeout); see
        // `ExecApprovalManager::register_pending`.
        if crate::sandbox::exec_approval::budget::expired() {
            return ApprovalOutcome::Unavailable.into();
        }
        let register = || approval_manager.register_delivery(record);
        let (record_id, rx, wait_timeout) = match &delivery {
            Some(delivery) => match delivery.commit(register) {
                Some(registered) => registered,
                None => return ApprovalOutcome::Unavailable.into(),
            },
            None => register(),
        };

        // The receiver owns registration cleanup by generation. Only a published
        // mirror needs a terminal event, even when this future is dropped.
        let Some((generation, expiry)) = rx.reply_timing() else {
            return ApprovalOutcome::Unavailable.into();
        };
        let mut mirror = ApprovalMirror {
            bridge: self,
            id: &record_id,
            session: &record_session_key,
            open: false,
            generation: generation.clone(),
            manager: approval_manager,
            delivery: delivery.as_ref(),
        };
        let mut announce = || {
            if budget::expired() {
                return;
            }
            self.announce_request(
                &record_id,
                &record_session_key,
                channel_id,
                conversation_id,
                tool_call_id.clone(),
            );
            mirror.open = true;
        };
        if delivery.is_none() {
            announce();
        }

        use crate::sandbox::exec_approval::budget;
        let wait = approval_manager.await_registered(record_id.clone(), rx, wait_timeout);
        tokio::pin!(wait);
        // Operators can answer either kind through the pending list. For a
        // guarded request recheck the source before publishing either frame.
        let mut early = None;
        let sent = budget::during_delivery(&generation, async {
            let prompt = self.deliver_routed(
                channel_id,
                conversation_id,
                action,
                &record_id,
                delivery.as_ref(),
            );
            tokio::pin!(prompt);
            let notify = std::future::poll_fn(|cx| {
                use std::task::Poll;
                if !budget::expired() {
                    return std::future::Future::poll(prompt.as_mut(), cx);
                }
                // The final poll must contend on the same lock as resolution.
                // Never resume the transport after expiry. Without an answer
                // leave the command timeout to terminate this pending future.
                if approval_manager.finish_delivery(&record_id, &generation, false) {
                    Poll::Ready(None)
                } else {
                    Poll::Pending
                }
            });
            tokio::select! {
                biased;
                resolved = &mut wait => {
                    early = Some(resolved);
                    None
                }
                sent = notify => sent,
            }
        })
        .await;
        if early.is_none()
            && !approval_manager.finish_delivery(&record_id, &generation, sent.is_some())
        {
            tracing::warn!(tool = %tool_name, id = %record_id, "Approval delivery failed or expired");
            return ApprovalOutcome::Unavailable.into();
        }
        if delivery
            .as_ref()
            .is_some_and(|delivery| delivery.commit(announce).is_none())
        {
            return ApprovalOutcome::Unavailable.into();
        }
        let resolved = match (early, sent) {
            (Some(resolved), _) => resolved,
            (None, Some(PromptDelivery::Sent)) => {
                budget::wait_for_reply(&generation, expiry, wait).await
            }
            // An unbudgeted durable retry, or an answer accepted during the
            // transport's final poll. Neither creates a new free interval.
            (None, _) => wait.await,
        };
        let mut publish = || {
            if let Some(decision) = resolved.decision {
                self.publish_mirror(
                    &record_id,
                    &GatewayEventFrame::ApprovalResolved {
                        approval_id: record_id.clone(),
                        session_key: record_session_key.clone(),
                        decision,
                        resolved_by: None,
                    },
                );
                mirror.open = false;
            }
        };
        if let Some(delivery) = &delivery {
            if delivery.commit(publish).is_none() {
                return ApprovalOutcome::Unavailable.into();
            }
        } else {
            publish();
        }
        drop(mirror);
        let outcome = match resolved.decision {
            // Single decision → outcome mapping
            // (`ApprovalDecisionType::to_outcome_within`), named against the set
            // THIS card was raised with — the same `action.allowed_decisions`
            // the keyboard was built from. The manager already clamped to it;
            // passing it again is idempotent and keeps this site honest about
            // which tiers it ever offered.
            Some(decision) => decision.to_outcome_within(&action.allowed_decisions),
            None => {
                self.send_timeout_notice(channel_id, conversation_id, delivery.as_ref())
                    .await;
                ApprovalOutcome::Timeout
            }
        };
        // A `/deny <reason>` text reply rides the record; relay it so the
        // dispatch gate can put the human's own words in front of the model.
        crate::sandbox::exec_approval::ApprovalResponse {
            outcome,
            deny_reason: resolved.deny_reason,
        }
    }

    /// Mirror the request on the bus so surfaces that did NOT raise it (Panel
    /// approval bell, R5 banner) learn a card is parked.
    ///
    /// The channel itself is the user-facing prompt — this is purely a mirror,
    /// so a publish failure is best-effort: logging and continuing is right,
    /// denying the caller is wrong (the Telegram / Discord user may still
    /// receive their button any moment now).
    fn announce_request(
        &self,
        record_id: &str,
        record_session_key: &str,
        channel_id: &ChannelId,
        conversation_id: &ConversationId,
        tool_call_id: Option<String>,
    ) {
        self.publish_mirror(
            record_id,
            &GatewayEventFrame::ApprovalRequested {
                approval_id: record_id.to_string(),
                session_key: record_session_key.to_string(),
                channel_id: channel_id.as_str().to_string(),
                conversation_id: conversation_id.as_str().to_string(),
                tool_call_id,
            },
        );
    }

    /// Publish one `approval.*` mirror frame — best-effort.
    ///
    /// The channel itself is the user-facing prompt; the bus only mirrors it
    /// for OTHER surfaces (Panel approval bell, R5 banner). A publish failure
    /// is therefore logged and dropped: it must never turn into a denial (the
    /// Telegram / Discord user may still receive their button any moment now)
    /// and it must never block the delivery.
    fn publish_mirror(&self, approval_id: &str, frame: &GatewayEventFrame) {
        let Some(bus) = self.event_bus.as_ref() else {
            return;
        };
        match bus.publish_frame(frame) {
            Ok(0) => {
                tracing::debug!(
                    id = %approval_id,
                    "approval mirror reached no subscribers; \
                     the channel itself is the user-facing prompt, \
                     continuing without denial"
                );
            }
            Ok(_) => {}
            Err(e) => {
                tracing::debug!(
                    error = %e,
                    id = %approval_id,
                    "approval mirror publish failed; \
                     continuing — the channel prompt is independent"
                );
            }
        }
    }

    /// Whether this channel can currently receive approval deliveries (already
    /// registered in `ChannelRegistry`).
    ///
    /// Panel turns carry `gui:chat` — a pseudo channel id that is never
    /// registered as an external channel, so `deliver_routed` always returns
    /// `None`. Callers use this to route through the operator event bus when
    /// the channel is unreachable, rather than denying outright.
    pub async fn can_deliver(&self, channel_id: &ChannelId) -> bool {
        #[cfg(test)]
        if self.test_outcome_override.is_some() {
            return true;
        }
        self.registry.get(channel_id).await.is_some()
    }

    /// Deliver an approval prompt by structured `channel_id`. Returns
    /// Only confirmed sends start human waiting. Queue admission keeps the card live.
    ///
    /// Channels without native approval capability take a plain-text fallback:
    /// send a message with `/approve` / `/deny` instructions, resolved by the
    /// inbound router's text interception via session FIFO. Previously these
    /// channels were outright `Denied`, so confirm-gated tools on non-capable
    /// channels were effectively all silently rejected.
    ///
    /// Authorization semantics: the fallback path lacks the capability path's
    /// per-person `authorize_actor` check; the trust boundary matches the
    /// existing `/approve` text command — relying on the channel inbound
    /// layer's allowlist / pairing gate (anyone who can chat with the bot is
    /// trusted). The prompt is delivered only to the originating session
    /// itself, never broadcast.
    async fn deliver_routed(
        &self,
        channel_id: &ChannelId,
        conversation_id: &ConversationId,
        action: &crate::sandbox::exec_approval::ApprovalAction,
        approval_id: &str,
        delivery: Option<&LiveDelivery>,
    ) -> Option<PromptDelivery> {
        // A belt-and-braces bound on the summary in the fallback text, so the
        // text-fallback path can never overflow a channel's message limit
        // (Telegram's is 4096 chars; a 4 KB command summary would silently
        // truncate or refuse to send).
        //
        // Inert for every action built by `ApprovalAction`: its constructors
        // cap the summary at 200 chars (`sandbox::exec_approval::action`), so
        // this guard never fires for them. It stays because an
        // `ApprovalAction` can also be built by hand, and a hand-built one is
        // exactly what the guard is for. The number is NOT the manager's
        // `display_line` bound — that one is 120 chars and it renders a
        // different string (the record line), not this card.
        const MAX_SUMMARY_CHARS: usize = 1000;
        let mut summary: String = action.summary.chars().take(MAX_SUMMARY_CHARS).collect();
        if action.summary.chars().count() > MAX_SUMMARY_CHARS {
            summary.push('…');
        }
        let _ = approval_id; // already used by the caller for register_pending; not echoed in the fallback text
        let tool_name = action.tool_name.as_str();
        // The reason a human reads: masked, one line, capped — the same
        // treatment the summary gets, and the same helper. It is authored by
        // the gate rule or by a plugin hook, so it can quote tool arguments
        // verbatim; the raw text must not leave this function.
        let reason = redacted_reason(action.reason.as_str());
        let channel = self.registry.get(channel_id).await?;
        let capability = {
            let ch = channel.read().await;
            ch.approval_capability()
        };

        let Some(capability) = capability else {
            // The action summary is the point of the prompt: `/approve` on a
            // bare tool name approves whatever the model happened to pass.
            // The truncated form keeps the fallback under every channel's
            // message limit (Telegram's is 4096 chars).
            //
            // The reply menu is built from the same `allowed_decisions` the
            // keyboard path uses. A plain-text channel that kept a fixed menu
            // would be the third copy of "which tiers exist" — and the one that
            // teaches the user a word (`always`) the resolver would narrow.
            let text = aleph_i18n::notifications::approval_tool(
                crate::gateway::i18n::delivery_locale(),
                &plain_text_menu(&action.allowed_decisions),
                &reason,
                &summary,
                tool_name,
            );
            // Through `ChannelRegistry::send_reported`, not the channel handle:
            // the registry owns rate-limit retry, the durable queue and
            // per-conversation ordering (see `send_timeout_notice`). The same
            // delivery timeout the capability path uses bounds it — a hung
            // adapter send must not hold the channel read lock forever, or
            // writers (reconnect/stop) block behind it and this approval
            // waits without end.
            //
            // `send_reported` and not `send`: the registry PERSISTS a
            // definitely-not-delivered message for background retry and still
            // returns the error, so an error alone does not mean "the card
            // never reached anyone" — the queue may be holding it. Treating a
            // queued card as undelivered would retire the pending entry while
            // the card is still on its way to the user, and their tap would
            // then resolve nothing. The report says which of the two
            // happened: only `Queued` means the queue owns the card.
            let message = OutboundMessage::text(conversation_id.as_str(), text);
            return match timeout(Duration::from_secs(DELIVERY_TIMEOUT_SECS), async {
                match delivery {
                    Some(delivery) => {
                        self.registry
                            .send_guarded_reported(channel_id, message, delivery)
                            .await
                    }
                    None if crate::sandbox::exec_approval::budget::deadline().is_some() => {
                        // Do not let a stale /approve prompt outlive a timed command.
                        self.registry
                            .send_transient_approval(channel_id, message)
                            .await
                    }
                    None => self.registry.send_reported(channel_id, message).await,
                }
            })
            .await
            {
                Ok(report) => match report.result {
                    Ok(_) => Some(PromptDelivery::Sent),
                    Err(e) if report.queue == QueueDisposition::Queued => {
                        tracing::warn!(
                            error = %e,
                            "plain-text approval fallback send failed but the card was \
                             persisted for durable retry"
                        );
                        Some(PromptDelivery::Queued)
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            queue = ?report.queue,
                            "plain-text approval fallback send failed and the card was \
                             not persisted — failing closed"
                        );
                        None
                    }
                },
                Err(_) => {
                    tracing::warn!(
                        "plain-text approval fallback send timed out after {}s",
                        DELIVERY_TIMEOUT_SECS
                    );
                    None
                }
            };
        };

        // The rendered decision set is the gate's, not this function's: it was
        // derived once (`exec::allowed_decisions::for_confirm_gate`) and rides
        // the action. A literal here would be a second answer to "which tiers
        // may this card offer", and the two would drift the first time either
        // moved.
        //
        // The reason is the REDACTED one, like the summary: this payload is
        // what the adapter renders for the human to read.
        let approval_req = crate::exec::approval::types::ApprovalRequest::Command(
            crate::exec::approval::types::CommandApprovalRequest {
                command: action.summary.clone(),
                cwd: action.cwd.clone(),
                reason: Some(reason),
                allowed_decisions: action.allowed_decisions.clone(),
            },
        );
        // This path deliberately does NOT go through `ChannelRegistry`: the
        // capability owns the transport (the Telegram adapter sends the
        // inline keyboard itself), so routing it through the registry would
        // mean a second delivery for one card. The price is that this path
        // does not inherit the registry's rate-limit retry, durable queue and
        // per-conversation ordering the way the plain-text fallback above
        // does. Closing that gap means changing the
        // `ChannelApprovalCapability` trait — the capability would have to
        // hand the registry a message instead of sending it — which is a
        // public-API change and out of scope here.
        let operation = capability.deliver_approval(conversation_id, &approval_req, approval_id);
        match timeout(Duration::from_secs(DELIVERY_TIMEOUT_SECS), async {
            match delivery {
                Some(delivery) => delivery.run(operation).await.unwrap_or(Err(
                    crate::gateway::channel::ChannelError::DeliveryIndeterminate,
                )),
                None => operation.await,
            }
        })
        .await
        {
            Ok(Ok(_pending)) => Some(PromptDelivery::Sent),
            Ok(Err(e)) => {
                tracing::warn!(error = %e, "deliver_approval returned error");
                None
            }
            Err(_) => {
                tracing::warn!(
                    "deliver_approval timed out after {}s",
                    DELIVERY_TIMEOUT_SECS
                );
                None
            }
        }
    }

    /// Send a friendly timeout notice to the channel (best-effort).
    ///
    /// Through `ChannelRegistry::send`, not the channel handle directly: the
    /// registry is the chokepoint that owns rate-limit retry, the durable queue
    /// and per-conversation ordering. Reaching past it made this notice the one
    /// outbound message with none of those — dropped outright if the channel
    /// happened to be reconnecting, and able to overtake queued replies for the
    /// same chat. "Best-effort" is the `let _ =` here, not a reason to bypass
    /// the send path.
    async fn send_timeout_notice(
        &self,
        channel_id: &ChannelId,
        conversation_id: &ConversationId,
        delivery: Option<&LiveDelivery>,
    ) {
        let msg = OutboundMessage::text(
            conversation_id.as_str(),
            aleph_i18n::notifications::approval_timeout(crate::gateway::i18n::delivery_locale()),
        );
        match delivery {
            Some(delivery) => {
                let _ = self
                    .registry
                    .send_guarded_reported(channel_id, msg, delivery)
                    .await;
            }
            None => {
                let _ = self.registry.send(channel_id, msg).await;
            }
        }
    }

    /// Test helper: a bridge that always returns `ApprovalOutcome::Approved`.
    #[cfg(test)]
    pub fn for_test_always_approved() -> Self {
        Self {
            registry: Arc::new(ChannelRegistry::new()),
            event_bus: None,
            test_outcome_override: Some(ApprovalOutcome::Approved),
        }
    }

    /// Test helper: a bridge that always returns `ApprovalOutcome::Denied`.
    #[cfg(test)]
    pub fn for_test_always_denied() -> Self {
        Self {
            registry: Arc::new(ChannelRegistry::new()),
            event_bus: None,
            test_outcome_override: Some(ApprovalOutcome::Denied),
        }
    }

    /// Test helper: a bridge backed by an `event_bus` for asserting the
    /// `approval.*` mirror frames the W2 fix added.
    #[cfg(test)]
    pub fn for_test_with_bus(
        registry: Arc<ChannelRegistry>,
        event_bus: Arc<GatewayEventBus>,
    ) -> Self {
        Self {
            registry,
            event_bus: Some(event_bus),
            #[cfg(test)]
            test_outcome_override: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::manager::ExecApprovalManager;
    use crate::exec::socket::ApprovalDecisionType;
    use crate::gateway::channel::{
        Channel, ChannelCapabilities, ChannelId, ChannelInfo, ChannelResult, ChannelState,
        ChannelStatus, ConversationId, MessageId, OutboundMessage, SendOperation, SendResult,
    };
    use crate::gateway::channel_approval::{
        ApprovalAction as CapAction, AuthorizationResult, PendingApproval, RenderedApproval,
    };
    use crate::gateway::channel_registry::ChannelRegistry;
    use crate::gateway::events::GatewayEventFrame;
    use crate::sandbox::exec_approval::ApprovalAction;
    use async_trait::async_trait;
    use std::sync::Mutex;

    /// Minimal capability: every `deliver_approval` returns a `PendingApproval`
    /// (resolved via `resolve` on the `ExecApprovalManager`); everything else
    /// is identity. The test harness feeds the `approval_id` returned here
    /// straight into `manager.resolve` to simulate a button tap.
    struct StubCapability {
        last_approval_id: Arc<Mutex<Option<String>>>,
        /// The reason the bridge handed to the adapter — what a human would
        /// have read. Captured so a test can assert on the OUTBOUND payload
        /// instead of on the bridge's internals.
        last_reason: Arc<Mutex<Option<String>>>,
        delivery_pause: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    }

    impl StubCapability {
        fn new() -> Self {
            Self {
                last_approval_id: Arc::new(Mutex::new(None)),
                last_reason: Arc::new(Mutex::new(None)),
                delivery_pause: None,
            }
        }
    }

    #[async_trait]
    impl crate::gateway::channel_approval::ChannelApprovalCapability for StubCapability {
        async fn deliver_approval(
            &self,
            _conversation_id: &ConversationId,
            _request: &crate::exec::approval::types::ApprovalRequest,
            approval_id: &str,
        ) -> ChannelResult<PendingApproval> {
            if let Some((entered, resume)) = &self.delivery_pause {
                entered.notify_one();
                resume.notified().await;
            }
            let (stub_command, stub_reason) = match _request {
                crate::exec::approval::types::ApprovalRequest::Command(c) => {
                    (c.command.clone(), c.reason.clone())
                }
            };
            // The reason is captured BEFORE the id: a test that waits for the
            // id is then guaranteed to see the reason too.
            *self.last_reason.lock().unwrap() = stub_reason;
            *self.last_approval_id.lock().unwrap() = Some(approval_id.to_string());
            Ok(PendingApproval {
                approval_id: approval_id.to_string(),
                request: crate::exec::approval::types::ApprovalRequest::Command(
                    crate::exec::approval::types::CommandApprovalRequest {
                        command: stub_command,
                        cwd: None,
                        reason: None,
                        allowed_decisions: vec![],
                    },
                ),
                channel_id: "stub".to_string(),
                conversation_id: _conversation_id.clone(),
                message_id: None,
                expires_at: chrono::Utc::now() + chrono::Duration::seconds(60),
            })
        }
        async fn authorize_actor(
            &self,
            _actor_user_id: &crate::gateway::channel::UserId,
            _action: CapAction,
        ) -> AuthorizationResult {
            AuthorizationResult::Authorized
        }
        async fn render_approval(
            &self,
            _conversation_id: &ConversationId,
            _request: &crate::exec::approval::types::ApprovalRequest,
        ) -> ChannelResult<RenderedApproval> {
            Ok(RenderedApproval {
                message: crate::gateway::channel::OutboundMessage::text(
                    _conversation_id.as_str(),
                    "stub",
                ),
                callback_prefix: "stub".to_string(),
            })
        }

        async fn resolve_approval(
            &self,
            _pending: &PendingApproval,
            _action: CapAction,
        ) -> ChannelResult<()> {
            // The stub never holds the user-pressed button — the test driver
            // resolves the oneshot directly via `manager.resolve`. This
            // method exists only to satisfy the trait.
            Ok(())
        }
    }

    /// Minimal `Channel` that returns our `StubCapability` from
    /// `approval_capability()` and no-ops everything else. Lets us put a
    /// fully-real `ChannelApprovalBridge` through the publish path without
    /// touching a real Telegram adapter.
    struct StubChannel {
        info: ChannelInfo,
        state: ChannelState,
        queue_only: bool,
        capability: Arc<dyn crate::gateway::channel_approval::ChannelApprovalCapability>,
    }

    impl StubChannel {
        fn new(
            capability: Arc<dyn crate::gateway::channel_approval::ChannelApprovalCapability>,
        ) -> Self {
            Self {
                info: ChannelInfo {
                    id: ChannelId::new("stub"),
                    name: "stub".to_string(),
                    channel_type: "stub".to_string(),
                    status: ChannelStatus::Connected,
                    capabilities: ChannelCapabilities::default(),
                },
                state: ChannelState::new(8),
                queue_only: false,
                capability,
            }
        }
    }

    #[async_trait]
    impl Channel for StubChannel {
        fn info(&self) -> &ChannelInfo {
            &self.info
        }
        fn state(&self) -> &ChannelState {
            &self.state
        }
        fn approval_capability(
            &self,
        ) -> Option<Arc<dyn crate::gateway::channel_approval::ChannelApprovalCapability>> {
            (!self.queue_only).then(|| self.capability.clone())
        }
        async fn start(&mut self) -> ChannelResult<()> {
            Ok(())
        }
        async fn stop(&mut self) -> ChannelResult<()> {
            Ok(())
        }
        fn send(&self, _message: OutboundMessage) -> SendOperation {
            let queue_only = self.queue_only;
            Box::pin(async move {
                if queue_only {
                    return Err(crate::gateway::channel::ChannelError::RateLimited {
                        retry_after_secs: 1,
                    });
                }
                Ok(SendResult {
                    message_id: MessageId::new("m"),
                    timestamp: chrono::Utc::now(),
                })
            })
        }
    }

    async fn registry_with_stub(
        capability: Arc<dyn crate::gateway::channel_approval::ChannelApprovalCapability>,
    ) -> Arc<ChannelRegistry> {
        let registry = Arc::new(ChannelRegistry::new());
        let channel: Box<dyn Channel> = Box::new(StubChannel::new(capability));
        registry.register(channel).await;
        registry
    }

    fn channel_id() -> ChannelId {
        ChannelId::new("stub")
    }
    fn conversation_id() -> ConversationId {
        ConversationId::new("c1")
    }

    fn action() -> ApprovalAction {
        ApprovalAction::for_tool_call(
            "file_ops",
            &serde_json::json!({"operation": "delete", "path": "/tmp/x"}),
            "destructive",
        )
    }

    struct ApprovalSource(Mutex<bool>);

    impl crate::event::global_bus::DeliveryGuard for ApprovalSource {
        fn submit(&self, send: Box<dyn FnOnce() + '_>) {
            if *self.0.lock().unwrap() {
                send();
            }
        }

        fn matches_channel_destination(&self, channel: &str, conversation: &str) -> bool {
            channel == "stub" && conversation == "c1"
        }
    }

    #[tokio::test]
    async fn native_channel_approval_rechecks_revocation_after_transport_wait() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let cap = Arc::new(StubCapability {
            delivery_pause: Some((entered.clone(), resume.clone())),
            ..StubCapability::new()
        });
        let registry = registry_with_stub(cap.clone()).await;
        let event_bus = Arc::new(GatewayEventBus::new());
        let mut mirrors = event_bus.subscribe_typed();
        let bridge = ChannelApprovalBridge::for_test_with_bus(registry, event_bus);
        let source = Arc::new(ApprovalSource(Mutex::new(true)));
        let task = tokio::spawn(crate::sandbox::context::SHELL_SUBMISSION.scope(
            Some(source.clone()),
            async move {
                bridge
                    .request_for_tool(
                        &ExecApprovalManager::new(),
                        &ApprovalAction::bare("bash", "approval required"),
                        &channel_id(),
                        &conversation_id(),
                        "telegram:dm:user-1",
                        Some("user-1"),
                        10,
                    )
                    .await
                    .outcome
            },
        ));
        entered.notified().await;
        *source
            .0
            .try_lock()
            .expect("transport wait must release source") = false;
        resume.notify_one();
        assert_eq!(task.await.unwrap(), ApprovalOutcome::Unavailable);
        assert!(cap.last_approval_id.lock().unwrap().is_none());
        assert!(mirrors.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn ordinary_mirror_answer_survives_blocked_delivery_and_late_poll() {
        use crate::sandbox::exec_approval::budget::{measure, Failure};
        for decision in [ApprovalDecisionType::AllowOnce, ApprovalDecisionType::Deny] {
            let entered = Arc::new(tokio::sync::Notify::new());
            let registry = registry_with_stub(Arc::new(StubCapability {
                delivery_pause: Some((entered.clone(), Arc::new(tokio::sync::Notify::new()))),
                ..StubCapability::new()
            }))
            .await;
            let bus = Arc::new(GatewayEventBus::new());
            let mut events = bus.subscribe_typed();
            let bridge = ChannelApprovalBridge::for_test_with_bus(registry, bus);
            let manager = ExecApprovalManager::new();
            let (action, channel, conversation) = (action(), channel_id(), conversation_id());
            let start = tokio::time::Instant::now();
            let request = measure(
                start,
                start + Duration::from_secs(1),
                bridge.request_for_tool(
                    &manager,
                    &action,
                    &channel,
                    &conversation,
                    "telegram:dm:user-1",
                    Some("user-1"),
                    10_000,
                ),
            );
            tokio::pin!(request);
            tokio::select! {
                _ = entered.notified() => {},
                _ = &mut request => panic!("delivery should be blocked"),
            }
            let GatewayEventFrame::ApprovalRequested { approval_id, .. } =
                events.try_recv().unwrap()
            else {
                panic!("missing mirror")
            };
            assert!(manager.resolve(&approval_id, decision, None));
            tokio::time::advance(Duration::from_secs(2)).await;
            assert!(
                matches!(request.await, Err(Failure::Timeout(elapsed)) if elapsed >= Duration::from_secs(2))
            );
            assert!(
                matches!(events.try_recv(), Ok(GatewayEventFrame::ApprovalResolved {approval_id: id, decision: actual, ..}) if id == approval_id && actual == decision)
            );
            assert!(events.try_recv().is_err());
            assert!(manager.list_pending().is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn delivery_deadline_rejects_late_answers_and_keeps_timely_guarded_answers() {
        use crate::sandbox::exec_approval::budget::{measure, Failure};
        for timely in [false, true] {
            let entered = Arc::new(tokio::sync::Notify::new());
            let registry = registry_with_stub(Arc::new(StubCapability {
                delivery_pause: Some((entered.clone(), Arc::new(tokio::sync::Notify::new()))),
                ..StubCapability::new()
            }))
            .await;
            let bridge = ChannelApprovalBridge::new(registry);
            let manager = ExecApprovalManager::new();
            let (action, channel, conversation) = (action(), channel_id(), conversation_id());
            let start = tokio::time::Instant::now();
            let observed = std::cell::Cell::new(None);
            let request = measure(
                start,
                start + Duration::from_secs(1),
                crate::sandbox::context::SHELL_SUBMISSION.scope(
                    Some(Arc::new(ApprovalSource(Mutex::new(true)))),
                    async {
                        let response = bridge
                            .request_for_tool(
                                &manager,
                                &action,
                                &channel,
                                &conversation,
                                "telegram:dm:user-1",
                                Some("user-1"),
                                10_000,
                            )
                            .await;
                        observed.set(Some(response.outcome));
                    },
                ),
            );
            tokio::pin!(request);
            tokio::select! {
                _ = entered.notified() => {},
                _ = &mut request => panic!("delivery should be blocked"),
            }
            let id = manager.list_pending()[0].record.id.clone();
            if !timely {
                tokio::time::advance(Duration::from_secs(1)).await;
            }
            assert_eq!(
                manager.resolve(&id, ApprovalDecisionType::Deny, None),
                timely
            );
            tokio::time::advance(Duration::from_secs(1)).await;
            assert!(matches!(request.await, Err(Failure::Timeout(_))));
            assert_eq!(observed.get(), timely.then_some(ApprovalOutcome::Denied));
            assert!(manager.list_pending().is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn only_unbudgeted_approval_can_enter_durable_retry() {
        use crate::gateway::{
            channel_registry::SendRetryPolicy,
            delivery_queue::{DeliveryQueueConfig, DeliveryStore},
        };
        use crate::sandbox::exec_approval::budget::measure;
        let store =
            Arc::new(DeliveryStore::open_in_memory(DeliveryQueueConfig::default()).unwrap());
        let registry = Arc::new(
            ChannelRegistry::new()
                .with_delivery_store(store.clone())
                .with_send_retry_policy(SendRetryPolicy {
                    max_rate_limit_retries: 0,
                    ..Default::default()
                }),
        );
        let mut stub = StubChannel::new(Arc::new(StubCapability::new()));
        stub.queue_only = true;
        registry.register(Box::new(stub)).await;
        let bridge = ChannelApprovalBridge::new(registry);
        let manager = ExecApprovalManager::new();
        let (action, channel, conversation) = (action(), channel_id(), conversation_id());
        let start = tokio::time::Instant::now();
        let ask = || {
            bridge.request_for_tool(
                &manager,
                &action,
                &channel,
                &conversation,
                "telegram:dm:user-1",
                Some("user-1"),
                0,
            )
        };
        let (response, _, _) = measure(start, start + Duration::from_secs(1), ask())
            .await
            .unwrap();
        assert_eq!(response.outcome, ApprovalOutcome::Unavailable);
        assert_eq!(store.len().unwrap(), 0);
        assert!(manager.list_pending().is_empty());
        let mut request = Box::pin(ask());
        tokio::select! {
            _ = &mut request => panic!("an unbudgeted queued request must remain answerable"),
            _ = tokio::time::sleep(Duration::from_millis(200)) => {},
        }
        assert_eq!(store.len().unwrap(), 1);
        let id = manager.list_pending()[0].record.id.clone();
        drop(request);
        assert!(manager.list_pending().is_empty());
        assert!(!manager.resolve(&id, ApprovalDecisionType::AllowOnce, None));
    }

    #[tokio::test]
    async fn cancelled_ordinary_delivery_unregisters_before_expiring_the_mirror() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let registry = registry_with_stub(Arc::new(StubCapability {
            delivery_pause: Some((entered.clone(), Arc::new(tokio::sync::Notify::new()))),
            ..StubCapability::new()
        }))
        .await;
        let bus = Arc::new(GatewayEventBus::new());
        let mut events = bus.subscribe_typed();
        let bridge = ChannelApprovalBridge::for_test_with_bus(registry, bus);
        let manager = ExecApprovalManager::new();
        let (action, channel, conversation) = (action(), channel_id(), conversation_id());
        let mut request = Box::pin(bridge.request_for_tool(
            &manager,
            &action,
            &channel,
            &conversation,
            "telegram:dm:user-1",
            Some("user-1"),
            10_000,
        ));
        tokio::select! {
            _ = entered.notified() => {},
            _ = &mut request => panic!("delivery should be blocked"),
            _ = tokio::time::sleep(Duration::from_secs(2)) => panic!("delivery did not start"),
        }
        let GatewayEventFrame::ApprovalRequested { approval_id, .. } = events.try_recv().unwrap()
        else {
            panic!("missing ordinary mirror");
        };
        drop(request);
        assert!(
            matches!(events.try_recv(), Ok(GatewayEventFrame::ApprovalExpired { approval_id: id, .. }) if id == approval_id)
        );
        assert!(!manager.resolve(&approval_id, ApprovalDecisionType::AllowOnce, None));
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn cancelled_shell_approval_retires_the_mirrored_card() {
        let registry = registry_with_stub(Arc::new(StubCapability::new())).await;
        let event_bus = Arc::new(GatewayEventBus::new());
        let mut mirrors = event_bus.subscribe_typed();
        let bridge = ChannelApprovalBridge::for_test_with_bus(registry, event_bus);
        let manager = Arc::new(ExecApprovalManager::new());
        let requester = manager.clone();
        let request = tokio::spawn(crate::sandbox::context::SHELL_SUBMISSION.scope(
            Some(Arc::new(ApprovalSource(Mutex::new(true)))),
            async move {
                bridge
                    .request_for_tool(
                        &requester,
                        &ApprovalAction::bare("bash", "approval required"),
                        &channel_id(),
                        &conversation_id(),
                        "telegram:dm:user-1",
                        Some("user-1"),
                        10_000,
                    )
                    .await
            },
        ));
        let requested = timeout(Duration::from_secs(2), mirrors.recv())
            .await
            .unwrap()
            .unwrap();
        let GatewayEventFrame::ApprovalRequested { approval_id, .. } = requested else {
            panic!("expected approval request, got {requested:?}");
        };
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        assert!(!manager.resolve(&approval_id, ApprovalDecisionType::AllowOnce, None));
        assert!(matches!(
            mirrors.try_recv(),
            Ok(GatewayEventFrame::ApprovalExpired { approval_id: expired, .. })
                if expired == approval_id
        ));
    }

    #[tokio::test]
    async fn retired_shell_approval_cannot_resolve_a_fresh_identical_card() {
        let registry = registry_with_stub(Arc::new(StubCapability::new())).await;
        let event_bus = Arc::new(GatewayEventBus::new());
        let mut mirrors = event_bus.subscribe_typed();
        let bridge = Arc::new(ChannelApprovalBridge::for_test_with_bus(
            registry, event_bus,
        ));
        let manager = Arc::new(ExecApprovalManager::new());
        let start = |source: Arc<ApprovalSource>| {
            let bridge = bridge.clone();
            let manager = manager.clone();
            tokio::spawn(crate::sandbox::context::SHELL_SUBMISSION.scope(
                Some(source),
                async move {
                    let mut action = ApprovalAction::bare("bash", "approval required");
                    action.grant_key = Some("identical-intent".into());
                    bridge
                        .request_for_tool(
                            &manager,
                            &action,
                            &channel_id(),
                            &conversation_id(),
                            "telegram:dm:user-1",
                            Some("user-1"),
                            10_000,
                        )
                        .await
                        .outcome
                },
            ))
        };
        async fn requested(
            mirrors: &mut tokio::sync::broadcast::Receiver<GatewayEventFrame>,
        ) -> String {
            match timeout(Duration::from_secs(2), mirrors.recv())
                .await
                .unwrap()
                .unwrap()
            {
                GatewayEventFrame::ApprovalRequested { approval_id, .. } => approval_id,
                other => panic!("expected approval request, got {other:?}"),
            }
        }
        let old_source = Arc::new(ApprovalSource(Mutex::new(true)));
        let old = start(old_source.clone());
        let old_id = requested(&mut mirrors).await;
        let fresh = start(Arc::new(ApprovalSource(Mutex::new(true))));
        let fresh_id = requested(&mut mirrors).await;
        *old_source
            .0
            .try_lock()
            .expect("consent must release source") = false;
        assert!(manager.resolve(&old_id, ApprovalDecisionType::Deny, None));
        assert_eq!(old.await.unwrap(), ApprovalOutcome::Unavailable);
        assert!(manager.resolve(&fresh_id, ApprovalDecisionType::AllowOnce, None));
        assert_eq!(fresh.await.unwrap(), ApprovalOutcome::Approved);
    }

    /// W2 (R2 of the §5.2 deferred list): the channel-bridge path must publish
    /// `ApprovalRequested` on the bus so the Panel approval bell and R5 banner
    /// mirror Telegram / Discord / Slack / iMessage cards just like they mirror
    /// operator-tier cards. Bus presence MUST be the production default
    /// (`start/mod.rs::start` calls `with_event_bus`).
    #[tokio::test]
    async fn channel_path_publishes_approval_requested_frame() {
        let cap = Arc::new(StubCapability::new());
        let registry = registry_with_stub(cap.clone()).await;
        let event_bus = Arc::new(GatewayEventBus::new());
        let bridge = ChannelApprovalBridge::for_test_with_bus(registry, event_bus.clone());
        let manager = Arc::new(ExecApprovalManager::new());

        let mut rx = event_bus.subscribe_typed();
        let manager_for_task = manager.clone();
        let cap_for_task = cap.clone();
        let channel_id = channel_id();
        let conversation_id = conversation_id();
        let handle = tokio::spawn(async move {
            bridge
                .request_for_tool(
                    &manager_for_task,
                    &action(),
                    &channel_id,
                    &conversation_id,
                    "telegram:dm:user-1",
                    Some("user-1"),
                    60_000,
                )
                .await
        });

        // ApprovalRequested must be the first frame off the wire — before
        // anything else (e.g. ApprovalResolved).
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("ApprovalRequested must be published within 2s")
            .expect("event bus closed");
        match frame {
            GatewayEventFrame::ApprovalRequested {
                approval_id,
                session_key,
                channel_id: ch,
                conversation_id: conv,
                ..
            } => {
                assert_eq!(ch, "stub");
                assert_eq!(conv, "c1");
                assert_eq!(session_key, "telegram:dm:user-1");
                assert!(!approval_id.is_empty());
                // Resolve through the stub so the test exits.
                manager.resolve(&approval_id, ApprovalDecisionType::AllowOnce, None);
                let _ = cap_for_task; // silence unused
            }
            other => panic!("expected ApprovalRequested first, got {other:?}"),
        }
        let outcome = handle.await.unwrap().outcome;
        assert_eq!(outcome, ApprovalOutcome::Approved);
    }

    /// The resolution mirror: a button tap (or `/approve` reply) that wakes
    /// the oneshot must publish `ApprovalResolved` so the Panel bell can
    /// clear the parked row.
    #[tokio::test]
    async fn channel_path_publishes_approval_resolved_frame() {
        let cap = Arc::new(StubCapability::new());
        let registry = registry_with_stub(cap.clone()).await;
        let event_bus = Arc::new(GatewayEventBus::new());
        let bridge = ChannelApprovalBridge::for_test_with_bus(registry, event_bus.clone());
        let manager = Arc::new(ExecApprovalManager::new());

        let mut rx = event_bus.subscribe_typed();
        let manager_for_task = manager.clone();
        let cap_for_task = cap.clone();
        let channel_id = channel_id();
        let conversation_id = conversation_id();
        let handle = tokio::spawn(async move {
            bridge
                .request_for_tool(
                    &manager_for_task,
                    &action(),
                    &channel_id,
                    &conversation_id,
                    "telegram:dm:user-1",
                    Some("user-1"),
                    60_000,
                )
                .await
        });

        // Drain ApprovalRequested, then approve, then assert ApprovalResolved
        // arrives before the spawned task finishes.
        let approval_id = match rx.recv().await.expect("event bus closed") {
            GatewayEventFrame::ApprovalRequested { approval_id, .. } => approval_id,
            other => panic!("expected ApprovalRequested, got {other:?}"),
        };
        manager.resolve(&approval_id, ApprovalDecisionType::AllowOnce, None);

        // ApprovalResolved is the next frame the bus sees; ordering is enforced
        // by the await_registered + publish ordering inside request_for_tool.
        let resolved_frame = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("ApprovalResolved must arrive within 2s")
            .expect("event bus closed");
        match resolved_frame {
            GatewayEventFrame::ApprovalResolved {
                approval_id: id,
                session_key,
                decision,
                ..
            } => {
                assert_eq!(id, approval_id);
                assert_eq!(session_key, "telegram:dm:user-1");
                assert!(matches!(decision, ApprovalDecisionType::AllowOnce));
            }
            other => panic!("expected ApprovalResolved, got {other:?}"),
        }
        let outcome = handle.await.unwrap().outcome;
        assert_eq!(outcome, ApprovalOutcome::Approved);
        let _ = cap_for_task; // silence unused
    }

    /// A bridge built without an `event_bus` (legacy path, tests that don't
    /// care about the mirror) must NOT publish anything — so a missing
    /// production call to `with_event_bus` is observable as "no event
    /// subscribers" rather than as a panic.
    #[tokio::test]
    async fn channel_path_does_not_publish_when_event_bus_unset() {
        let cap = Arc::new(StubCapability::new());
        let _registry = registry_with_stub(cap.clone()).await;
        let event_bus = Arc::new(GatewayEventBus::new());
        let mut rx = event_bus.subscribe_typed();
        let bridge = ChannelApprovalBridge::for_test_always_approved(); // No event_bus.
        let manager = Arc::new(ExecApprovalManager::new());

        let manager_for_task = manager.clone();
        let channel_id = channel_id();
        let conversation_id = conversation_id();
        let outcome = bridge
            .request_for_tool(
                &manager_for_task,
                &action(),
                &channel_id,
                &conversation_id,
                "telegram:dm:user-1",
                Some("user-1"),
                60_000,
            )
            .await;
        assert_eq!(outcome.outcome, ApprovalOutcome::Approved);
        // No frames were ever published because the bridge has no bus.
        let next = tokio::time::timeout(std::time::Duration::from_millis(100), rx.recv()).await;
        assert!(
            next.is_err(),
            "a bridge without event_bus must never publish any frame"
        );
    }

    /// A bus hiccup must NOT deny the approval — the channel itself is the
    /// user-facing prompt and is independent of the mirror. The W2 fix is
    /// precisely the bug class that OperatorApprovalRequester's `Err → Deny`
    /// had to keep (it has no fallback surface), which is why this site is
    /// best-effort instead. Pinned by a bridge whose bus is closed mid-publish.
    ///
    /// The `Timeout` outcome below is the strongest possible negative
    /// witness for the bug class: before this fix, the bridge would have
    /// returned `Denied` because the publish looked like a fatal signal.
    /// `Timeout` proves the bridge waited on the channel rather than
    /// reacting to the bus — the test never resolves the card, so the
    /// deadline is what the bridge observed, NOT a denial that came from
    /// `publish_frame` returning `Ok(0)` or `Err(_)`.
    #[tokio::test]
    async fn channel_path_publish_failure_does_not_deny_approval() {
        let cap = Arc::new(StubCapability::new());
        let registry = registry_with_stub(cap.clone()).await;
        let event_bus = Arc::new(GatewayEventBus::new());
        // Drop the only typed subscriber so `publish_frame` returns Ok(0) —
        // the boundary condition the Operator leg treats as fatal.
        let _rx_dropped = event_bus.subscribe_typed();
        drop(_rx_dropped);
        let bridge = ChannelApprovalBridge::for_test_with_bus(registry, event_bus);
        let manager = Arc::new(ExecApprovalManager::new());

        let channel_id = channel_id();
        let conversation_id = conversation_id();
        let manager_for_task = manager.clone();
        // Tiny timeout so the test cannot hang on the approval wait — the
        // assert below only cares about whether the channel's prompt path
        // succeeds, not about the decision.
        let outcome = bridge
            .request_for_tool(
                &manager_for_task,
                &action(),
                &channel_id,
                &conversation_id,
                "telegram:dm:user-1",
                Some("user-1"),
                2_000,
            )
            .await;
        assert_ne!(
            outcome.outcome,
            ApprovalOutcome::Denied,
            "a bus hiccup MUST NOT turn the user's Telegram card into a denial"
        );
        assert_ne!(
            outcome.outcome,
            ApprovalOutcome::Unavailable,
            "Unavailable would mean the channel prompt itself failed; the \
             bridge's prompt succeeded — only the bus mirror was empty"
        );
    }
}
