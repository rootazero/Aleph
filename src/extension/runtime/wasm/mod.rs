//! WASM Plugin Runtime using Extism
//!
//! Provides sandboxed execution of WASM plugins with permission-based
//! access to host functions.

mod allowlist;
mod capabilities;
mod capability_kernel;
mod credential_injector;
mod host_functions;
mod limits;
mod secret_resolver;

pub use allowlist::{AllowlistError, AllowlistValidator};
pub use capabilities::{
    host_matches_pattern, CredentialBinding, CredentialInject, EndpointPattern, HttpCapability,
    RateLimit, SecretsCapability, WasmCapabilities, WorkspaceCapability,
};
pub use capability_kernel::{CapabilityError, WasmCapabilityKernel};
pub use credential_injector::{inject_credential, CredentialError};
pub use limits::WasmResourceLimits;
pub use secret_resolver::{
    shared_resolver, DenyAllSecretResolver, InMemorySecretResolver, SecretResolver,
    VaultBackedSecretResolver,
};

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tracing::{debug, info, warn};

use crate::extension::error::ExtensionError;
use crate::extension::manifest::PluginManifest;

use crate::sync_primitives::{Arc, Mutex};

use extism::{Manifest as ExtismManifest, PluginBuilder, UserData, Wasm, PTR};

/// Input for WASM tool calls
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WasmToolInput {
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Output from WASM tool calls
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WasmToolOutput {
    pub success: bool,
    pub result: Option<serde_json::Value>,
    pub error: Option<String>,
}

/// WASM plugin runtime manager
#[derive(Default)]
pub struct WasmRuntime {
    plugins: HashMap<String, Arc<LoadedWasmPlugin>>,
    #[cfg(test)]
    probe: Option<crate::extension::loader::WasmLoadProbe>,
}

#[cfg(test)]
type GuestBarrier = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

#[derive(Debug)]
struct LoadedWasmPlugin {
    plugin: Mutex<Option<extism::Plugin>>,
    #[cfg(test)]
    guest_calls: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    waiting: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    kernel: Arc<WasmCapabilityKernel>,
    #[cfg(test)]
    guest_barrier: Arc<Mutex<Option<GuestBarrier>>>,
    #[cfg(test)]
    instance_receipt: Option<crate::extension::loader::WasmInstanceReceipt>,
    // Immutable discovery facts of THIS incarnation, not active registrations.
    context_declarations: Vec<crate::extension::capability::ContextDeclaration>,
    // Declaration facts captured from THIS mounted manifest, not call metadata.
    hook_exports: std::collections::HashSet<String>,
    // Captured from the effective configuration at build time, never from a
    // manifest supplied by a later binding caller. No per-call attenuation.
    context_effect_free: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct WasmBinding {
    plugin_id: String,
    export: String,
    instance: Arc<LoadedWasmPlugin>,
}

impl WasmBinding {
    #[cfg(test)]
    pub(crate) fn hold_instance_for_test(
        &self,
        ready: tokio::sync::oneshot::Sender<()>,
        waiting: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        let _guard = self.instance.plugin.lock().unwrap();
        *self.instance.waiting.lock().unwrap() = Some(waiting);
        ready.send(()).unwrap();
        let _ = release.recv();
    }
    #[cfg(test)]
    pub(crate) fn guest_calls_for_test(&self) -> usize {
        self.instance
            .guest_calls
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Test-only host import blocks INSIDE the real guest invocation. Its state
    /// belongs to this exact loaded instance, not a global name-based map.
    #[cfg(test)]
    pub(crate) fn block_guest_for_test(
        &self,
        entered: tokio::sync::oneshot::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        *self.instance.guest_barrier.lock().unwrap() = Some((entered, release));
    }

    pub(crate) fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    pub(crate) fn export(&self) -> &str {
        &self.export
    }

    /// Identity checks only; neither operation resolves a name or calls a guest.
    pub(crate) fn matches_mount(&self, mount: &WasmMountIdentity) -> bool {
        Arc::ptr_eq(&self.instance, &mount.instance)
    }

    pub(crate) fn same_binding(&self, other: &Self) -> bool {
        self.plugin_id == other.plugin_id
            && self.export == other.export
            && Arc::ptr_eq(&self.instance, &other.instance)
    }

    pub(crate) fn context_effect_free(&self) -> bool {
        self.instance.context_effect_free
    }

    pub(crate) fn context_declaration(
        &self,
        id: &str,
    ) -> Option<&crate::extension::capability::ContextDeclaration> {
        self.instance
            .context_declarations
            .iter()
            .find(|declaration| {
                declaration.descriptor.id == id && declaration.handler == self.export
            })
    }
}

/// Opaque identity of one actually mounted WASM plugin instance.
///
/// The only way to obtain one is [`WasmRuntime::mounted_instance`], which
/// clones the `Arc` the runtime's own map holds; the field is private, so no
/// caller can construct an identity that names an instance the runtime did
/// not mount, and no export needs to exist for a module to have one — a
/// service-only module has a lifetime too. Holding the identity keeps that
/// instance's VM allocation alive until the holder releases it (the same
/// trade-off [`WasmBinding`] already makes), but grants no execution after
/// unmount and promises no immediate deallocation.
#[derive(Clone)]
pub(crate) struct WasmMountIdentity {
    instance: Arc<LoadedWasmPlugin>,
}

impl WasmMountIdentity {
    pub(crate) fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.instance, &other.instance)
    }
}

impl Drop for LoadedWasmPlugin {
    fn drop(&mut self) {
        let plugin = match self.plugin.get_mut() {
            Ok(plugin) => plugin,
            Err(error) => error.into_inner(),
        };
        drop(plugin.take());
        #[cfg(test)]
        if let Some(receipt) = &self.instance_receipt {
            receipt.mark_dropped();
        }
    }
}

impl WasmRuntime {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn with_probe(probe: crate::extension::loader::WasmLoadProbe) -> Self {
        Self {
            plugins: HashMap::new(),
            probe: Some(probe),
        }
    }

    /// Load a WASM plugin.
    ///
    /// Installs a [`DenyAllSecretResolver`] as the secret resolver — the
    /// plugin can declare `http.credentials` but they will be no-ops until a
    /// caller installs a real resolver via
    /// [`WasmCapabilityKernel::with_secret_resolver`] (call
    /// [`Self::load_plugin_with_resolver`] with `Some(resolver)` to do so).
    pub fn load_plugin(&mut self, manifest: &PluginManifest) -> Result<(), ExtensionError> {
        self.load_plugin_with_resolver(manifest, None)
    }

    /// Load a WASM plugin with an optional host-side secret resolver.
    ///
    /// When `resolver` is `None`, the kernel falls back to
    /// [`DenyAllSecretResolver`] — outbound `http_fetch` calls then bypass
    /// credential injection and the plugin must supply its own
    /// `Authorization` header (the legacy behaviour). When the resolver is
    /// `Some`, `inject_credential` runs host-side and the plugin guest never
    /// sees the secret value.
    pub fn load_plugin_with_resolver(
        &mut self,
        manifest: &PluginManifest,
        resolver: Option<Arc<dyn SecretResolver>>,
    ) -> Result<(), ExtensionError> {
        self.load_plugin_with(manifest, resolver, &serde_json::Value::Null)
    }

    /// Say out loud that a plugin's declared credentials cannot work.
    ///
    /// Host-side credential injection is fully implemented and has no
    /// production caller that installs a resolver, so every
    /// `[capabilities.http.credentials]` binding turns the plugin's
    /// `http_fetch` to that host into a guaranteed `secret not found` error.
    /// Without this line the author discovers it at runtime, from an error
    /// that names a secret rather than the missing wire.
    ///
    /// A warning rather than a refusal: the plugin's other capabilities work,
    /// and refusing to load it would be a larger change than the gap
    /// justifies.
    fn warn_if_credentials_are_unreachable(
        manifest: &PluginManifest,
        capabilities: &WasmCapabilities,
    ) {
        let declared = capabilities
            .http
            .as_ref()
            .map_or(0, |http| http.credentials.len());
        if declared == 0 {
            return;
        }
        warn!(
            plugin = %manifest.id,
            bindings = declared,
            "plugin declares http credentials, but no host secret resolver is installed — \
             every request matching those bindings will fail with `secret not found`. \
             See extension::runtime::wasm::secret_resolver for what connecting it requires."
        );
    }

    /// Load a WASM plugin with a secret resolver and the operator's stored
    /// configuration.
    ///
    /// `settings` reaches the guest through Extism's config map, which is the
    /// mechanism `extism_pdk::config::get` reads — so a plugin author writes
    /// `config::get("api_key")` and gets the value the operator set, with no
    /// Aleph-specific host function. Passing it at build time (rather than as
    /// a call argument) is what makes it available during the guest's own
    /// initialisation.
    ///
    /// A non-object `settings` (including the `Null` the two-argument form
    /// passes) means "no configuration", not an error: a plugin with no
    /// `config_schema` must load exactly as it did before this existed.
    /// Check that a plugin's guest module would load, without running it.
    ///
    /// Reads the entry file, validates the VM limits and compiles the module;
    /// nothing is instantiated, so no guest code (not even a `start` section)
    /// runs and no host import is called. A reload runs this before tearing
    /// down the running version. Not caught here: a module that compiles but
    /// fails to link or instantiate (e.g. an unknown host import).
    pub(crate) fn preflight_module(manifest: &PluginManifest) -> Result<(), ExtensionError> {
        let wasm_bytes = Self::read_guest_module(manifest)?;
        let limits = manifest.wasm_resource_limits.clone().unwrap_or_default();
        let (pages, fuel) = Self::checked_vm_limits(&limits)?;
        let extism_manifest = ExtismManifest::new([Wasm::data(wasm_bytes)]).with_memory_max(pages);
        extism::CompiledPlugin::new(Self::plugin_builder(extism_manifest, fuel))
            .map(|_| ())
            .map_err(|e| ExtensionError::Runtime(format!("Failed to compile WASM: {e}")))
    }

    fn plugin_builder(manifest: ExtismManifest, fuel: u64) -> PluginBuilder<'static> {
        let builder = PluginBuilder::new(manifest).with_fuel_limit(fuel);
        // Parallel tests can remove a temporary HOME during cache initialization.
        #[cfg(test)]
        let builder = builder.with_cache_disabled();
        // On macOS, interrupted Mach receives can abort the host during Git
        // subprocess activity. Use Wasmtime's Unix trap handler for both paths.
        #[cfg(target_os = "macos")]
        let builder = {
            let mut config = wasmtime::Config::new();
            config.macos_use_mach_ports(false);
            builder.with_wasmtime_config(config)
        };
        builder
    }

    fn read_guest_module(manifest: &PluginManifest) -> Result<Vec<u8>, ExtensionError> {
        let wasm_path = manifest.entry_path()?;
        if !wasm_path.exists() {
            return Err(ExtensionError::Runtime(format!(
                "WASM file not found: {wasm_path:?}"
            )));
        }
        info!("Reading WASM plugin: {} from {:?}", manifest.id, wasm_path);
        std::fs::read(&wasm_path).map_err(|error| {
            ExtensionError::Runtime(format!("Failed to read WASM file {wasm_path:?}: {error}"))
        })
    }

    /// Memory pages (64 KiB each; `memory_mb` is MiB) and fuel, both required
    /// to be positive.
    fn checked_vm_limits(limits: &WasmResourceLimits) -> Result<(u32, u64), ExtensionError> {
        let pages = limits
            .memory_mb
            .checked_mul(16)
            .filter(|pages| *pages > 0)
            .ok_or_else(|| {
                ExtensionError::Runtime(
                    "WASM memory limit must be positive and fit in pages".into(),
                )
            })?;
        if limits.fuel == 0 {
            return Err(ExtensionError::Runtime(
                "WASM fuel limit must be positive".into(),
            ));
        }
        Ok((pages, limits.fuel))
    }

    pub fn load_plugin_with(
        &mut self,
        manifest: &PluginManifest,
        resolver: Option<Arc<dyn SecretResolver>>,
        settings: &serde_json::Value,
    ) -> Result<(), ExtensionError> {
        self.load_plugin_at(&manifest.id, manifest, resolver, settings)
    }

    pub(crate) fn load_plugin_at(
        &mut self,
        runtime_key: &str,
        manifest: &PluginManifest,
        resolver: Option<Arc<dyn SecretResolver>>,
        settings: &serde_json::Value,
    ) -> Result<(), ExtensionError> {
        let wasm_bytes = Self::read_guest_module(manifest)?;
        #[cfg(test)]
        if let Some(probe) = &self.probe {
            probe.record_guest_read(wasm_bytes.len());
        }

        // Parse capabilities from manifest (default = zero permissions)
        let capabilities = manifest.wasm_capabilities.clone().unwrap_or_default();
        let limits = manifest.wasm_resource_limits.clone().unwrap_or_default();
        let call_timeout = std::time::Duration::from_secs(limits.timeout_secs);
        // Validated before anything is built, so a bad limit fails the load
        // the same way the reload preflight does.
        let (pages, fuel) = Self::checked_vm_limits(&limits)?;

        // Build the per-plugin kernel. The resolver is installed via the
        // builder so the kernel can be cloned freely; the default
        // deny-all resolver preserves the legacy "plugin supplies its own
        // credentials" behaviour when no resolver is provided.
        let resolver: Arc<dyn SecretResolver> = match resolver {
            Some(r) => r,
            None => {
                Self::warn_if_credentials_are_unreachable(manifest, &capabilities);
                Arc::new(DenyAllSecretResolver)
            }
        };
        let kernel = Arc::new(
            WasmCapabilityKernel::new(manifest.id.clone(), capabilities, limits)
                .with_secret_resolver(resolver),
        );

        let has_contexts = manifest
            .aleph_extensions
            .as_ref()
            .is_some_and(|extensions| !extensions.contexts.is_empty());
        // Create host state for Extism UserData. Context guests receive only
        // the audited host imports; WASI stdout/stderr and ambient I/O are not
        // part of their authority, even when an ordinary plugin enables WASI.
        let host_state = UserData::new(host_functions::HostState {
            kernel: kernel.clone(),
            workspace_root: manifest.root_dir.clone(),
            suppress_guest_logs: has_contexts,
        });

        // Enforce a wall-clock deadline on guest execution: this is
        // marketplace-supplied untrusted code, so an infinite loop must not
        // run forever. Extism interrupts the call once the deadline is hit
        // (the plugin instance cannot continue afterwards and must be
        // reloaded).
        let mut extism_manifest =
            ExtismManifest::new([Wasm::data(wasm_bytes)]).with_timeout(call_timeout);
        // WASM pages are 64 KiB; memory_mb is measured in MiB. Apply the
        // mounted limits to the VM, not just the host kernel — for every
        // plugin, context guests or not: an ordinary marketplace plugin is
        // untrusted code too and must not be able to allocate the default
        // 4 GiB or spin without fuel.
        extism_manifest = extism_manifest.with_memory_max(pages);

        // The operator's configuration, as Extism config keys. Scalars are
        // passed in their natural spelling and structured values as JSON, so
        // `config::get("api_key")` returns the string an operator typed rather
        // than a quoted one.
        if let serde_json::Value::Object(map) = settings {
            for (key, value) in map {
                let rendered = match value {
                    serde_json::Value::String(s) => s.clone(),
                    serde_json::Value::Null => continue,
                    other => other.to_string(),
                };
                extism_manifest = extism_manifest.with_config_key(key, rendered);
            }
        }

        let mut builder = Self::plugin_builder(extism_manifest, fuel)
            .with_wasi(!has_contexts)
            .with_function(
                "log",
                [PTR, PTR],
                [],
                host_state.clone(),
                host_functions::host_log,
            )
            .with_function(
                "now_millis",
                [],
                [PTR],
                host_state.clone(),
                host_functions::host_now_millis,
            )
            .with_function(
                "workspace_read",
                [PTR],
                [PTR],
                host_state.clone(),
                host_functions::host_workspace_read,
            )
            .with_function(
                "secret_exists",
                [PTR],
                [PTR],
                host_state.clone(),
                host_functions::host_secret_exists,
            )
            .with_function(
                "http_fetch",
                [PTR],
                [PTR],
                host_state,
                host_functions::host_http_fetch,
            );
        if has_contexts {
            let debug = extism::DebugOptions {
                coredump: None,
                memdump: None,
                ..Default::default()
            };
            builder = builder.with_debug_options(debug);
            // Extism installs these independently of our `log` import. Its
            // linker explicitly permits namespaced host functions to shadow
            // builtins, so raw context cannot escape through PDK logging.
            for name in [
                "log_warn",
                "log_info",
                "log_debug",
                "log_error",
                "log_trace",
            ] {
                builder = builder.with_function_in_namespace(
                    "extism:host/env",
                    name,
                    [PTR],
                    [],
                    UserData::new(()),
                    |plugin, input, _, _| {
                        let Some(extism::Val::I64(offset)) = input.first() else {
                            return Ok(());
                        };
                        if let Some(handle) = plugin.memory_handle(*offset as u64) {
                            plugin.memory_free(handle)?;
                        }
                        Ok(())
                    },
                );
            }
        }
        #[cfg(test)]
        let guest_barrier: Arc<Mutex<Option<GuestBarrier>>> = Arc::new(Mutex::new(None));
        #[cfg(test)]
        {
            builder = builder.with_function(
                "b3_test_barrier",
                [],
                [],
                UserData::new(guest_barrier.clone()),
                |_, _, _, data| {
                    let state = data.get()?;
                    let gate = state.lock().unwrap().clone();
                    let barrier = gate.lock().unwrap().take();
                    if let Some((entered, release)) = barrier {
                        let _ = entered.send(());
                        release.recv()?;
                    }
                    Ok(())
                },
            );
        }
        let plugin = builder
            .build()
            .map_err(|e| ExtensionError::Runtime(format!("Failed to load WASM: {e}")))?;

        let context_declarations = manifest
            .aleph_extensions
            .as_ref()
            .map(|ext| ext.contexts.clone())
            .unwrap_or_default();
        let loaded = Arc::new(LoadedWasmPlugin {
            #[cfg(test)]
            guest_calls: Default::default(),
            #[cfg(test)]
            waiting: Default::default(),
            plugin: Mutex::new(Some(plugin)),
            kernel: kernel.clone(),
            #[cfg(test)]
            guest_barrier,
            #[cfg(test)]
            instance_receipt: self
                .probe
                .as_ref()
                .map(crate::extension::loader::WasmLoadProbe::record_instance),
            context_declarations,
            hook_exports: manifest
                .hooks_v2
                .iter()
                .flatten()
                .filter_map(|hook| hook.handler.clone())
                .collect(),
            context_effect_free: super::super::context_adapter::require_no_ambient_authority(
                manifest,
            )
            .is_ok()
                && (settings.is_null() || settings.as_object().is_some_and(|map| map.is_empty())),
        });

        self.plugins.insert(runtime_key.to_owned(), loaded);

        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn instance_receipt(
        &self,
        plugin_id: &str,
    ) -> Option<crate::extension::loader::WasmInstanceReceipt> {
        self.plugins
            .get(plugin_id)
            .and_then(|instance| instance.instance_receipt.clone())
    }

    /// Unload a plugin
    pub fn unload_plugin(&mut self, plugin_id: &str) -> bool {
        self.plugins.remove(plugin_id).is_some()
    }

    /// Capture the identity of the instance currently mounted under
    /// `plugin_id`, reading only the actual map — never names, exports, or
    /// metadata. `None` when nothing is mounted under that id.
    pub(crate) fn mounted_instance(&self, plugin_id: &str) -> Option<WasmMountIdentity> {
        self.plugins
            .get(plugin_id)
            .map(|instance| WasmMountIdentity {
                instance: Arc::clone(instance),
            })
    }

    /// Remove the entry for `plugin_id` only while the map still holds the
    /// exact instance `identity` was captured from. Returns `true` when this
    /// call performed the removal; a stale or absent identity removes
    /// nothing, so a late disposer can never evict a same-id replacement.
    pub(crate) fn remove_if_current(
        &mut self,
        plugin_id: &str,
        identity: &WasmMountIdentity,
    ) -> bool {
        let is_current = self
            .plugins
            .get(plugin_id)
            .is_some_and(|current| Arc::ptr_eq(current, &identity.instance));
        if is_current {
            self.plugins.remove(plugin_id);
        }
        is_current
    }

    /// Check if a plugin is loaded
    #[must_use]
    pub fn is_loaded(&self, plugin_id: &str) -> bool {
        self.plugins.contains_key(plugin_id)
    }

    pub(crate) fn bind(
        &self,
        plugin_id: &str,
        export: &str,
    ) -> Result<WasmBinding, ExtensionError> {
        let instance = self
            .plugins
            .get(plugin_id)
            .ok_or_else(|| ExtensionError::PluginNotFound(plugin_id.to_string()))?;

        let plugin = instance
            .plugin
            .lock()
            .map_err(|e| ExtensionError::Runtime(format!("Failed to lock plugin: {e}")))?;
        if !plugin
            .as_ref()
            .is_some_and(|plugin| plugin.function_exists(export))
        {
            return Err(ExtensionError::Runtime(format!(
                "WASM export not found: {export}"
            )));
        }
        drop(plugin);

        Ok(WasmBinding {
            plugin_id: plugin_id.to_string(),
            export: export.to_string(),
            instance: Arc::clone(instance),
        })
    }

    pub(crate) fn bind_hook(
        &self,
        plugin_id: &str,
        export: &str,
    ) -> Result<WasmBinding, ExtensionError> {
        let instance = self
            .plugins
            .get(plugin_id)
            .ok_or_else(|| ExtensionError::PluginNotFound(plugin_id.into()))?;
        if !instance.hook_exports.contains(export) {
            return Err(ExtensionError::Runtime(format!(
                "undeclared WASM hook export: {export}"
            )));
        }
        self.bind(plugin_id, export)
    }

    pub(crate) fn binding_is_current(&self, binding: &WasmBinding) -> bool {
        self.plugins
            .get(&binding.plugin_id)
            .is_some_and(|current| Arc::ptr_eq(current, &binding.instance))
    }

    #[cfg(test)]
    pub(crate) fn call_bound(
        &self,
        binding: &WasmBinding,
        input: WasmToolInput,
    ) -> Result<WasmToolOutput, ExtensionError> {
        self.call_bound_checked(binding, input, || Ok(()))
    }

    pub(crate) fn call_bound_checked(
        &self,
        binding: &WasmBinding,
        input: WasmToolInput,
        before_guest: impl FnOnce() -> Result<(), ExtensionError>,
    ) -> Result<WasmToolOutput, ExtensionError> {
        let mounted = self
            .plugins
            .get(&binding.plugin_id)
            .ok_or_else(|| ExtensionError::PluginNotFound(binding.plugin_id.clone()))?;
        if !Arc::ptr_eq(mounted, &binding.instance) {
            return Err(ExtensionError::Runtime(format!(
                "WASM binding no longer mounted: {}",
                binding.plugin_id
            )));
        }

        Self::call_loaded(
            mounted,
            &binding.plugin_id,
            &binding.export,
            input,
            before_guest,
        )
    }

    /// Call a tool handler in a WASM plugin
    pub fn call_tool(
        &self,
        plugin_id: &str,
        handler: &str,
        input: WasmToolInput,
    ) -> Result<WasmToolOutput, ExtensionError> {
        let loaded = self
            .plugins
            .get(plugin_id)
            .ok_or_else(|| ExtensionError::PluginNotFound(plugin_id.to_string()))?;

        Self::call_loaded(loaded, plugin_id, handler, input, || Ok(()))
    }

    fn call_loaded(
        loaded: &LoadedWasmPlugin,
        plugin_id: &str,
        handler: &str,
        input: WasmToolInput,
        before_guest: impl FnOnce() -> Result<(), ExtensionError>,
    ) -> Result<WasmToolOutput, ExtensionError> {
        let input_json = serde_json::to_string(&input)
            .map_err(|e| ExtensionError::Runtime(format!("Failed to serialize input: {e}")))?;

        debug!(plugin = plugin_id, handler, "Calling WASM handler");
        #[cfg(test)]
        if let Some(waiting) = loaded.waiting.lock().unwrap().take() {
            let _ = waiting.send(());
        }
        let mut plugin = loaded
            .plugin
            .lock()
            .map_err(|error| ExtensionError::Runtime(format!("Failed to lock plugin: {error}")))?;

        let plugin = plugin
            .as_mut()
            .ok_or_else(|| ExtensionError::Runtime("WASM plugin instance unavailable".into()))?;
        // The instance mutex is the last queue before the guest sees input.
        // The check must never wait for a registry lock or perform I/O.
        before_guest()?;
        #[cfg(test)]
        loaded
            .guest_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        loaded.kernel.reset_per_execution_counters();

        let result = plugin
            .call::<&str, &str>(handler, &input_json)
            .map_err(|e| ExtensionError::Runtime(format!("WASM call failed: {e}")))?;

        let output: WasmToolOutput = serde_json::from_str(result)
            .map_err(|e| ExtensionError::Runtime(format!("Failed to parse output: {e}")))?;

        Ok(output)
    }

    /// Get list of loaded plugin IDs
    #[must_use]
    pub fn loaded_plugins(&self) -> Vec<String> {
        self.plugins.keys().cloned().collect()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) mod guest_fixture;

    use super::*;
    use crate::extension::types::PluginKind;
    use std::path::PathBuf;

    #[test]
    fn guest_calls_reset_execution_counters_but_preserve_rate_limit() {
        let directory = tempfile::tempdir().unwrap();
        let mut manifest = guest_fixture::manifest_with_guest(
            directory.path(),
            "counter-reset",
            guest_fixture::PAYLOAD_A,
        );
        manifest.wasm_resource_limits = Some(limits::WasmResourceLimits {
            max_http_calls: 1,
            max_log_entries: 1,
            ..Default::default()
        });
        manifest.wasm_capabilities = Some(capabilities::WasmCapabilities {
            http: Some(capabilities::HttpCapability {
                rate_limit: Some(capabilities::RateLimit {
                    requests_per_minute: 1,
                    requests_per_hour: 1,
                }),
                allowlist: vec![],
                credentials: vec![],
                timeout_secs: 30,
                max_request_bytes: 1024,
                max_response_bytes: 2048,
            }),
            ..Default::default()
        });
        let mut runtime = WasmRuntime::new();
        runtime.load_plugin(&manifest).unwrap();
        let binding = runtime.bind(&manifest.id, guest_fixture::HANDLER).unwrap();
        let kernel = &binding.instance.kernel;
        kernel.check_rate_limit().unwrap();
        for _ in 0..2 {
            kernel.check_http_limit().unwrap();
            assert!(kernel.check_http_limit().is_err());
            kernel.log("info", "per-execution log").unwrap();
            assert!(kernel.log("info", "over limit").is_err());
            runtime
                .call_bound(
                    &binding,
                    WasmToolInput {
                        name: "test".into(),
                        arguments: serde_json::json!({}),
                    },
                )
                .unwrap();
            assert!(kernel.check_rate_limit().is_err());
        }
        kernel.check_http_limit().unwrap();
        kernel.log("info", "reset after final guest call").unwrap();
    }

    #[test]
    fn test_wasm_runtime_not_found() {
        let mut runtime = WasmRuntime::new();
        let manifest = PluginManifest::new(
            "test".to_string(),
            "Test".to_string(),
            PluginKind::Wasm,
            PathBuf::from("nonexistent.wasm"),
        );

        let result = runtime.load_plugin(&manifest);
        assert!(result.is_err());
    }

    #[test]
    fn test_wasm_runtime_call_not_loaded() {
        let runtime = WasmRuntime::new();
        let input = WasmToolInput {
            name: "test".to_string(),
            arguments: serde_json::json!({}),
        };

        let result = runtime.call_tool("nonexistent", "handler", input);
        assert!(result.is_err());
    }

    #[test]
    fn test_wasm_runtime_loaded_plugins_empty() {
        let runtime = WasmRuntime::new();
        assert!(runtime.loaded_plugins().is_empty());
    }

    #[test]
    fn test_wasm_runtime_is_loaded_returns_false() {
        let runtime = WasmRuntime::new();
        assert!(!runtime.is_loaded("any-plugin"));
    }

    #[test]
    fn test_wasm_runtime_unload_returns_false() {
        let mut runtime = WasmRuntime::new();
        assert!(!runtime.unload_plugin("any-plugin"));
    }

    #[test]
    fn ordinary_plugin_vm_enforces_the_mounted_memory_limit() {
        use self::guest_fixture::{
            call_guest_raw, manifest_with_guest, write_memory_probe_guest, PAYLOAD_A,
        };

        let directory = tempfile::tempdir().unwrap();
        let mut manifest = manifest_with_guest(directory.path(), "ordinary", PAYLOAD_A);
        manifest.wasm_resource_limits = Some(WasmResourceLimits {
            memory_mb: 10,
            fuel: 1_000_000_000,
            timeout_secs: 2,
            ..Default::default()
        });
        write_memory_probe_guest(&manifest.entry_path().unwrap(), 32 * 1024 * 1024);
        let mut runtime = WasmRuntime::new();
        runtime.load_plugin(&manifest).unwrap();
        assert!(
            call_guest_raw(&runtime, &manifest.id).is_err(),
            "ordinary guest allocated 32 MiB despite its mounted 10 MiB VM limit"
        );
    }
}
