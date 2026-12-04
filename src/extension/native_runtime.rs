//! Lifecycle of authorized, scoped native plugin capabilities.

use std::sync::{Arc, Weak};

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use super::native::{NativeApproval, NativeDeclaration};
use super::plugin_target::PluginAccess;
use super::visibility::PluginInstanceKey;
use super::ExtensionManager;
use crate::gateway::native_plugin::PiMount;
use crate::session::events::ToolOutput;
use crate::tools::descriptor::ToolCapabilityDescriptor;
use crate::tools::handlers::ToolHandler;
use crate::tools::registry::RegistrationHandle;
use crate::tools::service::{ToolDefinition, ToolDefinitionMetadata, ToolError, ToolSource};

pub(super) struct MountedNative {
    origin: super::PluginOrigin,
    approval: NativeApproval,
    host: Arc<PiMount>,
    registration: RegistrationHandle,
    tool: super::ToolRegistration,
}

impl MountedNative {
    fn cancel(&self) {
        self.host.cancel();
        let _ = self.registration.dispose();
    }

    async fn stop(self) -> Result<()> {
        self.cancel();
        self.host.stop().await
    }
}

impl Drop for MountedNative {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl ExtensionManager {
    /// Called only with the load guard held. Offline discovery has no callable registry.
    pub(super) async fn reconcile_native_locked(
        &self,
        instance: &PluginInstanceKey,
        reload: bool,
    ) -> Result<()> {
        let approval = self
            .plugins_config
            .read()
            .await
            .native_approval(instance)
            .cloned();
        let Some(approval) = approval else {
            return self.retire_native_locked(instance).await;
        };
        let registry = self
            .tool_handler_registry
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let Some(registry) = registry else {
            return Ok(());
        };
        let origin = self
            .plugin_registry
            .read()
            .await
            .get_plugin_instance(instance)
            .context("Native plugin is no longer installed")?
            .origin;
        if let Err(error) = self.admit(instance, origin).await {
            self.retire_native_locked(instance).await?;
            return Err(error.into());
        }
        let incumbent = self
            .native_mounts
            .lock()
            .unwrap()
            .get(instance)
            .map(|mount| {
                (
                    mount.registration.clone(),
                    mount.approval == approval && mount.host.require_ready().is_ok(),
                )
            });
        if !reload && incumbent.as_ref().is_some_and(|(_, ready)| *ready) {
            return Ok(());
        }
        let launch = self.prepare_native_launch(instance).await?;
        ensure!(
            launch.approval == approval,
            "Native package changed. Review its current approval digest"
        );
        match launch.declaration {
            NativeDeclaration::Dsh { .. } => bail!("DSH native runtime is not available"),
            NativeDeclaration::Pi { .. } => {}
        }
        let host = Arc::new(PiMount::start(instance, launch).await?);
        let logical_name = format!("native_pi_{}", instance.plugin_id);
        let handler = Arc::new(PiTool {
            name: instance.tool_provider_name(&logical_name),
            instance: instance.clone(),
            commands: host.commands().to_vec(),
            host: Arc::downgrade(&host),
        });
        let definition = handler.definition();
        let descriptor = ToolCapabilityDescriptor::from_definition(&definition, 0);
        let tool = super::ToolRegistration {
            name: logical_name,
            description: definition.description,
            parameters: definition.input_schema,
            plugin_id: instance.runtime_key(),
            handler: String::new(),
        };
        let mut published = None;
        let publication = host.publish_ready(|| {
            let registration = match incumbent {
                Some((ref old, _)) => {
                    match registry.replace_registration(old, descriptor.clone(), handler.clone()) {
                        Err(ToolError::NotFound { .. }) => {
                            registry.register(descriptor, handler)?
                        }
                        result => result?,
                    }
                }
                None => registry.register(descriptor, handler)?,
            };
            published = Some(registration);
            Ok(())
        });
        if let Err(error) = publication {
            host.stop().await?;
            return Err(error);
        }
        let registration = published.expect("native capability was published");
        let expired = self.native_mounts.lock().unwrap().insert(
            instance.clone(),
            MountedNative {
                origin,
                approval,
                host: Arc::clone(&host),
                registration: registration.clone(),
                tool,
            },
        );
        let cancellation = host.cancellation();
        tokio::spawn(async move {
            cancellation.cancelled().await;
            let _ = registration.dispose();
        });
        if let Some(expired) = expired {
            expired.stop().await?;
        }
        Ok(())
    }

    pub(super) fn ready_native_tools(&self) -> Vec<super::ToolRegistration> {
        self.native_mounts
            .lock()
            .unwrap()
            .values()
            .filter(|mount| mount.host.require_ready().is_ok())
            .map(|mount| mount.tool.clone())
            .collect()
    }

    pub(super) async fn revoke_native_locked(
        &self,
        config: &super::plugin_state::PluginsConfig,
        policy: &super::plugin_trust::OwnerTrustPolicy,
    ) {
        let retired = {
            let mut mounts = self.native_mounts.lock().unwrap();
            let revoked: Vec<_> = mounts
                .iter()
                .filter_map(|(key, mount)| {
                    (config.native_approval(key) != Some(&mount.approval)
                        || !policy.allows_instance(key, mount.origin))
                    .then(|| key.clone())
                })
                .collect();
            revoked
                .into_iter()
                .filter_map(|key| mounts.remove(&key))
                .collect::<Vec<_>>()
        };
        for mount in &retired {
            mount.cancel();
        }
        for result in futures::future::join_all(retired.into_iter().map(MountedNative::stop)).await
        {
            if let Err(error) = result {
                tracing::error!(%error, "failed to stop a revoked native plugin");
            }
        }
    }

    pub(super) async fn retire_native_locked(&self, instance: &PluginInstanceKey) -> Result<()> {
        let mounted = self.native_mounts.lock().unwrap().remove(instance);
        if let Some(mounted) = mounted {
            mounted.stop().await?;
        }
        Ok(())
    }

    pub(super) async fn retire_all_native_locked(&self) -> Result<()> {
        let mounted = std::mem::take(&mut *self.native_mounts.lock().unwrap());
        for owner in mounted.values() {
            owner.cancel();
        }
        let results =
            futures::future::join_all(mounted.into_values().map(MountedNative::stop)).await;
        results.into_iter().collect::<Result<Vec<_>>>().map(|_| ())
    }

    pub async fn shutdown_native_plugins(&self) -> Result<()> {
        let _guard = self.load_guard.lock().await;
        self.retire_all_native_locked().await
    }

    pub(crate) async fn invoke_native_plugin_command(
        &self,
        instance: &PluginInstanceKey,
        access: &PluginAccess,
        name: &str,
        args: Value,
    ) -> Option<Result<Value>> {
        let host = self
            .native_mounts
            .lock()
            .unwrap()
            .get(instance)
            .map(|mount| Arc::clone(&mount.host))?;
        Some(
            async {
                ensure!(
                    access.allows(&instance.scope),
                    "Native plugin is outside the authorized project"
                );
                let args = serde_json::from_value::<PiArgs>(args)
                    .context("Pi command expects an args string")?;
                Ok(serde_json::to_value(host.invoke(name, &args.args).await?)?)
            }
            .await,
        )
    }
}

struct PiTool {
    name: String,
    instance: PluginInstanceKey,
    commands: Vec<String>,
    host: Weak<PiMount>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PiArgs {
    #[serde(default)]
    args: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PiToolArgs {
    command: String,
    #[serde(default)]
    args: String,
}

#[async_trait::async_trait]
impl ToolHandler for PiTool {
    async fn invoke(&self, input: Value) -> Result<ToolOutput, ToolError> {
        let call = async {
            ensure!(
                PluginAccess::for_run().allows(&self.instance.scope),
                "Native plugin is outside the authorized project"
            );
            let args: PiToolArgs = serde_json::from_value(input)?;
            let host = self
                .host
                .upgrade()
                .context("Pi native host is no longer available")?;
            let outcome = host.invoke(&args.command, &args.args).await?;
            Ok(ToolOutput {
                value: serde_json::to_value(outcome)?,
                metadata: Default::default(),
            })
        };
        call.await
            .map_err(|error: anyhow::Error| ToolError::Execution {
                name: self.name.clone(),
                cause: error.to_string(),
            })
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name.clone(),
            description: format!(
                "Invoke an approved Pi command from {}",
                self.instance.plugin_id
            ),
            input_schema: json!({
                "type":"object", "properties": {
                    "command":{"type":"string","enum":self.commands},
                    "args":{"type":"string","maxLength":8192}
                }, "required":["command"], "additionalProperties":false,
            }),
            source: ToolSource::Extension {
                plugin_id: self.instance.runtime_key(),
            },
            metadata: ToolDefinitionMetadata::default(),
        }
    }
}
