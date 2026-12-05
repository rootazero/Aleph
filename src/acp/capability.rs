//! ACP adapter inventory and delegation through the Agent Capability registry.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::acp::adapter::{AcpAdapter, AdapterMode};
use crate::acp::manager::AcpAdapterManager;
use crate::acp::protocol::{AcpErrorCode, AcpOperationError};
use crate::builtin_tools::notify_tool_streaming_chunk;
use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, ProjectionMetadata, SchemaRef,
};
use crate::capability::facade::Reference;
use crate::capability::ownership::{
    LifetimeScope, OwnerRef, OwnershipTree, RegistrationToken, VisibilityScope,
};
use crate::capability::policy_runtime::{CapabilityCallContext, ResourceUse};
use crate::capability::projection_host::ProjectionHost;
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use crate::capability::special::{
    canonical_schema_bytes, CapabilityDispatchError, CapabilityHandler, CapabilityHandlerCall,
    CapabilityHandlerRegistry, SpecialRegistration, SpecialRegistrationHandle,
};
use crate::capability::special_dispatch::{CapabilityInvocationError, CapabilityInvocationOrigin};
use crate::capability::zahir_facade::ZahirFacade;
use crate::config::types::acp::TrustLevel;
use crate::error::{AlephError, Result};

/// Arguments shared by the ACP Agent Capability and the compatibility tool.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct AcpDelegateArgs {
    /// Which harness to delegate to (e.g. "claude-code", "gemini", "codex", or any custom).
    pub harness: String,
    /// The prompt / task description to send to the external CLI agent.
    pub prompt: String,
    /// Working directory for the agent session. Defaults to home directory if not specified.
    pub cwd: Option<String>,
    /// Execution mode override: "oneshot" or "`native_acp`". If not specified, uses the harness default.
    pub mode: Option<String>,
    /// Whether to reuse an existing session for multi-step continuity (`native_acp` mode only). Defaults to true.
    pub reuse_session: Option<bool>,
    /// Optional session name. Lets you keep multiple parallel sessions in the
    /// same cwd (mirrors acpx's `-s backend` / `-s frontend`). Omit for the
    /// default unnamed session.
    pub session_name: Option<String>,
}

/// Output shared by the ACP Agent Capability and the compatibility tool.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AcpDelegateOutput {
    /// Which harness produced the result.
    pub harness: String,
    /// The text response from the external agent.
    pub result: String,
}

pub(crate) async fn delegate(
    manager: &AcpAdapterManager,
    facade: Option<&ZahirFacade>,
    args: AcpDelegateArgs,
) -> Result<AcpDelegateOutput> {
    // Preserve the tool's actionable config errors before resolving a descriptor.
    match manager.get_config(&args.harness).await {
        None => {
            let known: Vec<_> = manager
                .list_configs()
                .await
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            let known = if known.is_empty() {
                "none configured".into()
            } else {
                known.join(", ")
            };
            return Err(AcpOperationError::new(
                AcpErrorCode::HarnessNotFound,
                format!(
                    "Unknown ACP harness: '{}'. Known harnesses: {known}.",
                    args.harness
                ),
            )
            .into());
        }
        Some(config) if config.trust_level == TrustLevel::Disabled => {
            return Err(AcpOperationError::new(
                AcpErrorCode::HarnessDenied,
                format!(
                    "ACP harness '{}' is disabled (trust_level=disabled)",
                    args.harness
                ),
            )
            .into());
        }
        Some(_) => {}
    }
    let Some(facade) = facade else {
        let adapter = manager.admitted_adapter(&args.harness).await?;
        return dispatch(manager, adapter, args).await;
    };

    let context = CapabilityCallContext::for_current_turn(uuid::Uuid::new_v4().to_string());
    let reference = Reference {
        id: capability_id(&args.harness),
        visibility: VisibilityScope::default(),
    };
    let lease = facade
        .resolve_special_for_call(&reference, &context)
        .map_err(|error| AlephError::tool(format!("ACP harness unavailable: {error:?}")))?;
    let input = serde_json::to_value(args).map_err(|error| AlephError::tool(error.to_string()))?;
    let result = facade
        .invoke_special(
            &lease,
            input,
            CapabilityHandlerCall::new(context, Vec::new()),
            CapabilityInvocationOrigin::CanonicalIngress,
            ResourceUse::Allocate,
            CancellationToken::new(),
        )
        .await
        .map_err(|error| match error {
            CapabilityInvocationError::Handler(CapabilityDispatchError::CodedExecution {
                code,
                message,
                retryable,
            }) => AlephError::AcpError {
                code,
                message,
                retryable,
            },
            CapabilityInvocationError::Handler(CapabilityDispatchError::Execution(message)) => {
                AlephError::tool(message)
            }
            other => AlephError::tool(other.to_string()),
        })?;
    serde_json::from_value(result).map_err(|error| AlephError::tool(error.to_string()))
}

async fn dispatch(
    manager: &AcpAdapterManager,
    adapter: Arc<dyn AcpAdapter>,
    args: AcpDelegateArgs,
) -> Result<AcpDelegateOutput> {
    let cwd = resolve_cwd(args.cwd.as_deref());
    let mode = args.mode.as_deref().map(parse_mode).transpose()?;
    let on_chunk = Arc::new(|chunk: &str| notify_tool_streaming_chunk("acp_delegate", chunk));
    let prompt = manager.prompt_registered(
        adapter.clone(),
        &args.prompt,
        &cwd,
        args.session_name.as_deref(),
        mode,
        args.reuse_session.unwrap_or(true),
        Some(on_chunk),
    );
    let result = if let Some(cancel) = crate::tools::scoped::pinned_acp_worker_cancel() {
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(AlephError::tool("Code worker was cancelled")),
            result = prompt => result,
        };
        if mode.unwrap_or_else(|| adapter.mode()) == AdapterMode::NativeAcp {
            manager
                .shutdown_named(&args.harness, &cwd, args.session_name.as_deref())
                .await?;
        }
        result?
    } else {
        prompt.await?
    };
    Ok(AcpDelegateOutput {
        harness: args.harness,
        result,
    })
}

pub(crate) fn parse_mode(mode: &str) -> Result<AdapterMode> {
    match mode {
        "oneshot" => Ok(AdapterMode::Oneshot),
        "native_acp" => Ok(AdapterMode::NativeAcp),
        _ => Err(AcpOperationError::new(
            AcpErrorCode::ModeUnsupported,
            format!("Invalid mode '{mode}'. Use 'oneshot' or 'native_acp'."),
        )
        .into()),
    }
}

pub(crate) fn resolve_cwd(cwd: Option<&str>) -> String {
    cwd.map_or_else(
        || dirs::home_dir().map_or_else(|| ".".into(), |path| path.to_string_lossy().into_owned()),
        str::to_owned,
    )
}

fn capability_id(harness: &str) -> CapabilityId {
    CapabilityId {
        namespace: "acp".into(),
        name: harness.into(),
    }
}

struct AdapterHandler {
    manager: Weak<AcpAdapterManager>,
    adapter: Arc<dyn AcpAdapter>,
}

#[async_trait::async_trait]
impl CapabilityHandler for AdapterHandler {
    fn source_available(&self) -> bool {
        self.manager.upgrade().is_some_and(|manager| {
            manager.registration_is_current(self.adapter.id(), &self.adapter)
        })
    }

    async fn invoke(
        &self,
        input: Value,
        _call: CapabilityHandlerCall,
        cancel: CancellationToken,
    ) -> std::result::Result<Value, CapabilityDispatchError> {
        let args: AcpDelegateArgs = serde_json::from_value(input)
            .map_err(|error| CapabilityDispatchError::InvalidInput(error.to_string()))?;
        if args.harness != self.adapter.id() {
            return Err(CapabilityDispatchError::InvalidInput(
                "harness must match the ACP Capability".into(),
            ));
        }
        if cancel.is_cancelled() {
            return Err(CapabilityDispatchError::Cancelled);
        }
        let manager = self
            .manager
            .upgrade()
            .ok_or(CapabilityDispatchError::Unavailable)?;
        let output = dispatch(&manager, Arc::clone(&self.adapter), args)
            .await
            .map_err(|error| match error {
                AlephError::AcpError {
                    code,
                    message,
                    retryable,
                } => CapabilityDispatchError::CodedExecution {
                    code,
                    message,
                    retryable,
                },
                other => CapabilityDispatchError::Execution(other.to_string()),
            })?;
        serde_json::to_value(output)
            .map_err(|error| CapabilityDispatchError::Execution(error.to_string()))
    }
}

struct PublishedAdapter {
    adapter: Arc<dyn AcpAdapter>,
    registration: SpecialRegistrationHandle,
    ownership: RegistrationToken,
}

struct AgentProjection {
    manager: Arc<AcpAdapterManager>,
    ownership: Arc<OwnershipTree>,
    specials: CapabilityHandlerRegistry,
    published: HashMap<String, PublishedAdapter>,
    revision: Option<u64>,
}

impl AgentProjection {
    fn refresh(&mut self) -> Result<bool> {
        let Some((revision, adapters)) = self.manager.agent_registrations() else {
            return Ok(false);
        };
        if self.revision == Some(revision) {
            return Ok(true);
        }
        let adapters: HashMap<_, _> = adapters.into_iter().collect();
        self.published.retain(|id, publication| {
            if adapters
                .get(id)
                .is_some_and(|adapter| Arc::ptr_eq(adapter, &publication.adapter))
            {
                return true;
            }
            let _ = publication.registration.dispose();
            self.ownership.rollback_if_matches(&publication.ownership);
            false
        });
        for (harness, adapter) in adapters {
            if !self.published.contains_key(&harness) {
                self.publish(harness, adapter)?;
            }
        }
        self.revision = Some(revision);
        Ok(true)
    }

    fn publish(&mut self, harness: String, adapter: Arc<dyn AcpAdapter>) -> Result<()> {
        let id = capability_id(&harness);
        let mut schema = serde_json::to_value(schema_for!(AcpDelegateArgs))
            .map_err(|error| AlephError::other(error.to_string()))?;
        schema["description"] = format!(
            "ACP harness '{harness}' (default mode: {})",
            adapter.mode().as_str()
        )
        .into();
        schema["properties"]["harness"]["const"] = harness.clone().into();
        let descriptor = CapabilityDescriptor {
            id: id.clone(),
            kind: CapabilityKind::Agent,
            schema: SchemaRef {
                version: 1,
                fingerprint: Sha256::digest(canonical_schema_bytes(&schema)).into(),
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            visibility: VisibilityScope::default(),
            owner: OwnerRef::Runtime,
            services: Vec::new(),
            metadata: ProjectionMetadata::default(),
            facets: CapabilityFacets::new()
                .with(CapabilityFacet::Callable)
                .with(CapabilityFacet::ExternalEffect),
        };
        let provider_id = ProviderId::new(format!("acp/{harness}"))
            .map_err(|error| AlephError::other(error.to_string()))?;
        let provider = ProviderHandle::new(ProviderLifecycle::ready(
            provider_id,
            ProviderTransport::InProcess,
        ));
        let handler = Arc::new(AdapterHandler {
            manager: Arc::downgrade(&self.manager),
            adapter: Arc::clone(&adapter),
        });
        let ownership = self
            .ownership
            .register_if_absent_with_token(
                id,
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                VisibilityScope::default(),
            )
            .map_err(|error| AlephError::other(format!("ACP capability ownership: {error:?}")))?
            .ok_or_else(|| {
                AlephError::other(format!(
                    "ACP harness '{harness}' already has an ownership binding"
                ))
            })?;
        let registration = match self.specials.register_with_handle(SpecialRegistration::new(
            descriptor, schema, handler, provider,
        )) {
            Ok(registration) => registration,
            Err(error) => {
                self.ownership.rollback_if_matches(&ownership);
                return Err(AlephError::other(error.to_string()));
            }
        };
        self.published.insert(
            harness,
            PublishedAdapter {
                adapter,
                registration,
                ownership,
            },
        );
        Ok(())
    }
}

impl Drop for AgentProjection {
    fn drop(&mut self) {
        for (_, publication) in self.published.drain() {
            let _ = publication.registration.dispose();
            self.ownership.rollback_if_matches(&publication.ownership);
        }
    }
}

/// Project the manager's adapters and follow configuration changes until it stops.
pub async fn mount_agent_projection(
    host: &ProjectionHost,
    manager: Arc<AcpAdapterManager>,
) -> Result<tokio::task::JoinHandle<()>> {
    let mut changes = manager.subscribe_registrations();
    let mut projection = AgentProjection {
        manager,
        ownership: Arc::clone(host.owner_tree()),
        specials: host.specials(),
        published: HashMap::new(),
        revision: None,
    };
    let active = projection.refresh()?;
    Ok(tokio::spawn(async move {
        if !active {
            return;
        }
        while changes.changed().await.is_ok() {
            match projection.refresh() {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => tracing::error!(%error, "Could not refresh ACP Agent capabilities"),
            }
        }
    }))
}
