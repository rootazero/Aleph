//! User model selections and single-use agent proposals for the next new run.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{notify_tool_result, notify_tool_start};
use crate::approval::{current_call_identity, CallIdentity, OperatorApprovalRequester};
use crate::gateway::execution_engine::tool_service_builder::operator_approval_requester;
use crate::providers::session_model_handle;
use crate::providers::session_model_handle::{
    ModelChangeError, SessionModelPref, SessionModelUpdate,
};
use crate::sandbox::exec_approval::{ApprovalAction, ApprovalOutcome};
use crate::tools::turn_context::current_originator;
use crate::tools::turn_context::current_turn_context;
use crate::tools::AlephTool;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct SelectModelArgs {
    /// Proposed model ID, optionally qualified as provider/model.
    pub model: String,
    /// Optional configured provider id. Omit only for an unambiguous model id,
    /// or qualify the model as `provider/model`.
    #[serde(default)]
    #[schemars(
        description = "Optional provider id to pin; omit to use the model's configured provider."
    )]
    pub provider: Option<String>,
    /// Reason shown to the user with the proposed target. Required for agent proposals.
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct SelectModelOutput {
    /// True when the preference was recorded.
    pub ok: bool,
    /// The requested model. Only an accepted change selects it.
    pub model: String,
    /// The requested provider, if any.
    pub provider: Option<String>,
    /// Ordering generation the pick was recorded under. `None` when nothing
    /// was written — refusals and no active turn.
    pub generation: Option<u64>,
    /// Whether the pick names a known, generally-available model. `false` for
    /// previews, unknown ids, and every refusal.
    pub stable: bool,
    /// Machine-readable config/runtime resolution refusal; absent on success.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejection: Option<session_model_handle::ModelSelectionError>,
    /// Human-readable confirmation.
    pub message: String,
}

#[derive(Clone, Default)]
pub struct SelectModelTool;

#[async_trait]
impl AlephTool for SelectModelTool {
    const NAME: &'static str = "select_model";
    const DESCRIPTION: &'static str = "Propose a session model change for user confirmation. \
        Supply the model, optional provider and a reason. Only an approved change applies to \
        the next new run. For a subtask, select a delegation model without changing this session.";

    type Args = SelectModelArgs;
    type Output = SelectModelOutput;

    async fn call(&self, args: Self::Args) -> crate::error::Result<Self::Output> {
        notify_tool_start(Self::NAME, &args.model);
        let out = select(args, operator_approval_requester()).await;
        notify_tool_result(Self::NAME, &out.message, out.ok);
        Ok(out)
    }
}

pub(crate) struct DirectModelCommand {
    pub(crate) session: String,
    pub(crate) model: String,
    pub(crate) provider: Option<String>,
    pub(crate) identity: CallIdentity,
}

tokio::task_local! {
    // Scoped by the gateway only around a verified human command, never read from JSON.
    pub(crate) static DIRECT_MODEL_COMMAND: Option<DirectModelCommand>;
}

struct ModelChangeProposal {
    session: String,
    proposer: CallIdentity,
    originator: Option<String>,
    generation: u64,
    target: SessionModelPref,
    mount: String,
    reason: String,
    deadline: Instant,
}

async fn select(
    args: SelectModelArgs,
    requester: Option<&OperatorApprovalRequester>,
) -> SelectModelOutput {
    let mut out = SelectModelOutput {
        ok: false,
        model: args.model,
        provider: args.provider,
        generation: None,
        stable: false,
        rejection: None,
        message: String::new(),
    };
    let Some(ctx) = current_turn_context() else {
        out.message = "No active session: select_model must run inside a conversation turn.".into();
        return out;
    };
    let session = ctx.session_key.to_key_string();
    let identity = current_call_identity();
    let direct = DIRECT_MODEL_COMMAND
        .try_with(|command| {
            command.as_ref().is_some_and(|command| {
                identity.as_ref() == Some(&command.identity)
                    && command.session == session
                    && command.model == out.model
                    && command.provider == out.provider
            })
        })
        .unwrap_or(false);
    let (target, mount) =
        match session_model_handle::resolve_selectable_mount(out.provider.as_deref(), &out.model) {
            Ok(resolved) => resolved,
            Err(rejection) => {
                out.message = rejection.to_string();
                out.rejection = Some(rejection);
                return out;
            }
        };
    out.model = target.model.clone();
    out.provider = target.provider.clone();
    if let Some(message) = refuse_unusable_model(&out.model, out.provider.as_deref()) {
        out.message = message;
        return out;
    }
    let result = if direct {
        session_model_handle::update_session_model_durable(&session, target, &mount, None).await
    } else {
        let reason = args.reason.trim();
        if reason.is_empty() || reason.chars().count() > 512 {
            out.message =
                "Provide a reason of 1–512 characters for user confirmation. Model unchanged."
                    .into();
            return out;
        }
        let (Some(proposer), Some(requester)) = (identity, requester) else {
            out.message = ModelChangeError::Unconfirmed.to_string();
            return out;
        };
        if ctx.unattended || ctx.side_question {
            out.message = ModelChangeError::Unconfirmed.to_string();
            return out;
        }
        let proposal = ModelChangeProposal {
            generation: session_model_handle::get_session_model_snapshot(&session).generation,
            session,
            proposer,
            originator: current_originator(),
            target,
            mount,
            reason: reason.to_owned(),
            deadline: Instant::now() + OperatorApprovalRequester::ONCE_WINDOW,
        };
        request_change(proposal, requester).await
    };
    let update = match result {
        Ok(update) => update,
        Err(error) => {
            out.message = error.to_string();
            return out;
        }
    };
    out.ok = true;
    out.generation = Some(update.generation);
    out.stable = is_stable_pick(&out.model, out.provider.as_deref());
    out.message = format!(
        "Model '{}' (provider '{}') selected for the next new run.",
        out.model,
        out.provider.as_deref().unwrap_or_default()
    );
    if let Some(caveat) = caveat_for_model(&out.model, out.provider.as_deref()) {
        out.message.push(' ');
        out.message.push_str(&caveat);
    }
    out
}

async fn request_change(
    proposal: ModelChangeProposal,
    requester: &OperatorApprovalRequester,
) -> Result<SessionModelUpdate, ModelChangeError> {
    let mut action = ApprovalAction::for_tool_call(
        SelectModelTool::NAME,
        &serde_json::Value::Null,
        "Confirm a session model change for the next new run",
    )
    .offering(crate::exec::allowed_decisions::once_only());
    action.grant_key = None;
    action.summary = format!(
        "Change session {:?} from generation {} to provider {:?}, model {:?} for the next new run? Agent reason: {:?}",
        proposal.session, proposal.generation, proposal.target.provider.as_deref().unwrap_or_default(), proposal.target.model, proposal.reason,
    );
    let decision = requester
        .request_operator_once(&action, &CancellationToken::new(), proposal.deadline)
        .await;
    if decision.outcome != ApprovalOutcome::Approved {
        return Err(ModelChangeError::Unconfirmed);
    }
    confirm_model_change(proposal).await
}

async fn confirm_model_change(
    proposal: ModelChangeProposal,
) -> Result<SessionModelUpdate, ModelChangeError> {
    let ctx = current_turn_context().ok_or(ModelChangeError::Stale)?;
    if ctx.unattended
        || ctx.side_question
        || ctx.session_key.to_key_string() != proposal.session
        || current_call_identity().as_ref() != Some(&proposal.proposer)
        || current_originator() != proposal.originator
        || Instant::now() >= proposal.deadline
    {
        return Err(ModelChangeError::Stale);
    }
    session_model_handle::update_session_model_durable(
        &proposal.session,
        proposal.target,
        &proposal.mount,
        Some((proposal.generation, proposal.deadline)),
    )
    .await
}

/// Preserve vendor lifecycle refusals after resolving the configured provider.
fn refuse_unusable_model(model: &str, provider: Option<&str>) -> Option<String> {
    if model.trim().is_empty() {
        return Some("No model id given; model unchanged.".to_string());
    }
    // `provider` matters: half the retirements Aleph records are one host's word
    // about its own catalog (Groq dropped both Llama tiers; Together still
    // serves them). Dropping it here would have meant either refusing ids that
    // work, or never refusing the ones that do not.
    let life = crate::providers::model_catalog::lifecycle_for(provider, model);
    if !life.is_deprecated() {
        return None;
    }
    let mut msg = format!("'{model}' has been retired by its vendor and will fail");
    if let Some(note) = life.note {
        msg.push_str(&format!(" ({note})"));
    }
    msg.push_str("; model unchanged.");
    if let Some(successor) = life.successor {
        msg.push_str(&format!(" Use '{successor}' instead."));
    }
    Some(msg)
}

/// Whether a successful pick names a known, generally-available model.
///
/// Mirrors [`caveat_for_model`]'s catalogue lookup: `stable` is `Active` *and*
/// known — an unknown id resolves with a default (`Active`) lifecycle but
/// `is_unknown() == true`, and calling it "stable" would be a confident false
/// answer (P7). Previews are not stable; deprecated ids never reach here (they
/// are refused earlier).
fn is_stable_pick(model: &str, provider: Option<&str>) -> bool {
    let record = crate::providers::model_catalog::ModelRecord::resolve(
        provider.unwrap_or_default(),
        model,
        None,
        crate::providers::model_catalog::ModelSource::Configured,
        None,
    );
    !record.is_unknown()
        && matches!(
            record.lifecycle.status,
            crate::providers::model_catalog::ModelStatus::Active
        )
}

/// Soft caveats appended to a successful switch.
///
/// The pick still happens — this is the "we did it, but you should know"
/// channel, so the model can course-correct on the same turn instead of
/// discovering the problem from a downstream failure.
fn caveat_for_model(model: &str, provider: Option<&str>) -> Option<String> {
    let record = crate::providers::model_catalog::ModelRecord::resolve(
        provider.unwrap_or_default(),
        model,
        None,
        crate::providers::model_catalog::ModelSource::Configured,
        None,
    );
    if matches!(
        record.lifecycle.status,
        crate::providers::model_catalog::ModelStatus::Preview
    ) {
        return Some(format!(
            "Note: '{model}' is a vendor preview id — it can change or disappear without notice."
        ));
    }
    if record.is_unknown() {
        return Some(format!(
            "Note: '{model}' is not in Aleph's model catalog, so its context window and cost are \
             unknown (the id is explicitly present in the selectable roster). Call `list_models` — optionally with \
             `refresh: true` — if you meant a catalogued id."
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::session_key::SessionKey;
    use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
    use crate::tools::AlephTool;

    // Explicit task-scoped publication: tests never relax production's
    // missing-publication refusal and do not race on a process-global roster.
    fn selectable_fixture() -> session_model_handle::SelectableModelsSnapshot {
        selectable_at("https://relay.test/v1")
    }

    fn selectable_at(endpoint: &str) -> session_model_handle::SelectableModelsSnapshot {
        use crate::config::{Config, ProviderConfig};
        use std::collections::BTreeSet;
        let mut config = Config::default();
        config.providers.clear();
        for (name, model) in [
            ("openai", "gpt-5"),
            ("anthropic", "claude-sonnet-5"),
            ("deepseek", "deepseek-chat"),
            ("relay", "internal-relay-model-v9"),
            ("relay-peer", "shared-model"),
            ("offline", "offline-model"),
            ("noauth", "noauth-model"),
            ("disabled", "disabled-model"),
            ("not-wired", "unwired-model"),
        ] {
            let mut pc = ProviderConfig::test_config(model);
            if name == "relay" {
                pc.base_url = Some(endpoint.to_owned());
                pc.models.push("shared-model".into());
                pc.models.push("org/model".into());
                pc.model_defs.push(
                    serde_json::from_value(serde_json::json!({"id": "defined-only-model"}))
                        .unwrap(),
                );
            }
            if name == "noauth" {
                pc.api_key = None;
            }
            if name == "disabled" {
                pc.enabled = false;
            }
            config.providers.insert(name.into(), pc);
        }
        let routable: BTreeSet<_> = config
            .providers
            .keys()
            .filter(|name| name.as_str() != "not-wired")
            .cloned()
            .collect();
        let available = config
            .providers
            .keys()
            .filter(|name| name.as_str() != "offline")
            .cloned()
            .collect();
        session_model_handle::SelectableModelsSnapshot::from_config(
            &config,
            routable,
            &available,
            |name| name != "noauth",
        )
    }

    struct TestSink {
        fail: bool,
    }

    #[async_trait]
    impl session_model_handle::SessionPinSink for TestSink {
        fn persist_with_generation(
            &self,
            _: &str,
            _: Option<&session_model_handle::SessionModelPref>,
            _: u64,
        ) {
            panic!("selection must wait for durable acceptance");
        }

        async fn persist_with_generation_durable(
            &self,
            key: &str,
            _: Option<&session_model_handle::SessionModelPref>,
            generation: u64,
        ) -> std::result::Result<(), String> {
            tokio::task::yield_now().await;
            assert_eq!(
                session_model_handle::get_session_model_snapshot(key).generation,
                generation - 1
            );
            if self.fail {
                Err("write failed".into())
            } else {
                Ok(())
            }
        }
    }

    async fn with_store<T>(fail: bool, future: impl std::future::Future<Output = T>) -> T {
        session_model_handle::TEST_PIN_SINK
            .scope(
                std::sync::Arc::new(TestSink { fail }),
                session_model_handle::with_test_selectable_models(
                    Some(selectable_fixture()),
                    future,
                ),
            )
            .await
    }

    fn command_identity() -> CallIdentity {
        CallIdentity {
            turn_id: crate::session::events::TurnId::nil(),
            call_id: "direct-model".into(),
        }
    }

    async fn direct_pick(args: SelectModelArgs) -> crate::error::Result<SelectModelOutput> {
        let command = current_turn_context().map(|turn| DirectModelCommand {
            session: turn.session_key.to_key_string(),
            model: args.model.clone(),
            provider: args.provider.clone(),
            identity: command_identity(),
        });
        with_store(
            false,
            crate::approval::with_call_identity(
                Some(command_identity()),
                DIRECT_MODEL_COMMAND.scope(command, SelectModelTool.call(args)),
            ),
        )
        .await
    }

    #[tokio::test]
    async fn model_policy_direct_command_rejects_another_call_or_target() {
        let ctx = test_context("select-model-command-binding");
        let key = ctx.session_key.to_key_string();
        let before = session_model_handle::get_session_model_snapshot(&key);
        let command = DirectModelCommand {
            session: key.clone(),
            model: "gpt-5".into(),
            provider: None,
            identity: command_identity(),
        };
        let other = CallIdentity {
            call_id: "another-call".into(),
            ..command_identity()
        };
        let run = async {
            for (identity, model, provider) in [
                (None, "gpt-5", None),
                (Some(other), "gpt-5", None),
                (Some(command_identity()), "relay/org/model", None),
                (Some(command_identity()), "gpt-5", Some("openai")),
            ] {
                let args = SelectModelArgs {
                    model: model.into(),
                    provider: provider.map(str::to_owned),
                    reason: String::new(),
                };
                let out = crate::approval::with_call_identity(identity, SelectModelTool.call(args))
                    .await
                    .unwrap();
                assert!(!out.ok);
                assert_eq!(
                    session_model_handle::get_session_model_snapshot(&key),
                    before
                );
            }
        };
        with_store(
            false,
            TURN_CONTEXT.scope(ctx, DIRECT_MODEL_COMMAND.scope(Some(command), run)),
        )
        .await;
    }

    #[tokio::test]
    async fn model_policy_proposal_requires_confirmation() {
        use session_model_handle::get_session_model;
        let ctx = test_context("select-model-test");
        let key = ctx.session_key.to_key_string();
        let before = get_session_model(&key);
        let args = serde_json::from_value(serde_json::json!({
            "model": "gpt-5", "provider": "openai", "reason": "Larger context",
            "user": true, "confirmed": true
        }))
        .unwrap();
        let out = TURN_CONTEXT
            .scope(ctx, with_store(false, SelectModelTool.call(args)))
            .await
            .unwrap();
        assert_eq!(before, get_session_model(&key));
        assert!(!out.ok);
        assert_eq!(out.generation, None);
    }

    fn agent_pick() -> SelectModelArgs {
        SelectModelArgs {
            model: "relay/org/model".into(),
            provider: None,
            reason: "Larger context".into(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn model_policy_stale_or_duplicate_confirmation() {
        use crate::approval::{with_call_identity, CallIdentity};
        use crate::exec::{manager::ExecApprovalManager, socket::ApprovalDecisionType};
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::sync_primitives::Arc;
        use session_model_handle::{get_session_model_snapshot, with_test_selectable_models};

        for case in [
            "duplicate",
            "denied",
            "expired",
            "unavailable",
            "session",
            "call",
            "revoked",
            "replaced",
            "stale",
            "write-failed",
        ] {
            let ctx = test_context(&format!("select-approval-{case}"));
            let key = ctx.session_key.to_key_string();
            let before = get_session_model_snapshot(&key);
            let manager = Arc::new(ExecApprovalManager::new());
            let bus = Arc::new(GatewayEventBus::new());
            let _events = (case != "unavailable").then(|| bus.subscribe_typed());
            let requester = OperatorApprovalRequester::for_config_tier(manager.clone(), bus);
            let identity = |name: &str| {
                Some(CallIdentity {
                    turn_id: crate::session::events::TurnId::nil(),
                    call_id: name.into(),
                })
            };
            let attempt = || select(agent_pick(), Some(&requester));
            let run = async {
                let mut proposal = Box::pin(attempt());
                if case == "unavailable" {
                    assert!(!proposal.await.ok);
                    assert!(manager.list_pending().is_empty());
                    return;
                }
                assert!(futures::poll!(&mut proposal).is_pending());
                let card = manager.list_pending().pop().unwrap().record;
                assert!(card.operator_only && card.grant_key.is_none());
                assert_eq!(card.session_key, key);
                assert_eq!(card.tool_call_id.as_deref(), Some("propose"));
                assert!(card.command.contains("relay") && card.command.contains("org/model"));
                assert!(card.command.contains("Larger context"));
                assert_eq!(before, get_session_model_snapshot(&key));
                if case == "expired" {
                    tokio::time::advance(OperatorApprovalRequester::ONCE_WINDOW).await;
                    assert!(!proposal.await.ok);
                    assert!(manager.list_pending().is_empty());
                    return;
                }
                if case == "duplicate" {
                    let mut second = Box::pin(attempt());
                    assert!(futures::poll!(&mut second).is_pending());
                    let cards = manager.list_pending();
                    assert_eq!(cards.len(), 2);
                    for card in cards {
                        assert!(manager.resolve(
                            &card.record.id,
                            ApprovalDecisionType::AllowOnce,
                            None
                        ));
                    }
                    let (one, two) = tokio::join!(proposal, second);
                    assert_ne!(one.ok, two.ok);
                    let success = if one.ok { one } else { two };
                    assert!(success.message.contains("next new run"));
                    assert_eq!(success.generation, Some(before.generation + 1));
                    assert!(!manager.resolve(&card.id, ApprovalDecisionType::AllowOnce, None));
                    return;
                }
                let decision = if case == "denied" {
                    ApprovalDecisionType::Deny
                } else {
                    ApprovalDecisionType::AllowOnce
                };
                assert!(manager.resolve(&card.id, decision, None));
                let out = match case {
                    "session" => TURN_CONTEXT.scope(test_context("other"), proposal).await,
                    "call" => with_call_identity(identity("other"), proposal).await,
                    "revoked" => {
                        session_model_handle::revoke_config_selection(|name| name == "relay");
                        proposal.await
                    }
                    "replaced" => {
                        with_test_selectable_models(
                            Some(selectable_at("https://replacement.test/v1")),
                            proposal,
                        )
                        .await
                    }
                    "stale" => {
                        let pick = SelectModelArgs {
                            model: "gpt-5".into(),
                            ..Default::default()
                        };
                        assert!(direct_pick(pick).await.unwrap().ok);
                        proposal.await
                    }
                    _ => proposal.await,
                };
                assert!(!out.ok, "{case}: {}", out.message);
                assert_eq!(out.generation, None);
            };
            with_store(
                case == "write-failed",
                TURN_CONTEXT.scope(ctx, with_call_identity(identity("propose"), run)),
            )
            .await;
            let after = get_session_model_snapshot(&key);
            match case {
                "duplicate" | "stale" => {
                    assert_eq!(after.generation, before.generation + 1);
                    assert_eq!(
                        after.pref.unwrap().model,
                        if case == "stale" {
                            "gpt-5"
                        } else {
                            "org/model"
                        }
                    );
                }
                _ => assert_eq!(before, after, "{case}"),
            }
        }
    }

    /// A retired id must be refused at the tool call, not one turn later at
    /// the provider — and the refusal must name the successor.
    #[tokio::test]
    async fn retired_model_is_refused_with_its_successor() {
        let sk = SessionKey::Ephemeral {
            agent_id: "main".to_string(),
            ephemeral_id: "select-retired".to_string(),
        };
        let key = sk.to_key_string();
        session_model_handle::clear_session_model(&key);

        let ctx = TurnContext {
            session_key: sk,
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let out = TURN_CONTEXT
            .scope(ctx, async {
                direct_pick(SelectModelArgs {
                    reason: String::new(),
                    model: "deepseek-chat".to_string(),
                    provider: Some("deepseek".to_string()),
                })
                .await
            })
            .await
            .unwrap();

        assert!(!out.ok, "{}", out.message);
        assert!(out.message.contains("deepseek-v4-flash"), "{}", out.message);
        // Nothing recorded: the session keeps whatever it had.
        assert!(session_model_handle::get_session_model(&key).is_none());
    }

    /// An explicitly configured custom id need not exist in compiled tables.
    /// Its metadata remains unknown, but roster membership is authoritative.
    #[tokio::test]
    async fn configured_custom_model_is_accepted_with_unknown_metadata() {
        let sk = SessionKey::Ephemeral {
            agent_id: "main".to_string(),
            ephemeral_id: "select-unknown".to_string(),
        };
        let key = sk.to_key_string();
        session_model_handle::clear_session_model(&key);

        let ctx = TurnContext {
            session_key: sk,
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let out = TURN_CONTEXT
            .scope(ctx, async {
                direct_pick(SelectModelArgs {
                    reason: String::new(),
                    model: "internal-relay-model-v9".to_string(),
                    provider: None,
                })
                .await
            })
            .await
            .unwrap();

        assert!(out.ok, "{}", out.message);
        assert!(!out.stable, "unknown model must not be reported stable");
        assert!(
            out.message.contains("not in Aleph's model catalog"),
            "{}",
            out.message
        );
        assert_eq!(
            session_model_handle::get_session_model(&key).unwrap().model,
            "internal-relay-model-v9"
        );
        session_model_handle::clear_session_model(&key);
    }

    #[test]
    fn lifecycle_guard_covers_empty_and_retired() {
        assert!(refuse_unusable_model("   ", None).is_some());
        assert!(refuse_unusable_model("deepseek-reasoner", None).is_some());
        // This helper checks lifecycle only; roster resolution is a separate gate.
        assert!(refuse_unusable_model("claude-sonnet-5", None).is_none());
        assert!(refuse_unusable_model("some-brand-new-model", None).is_none());
    }

    /// The `provider` argument is not decoration: half of Aleph's retirement
    /// records are one host's word about its own catalog. Dropping it (as this
    /// call site did) meant a pin that is certain to 404 sailed through.
    #[test]
    fn host_scoped_retirement_is_refused_only_for_that_host() {
        let refusal = refuse_unusable_model("llama-3.3-70b-versatile", Some("groq"))
            .expect("Groq retired this id");
        assert!(refusal.contains("gpt-oss-120b"), "{refusal}");
        // Same id, a host that still serves it.
        assert!(refuse_unusable_model("llama-3.3-70b-versatile", Some("together")).is_none());
        // …and with no provider named we cannot attribute the retirement.
        assert!(refuse_unusable_model("llama-3.3-70b-versatile", None).is_none());
    }

    #[test]
    fn preview_ids_get_a_caveat_but_not_a_refusal() {
        assert!(refuse_unusable_model("gemini-3.1-pro-preview", Some("gemini")).is_none());
        let caveat = caveat_for_model("gemini-3.1-pro-preview", Some("gemini")).unwrap();
        assert!(caveat.contains("preview"), "{caveat}");
        // A fully catalogued stable model gets no noise at all.
        assert!(caveat_for_model("claude-sonnet-5", Some("anthropic")).is_none());
    }

    #[tokio::test]
    async fn no_turn_context_is_graceful() {
        // Outside a turn scope there is no session to bind to — degrade, not panic.
        let out = direct_pick(SelectModelArgs {
            reason: String::new(),
            model: "claude-opus-4".to_string(),
            provider: None,
        })
        .await
        .unwrap();
        assert!(!out.ok);
    }

    /// A successful pick reports its ordering generation and stability flag;
    /// a second pick advances the generation monotonically.
    #[tokio::test]
    async fn successful_pick_reports_generation_and_stability() {
        let sk = SessionKey::Ephemeral {
            agent_id: "main".to_string(),
            ephemeral_id: "select-generation".to_string(),
        };
        let key = sk.to_key_string();
        session_model_handle::clear_session_model(&key);

        let before = session_model_handle::get_session_model_snapshot(&key).generation;
        let ctx = || TurnContext {
            session_key: sk.clone(),
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };

        let first = TURN_CONTEXT
            .scope(ctx(), async {
                direct_pick(SelectModelArgs {
                    reason: String::new(),
                    model: "claude-sonnet-5".to_string(),
                    provider: Some("anthropic".to_string()),
                })
                .await
            })
            .await
            .unwrap();
        assert!(first.ok, "{}", first.message);
        assert!(
            first.stable,
            "stable model reported not-stable: {}",
            first.message
        );
        assert_eq!(first.generation, Some(before + 1));

        let second = TURN_CONTEXT
            .scope(ctx(), async {
                direct_pick(SelectModelArgs {
                    reason: String::new(),
                    model: "gpt-5".to_string(),
                    provider: None,
                })
                .await
            })
            .await
            .unwrap();
        assert!(second.ok, "{}", second.message);
        assert_eq!(second.generation, Some(before + 2));
        session_model_handle::clear_session_model(&key);
    }

    /// A refused pick (retired id) must not overwrite the pin the user already
    /// had — the old selection survives untouched and no generation is reported.
    #[tokio::test]
    async fn refused_pick_preserves_the_previous_pin() {
        let sk = SessionKey::Ephemeral {
            agent_id: "main".to_string(),
            ephemeral_id: "select-preserve".to_string(),
        };
        let key = sk.to_key_string();
        session_model_handle::set_session_model(
            &key,
            Some("openai".to_string()),
            "gpt-5".to_string(),
        );

        let ctx = TurnContext {
            session_key: sk,
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let out = TURN_CONTEXT
            .scope(ctx, async {
                direct_pick(SelectModelArgs {
                    reason: String::new(),
                    model: "deepseek-chat".to_string(),
                    provider: Some("deepseek".to_string()),
                })
                .await
            })
            .await
            .unwrap();

        assert!(!out.ok, "{}", out.message);
        assert_eq!(out.generation, None);
        assert!(!out.stable);
        let pref = session_model_handle::get_session_model(&key).unwrap();
        assert_eq!(pref.model, "gpt-5");
        assert_eq!(pref.provider.as_deref(), Some("openai"));
        session_model_handle::clear_session_model(&key);
    }

    fn test_context(id: &str) -> TurnContext {
        TurnContext {
            session_key: SessionKey::Ephemeral {
                agent_id: "main".into(),
                ephemeral_id: id.into(),
            },
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        }
    }

    #[tokio::test]
    async fn resolution_refusals_preserve_pin_generation() {
        for (id, model, provider, expected) in [
            ("unknown", "not-configured-v999", None, "unknown"),
            (
                "unknown-provider",
                "gpt-5",
                Some("missing-provider"),
                "unknown",
            ),
            ("ambiguous", "shared-model", None, "ambiguous"),
            (
                "unauthenticated",
                "noauth-model",
                Some("noauth"),
                "unauthenticated",
            ),
            (
                "unavailable",
                "offline-model",
                Some("offline"),
                "unsupported",
            ),
            (
                "unsupported",
                "not-configured-v999",
                Some("openai"),
                "unsupported",
            ),
            (
                "disabled",
                "disabled-model",
                Some("disabled"),
                "unsupported",
            ),
            ("unwired", "unwired-model", Some("not-wired"), "unsupported"),
        ] {
            let ctx = test_context(&format!("select-refusal-{id}"));
            let key = ctx.session_key.to_key_string();
            session_model_handle::set_session_model(&key, Some("openai".into()), "gpt-5".into());
            let before = session_model_handle::get_session_model_snapshot(&key);
            let out = TURN_CONTEXT
                .scope(
                    ctx,
                    direct_pick(SelectModelArgs {
                        reason: String::new(),
                        model: model.into(),
                        provider: provider.map(str::to_owned),
                    }),
                )
                .await
                .unwrap();
            assert!(!out.ok, "{id}: {}", out.message);
            assert_eq!(out.generation, None, "{id}");
            assert!(!out.stable, "{id}");
            let value = serde_json::to_value(&out).unwrap();
            assert_eq!(value["rejection"]["kind"], expected, "{id}: {value}");
            assert_eq!(
                session_model_handle::get_session_model_snapshot(&key),
                before,
                "{id}"
            );
            session_model_handle::clear_session_model(&key);
        }
    }

    #[tokio::test]
    async fn missing_publication_is_a_structured_refusal_and_preserves_pin() {
        let ctx = test_context("select-no-publication");
        let key = ctx.session_key.to_key_string();
        session_model_handle::set_session_model(&key, Some("openai".into()), "gpt-5".into());
        let before = session_model_handle::get_session_model_snapshot(&key);
        let out = TURN_CONTEXT
            .scope(
                ctx,
                session_model_handle::with_test_selectable_models(
                    None,
                    SelectModelTool.call(SelectModelArgs {
                        reason: String::new(),
                        model: "gpt-5".into(),
                        provider: Some("openai".into()),
                    }),
                ),
            )
            .await
            .unwrap();
        assert!(!out.ok);
        assert_eq!(
            out.rejection,
            Some(session_model_handle::ModelSelectionError::Unavailable)
        );
        assert_eq!(
            session_model_handle::get_session_model_snapshot(&key),
            before
        );
        session_model_handle::clear_session_model(&key);
    }

    #[tokio::test]
    async fn qualified_custom_model_def_and_slash_id_resolve_canonically() {
        for (id, model, provider, canonical) in [
            (
                "qualified",
                "relay/defined-only-model",
                None,
                "defined-only-model",
            ),
            (
                "explicit",
                "defined-only-model",
                Some("relay"),
                "defined-only-model",
            ),
            ("slash-id", "org/model", Some("relay"), "org/model"),
            ("bare-slash-id", "org/model", None, "org/model"),
        ] {
            let ctx = test_context(&format!("select-custom-{id}"));
            let key = ctx.session_key.to_key_string();
            let out = TURN_CONTEXT
                .scope(
                    ctx,
                    direct_pick(SelectModelArgs {
                        reason: String::new(),
                        model: model.into(),
                        provider: provider.map(str::to_owned),
                    }),
                )
                .await
                .unwrap();
            assert!(out.ok, "{id}: {}", out.message);
            assert_eq!(out.model, canonical);
            assert_eq!(out.provider.as_deref(), Some("relay"));
            assert_eq!(out.generation, Some(1));
            assert!(out.rejection.is_none());
            let stored = session_model_handle::get_session_model(&key).unwrap();
            assert_eq!(stored.model, canonical);
            assert_eq!(stored.provider.as_deref(), Some("relay"));
            session_model_handle::clear_session_model(&key);
        }
    }

    #[tokio::test]
    async fn generation_exhaustion_preserves_pin() {
        let ctx = test_context("select-generation-exhausted");
        let key = ctx.session_key.to_key_string();
        let old = session_model_handle::SessionModelPref {
            provider: Some("openai".into()),
            model: "gpt-5".into(),
        };
        assert!(session_model_handle::hydrate_session_model_at_generation(
            &key,
            old.clone(),
            u64::MAX
        ));
        let out = TURN_CONTEXT
            .scope(
                ctx,
                direct_pick(SelectModelArgs {
                    reason: String::new(),
                    model: "claude-sonnet-5".into(),
                    provider: Some("anthropic".into()),
                }),
            )
            .await
            .unwrap();
        assert!(!out.ok);
        assert!(out.message.contains("generation exhausted"));
        assert_eq!(out.generation, None);
        assert_eq!(
            session_model_handle::get_session_model_snapshot(&key),
            session_model_handle::SessionModelSnapshot {
                pref: Some(old),
                generation: u64::MAX
            }
        );
    }
}
