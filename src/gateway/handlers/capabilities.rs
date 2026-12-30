//! Capability discovery over the gateway JSON-RPC face.

use super::{
    parse_params, JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS,
    SERVICE_UNAVAILABLE,
};
use crate::capability::descriptor::{CapabilityDescriptor, CapabilityFacet};
use crate::capability::facade::{Cursor, Scope};
use crate::capability::special::CapturedSpecialEntry;
use crate::gateway::protocol::PERMISSION_DENIED;
use aleph_protocol::capability::{
    CapabilityDescribeParams, CapabilityDescription, PtyInvokeParams,
};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

/// Describe mounted capability records and their canonical schemas.
pub async fn handle(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: CapabilityDescribeParams = match parse_params(&request) {
        Ok(params) => params,
        Err(error) => return error,
    };
    let namespace = params.namespace.filter(|value| !value.trim().is_empty());
    let scope = Scope {
        namespace,
        ..Scope::default()
    };
    let Some(host) = crate::capability::projection_host::projection_host() else {
        return JsonRpcResponse::error(
            request.id,
            SERVICE_UNAVAILABLE,
            "capability projection host is not mounted",
        );
    };
    describe_mounted(request.id, scope, host).await
}

#[cfg(test)]
#[tokio::test]
async fn thinking_resource_contract_mounted_for_members_and_operators() {
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::gateway::caller_identity::with_caller_identity;
    let host = ProjectionHost::mount(
        Default::default(),
        std::sync::Arc::new(OwnershipTree::new()),
    );
    host.mount_gateway_resources().unwrap();
    for role in ["member", "operator"] {
        let scope = Scope {
            namespace: Some("aleph/chat".into()),
            ..Scope::default()
        };
        let reply = with_caller_identity(
            Some(role.into()),
            Some("alice".into()),
            false,
            None,
            describe_mounted(None, scope, &host),
        )
        .await;
        let data = reply.result.unwrap();
        assert!(data.to_string().contains("thinking.get"), "{role}: {data}");
        assert!(data.to_string().contains("thinking.set"));
    }
}

async fn describe_mounted(
    id: Option<serde_json::Value>,
    scope: Scope,
    host: &crate::capability::projection_host::ProjectionHost,
) -> JsonRpcResponse {
    let facade = host.facade();
    let (cursor, entries) = facade.describe_special(&scope);
    let mut descriptions = special_descriptions(entries);
    for (descriptor, schema) in facade.describe_collaboration(&scope) {
        let event_source = descriptor.facets.contains(CapabilityFacet::EventSource);
        let subscription = descriptor.facets.contains(CapabilityFacet::Subscription);
        let mut descriptor = wire_descriptor(descriptor);
        descriptor["facets"]["event_source"] = json!(event_source);
        descriptor["facets"]["subscription"] = json!(subscription);
        descriptions.push(CapabilityDescription { descriptor, schema });
    }
    if let Some((descriptor, status)) = facade.describe_voice_provider(&scope) {
        let mut descriptor = wire_descriptor(descriptor);
        descriptor["provider_status"] = json!(status);
        descriptions.push(CapabilityDescription {
            descriptor,
            schema: json!(schemars::schema_for!(
                crate::gateway::voice::provider::VoiceProviderStatus
            )),
        });
    }
    use crate::capability::owned_resource::ResourceAudience;
    let audience = if crate::gateway::caller_identity::caller_is_member() {
        ResourceAudience::Member
    } else {
        ResourceAudience::Operator
    };
    if audience == ResourceAudience::Operator {
        if let Some((descriptor, status)) = facade.describe_graph_recompute(&scope) {
            let mut descriptor = wire_descriptor(descriptor);
            descriptor["provider_status"] = json!(status);
            descriptions.push(CapabilityDescription {
                descriptor,
                schema: crate::memory::runtime::graph_recompute_status_schema(),
            });
        }
        if let Some((descriptor, status)) = facade.describe_browser_provider(&scope) {
            let mut descriptor = wire_descriptor(descriptor);
            descriptor["provider_status"] = json!(status);
            descriptions.push(CapabilityDescription {
                descriptor,
                schema: json!(schemars::schema_for!(
                    crate::gateway::browser_provider::BrowserProviderSnapshot
                )),
            });
        }
    }
    let Ok(resources) = host
        .describe_owned_consistent(
            &scope,
            audience,
            crate::gateway::channel_registry::publication_deadline(),
        )
        .await
    else {
        return JsonRpcResponse::error(id, SERVICE_UNAVAILABLE, "Channel publication unavailable");
    };
    descriptions.extend(resources.into_iter().map(|row| {
        let mut descriptor = wire_descriptor(row.descriptor);
        if let crate::capability::owned_resource::ResourceSource::Status(status) = row.source {
            descriptor["provider_status"] = (*status).clone();
        } else if let Some(instance) = row.status {
            descriptor["provider_status"] = json!({
                "channel_id": instance.id.0,
                "platform": instance.platform.as_str(),
                "state": instance.state.as_str(),
            });
        }
        CapabilityDescription {
            descriptor,
            schema: (*row.contract.schema).clone(),
        }
    }));
    let mut response = encode_descriptions(id, cursor, descriptions);
    if audience == ResourceAudience::Operator
        && scope
            .namespace
            .as_deref()
            .is_none_or(|namespace| namespace == crate::capability::backend::TOOL_NAMESPACE)
    {
        let status = crate::config::live_apply::computer_use_runtime_projection();
        if let Some(result) = response.result.as_mut().filter(|_| !status.is_null()) {
            result["computer_use_provider"] = status;
        }
    }
    response
}

fn special_descriptions(
    entries: Vec<(CapabilityDescriptor, CapturedSpecialEntry)>,
) -> Vec<CapabilityDescription> {
    entries
        .into_iter()
        .map(|(descriptor, capture)| CapabilityDescription {
            descriptor: wire_descriptor(descriptor),
            schema: capture.schema().clone(),
        })
        .collect()
}

macro_rules! owned_object {
    ($($key:literal => $value:expr),+ $(,)?) => {{
        let mut map = serde_json::Map::new();
        $(map.insert($key.into(), ($value).into());)+
        Value::Object(map)
    }};
}

fn encode_descriptions(
    id: Option<Value>,
    cursor: Cursor,
    descriptions: Vec<CapabilityDescription>,
) -> JsonRpcResponse {
    let capabilities: Vec<Value> = descriptions
        .into_iter()
        .map(|CapabilityDescription { descriptor, schema }| {
            owned_object! { "descriptor" => descriptor, "schema" => schema }
        })
        .collect();
    JsonRpcResponse::success(
        id,
        owned_object! { "capabilities" => capabilities, "cursor" => cursor.0 },
    )
}

fn fingerprint_hex(bytes: &[u8; 32]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(2 * bytes.len());
    for &byte in bytes {
        result.push(DIGITS[usize::from(byte >> 4)] as char);
        result.push(DIGITS[usize::from(byte & 15)] as char);
    }
    result
}

fn wire_descriptor(descriptor: CapabilityDescriptor) -> Value {
    let id = [descriptor.id.namespace.as_str(), "/", &descriptor.id.name].concat();
    owned_object! {
        "id" => id,
        "namespace" => descriptor.id.namespace,
        "kind" => format!("{:?}", descriptor.kind),
        "revision" => descriptor.revision.0,
        "schema" => owned_object! {
            "version" => descriptor.schema.version,
            "fingerprint" => fingerprint_hex(&descriptor.schema.fingerprint),
        },
        "lifetime" => format!("{:?}", descriptor.lifetime),
        "facets" => owned_object! {
            "callable" => descriptor.facets.contains(CapabilityFacet::Callable),
            "external_effect" => descriptor.facets.contains(CapabilityFacet::ExternalEffect),
            "provider_lifecycle" => descriptor.facets.contains(CapabilityFacet::ProviderLifecycle),
        },
    }
}

#[cfg(test)]
mod resource_probe;

#[cfg(test)]
mod discovery_tests {
    use super::*;
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::gateway::{channel::ChannelId, channel_registry::ChannelRegistry};
    use crate::sync_primitives::Arc;

    #[tokio::test]
    async fn graph_recompute_status_is_operator_only() {
        use crate::gateway::caller_identity::CALLER_ROLE;
        use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig};

        let root = tempfile::tempdir().unwrap();
        let ownership = Arc::new(OwnershipTree::new());
        let memory = MemoryRuntime::new(
            MemoryRuntimeConfig {
                metadata_path: root.path().join("metadata.db"),
                note_memory_dir: root.path().join("notes"),
                retrieval_tuning: Default::default(),
            },
            ownership.clone(),
        );
        memory.start().await.unwrap();
        let host =
            ProjectionHost::mount_with_memory(Default::default(), ownership, memory.clone(), false);
        let scope = Scope {
            namespace: Some("aleph/resources".into()),
            ..Scope::default()
        };
        let response = describe_mounted(Some(json!(1)), scope.clone(), &host).await;
        let rows = response.result.unwrap();
        let descriptor = &rows["capabilities"][0]["descriptor"];
        assert_eq!(descriptor["id"], "aleph/resources/memory.graph.recompute");
        assert_eq!(descriptor["provider_status"]["configured_enabled"], true);
        assert_eq!(descriptor["provider_status"]["desired_revision"], "bundled");
        assert!(matches!(
            descriptor["provider_status"]["state"].as_str(),
            Some("idle" | "unavailable")
        ));
        assert_eq!(descriptor["facets"]["callable"], false);
        assert_eq!(rows["capabilities"][0]["schema"]["type"], "object");

        let member = CALLER_ROLE
            .scope(
                Some("member".into()),
                describe_mounted(Some(json!(2)), scope, &host),
            )
            .await;
        assert_eq!(member.result.unwrap()["capabilities"], json!([]));
        let wrong_scope = Scope {
            namespace: Some("test".into()),
            ..Scope::default()
        };
        let filtered = describe_mounted(Some(json!(3)), wrong_scope, &host).await;
        assert_eq!(filtered.result.unwrap()["capabilities"], json!([]));
        memory.stop().await.unwrap();
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn sandbox_capability_reads_are_passive() {
        use crate::builtin_tools::capability_projection_diagnostics::DiagnosticStatusReport;
        use crate::capability::{
            events::InMemoryEventStream, facade::Zahir, policy::PolicyEngine,
            provider::ProviderState,
        };
        use crate::gateway::caller_identity::CALLER_ROLE;
        use crate::memory::runtime::{MemoryRuntime, MemoryRuntimeConfig};
        use crate::sandbox::provider::{capability_id, SandboxProvider};

        let root = tempfile::tempdir().unwrap();
        let ownership = Arc::new(OwnershipTree::new());
        let memory = MemoryRuntime::new(
            MemoryRuntimeConfig {
                metadata_path: root.path().join("metadata.db"),
                note_memory_dir: root.path().join("notes"),
                retrieval_tuning: Default::default(),
            },
            ownership.clone(),
        );
        let sandbox = SandboxProvider::new(Default::default());
        let status_before = sandbox.status();
        assert_eq!(status_before.state, ProviderState::Cold);
        let host = ProjectionHost::mount_with_runtime_and_events(
            Default::default(),
            ownership.clone(),
            memory,
            Default::default(),
            Arc::new(PolicyEngine::with_shared_tree(ownership, Default::default()).unwrap()),
            Arc::new(InMemoryEventStream::new(16).unwrap()),
            true,
            Some(sandbox.clone()),
        );
        assert!(host.wait_until_ready().await);
        let scope = Scope {
            namespace: Some("aleph/resources".into()),
            ..Scope::default()
        };
        let id = capability_id();
        let facade = host.facade();
        assert_eq!(
            facade
                .describe(scope.clone())
                .capabilities
                .iter()
                .filter(|capability| capability.id == id)
                .count(),
            1
        );
        let response = describe_mounted(Some(json!(1)), scope.clone(), &host).await;
        let data = response.result.unwrap();
        let rows: Vec<_> = data["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["descriptor"]["id"] == "aleph/resources/sandbox")
            .collect();
        assert_eq!(rows.len(), 1);
        let status = serde_json::to_value(&status_before).unwrap();
        assert!(status.get("native").is_none());
        use sha2::{Digest, Sha256};
        let schema = crate::sandbox::provider::status_schema();
        let fingerprint: [u8; 32] = Sha256::digest(serde_json::to_vec(schema).unwrap()).into();
        assert_eq!(
            fingerprint_hex(&fingerprint),
            "ccc695ab857d31d77a13d752e0be869d1d3d0dccc62b74390005e3b6c2582f45"
        );
        assert_eq!(rows[0]["schema"], *schema);
        assert_eq!(
            rows[0]["descriptor"],
            json!({
                "id": "aleph/resources/sandbox", "namespace": "aleph/resources",
                "kind": "Resource", "lifetime": "Runtime", "revision": 1,
                "schema": {"version": 1, "fingerprint": fingerprint_hex(&fingerprint)},
                "facets": {"callable": false, "external_effect": false, "provider_lifecycle": true},
                "provider_status": status,
            })
        );
        assert_eq!(data["cursor"], facade.describe_special(&scope).0 .0);
        let member = CALLER_ROLE
            .scope(
                Some("member".into()),
                describe_mounted(Some(json!(2)), scope, &host),
            )
            .await
            .result
            .unwrap();
        let wrong_scope = describe_mounted(
            Some(json!(3)),
            Scope {
                namespace: Some("test".into()),
                ..Scope::default()
            },
            &host,
        )
        .await
        .result
        .unwrap();
        for result in [member, wrong_scope] {
            assert!(result["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| { row["descriptor"]["id"] != "aleph/resources/sandbox" }));
        }
        let diagnostic: DiagnosticStatusReport = host.diagnostic_status().into();
        assert_eq!(
            serde_json::to_value(diagnostic).unwrap()["sandbox_provider"],
            status
        );
        assert_eq!(serde_json::to_value(sandbox.status()).unwrap(), status);
        assert!(sandbox.status().active_revision.is_none());
        sandbox.close().await.unwrap();
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn mounted_channel_discovery_only_advertises_registered_rpc_methods() {
        let ownership = Arc::new(OwnershipTree::new());
        let channels = Arc::new(ChannelRegistry::new().with_webhook_ownership(ownership.clone()));
        let id = ChannelId::new("qa-webhook-cold");
        channels
            .register_webhook(&id, json!({"secret":"fixture-channel-secret"}), false)
            .await
            .unwrap();
        let host = ProjectionHost::mount(Default::default(), ownership);
        host.mount_channels(channels.clone()).await.unwrap();
        let scope = Scope {
            namespace: Some("aleph/gateway".into()),
            ..Scope::default()
        };
        let response = describe_mounted(Some(json!(1)), scope, &host).await;
        let data = response.result.unwrap();
        let instance_scope = Scope {
            namespace: Some(
                crate::gateway::channel_registry::capability::CHANNEL_INSTANCE_NAMESPACE.into(),
            ),
            ..Scope::default()
        };
        let instance = describe_mounted(Some(json!(2)), instance_scope.clone(), &host)
            .await
            .result
            .unwrap();
        let instances = instance["capabilities"].as_array().unwrap();
        assert_eq!(instances.len(), 1);
        let projected = &instances[0]["descriptor"];
        assert_eq!(projected["namespace"], "aleph/gateway/channels");
        assert_eq!(projected["provider_status"]["channel_id"], id.0);
        assert_eq!(projected["provider_status"]["state"], "disabled");
        assert_eq!(projected["provider_status"].as_object().unwrap().len(), 3);
        assert!(!instance.to_string().contains("fixture-channel-secret"));
        assert!(!projected["id"].as_str().unwrap().contains(&id.0));
        let member = crate::gateway::caller_identity::CALLER_ROLE
            .scope(
                Some("member".into()),
                describe_mounted(Some(json!(3)), instance_scope, &host),
            )
            .await;
        assert_eq!(member.result.unwrap()["capabilities"], json!([]));
        host.close_and_await().await;
        assert!(data.get("channel_cursor").is_none());
        let entries = data["capabilities"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry["descriptor"]["id"], "aleph/gateway/channels");
        assert_eq!(entry["descriptor"]["kind"], "Resource");
        assert_eq!(entry["schema"]["contract_version"], 1);
        assert_eq!(
            entry["schema"]["operations"],
            json!([
                "channels.list",
                "channels.status",
                "channel.start",
                "channel.stop",
                "channel.send"
            ])
        );
        let (registered, _) = crate::gateway::method_census::tests::sweep_rpc_methods();
        for group in ["operations", "settings", "pairing"] {
            for method in entry["schema"][group].as_array().unwrap() {
                let method = method.as_str().unwrap();
                assert!(
                    registered.contains_key(method),
                    "{method} is absent from the Gateway registry"
                );
            }
        }
        assert!(channels
            .webhook_mounts()
            .lookup("/webhook/generic")
            .await
            .is_none());
    }

    #[tokio::test]
    async fn search_discovery_lists_resource_identity_without_credentials() {
        use crate::gateway::security::{SecurityStore, SharedTokenManager};
        use crate::search::{SearchHandle, SearchRegistry, SEARCH_PROVIDER_NAMESPACE};

        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("t.vault"),
        ));
        let host = ProjectionHost::mount(Default::default(), Arc::new(OwnershipTree::new()));
        let _search = SearchHandle::new_projected(
            SearchRegistry::unconfigured(Some("fixture-secret")),
            vault,
            host.facade(),
        )
        .unwrap();
        let scope = Scope {
            namespace: Some(SEARCH_PROVIDER_NAMESPACE.into()),
            ..Scope::default()
        };
        let response = describe_mounted(Some(json!(1)), scope.clone(), &host)
            .await
            .result
            .unwrap();
        assert_eq!(response["capabilities"].as_array().unwrap().len(), 1);
        assert_eq!(
            response["capabilities"][0]["descriptor"]["id"],
            "aleph/search/providers/tavily"
        );
        assert_eq!(
            response["capabilities"][0]["schema"]["contract"],
            "SearchProvider"
        );
        let descriptor = &response["capabilities"][0]["descriptor"];
        assert_eq!(descriptor["namespace"], SEARCH_PROVIDER_NAMESPACE);
        assert_eq!(descriptor["provider_status"]["provider_type"], "tavily");
        assert_eq!(descriptor["provider_status"]["state"], "ready");
        assert!(!response.to_string().contains("fixture-secret"));
        let member = crate::gateway::caller_identity::CALLER_ROLE
            .scope(
                Some("member".into()),
                describe_mounted(Some(json!(2)), scope, &host),
            )
            .await;
        assert_eq!(member.result.unwrap()["capabilities"], json!([]));
        host.close_and_await().await;
    }
}

/// Invoke one source-owned terminal session through the capability facade.
///
/// The gateway method-admin layer supplies the operator-only admission gate;
/// this handler only parses the wire value and delegates policy/effect checks to
/// the mounted facade.
pub async fn handle_terminal_invoke(request: JsonRpcRequest) -> JsonRpcResponse {
    let params: PtyInvokeParams = match parse_params(&request) {
        Ok(params) => params,
        Err(error) => return error,
    };
    if let Err(error) = params.validate() {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, error.to_string());
    }
    let Some(host) = crate::capability::projection_host::projection_host() else {
        return JsonRpcResponse::error(
            request.id,
            SERVICE_UNAVAILABLE,
            "capability projection host is not mounted",
        );
    };
    let call_id = format!(
        "capabilities.terminal.invoke:{}",
        request
            .id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "notification".into())
    );
    match host
        .facade()
        .invoke_terminal_gateway(params, call_id, CancellationToken::new(), None)
        .await
    {
        Ok(value) => JsonRpcResponse::success(request.id, value),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Unavailable)
        | Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(
            crate::capability::facade::ResolveError::Unknown,
        ))
        | Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(
            crate::capability::facade::ResolveError::NotVisible,
        ))
        | Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(
            crate::capability::facade::ResolveError::Revoked,
        )) => JsonRpcResponse::error(
            request.id,
            SERVICE_UNAVAILABLE,
            "terminal capability unavailable",
        ),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Cancelled) => {
            JsonRpcResponse::error(
                request.id,
                SERVICE_UNAVAILABLE,
                "terminal capability cancelled",
            )
        }
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Policy(error)) => {
            JsonRpcResponse::error(request.id, PERMISSION_DENIED, error.to_string())
        }
        // The remaining resolve variants are internal detail as well. The
        // caller cannot act on the difference, and naming one turns the
        // refusal into an oracle for whoever guessed the id.
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Resolve(_)) => {
            JsonRpcResponse::error(
                request.id,
                SERVICE_UNAVAILABLE,
                "terminal capability unavailable",
            )
        }
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(
            crate::capability::special::CapabilityDispatchError::InvalidInput(message),
        )) => JsonRpcResponse::error(request.id, INVALID_PARAMS, message),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(
            crate::capability::special::CapabilityDispatchError::NotFound(_),
        )) => JsonRpcResponse::error(request.id, INVALID_PARAMS, "terminal session was not found"),
        // A refusal the caller can act on (today: `[policies.terminal] enabled =
        // false`, whose message names the config key). Same class as the opaque
        // `Unavailable` above, but the remedy has to survive to the caller — and
        // it must not become an INTERNAL_ERROR on this face while the identical
        // refusal is SERVICE_UNAVAILABLE on `pty.spawn`.
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(
            crate::capability::special::CapabilityDispatchError::UnavailableReason(message),
        )) => JsonRpcResponse::error(request.id, SERVICE_UNAVAILABLE, message),
        Err(crate::capability::special_dispatch::CapabilityInvocationError::Handler(error)) => {
            JsonRpcResponse::error(request.id, INTERNAL_ERROR, error.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::descriptor::{
        CapabilityFacets, CapabilityId, CapabilityKind, CapabilityRevision, ProjectionMetadata,
        SchemaRef,
    };
    use crate::capability::ownership::{LifetimeScope, OwnerRef, OwnershipTree, VisibilityScope};
    use crate::capability::provider::{
        ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
    };
    use crate::capability::special::{
        canonical_schema_bytes, CapabilityDispatchError, CapabilityHandler, CapabilityHandlerCall,
        CapabilityHandlerRegistry, SpecialRegistration,
    };
    use crate::capability::zahir_facade::ZahirFacade;
    use crate::sync_primitives::Arc;
    use crate::tools::registry::ToolHandlerRegistry;
    use sha2::{Digest, Sha256};

    struct DiscoveryHandler;

    #[async_trait::async_trait]
    impl CapabilityHandler for DiscoveryHandler {
        async fn invoke(
            &self,
            _input: Value,
            _call: CapabilityHandlerCall,
            _cancel: CancellationToken,
        ) -> Result<Value, CapabilityDispatchError> {
            panic!("discovery must not invoke the handler")
        }
    }

    #[tokio::test]
    async fn special_discovery_keeps_schema_descriptor_and_cursor_from_same_capture() {
        let unmounted = handle(JsonRpcRequest::with_id(
            "capabilities.describe",
            Some(json!({})),
            json!(1),
        ))
        .await;
        assert_eq!(
            unmounted.error.expect("missing projection host").code,
            SERVICE_UNAVAILABLE
        );

        let specials = CapabilityHandlerRegistry::new();
        let tools = ToolHandlerRegistry::new();
        let tree = Arc::new(OwnershipTree::new());
        let facade = ZahirFacade::new_with_specials(tools.clone(), tree.clone(), specials.clone());
        let id = CapabilityId {
            namespace: "discovery".into(),
            name: "special".into(),
        };
        let old_schema = json!({"type": "object", "properties": {"value": {"type": "integer"}}});
        let new_schema = json!({"type": "object", "properties": {"value": {"type": "string"}}});
        let provider = ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new("discovery-test").expect("provider id"),
            ProviderTransport::InProcess,
        ));
        let register = |id: CapabilityId, schema: &Value| {
            let descriptor = CapabilityDescriptor {
                id,
                kind: CapabilityKind::Terminal,
                schema: SchemaRef {
                    version: 1,
                    fingerprint: Sha256::digest(canonical_schema_bytes(schema)).into(),
                },
                revision: CapabilityRevision(0),
                lifetime: LifetimeScope::Runtime,
                visibility: VisibilityScope::default(),
                owner: OwnerRef::Runtime,
                services: Vec::new(),
                metadata: ProjectionMetadata::default(),
                facets: CapabilityFacets::new().with(CapabilityFacet::Callable),
            };
            specials
                .register(SpecialRegistration::new(
                    descriptor,
                    schema.clone(),
                    Arc::new(DiscoveryHandler),
                    provider.clone(),
                ))
                .expect("register special");
            specials.revision()
        };
        let old_revision = register(id.clone(), &old_schema);
        tree.register(
            id.clone(),
            OwnerRef::Runtime,
            LifetimeScope::Runtime,
            VisibilityScope::default(),
        )
        .expect("bind visible special");
        let ownerless = CapabilityId {
            name: "ownerless".into(),
            ..id.clone()
        };
        let old_cursor = register(ownerless, &old_schema);
        let scope = Scope {
            namespace: Some(id.namespace.clone()),
            ..Scope::default()
        };
        let old = facade.describe_special(&scope);

        assert!(specials.unregister(&id).expect("withdraw initial special"));
        let new_revision = register(id.clone(), &new_schema);
        let new = facade.describe_special(&scope);
        let (other_cursor, other_entries) = facade.describe_special(&Scope {
            namespace: Some("other".into()),
            ..Scope::default()
        });

        for ((cursor, records), schema, revision, expected_cursor) in [
            (old, &old_schema, old_revision, old_cursor),
            (new, &new_schema, new_revision, new_revision),
        ] {
            let response =
                encode_descriptions(Some(json!(1)), cursor, special_descriptions(records));
            let body = response.result.expect("discovery response");
            let entries = body["capabilities"].as_array().expect("capability list");
            assert_eq!(entries.len(), 1, "exclude the ownerless special");
            let reflected_schema = &entries[0]["schema"];
            assert_eq!(
                reflected_schema, schema,
                "retain the schema from the captured batch"
            );
            assert_eq!(
                entries[0]["descriptor"],
                json!({
                    "id": "discovery/special",
                    "namespace": "discovery",
                    "kind": "Terminal",
                    "revision": revision,
                    "schema": {
                        "version": 1,
                        "fingerprint": hex::encode(Sha256::digest(canonical_schema_bytes(reflected_schema))),
                    },
                    "lifetime": "Runtime",
                    "facets": {
                        "callable": true,
                        "external_effect": false,
                        "provider_lifecycle": false,
                    },
                })
            );
            assert_eq!(body["cursor"], expected_cursor);
        }
        let body = encode_descriptions(
            Some(json!(1)),
            other_cursor,
            special_descriptions(other_entries),
        )
        .result
        .expect("namespace response");
        assert_eq!(body, json!({"capabilities": [], "cursor": new_revision}));

        tools.close();
        let (closed_cursor, closed_entries) = facade.describe_special(&scope);
        let body = encode_descriptions(
            Some(json!(1)),
            closed_cursor,
            special_descriptions(closed_entries),
        )
        .result
        .expect("closed Tool source response");
        assert_eq!(body, json!({"capabilities": [], "cursor": new_revision}));

        specials.close().expect("close populated Special registry");
        let (closed_revision, records) = specials.describe_with_revision(&scope);
        assert!(records.is_empty());
        assert_eq!(closed_revision, new_revision + 1);
    }
}
