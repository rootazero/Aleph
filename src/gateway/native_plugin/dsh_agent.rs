use std::sync::{Arc, Weak};

use anyhow::{anyhow, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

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
use crate::capability::special::{
    canonical_schema_bytes, CapabilityDispatchError, CapabilityHandler, CapabilityHandlerCall,
    SpecialRegistration, SpecialRegistrationHandle,
};
use crate::capability::special_dispatch::CapabilityInvocationOrigin;
use crate::extension::plugin_target::PluginAccess;
use crate::extension::visibility::{PluginInstanceKey, ScopeKey};

use super::DshMount;

pub(crate) struct DshAgentPublication {
    reference: Reference,
    ownership: Arc<OwnershipTree>,
    token: RegistrationToken,
    registration: SpecialRegistrationHandle,
}

impl DshAgentPublication {
    pub(crate) fn publish(
        projection: &ProjectionHost,
        instance: &PluginInstanceKey,
        host: &Arc<DshMount>,
    ) -> Result<Self> {
        let id = CapabilityId {
            namespace: "aleph/agents/native-dsh".into(),
            // Each replacement is prepared and published before the old record retires.
            name: format!("{}-{}", instance.selector(), uuid::Uuid::new_v4()),
        };
        let visibility = VisibilityScope {
            workspace: match &instance.scope {
                ScopeKey::Global => None,
                ScopeKey::Project(root) => Some(
                    root.to_str()
                        .context("Native DSH project path must be UTF-8")?
                        .to_owned(),
                ),
            },
            ..VisibilityScope::default()
        };
        let schema = json!({
            "type":"object", "required":["prompt"], "additionalProperties":false,
            "properties":{"prompt":{"type":"string","description":"Task for the approved DSH Agent"}}
        });
        let description = CapabilityDescriptor {
            id: id.clone(),
            kind: CapabilityKind::Agent,
            schema: SchemaRef {
                version: 1,
                fingerprint: Sha256::digest(canonical_schema_bytes(&schema)).into(),
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            visibility: visibility.clone(),
            owner: OwnerRef::Runtime,
            services: Vec::new(),
            metadata: ProjectionMetadata::default(),
            facets: CapabilityFacets::new()
                .with(CapabilityFacet::Callable)
                .with(CapabilityFacet::ExternalEffect),
        };
        let ownership = projection.owner_tree().clone();
        let token = ownership
            .register_if_absent_with_token(
                id.clone(),
                OwnerRef::Runtime,
                LifetimeScope::Runtime,
                visibility.clone(),
            )
            .map_err(|error| anyhow!("DSH Agent ownership: {error:?}"))?
            .context("DSH Agent already has ownership")?;
        let handler = Arc::new(DshAgentHandler {
            host: Arc::downgrade(host),
            workspace: visibility.workspace.clone(),
        });
        let registration = projection
            .specials()
            .register_with_handle(SpecialRegistration::new(
                description,
                schema,
                handler,
                host.provider(),
            ));
        match registration {
            Ok(registration) => Ok(Self {
                reference: Reference { id, visibility },
                ownership,
                token,
                registration,
            }),
            Err(error) => {
                ownership.rollback_if_matches(&token);
                Err(anyhow!("DSH Agent registration: {error}"))
            }
        }
    }

    pub(crate) fn reference(&self) -> &Reference {
        &self.reference
    }

    pub(crate) fn dispose(&self) {
        let _ = self.registration.dispose();
        self.ownership.rollback_if_matches(&self.token);
    }
}

impl Drop for DshAgentPublication {
    fn drop(&mut self) {
        self.dispose();
    }
}

pub(crate) async fn invoke(
    projection: &ProjectionHost,
    reference: &Reference,
    access: &PluginAccess,
    prompt: String,
) -> Result<Value> {
    let turn = CapabilityCallContext::for_current_turn(uuid::Uuid::new_v4().to_string());
    let context = CapabilityCallContext::from_trusted_parts(
        turn.actor().clone(),
        turn.principal().map(str::to_owned),
        turn.session_key().map(str::to_owned),
        access
            .project_root()
            .and_then(|root| root.to_str())
            .map(str::to_owned),
        turn.connection_id().map(str::to_owned),
        turn.call_id().to_owned(),
    );
    ensure!(
        reference
            .visibility
            .workspace
            .as_deref()
            .is_none_or(|root| context.workspace() == Some(root)),
        "Native DSH Agent is outside the authorized project"
    );
    let facade = projection.facade();
    let lease = facade
        .resolve_special_for_call(reference, &context)
        .map_err(|error| anyhow!("Native DSH Agent unavailable: {error:?}"))?;
    facade
        .invoke_special(
            &lease,
            json!({"prompt":prompt}),
            CapabilityHandlerCall::new(context, Vec::new()),
            CapabilityInvocationOrigin::CanonicalIngress,
            ResourceUse::Allocate,
            CancellationToken::new(),
        )
        .await
        .map_err(|error| anyhow!("Native DSH Agent failed: {error:?}"))
}

struct DshAgentHandler {
    host: Weak<DshMount>,
    workspace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DshAgentArgs {
    prompt: String,
}

#[async_trait::async_trait]
impl CapabilityHandler for DshAgentHandler {
    fn source_available(&self) -> bool {
        self.host
            .upgrade()
            .is_some_and(|host| host.require_ready().is_ok())
    }

    async fn invoke(
        &self,
        input: Value,
        call: CapabilityHandlerCall,
        cancel: CancellationToken,
    ) -> std::result::Result<Value, CapabilityDispatchError> {
        if self
            .workspace
            .as_deref()
            .is_some_and(|root| call.context().workspace() != Some(root))
        {
            return Err(CapabilityDispatchError::Unavailable);
        }
        let host = self
            .host
            .upgrade()
            .ok_or(CapabilityDispatchError::Unavailable)?;
        let args = serde_json::from_value::<DshAgentArgs>(input)
            .map_err(|error| CapabilityDispatchError::Execution(error.to_string()))?;
        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(CapabilityDispatchError::Unavailable),
            result = host.invoke(&args.prompt) => result.map_err(|error| CapabilityDispatchError::Execution(error.to_string()))?,
        };
        serde_json::to_value(outcome)
            .map_err(|error| CapabilityDispatchError::Execution(error.to_string()))
    }
}
