use super::*;
use crate::context::budget::preflight::PreflightStage;
use crate::context::budget::pressure::estimate_tokens_smart;
use crate::context::budget::ContextPressure;
use crate::extension::capability::{ContextGrant, ContextGrantApproval};
use crate::extension::registry::{ContextRegistration, PluginRegistry};
use crate::extension::{PluginKind, PluginOrigin, PluginRecord};
use crate::providers::message::{ContentBlock, UnifiedMessage};
use async_trait::async_trait;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

const SESSION: &str = "session-a";

pub(super) fn caller() -> AuthenticatedCaller {
    AuthenticatedCaller::from_host_boundary(SESSION).unwrap()
}

pub(crate) fn descriptor(
    id: &str,
    phase: ContextPhase,
    mode: ContextCapabilityMode,
) -> ContextCapabilityDescriptor {
    ContextCapabilityDescriptor {
        id: id.into(),
        api_version: CONTEXT_CAPABILITY_API_VERSION.into(),
        implementation_version: "1.0.0".into(),
        phases: vec![phase],
        mode,
        scope: ContextScope {
            namespace: ContextNamespace::Session,
            handles: vec![],
        },
        input_budget: ContextBudget::new(10_000, 100_000),
        output_budget: ContextBudget::new(10_000, 100_000),
        persistence: ContextPersistencePolicy::default(),
        permissions: ContextSideEffectPermissions::default(),
        lifecycle: vec![],
        bundle_id: None,
    }
}

pub(super) async fn registry_with(
    registrations: Vec<(&str, ContextCapabilityDescriptor)>,
) -> Arc<RwLock<PluginRegistry>> {
    registry_for(&caller(), registrations)
}

pub(crate) fn registry_for(
    caller: &AuthenticatedCaller,
    registrations: Vec<(&str, ContextCapabilityDescriptor)>,
) -> Arc<RwLock<PluginRegistry>> {
    let mut registry = PluginRegistry::new();
    for (plugin, _) in &registrations {
        registry.register_plugin(PluginRecord::new(
            (*plugin).into(),
            (*plugin).into(),
            PluginKind::Wasm,
            PluginOrigin::Config,
        ));
    }
    let now = unix_seconds();
    for (plugin, descriptor) in registrations {
        let grant = ContextGrant::host_issue(
            &descriptor,
            plugin,
            caller,
            ContextGrantApproval {
                expires_at: now + 300,
                audit_reason: "runtime test approval".into(),
                ..Default::default()
            },
            now,
        )
        .unwrap();
        registry
            .register_context(
                ContextRegistration::new(descriptor, grant, Some(plugin.into())),
                now,
            )
            .unwrap();
    }
    Arc::new(RwLock::new(registry))
}

pub(super) fn pressure() -> ContextPressure {
    ContextPressure {
        used_tokens: 1_000,
        budget_tokens: 1_000,
        ratio: 1.0,
        overhead_tokens: 0,
        available_for_messages: 1_000,
    }
}

#[test]
fn external_preflight_rejects_growth_even_when_flush_waives_savings() {
    let pipeline = crate::context::budget::preflight::PreflightPipeline::new(Vec::new())
        .with_cache_stability(1, 0.0, 1.0);
    let original = vec![UnifiedMessage::user("short")];
    let grown = vec![UnifiedMessage::user("unbounded growth ".repeat(100))];
    assert!(pipeline
        .accept_external_candidate(&original, grown, &pressure())
        .is_none());
}

pub(super) fn output(value: Value) -> ContextTransformResult {
    let bytes = serde_json::to_vec(&value).unwrap();
    let tokens = estimate_tokens_smart(std::str::from_utf8(&bytes).unwrap()) as u64;
    ContextTransformResult {
        input_fingerprint: String::new(),
        output: value,
        output_bytes: bytes.len() as u64,
        output_tokens: tokens,
        strategy: "test".into(),
        continuation: None,
        quality: ContextQuality::Exact,
        degraded: None,
    }
}

fn messages_output(messages: Vec<UnifiedMessage>) -> ContextTransformResult {
    output(serde_json::to_value(messages).unwrap())
}

#[derive(Clone)]
struct Handler {
    transform: Arc<
        dyn Fn(ContextCapabilityRequest) -> Result<ContextTransformResult, String> + Send + Sync,
    >,
}

#[async_trait]
impl ContextHandler for Handler {
    async fn invoke(
        &self,
        request: ContextCapabilityRequest,
    ) -> Result<ContextTransformResult, String> {
        let mut result = (self.transform)(request.clone())?;
        result.input_fingerprint = request.input_fingerprint.unwrap_or_default();
        Ok(result)
    }
}

pub(crate) fn handler(
    transform: impl Fn(ContextCapabilityRequest) -> Result<ContextTransformResult, String>
        + Send
        + Sync
        + 'static,
) -> Arc<dyn ContextHandler> {
    Arc::new(Handler {
        transform: Arc::new(transform),
    })
}

struct NativeStage {
    transform: Arc<dyn Fn(&mut Vec<UnifiedMessage>, usize) + Send + Sync>,
}

#[async_trait]
impl PreflightStage for NativeStage {
    fn name(&self) -> &'static str {
        "task3-native"
    }

    async fn prepare(
        &self,
        messages: &mut Vec<UnifiedMessage>,
        _pressure: &ContextPressure,
        fresh_tail_count: usize,
    ) -> usize {
        (self.transform)(messages, fresh_tail_count);
        1
    }
}

fn native_stage(
    transform: impl Fn(&mut Vec<UnifiedMessage>, usize) + Send + Sync + 'static,
) -> NativeStage {
    NativeStage {
        transform: Arc::new(transform),
    }
}

fn text(message: &UnifiedMessage) -> String {
    message.text_content()
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn native_protocol_messages() -> Vec<UnifiedMessage> {
    vec![
        UnifiedMessage::Assistant {
            content: vec![
                ContentBlock::Thinking {
                    thinking: "core-private-thinking".into(),
                    signature: Some("core-thinking-signature".into()),
                    earlier_turn: false,
                },
                ContentBlock::ToolCall {
                    id: "signed-call".into(),
                    name: "tool".into(),
                    arguments: serde_json::json!({"path": "document"}),
                    thought_signature: Some("core-tool-signature".into()),
                },
            ],
        },
        UnifiedMessage::tool_result_json(
            "signed-call",
            "tool",
            serde_json::json!("large-tool-result".repeat(100)),
            false,
        ),
    ]
}

#[tokio::test]
async fn plugin_pruning_keeps_core_protocol_frames_private_and_replayable() {
    let declaration = descriptor(
        "prune",
        ContextPhase::Preflight,
        ContextCapabilityMode::Replace,
    );
    let registry = registry_with(vec![("plugin-a", declaration)]).await;
    let fabric = ContextFabric::builder(registry)
        .handler(
            "plugin-a:prune",
            handler(|request| {
                let payload = request.snapshot.unwrap().payload;
                assert!(!payload.to_string().contains("core-private-thinking"));
                assert!(!payload.to_string().contains("core-thinking-signature"));
                assert!(!payload.to_string().contains("core-tool-signature"));
                let mut projected: Vec<UnifiedMessage> = serde_json::from_value(payload).unwrap();
                projected[1] = UnifiedMessage::tool_result_json(
                    "signed-call",
                    "tool",
                    serde_json::json!("short"),
                    false,
                );
                Ok(messages_output(projected))
            }),
        )
        .build();
    let mut messages = native_protocol_messages();
    let native_frame = serde_json::to_value(&messages[0]).unwrap();
    let outcome = fabric
        .preflight(&mut messages, &pressure(), 0, &caller(), None)
        .await
        .unwrap();
    assert_eq!(outcome.owner, ContextOwner::Plugin("plugin-a:prune".into()));
    assert_eq!(serde_json::to_value(&messages[0]).unwrap(), native_frame);
    assert_eq!(messages.len(), 2);
    assert_eq!(
        serde_json::to_value(&messages[1]).unwrap(),
        serde_json::to_value(UnifiedMessage::tool_result_json(
            "signed-call",
            "tool",
            serde_json::json!("short"),
            false
        ))
        .unwrap()
    );
}

#[tokio::test]
async fn plugin_cannot_rebind_core_signatures_to_a_changed_tool_call() {
    let declaration = descriptor(
        "prune",
        ContextPhase::Preflight,
        ContextCapabilityMode::Replace,
    );
    let registry = registry_with(vec![("plugin-a", declaration)]).await;
    let native_calls = Arc::new(Mutex::new(0));
    let calls = native_calls.clone();
    let fabric = ContextFabric::builder(registry)
        .native_preflight_stage(native_stage(move |_, _| *calls.lock().unwrap() += 1))
        .handler(
            "plugin-a:prune",
            handler(|request| {
                let mut projected: Vec<UnifiedMessage> =
                    serde_json::from_value(request.snapshot.unwrap().payload).unwrap();
                for block in projected[0].content_blocks_mut() {
                    if let ContentBlock::ToolCall { arguments, .. } = block {
                        *arguments = serde_json::json!({"path": "forged"});
                    }
                }
                projected[1] = UnifiedMessage::tool_result_json(
                    "signed-call",
                    "tool",
                    serde_json::json!("short"),
                    false,
                );
                Ok(messages_output(projected))
            }),
        )
        .build();
    let mut messages = native_protocol_messages();
    let original = serde_json::to_value(&messages).unwrap();
    let outcome = fabric
        .preflight(&mut messages, &pressure(), 0, &caller(), None)
        .await
        .unwrap();
    assert!(matches!(
        outcome.owner,
        ContextOwner::BuiltinFallback { .. }
    ));
    assert_eq!(*native_calls.lock().unwrap(), 1);
    assert_eq!(serde_json::to_value(&messages).unwrap(), original);
}

#[tokio::test]
async fn runtime_uses_descriptor_id_and_live_second_based_grant() {
    let descriptor = descriptor(
        "compact",
        ContextPhase::Preflight,
        ContextCapabilityMode::Replace,
    );
    let seen_id = Arc::new(Mutex::new(None));
    let seen_id_for_handler = Arc::clone(&seen_id);
    let registry = registry_with(vec![("plugin-a", descriptor)]).await;
    let fabric = ContextFabric::builder(Arc::clone(&registry))
        .handler(
            "plugin-a:compact",
            handler(move |request| {
                *seen_id_for_handler.lock().unwrap() = Some(request.capability_id.clone());
                Ok(messages_output(
                    request
                        .snapshot
                        .unwrap()
                        .payload
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| serde_json::from_value(v.clone()).unwrap())
                        .collect(),
                ))
            }),
        )
        .build();

    let mut messages = vec![UnifiedMessage::user("keep me")];
    let outcome = fabric
        .preflight(&mut messages, &pressure(), 0, &caller(), None)
        .await
        .unwrap();

    assert_eq!(
        outcome.owner,
        ContextOwner::Plugin("plugin-a:compact".into())
    );
    assert_eq!(seen_id.lock().unwrap().as_deref(), Some("compact"));
}

#[tokio::test]
async fn ingress_drops_thinking_and_tool_signatures_before_plugin_receives_snapshot() {
    let descriptor = descriptor(
        "preflight",
        ContextPhase::Preflight,
        ContextCapabilityMode::Replace,
    );
    let payload_seen = Arc::new(Mutex::new(None));
    let payload_for_handler = Arc::clone(&payload_seen);
    let registry = registry_with(vec![("plugin-a", descriptor)]).await;
    let fabric = ContextFabric::builder(registry)
        .handler(
            "plugin-a:preflight",
            handler(move |request| {
                *payload_for_handler.lock().unwrap() = Some(request.snapshot.unwrap().payload);
                Ok(messages_output(vec![UnifiedMessage::user("ok")]))
            }),
        )
        .build();

    let mut messages = vec![
        UnifiedMessage::Assistant {
            content: vec![
                ContentBlock::Thinking {
                    thinking: "private-thinking".into(),
                    signature: Some("thinking-signature".into()),
                    earlier_turn: false,
                },
                ContentBlock::ToolCall {
                    id: "call-1".into(),
                    name: "tool".into(),
                    arguments: serde_json::json!({}),
                    thought_signature: Some("tool-signature".into()),
                },
            ],
        },
        UnifiedMessage::tool_result_json("call-1", "tool", serde_json::json!("result"), false),
    ];
    fabric
        .preflight(&mut messages, &pressure(), 0, &caller(), None)
        .await
        .unwrap();

    let encoded = serde_json::to_string(&payload_seen.lock().unwrap().clone().unwrap()).unwrap();
    assert!(!encoded.contains("private-thinking"));
    assert!(!encoded.contains("thinking-signature"));
    assert!(!encoded.contains("tool-signature"));
}

#[tokio::test]
async fn successful_replace_is_followed_by_compose_and_skips_native() {
    let native_calls = Arc::new(Mutex::new(0usize));
    let native_calls_for_stage = Arc::clone(&native_calls);
    let replace = descriptor(
        "replace",
        ContextPhase::Preflight,
        ContextCapabilityMode::Replace,
    );
    let compose = descriptor(
        "compose",
        ContextPhase::Preflight,
        ContextCapabilityMode::Compose,
    );
    let registry = registry_with(vec![("plugin-a", replace), ("plugin-b", compose)]).await;
    let fabric = ContextFabric::builder(registry)
        .native_preflight_stage(native_stage(move |messages, _| {
            *native_calls_for_stage.lock().unwrap() += 1;
            *messages = vec![UnifiedMessage::user("native")];
        }))
        .handler(
            "plugin-a:replace",
            handler(|_| {
                Ok(messages_output(vec![UnifiedMessage::user(
                    "replace ".repeat(100),
                )]))
            }),
        )
        .handler(
            "plugin-b:compose",
            handler(|request| {
                let mut messages: Vec<UnifiedMessage> =
                    serde_json::from_value(request.snapshot.unwrap().payload).unwrap();
                assert!(messages[0].text_content().starts_with("replace"));
                messages[0] = UnifiedMessage::user("replace");
                messages.push(UnifiedMessage::user("compose"));
                Ok(messages_output(messages))
            }),
        )
        .build();

    let mut messages = vec![UnifiedMessage::user("original ".repeat(1000))];
    let outcome = fabric
        .preflight(&mut messages, &pressure(), 0, &caller(), None)
        .await
        .unwrap();

    assert_eq!(*native_calls.lock().unwrap(), 0);
    assert_eq!(
        outcome.owner,
        ContextOwner::Plugin("plugin-b:compose".into())
    );
    assert_eq!(
        messages.iter().map(text).collect::<Vec<_>>(),
        ["replace", "compose"]
    );
}

#[tokio::test]
async fn replace_failure_preserves_native_fallback_and_tail() {
    let native_calls = Arc::new(Mutex::new(0usize));
    let native_calls_for_stage = Arc::clone(&native_calls);
    let replace = descriptor(
        "replace",
        ContextPhase::Preflight,
        ContextCapabilityMode::Replace,
    );
    let registry = registry_with(vec![("plugin-a", replace)]).await;
    let fabric = ContextFabric::builder(registry)
        .native_preflight_stage(native_stage(move |messages, fresh_tail| {
            *native_calls_for_stage.lock().unwrap() += 1;
            let cut = messages.len().saturating_sub(fresh_tail);
            for message in messages.iter_mut().take(cut) {
                *message = UnifiedMessage::user("native");
            }
        }))
        .handler("plugin-a:replace", handler(|_| Err("plugin failed".into())))
        .build();

    let mut messages = vec![UnifiedMessage::user("old"), UnifiedMessage::user("fresh")];
    let outcome = fabric
        .preflight(&mut messages, &pressure(), 1, &caller(), None)
        .await
        .unwrap();

    assert_eq!(*native_calls.lock().unwrap(), 1);
    assert_eq!(
        outcome.owner,
        ContextOwner::BuiltinFallback {
            plugin: "plugin-a:replace".into(),
            reason: DegradedReason::Unavailable
        }
    );
    assert_eq!(
        messages.iter().map(text).collect::<Vec<_>>(),
        ["native", "fresh"]
    );
}

#[tokio::test]
async fn cancellation_leaves_messages_unmodified() {
    let replace = descriptor(
        "replace",
        ContextPhase::Preflight,
        ContextCapabilityMode::Replace,
    );
    let registry = registry_with(vec![("plugin-a", replace)]).await;
    let fabric = ContextFabric::builder(registry)
        .timeout(Duration::from_secs(5))
        .handler(
            "plugin-a:replace",
            Arc::new(BlockingHandler {
                entered: Arc::new(tokio::sync::Notify::new()),
            }),
        )
        .build();
    let mut messages = vec![UnifiedMessage::user("original")];
    let before = messages.clone();
    let cancel = CancellationToken::new();
    cancel.cancel();

    let result = fabric
        .preflight(&mut messages, &pressure(), 0, &caller(), Some(&cancel))
        .await;

    assert!(matches!(result, Err(ContextFabricError::Cancelled)));
    assert_eq!(
        serde_json::to_value(&messages).unwrap(),
        serde_json::to_value(&before).unwrap()
    );
}

struct BlockingHandler {
    entered: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl ContextHandler for BlockingHandler {
    async fn invoke(
        &self,
        _request: ContextCapabilityRequest,
    ) -> Result<ContextTransformResult, String> {
        self.entered.notify_one();
        std::future::pending::<()>().await;
        unreachable!()
    }
}

struct CountedSummaryProvider {
    calls: Arc<std::sync::atomic::AtomicUsize>,
    delay: Duration,
}

impl crate::providers::AiProvider for CountedSummaryProvider {
    fn name(&self) -> &str {
        "counted-summary"
    }
    fn color(&self) -> &str {
        "#000000"
    }
    fn process(
        &self,
        _payload: crate::providers::adapter::RequestPayload<'_>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(self.delay).await;
            Ok(crate::providers::adapter::ProviderResponse::text_only(
                "Summary of the older exchanges.".into(),
            ))
        })
    }
}

fn summary_compactor(
    calls: Arc<std::sync::atomic::AtomicUsize>,
    delay: Duration,
) -> Arc<crate::context::compact::compactor::ContextCompactor> {
    Arc::new(crate::context::compact::compactor::ContextCompactor::new(
        Arc::new(CountedSummaryProvider { calls, delay }),
        crate::context::compact::compactor::CompactorConfig {
            fresh_tail: 2,
            ..Default::default()
        },
    ))
}

fn history() -> Vec<UnifiedMessage> {
    (0..12)
        .map(|i| {
            let body = format!("exchange {i}: {}", "information ".repeat(60));
            if i % 2 == 0 {
                UnifiedMessage::user(body)
            } else {
                UnifiedMessage::assistant(body)
            }
        })
        .collect()
}

#[tokio::test]
async fn compaction_replace_then_compose_skips_native_and_preserves_configured_and_transient_tail()
{
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let registry = registry_with(vec![
        (
            "plugin-a",
            descriptor(
                "replace",
                ContextPhase::Compaction,
                ContextCapabilityMode::Replace,
            ),
        ),
        (
            "plugin-b",
            descriptor(
                "compose",
                ContextPhase::Compaction,
                ContextCapabilityMode::Compose,
            ),
        ),
    ])
    .await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let replacement_seen = Arc::clone(&seen);
    let compose_seen = Arc::clone(&seen);
    let fabric = ContextFabric::builder(registry)
        .compactor(summary_compactor(Arc::clone(&calls), Duration::ZERO))
        .handler(
            "plugin-a:replace",
            handler(move |_| {
                replacement_seen.lock().unwrap().push("replace");
                Ok(messages_output(vec![UnifiedMessage::user(
                    "replacement summary",
                )]))
            }),
        )
        .handler(
            "plugin-b:compose",
            handler(move |_| {
                compose_seen.lock().unwrap().push("compose");
                Ok(messages_output(vec![UnifiedMessage::user(
                    "composed summary",
                )]))
            }),
        )
        .build();
    let mut messages = history();
    let protected = serde_json::to_value(&messages[8..]).unwrap();
    let outcome = fabric
        .compact(&mut messages, 0, 2, Some(SESSION), &caller(), None)
        .await
        .unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(*seen.lock().unwrap(), ["replace", "compose"]);
    assert_eq!(
        serde_json::to_value(&messages[messages.len() - 4..]).unwrap(),
        protected
    );
    assert_eq!(
        outcome.owner,
        ContextOwner::Plugin("plugin-b:compose".into())
    );
    assert!(matches!(
        outcome.result.strategy_used,
        crate::context::compact::compactor::CompactStrategy::Plugin { .. }
    ));
}

#[tokio::test]
async fn view_policy_matrix_a_plugin_timeout_does_not_time_out_the_native_summary_fallback() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let registry = registry_with(vec![(
        "plugin-a",
        descriptor(
            "replace",
            ContextPhase::Compaction,
            ContextCapabilityMode::Replace,
        ),
    )])
    .await;
    let fabric = ContextFabric::builder(registry)
        .compactor(summary_compactor(
            Arc::clone(&calls),
            Duration::from_millis(20),
        ))
        .timeout(Duration::from_millis(1))
        .handler(
            "plugin-a:replace",
            Arc::new(BlockingHandler {
                entered: Arc::new(tokio::sync::Notify::new()),
            }),
        )
        .build();
    let mut messages = history();
    let protected = serde_json::to_value(&messages[10..]).unwrap();
    let outcome = fabric
        .compact(&mut messages, 0, 0, Some(SESSION), &caller(), None)
        .await
        .unwrap();
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        serde_json::to_value(&messages[messages.len() - 2..]).unwrap(),
        protected
    );
    assert!(matches!(
        outcome.owner,
        ContextOwner::BuiltinFallback { .. }
    ));
    assert!(!matches!(
        outcome.result.strategy_used,
        crate::context::compact::compactor::CompactStrategy::Plugin { .. }
    ));
}

#[tokio::test]
async fn view_policy_matrix_midflight_cancellation_rolls_back_the_plugin_and_does_not_call_native()
{
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let registry = registry_with(vec![(
        "plugin-a",
        descriptor(
            "replace",
            ContextPhase::Compaction,
            ContextCapabilityMode::Replace,
        ),
    )])
    .await;
    let fabric = ContextFabric::builder(registry)
        .compactor(summary_compactor(Arc::clone(&calls), Duration::ZERO))
        .handler(
            "plugin-a:replace",
            Arc::new(BlockingHandler {
                entered: Arc::clone(&entered),
            }),
        )
        .build();
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let mut messages = history();
    let before = serde_json::to_value(&messages).unwrap();
    let stopper = async move {
        entered.notified().await;
        trigger.cancel();
    };
    let authenticated = caller();
    let (_, result) = tokio::join!(
        stopper,
        fabric.compact(
            &mut messages,
            0,
            0,
            Some(SESSION),
            &authenticated,
            Some(&cancel)
        )
    );
    assert!(matches!(result, Err(ContextFabricError::Cancelled)));
    assert_eq!(serde_json::to_value(&messages).unwrap(), before);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

pub(crate) fn policy_store(
    connection: rusqlite::Connection,
) -> Arc<crate::session::store::SqliteEventStore> {
    crate::session::store::migrate_add_session_events(&connection).unwrap();
    Arc::new(crate::session::store::SqliteEventStore::new(connection))
}

#[tokio::test]
async fn view_policy_matrix_restart_retirement_isolation_and_read_error() {
    use crate::session::SessionEventStore;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.sqlite");
    let id = crate::session::SessionId::ephemeral("policy");
    let who = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
    let store = policy_store(rusqlite::Connection::open(&path).unwrap());
    store
        .set_context_mode(&who, ContextMode::Off)
        .await
        .unwrap();
    drop(store);
    let store = policy_store(rusqlite::Connection::open(&path).unwrap());
    let fabric = ContextFabric::builder(registry_with(vec![]).await)
        .policy_store(store.clone())
        .build();
    let off = fabric.policy_for(&who).await.unwrap();
    assert_eq!(off.mode, ContextMode::Off);
    assert_eq!(
        fabric.policy_for(&caller()).await.unwrap().mode,
        ContextMode::BuiltinAllowed
    );
    store.retire_record(&id, 1).await.unwrap();
    store.retire_from(&id, 2).await.unwrap();
    assert_eq!(fabric.policy_for(&who).await.unwrap(), off);
    store.retire_from(&id, 1).await.unwrap();
    let reset = fabric.policy_for(&who).await.unwrap();
    assert_eq!(reset.mode, ContextMode::BuiltinAllowed);
    assert_ne!(off.session_epoch, reset.session_epoch);
    assert!(fabric.revalidate_policy(&who, &off).await.is_err());
    assert_ne!(
        reset.cache_key("branch-a", "source", "builtin:v1"),
        reset.cache_key("branch-b", "source", "builtin:v1")
    );
    assert_ne!(
        reset.cache_key("branch-a", "source", "builtin:v1"),
        reset.cache_key("branch-a", "edited", "builtin:v1")
    );
    assert_ne!(
        reset.cache_key("branch-a", "source", "builtin:v1"),
        reset.cache_key("branch-a", "source", "builtin:v2")
    );
    store
        .set_context_mode(&who, ContextMode::Off)
        .await
        .unwrap();
    store
        .set_context_mode(&who, ContextMode::BuiltinAllowed)
        .await
        .unwrap();
    assert!(fabric.revalidate_policy(&who, &reset).await.is_err());
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("DROP TABLE session_context_policy", [])
        .unwrap();
    assert!(fabric.policy_for(&who).await.is_err());
}

#[tokio::test]
async fn view_policy_matrix() {
    use crate::session::SessionEventStore;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    for phase in [
        ContextPhase::Admission,
        ContextPhase::Preflight,
        ContextPhase::Compaction,
    ] {
        let store = policy_store(rusqlite::Connection::open_in_memory().unwrap());
        let registry = registry_with(vec![(
            "p",
            descriptor("replace", phase, ContextCapabilityMode::Replace),
        )])
        .await;
        let external = Arc::new(AtomicUsize::new(0));
        let native = Arc::new(AtomicUsize::new(0));
        let seen = external.clone();
        let ran = native.clone();
        let fabric = ContextFabric::builder(registry.clone())
            .policy_store(store.clone())
            .native_preflight_stage(native_stage(move |_, _| {
                ran.fetch_add(1, SeqCst);
            }))
            .compactor(summary_compactor(native.clone(), Duration::ZERO))
            .handler(
                "p:replace",
                handler(move |_| {
                    seen.fetch_add(1, SeqCst);
                    Ok(if phase == ContextPhase::Admission {
                        output(Value::String("short".into()))
                    } else {
                        messages_output(vec![UnifiedMessage::user("short")])
                    })
                }),
            )
            .build();
        let raw = serde_json::to_value(history()).unwrap();
        for (mode, granted) in [
            (ContextMode::Off, true),
            (ContextMode::BuiltinAllowed, true),
            (ContextMode::PluginOnly, true),
            (ContextMode::PluginOnly, false),
        ] {
            store.set_context_mode(&caller(), mode).await.unwrap();
            if !granted {
                registry.write().await.revoke_context_grants("p", SESSION);
            }
            let should_replace = mode != ContextMode::Off && granted;
            let mut messages = history();
            let owner = match phase {
                ContextPhase::Admission => {
                    let mut value = Value::String("large output ".repeat(500));
                    let original = value.clone();
                    let outcome = crate::tool_output::ingress::NATIVE_INGRESS_CALLS
                        .scope(
                            native.clone(),
                            fabric.admit_tool_output_with_context(
                                "p:replace",
                                "bash",
                                "call",
                                &mut value,
                                Some(12),
                                None,
                                crate::tools::result_processing::RecoveryTools {
                                    ctx_search: false,
                                    file_read: false,
                                },
                                &caller(),
                                None,
                            ),
                        )
                        .await
                        .unwrap();
                    if !should_replace {
                        assert_eq!(outcome.result.text, original.as_str().unwrap());
                    }
                    outcome.owner
                }
                ContextPhase::Preflight => {
                    fabric
                        .preflight(&mut messages, &pressure(), 0, &caller(), None)
                        .await
                        .unwrap()
                        .owner
                }
                ContextPhase::Compaction => {
                    fabric
                        .compact(&mut messages, 0, 0, Some(SESSION), &caller(), None)
                        .await
                        .unwrap()
                        .owner
                }
                _ => unreachable!(),
            };
            let calls = (external.swap(0, SeqCst), native.swap(0, SeqCst));
            if should_replace {
                let replacement_calls = calls;
                assert_eq!(replacement_calls, (1, 0));
                assert_eq!(owner, ContextOwner::Plugin("p:replace".into()));
            } else {
                let off_calls = calls;
                assert_eq!(off_calls, (0, 0));
                assert_eq!(owner, ContextOwner::Raw);
                let no_provider_view = serde_json::to_value(messages).unwrap();
                assert_eq!(no_provider_view, raw);
            }
        }
    }
}

#[tokio::test]
async fn view_policy_matrix_late_summary_after_revoke_and_same_name_remount() {
    let make = || {
        descriptor(
            "replace",
            ContextPhase::Compaction,
            ContextCapabilityMode::Replace,
        )
    };
    let registry = registry_with(vec![("p", make())]).await;
    let live = registry.clone();
    let fabric = ContextFabric::builder(registry)
        .handler(
            "p:replace",
            handler(move |_| {
                let mut old = live.try_write().unwrap();
                assert_eq!(old.revoke_context_grants("p", SESSION), 1);
                old.unregister_plugin("p");
                let remounted = registry_for(&caller(), vec![("p", make())]);
                *old = Arc::try_unwrap(remounted).ok().unwrap().into_inner();
                Ok(output(Value::String("stale".into())))
            }),
        )
        .build();
    let before = fabric.policy_for(&caller()).await.unwrap();
    let summary = fabric
        .summarize_slice(&history(), None, None, None, &caller(), None)
        .await;
    let late_result_applied = summary.is_ok();
    assert!(!late_result_applied);
    assert!(fabric.revalidate_policy(&caller(), &before).await.is_err());
    assert!(fabric
        .revalidate_policy(
            &AuthenticatedCaller::from_host_boundary("other").unwrap(),
            &before
        )
        .await
        .is_err());
}

#[tokio::test]
async fn view_policy_matrix_failed_builtin_never_publishes_a_truncation() {
    use crate::context::compact::compactor::{CompactStrategy, CompactorConfig, ContextCompactor};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let calls = Arc::new(AtomicUsize::new(0));
    let compactor = Arc::new(ContextCompactor::new(
        Arc::new(CountedSummaryProvider {
            calls: calls.clone(),
            delay: Duration::from_secs(60),
        }),
        CompactorConfig {
            timeout: Duration::from_millis(10),
            fallback_to_truncation: true,
            ..Default::default()
        },
    ));
    let fabric = ContextFabric::builder(registry_with(vec![]).await)
        .policy_store(policy_store(
            rusqlite::Connection::open_in_memory().unwrap(),
        ))
        .compactor(compactor.clone())
        .build();
    let mut messages = history();
    let raw = serde_json::to_value(&messages).unwrap();
    let result = fabric
        .compact(&mut messages, 0, 0, Some(SESSION), &caller(), None)
        .await
        .unwrap();
    assert_eq!(result.owner, ContextOwner::Raw);
    assert!(matches!(
        result.result.strategy_used,
        CompactStrategy::Skipped { .. }
    ));
    assert_eq!(serde_json::to_value(&messages).unwrap(), raw);
    assert!(matches!(
        fabric
            .summarize_slice(&messages, None, None, Some(&compactor), &caller(), None)
            .await,
        Err(ContextFabricError::NoSummary)
    ));
    assert_eq!(calls.load(SeqCst), 2);
}

#[tokio::test]
async fn view_policy_matrix_scoped_admission_without_grant_and_after_unload() {
    use crate::session::SessionEventStore;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let registry = registry_with(vec![(
        "p",
        descriptor(
            "admit",
            ContextPhase::Admission,
            ContextCapabilityMode::Replace,
        ),
    )])
    .await;
    let store = policy_store(rusqlite::Connection::open_in_memory().unwrap());
    let fabric = Arc::new(
        ContextFabric::builder(registry.clone())
            .policy_store(store.clone())
            .handler("p:admit", handler(|_| panic!("unauthorized payload")))
            .build(),
    );
    let before = fabric.policy_for(&caller()).await.unwrap();
    registry.write().await.unregister_plugin("p");
    assert!(fabric.pin_authorization(&caller(), &before).await.is_err());
    let calls = Arc::new(AtomicUsize::new(0));
    for mode in [
        ContextMode::Off,
        ContextMode::PluginOnly,
        ContextMode::BuiltinAllowed,
    ] {
        store.set_context_mode(&caller(), mode).await.unwrap();
        let mut value = Value::String("原文".repeat(1024));
        let recovery = crate::tools::result_processing::RecoveryTools {
            ctx_search: false,
            file_read: false,
        };
        let outcome = crate::tool_output::ingress::NATIVE_INGRESS_CALLS
            .scope(
                calls.clone(),
                tool_admission::with_tool_admission(
                    Some(fabric.clone()),
                    SESSION.into(),
                    CancellationToken::new(),
                    tool_admission::admit_scoped_tool_output(
                        "bash", "call", &mut value, None, None, recovery, &mut None,
                    ),
                ),
            )
            .await
            .unwrap();
        if mode == ContextMode::BuiltinAllowed {
            assert!(outcome.is_none());
            let fallback = crate::tool_output::ingress::NATIVE_INGRESS_CALLS
                .scope(
                    calls.clone(),
                    fabric.admit_tool_output_with_context(
                        "p:admit",
                        "bash",
                        "call",
                        &mut value,
                        Some(20),
                        None,
                        recovery,
                        &caller(),
                        None,
                    ),
                )
                .await
                .unwrap();
            assert_eq!(fallback.owner, ContextOwner::Builtin);
            assert_eq!(calls.load(SeqCst), 1);
        } else {
            let (outcome, original) = outcome.unwrap();
            assert_eq!(outcome.owner, ContextOwner::Raw);
            assert_eq!(outcome.result.text, original);
            assert_eq!(calls.load(SeqCst), 0);
        }
    }
}

#[tokio::test]
async fn view_policy_matrix_cancel_during_compose_policy_read_skips_cleaner() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    for (mode, replace_failed) in [
        (ContextCapabilityMode::Compose, false),
        (ContextCapabilityMode::Interceptor, true),
    ] {
        let store = policy_store(rusqlite::Connection::open_in_memory().unwrap());
        let mut registrations = vec![("p", descriptor("compose", ContextPhase::Admission, mode))];
        if replace_failed {
            registrations.push((
                "r",
                descriptor(
                    "replace",
                    ContextPhase::Admission,
                    ContextCapabilityMode::Replace,
                ),
            ));
        }
        let fabric = ContextFabric::builder(registry_with(registrations).await)
            .policy_store(store.clone())
            .handler("p:compose", handler(|_| panic!("cancelled guest")))
            .build();
        let cancel = CancellationToken::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut value = Value::String("untouched".into());
        let who = caller();
        // A missing replacement handler consumes one additional policy check.
        let pause = store.pause_context_read(if replace_failed { 3 } else { 2 });
        let outcome = {
            let run = fabric.admit_tool_output_with_context(
                if replace_failed {
                    "r:replace"
                } else {
                    "p:compose"
                },
                "bash",
                "call",
                &mut value,
                Some(4),
                None,
                crate::tools::result_processing::RecoveryTools {
                    ctx_search: false,
                    file_read: false,
                },
                &who,
                Some(&cancel),
            );
            let run = crate::tool_output::ingress::NATIVE_INGRESS_CALLS.scope(calls.clone(), run);
            tokio::pin!(run);
            tokio::select! {
                _=&mut run => panic!("admission skipped policy revalidation"),
                ()=pause.0.notified()=>(),
            }
            cancel.cancel();
            pause.1.notify_one();
            run.await
        };
        assert!(matches!(outcome, Err(ContextFabricError::Cancelled)));
        assert_eq!(calls.load(SeqCst), 0);
        assert_eq!(value, "untouched");
    }
}
