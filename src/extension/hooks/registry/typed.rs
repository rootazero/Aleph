//! In-process SessionStart observers owned by the Hook registry.

use std::future::Future;

use aleph_protocol::hook::{
    validate_response, HookEnvelope, HookEventTag, HookInput, HookResponse, ObserverLifecycle,
    SessionLifecycleContext, HOOK_CONTRACT_VERSION,
};
use aleph_slot_api::{validate_hook_request, Hook, HookContext, HookDescriptor, HookError};

use super::{HookInventoryEntry, HookRegistry, HookRegistryChange, HookState, VersionedSnapshot};
use crate::capability::descriptor::CapabilityId;
use crate::capability::ownership::{
    BoundRevoke, LifetimeScope, OwnerGeneration, OwnerRef, RegistrationToken, VisibilityScope,
};
use crate::extension::{ExtensionManager, HookKind};
use crate::sync_primitives::Arc;

#[derive(Clone)]
pub(super) struct Registration {
    binding: RegistrationToken,
    descriptor: HookDescriptor,
    handler: Arc<dyn Hook>,
}

struct DiscoveredObserver<'a> {
    revision: u64,
    generation: OwnerGeneration,
    index: usize,
    registration: &'a Registration,
}

impl DiscoveredObserver<'_> {
    fn context(&self, session_id: &str) -> HookContext {
        HookContext {
            envelope: HookEnvelope {
                version: HOOK_CONTRACT_VERSION,
                session_id: session_id.to_owned(),
                turn_id: None,
                slot: self.registration.descriptor.slot.0.clone(),
                event: HookInput::Observer {
                    lifecycle: ObserverLifecycle::SessionStart {
                        context: SessionLifecycleContext {
                            session_id: session_id.to_owned(),
                        },
                    },
                },
            },
        }
    }
}

fn error(message: impl Into<String>) -> HookError {
    HookError {
        message: message.into(),
    }
}

impl ExtensionManager {
    /// Publish a trusted in-process handler for the Runtime-scoped SessionStart slot.
    /// The returned ID identifies this hook in the runtime inventory and ownership tree.
    pub async fn register_session_start_observer(
        &self,
        handler: Arc<dyn Hook>,
    ) -> Result<CapabilityId, HookError> {
        self.hook_executor
            .register_session_start_observer(handler)
            .await
    }

    /// Revoke the exact typed observer registered by this manager.
    pub fn revoke_session_start_observer(&self, id: &CapabilityId) -> BoundRevoke {
        self.hook_executor.revoke_session_start_observer(id)
    }

    pub(crate) async fn hook_inventory(&self) -> Vec<HookInventoryEntry> {
        self.hook_executor.runtime_inventory().await
    }

    pub(crate) fn session_start_observers<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Option<impl Future<Output = ()> + Send + 'a> {
        let registry = &self.hook_executor;
        let snapshot = registry.snapshot();
        if snapshot.closed || snapshot.value.typed.is_empty() {
            return None;
        }
        Some(async move { registry.observe_session_start(&snapshot, session_id).await })
    }
}

impl HookRegistry {
    async fn register_session_start_observer(
        &self,
        handler: Arc<dyn Hook>,
    ) -> Result<CapabilityId, HookError> {
        let descriptor = handler.descriptor().clone();
        if descriptor.event != HookEventTag::Observer
            || descriptor.kind != HookKind::Observer
            || descriptor.contract_version.0 != HOOK_CONTRACT_VERSION
            || descriptor.id.trim().is_empty()
            || descriptor.slot.0.trim().is_empty()
        {
            return Err(error("invalid SessionStart observer descriptor"));
        }
        let id = CapabilityId {
            namespace: "hook".into(),
            name: format!("typed/session_start/{}", descriptor.id),
        };
        // A failed registration must release the source gate before dropping
        // the caller's handler. Only clone its Arc inside the transaction.
        let _gate = self.gate.write().await;
        self.registry.transact(|current, revision| {
            if current.closed {
                return Err(error("hook registry is closed"));
            }
            if current
                .value
                .typed
                .iter()
                .any(|row| row.binding.capability() == &id)
            {
                return Err(error("SessionStart observer ID already registered"));
            }
            let binding = self
                .ownership_tree
                .register_if_absent_with_token(
                    id.clone(),
                    OwnerRef::Runtime,
                    LifetimeScope::Runtime,
                    VisibilityScope::default(),
                )
                .map_err(|cause| {
                    error(format!("SessionStart observer binding refused: {cause:?}"))
                })?
                .ok_or_else(|| error("SessionStart observer already has a binding"))?;
            let mut next = current.value.clone();
            next.typed.push(Registration {
                binding,
                descriptor,
                handler: Arc::clone(&handler),
            });
            Ok(Some((next, HookRegistryChange { revision }, ())))
        })?;
        Ok(id)
    }

    fn revoke_session_start_observer(&self, id: &CapabilityId) -> BoundRevoke {
        self.registry.with_current(|snapshot| {
            snapshot
                .value
                .typed
                .iter()
                .find(|registration| registration.binding.capability() == id)
                .map_or(BoundRevoke::NotBound, |registration| {
                    self.ownership_tree
                        .revoke_registration(&registration.binding)
                })
        })
    }

    async fn runtime_inventory(&self) -> Vec<HookInventoryEntry> {
        let snapshot = Arc::clone(&self.read().await.snapshot);
        let mut rows = snapshot.value.executor.inventory();
        rows.extend(snapshot.value.typed.iter().map(|registration| {
            let reachable = !snapshot.closed
                && self
                    .ownership_tree
                    .registration_generation(&registration.binding)
                    .is_some();
            let descriptor = &registration.descriptor;
            let id = registration.binding.capability();
            let priority = super::priority_name(descriptor.priority).to_string();
            HookInventoryEntry {
                source: "builtin:typed".into(),
                event: "session_start".into(),
                kind: "observer".into(),
                priority: priority.clone(),
                matcher: None,
                actions: vec![format!("typed: {}", descriptor.slot)],
                timeout_secs: Some(snapshot.value.executor.command_timeout.as_secs()),
                project_root: None,
                reachable,
                issue: (!reachable).then(|| "typed hook binding unavailable".into()),
                consent: None,
                hook_id: Some(id.name.clone()),
                source_identity: Some(serde_json::json!({
                    "kind": "builtin",
                    "capability_id": id,
                    "revision": snapshot.revision,
                    "descriptor": descriptor,
                })),
                requested_priority: Some(priority.clone()),
                effective_priority: Some(priority),
                admission: Some("accepted".into()),
                admission_reason: None,
            }
        }));
        rows
    }

    fn discover_session_start<'a>(
        &'a self,
        snapshot: &'a VersionedSnapshot<HookState>,
    ) -> impl Iterator<Item = DiscoveredObserver<'a>> {
        snapshot
            .value
            .typed
            .iter()
            .enumerate()
            .filter_map(move |(index, registration)| {
                if snapshot.closed {
                    return None;
                }
                let generation = self
                    .ownership_tree
                    .registration_generation(&registration.binding)?;
                Some(DiscoveredObserver {
                    revision: snapshot.revision,
                    generation,
                    index,
                    registration,
                })
            })
    }

    async fn observe_session_start(
        &self,
        snapshot: &VersionedSnapshot<HookState>,
        session_id: &str,
    ) {
        let timeout = snapshot.value.executor.command_timeout;
        let observers = self
            .discover_session_start(snapshot)
            .map(|observer| async move {
                let ctx = observer.context(session_id);
                let result =
                    tokio::time::timeout(timeout, self.invoke_session_start(&observer, &ctx)).await;
                let hook = &observer.registration.descriptor.id;
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(%hook, %error, "SessionStart observer failed"),
                    Err(error) => tracing::warn!(%hook, %error, "SessionStart observer timed out"),
                }
            });
        futures::future::join_all(observers).await;
    }

    async fn invoke_session_start(
        &self,
        observer: &DiscoveredObserver<'_>,
        ctx: &HookContext,
    ) -> Result<(), HookError> {
        let registration = observer.registration;
        let descriptor = &registration.descriptor;
        validate_hook_request(descriptor, &ctx.envelope)?;
        if ctx.envelope.slot != descriptor.slot.0
            || !matches!(
                ctx.envelope.event,
                HookInput::Observer {
                    lifecycle: ObserverLifecycle::SessionStart { .. }
                }
            )
        {
            return Err(error("request does not address this SessionStart observer"));
        }
        // Publication then ownership is the same lock order as registration.
        // Capture the admitted handler and release both locks before calling it.
        let handler = self
            .registry
            .with_current(|current| {
                if current.closed || current.revision != observer.revision {
                    return None;
                }
                // A revision is local to its registry. Prove this exact registration
                // still belongs to this snapshot before accepting its ownership token.
                let row = current.value.typed.get(observer.index)?;
                if !std::ptr::eq(row, registration) {
                    return None;
                }
                self.ownership_tree.with_current_registration(
                    &row.binding,
                    observer.generation,
                    || Arc::clone(&row.handler),
                )
            })
            .ok_or_else(|| error("stale or withdrawn SessionStart observer"))?;
        let response: HookResponse = handler.execute(ctx).await?;
        validate_response(&ctx.envelope.event, &response).map_err(|cause| error(cause.to_string()))
    }
}

#[cfg(test)]
mod tests;
