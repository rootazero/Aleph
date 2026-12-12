//! `live_apply` — push a persisted config change onto the running runtime.
//!
//! [`ReloadImpact`](super::ReloadImpact) *claims* which sections take effect
//! without a restart. This module is what makes the claim true. Before it
//! existed the two lived apart: the claim was attached to every write surface
//! (the `self_config` tool response, the `config.patch` RPC response), while
//! the hot-apply was hand-inlined in exactly one of them. A Panel user who
//! patched `route.mode` over `config.patch` was told "takes effect on the next
//! prompt, no restart needed" and got a running failover chain that had never
//! heard of the change; `execution` was worse still — its hot-apply was
//! missing from `rollback` too, so undoing a concurrency change left the old
//! caps installed under a response saying otherwise.
//!
//! Two rules follow, and both are enforced by tests here:
//!
//! 1. **The table that says "live" and the code that makes it live are the
//!    same table.** [`ReloadImpact::LIVE_SECTIONS`] drives the match below,
//!    and [`tests::every_live_section_has_an_apply_arm`] fails if a section is
//!    declared live with nothing to apply it (or vice versa).
//! 2. **A claim is downgraded when the action did not happen.** The live
//!    handles are process-global `OnceLock`s registered at boot; in a CLI
//!    process, a test, or before the failover chain is assembled they are
//!    absent, and "hot-applied" would be a lie. [`apply_live_sections`]
//!    returns what actually landed so the caller can classify honestly
//!    ([`classify_verified`]).
//!
//! Layering note: `config` reaching into `providers` / `gateway` inverts the
//! usual direction. It is deliberate and narrow — both targets are
//! process-global handles that exist *precisely* to be poked from wherever a
//! config write lands, and both are no-ops when unregistered. The alternative
//! (every write surface re-implementing the poke) is the arrangement that
//! produced the bug.

pub(crate) const SUBAGENTS_TARGET: &str = "execution.subagents_enabled";

use super::reload_impact::{
    dotted_prefix_matches, live_target_for, ReloadImpact, LIVE_SECTIONS, LIVE_SUBSECTIONS,
};
use super::{Config, TerminalConfig};
use crate::capability::tool_adapters::TerminalCapabilitySource;
use crate::gateway::browser_provider::{BrowserProviderApply, BrowserProviderDesired};
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::pty::provider::TerminalConfigReceipt;
use crate::gateway::pty::TerminalResidual;
use crate::sync_primitives::Arc;

pub(crate) const COMPUTER_USE_TARGET: &str = "policies.computer_use";
pub(crate) const VOICE_ENABLE_TARGET: &str = "voice.enabled";

use crate::gateway::desktop_capability::provider::{ComputerUseProvider, ComputerUseStatus};
use std::sync::{OnceLock, RwLock, Weak};

use crate::gateway::voice::provider::VoiceProviderSupervisor;

static COMPUTER_USE_PROVIDER: OnceLock<RwLock<Weak<ComputerUseProvider>>> = OnceLock::new();
static VOICE_PROVIDER: OnceLock<RwLock<Weak<VoiceProviderSupervisor>>> = OnceLock::new();

/// Bind live config writes to the voice provider owned by Gateway startup.
pub fn install_voice_provider(provider: &Arc<VoiceProviderSupervisor>) {
    *VOICE_PROVIDER
        .get_or_init(|| RwLock::new(Weak::new()))
        .write()
        .unwrap() = Arc::downgrade(provider);
}

pub(crate) fn voice_provider() -> Option<Arc<VoiceProviderSupervisor>> {
    VOICE_PROVIDER.get()?.read().unwrap().upgrade()
}

/// Register the canonical provider. Startup resources retain its strong owner.
pub fn install_computer_use_provider(provider: Arc<ComputerUseProvider>) {
    install_computer_use_provider_weak(Arc::downgrade(&provider));
}

/// Install without extending the lifetime of the startup-owned provider.
pub fn install_computer_use_provider_weak(provider: Weak<ComputerUseProvider>) {
    *COMPUTER_USE_PROVIDER
        .get_or_init(|| RwLock::new(Weak::new()))
        .write()
        .unwrap() = provider;
}

pub(crate) fn computer_use_provider() -> Option<Arc<ComputerUseProvider>> {
    COMPUTER_USE_PROVIDER.get()?.read().unwrap().upgrade()
}

pub fn computer_use_status() -> Option<ComputerUseStatus> {
    computer_use_provider().map(|provider| provider.snapshot())
}

/// Project only canonical state; desired and active revision may intentionally differ.
pub fn computer_use_runtime_projection() -> serde_json::Value {
    computer_use_status().map_or(serde_json::Value::Null, |status| {
        serde_json::json!({
            "intent": { "enabled": status.intent.enabled, "revision": status.intent.revision },
            "active_revision": status.active_revision,
            "generation": status.generation,
            "ready": status.ready,
            "residual": status.residual.map(|residual| residual.to_string()),
            "unsettled_targets": crate::builtin_tools::desktop::unsettled_target_count(),
        })
    })
}

pub(crate) async fn reconcile_computer_use(
    config: &super::types::policies::ComputerUseConfig,
) -> Result<bool, String> {
    reconcile_computer_use_with_provider(config, computer_use_provider()).await
}

async fn reconcile_computer_use_with_provider(
    config: &super::types::policies::ComputerUseConfig,
    provider: Option<Arc<ComputerUseProvider>>,
) -> Result<bool, String> {
    match provider {
        Some(provider) => {
            provider
                .reconcile(config.into())
                .await
                .map_err(|error| error.to_string())?;
            // A newer reconciliation may have superseded this request.
            let status = provider.snapshot();
            Ok(status.intent == config.into()
                && status.residual.is_none()
                && (config.enabled || status.generation.is_none()))
        }
        None => Ok(false),
    }
}

pub(crate) async fn computer_use_landed(
    config: &super::types::policies::ComputerUseConfig,
) -> bool {
    match reconcile_computer_use(config).await {
        Ok(applied) => applied,
        Err(error) => {
            tracing::warn!(%error, "Computer Use live application did not complete");
            false
        }
    }
}

use crate::sandbox::{config::SandboxConfig, provider::SandboxProvider};

pub(crate) const SANDBOX_TARGET: &str = "sandbox";
pub(crate) const TERMINAL_TARGET: &str = "policies.terminal";
pub(crate) const BROWSER_POLICY_TARGET: &str = "policies.browser";
pub(crate) const BROWSER_SETTINGS_TARGET: &str = "general.browser";
pub(crate) const GRAPH_RECOMPUTE_TARGET: &str = "memory.dreaming.graph_recompute";
pub(crate) const SKILLS_PROVIDER_TARGET: &str = "skills.provider";
pub(crate) const MCP_PROVIDER_TARGET: &str = "mcp_provider";
pub(crate) const MCP_EXPOSE_TARGET: &str = "mcp_server.expose";

pub(crate) async fn reconcile_skills_provider(
    config: &Config,
) -> Result<bool, crate::skill::provider::SkillProviderError> {
    let Some(provider) = crate::skill::provider::current() else {
        return Ok(false);
    };
    provider.reconcile(config.skills.provider.clone()).await
}

pub(crate) fn browser_changed_targets(before: &Config, after: &Config) -> Vec<&'static str> {
    let mut targets = Vec::new();
    if before.policies.browser != after.policies.browser {
        targets.push(BROWSER_POLICY_TARGET);
    }
    if !BrowserProviderDesired::same_settings(&before.general.browser, &after.general.browser) {
        targets.push(BROWSER_SETTINGS_TARGET);
    }
    targets
}

pub(crate) async fn browser_landed(
    apply: Option<BrowserProviderApply>,
    targets: Vec<&'static str>,
    applied: &mut Vec<&'static str>,
    warnings: &mut Vec<String>,
) {
    if let Some(apply) = apply {
        match apply.wait().await {
            Some(receipt) if receipt.applied => applied.extend(targets),
            Some(receipt) => warnings.push(format!(
                "Browser settings were saved. Runtime application is unconfirmed: {}",
                receipt
                    .error
                    .map_or_else(|| "unknown outcome".into(), |error| error.to_string()),
            )),
            None => {
                warnings.push("Browser settings were saved. The runtime receipt was lost.".into())
            }
        }
    }
}

pub(crate) struct SandboxLiveApply(
    Option<tokio::task::JoinHandle<Result<(), crate::sandbox::SandboxError>>>,
);

impl SandboxLiveApply {
    pub(crate) async fn wait(self) -> Result<(), String> {
        let receipt = self
            .0
            .ok_or_else(|| "sandbox provider is not mounted".to_owned())?;
        receipt
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())
    }
}

pub(crate) fn sandbox_selection_changed(before: &SandboxConfig, after: &SandboxConfig) -> bool {
    before.enabled != after.enabled || before.provider_revision != after.provider_revision
}

pub(crate) fn submit_sandbox_live(
    config: &SandboxConfig,
    owner: Option<&Arc<SandboxProvider>>,
) -> SandboxLiveApply {
    SandboxLiveApply(
        owner.map(|owner| owner.submit_selection(config.enabled, config.provider_revision.clone())),
    )
}

pub(crate) struct TerminalLiveApply(
    Result<Option<TerminalConfigReceipt>, TerminalResidual>,
    bool,
);

impl TerminalLiveApply {
    pub(crate) fn immediate(landed: bool) -> Self {
        Self(Ok(None), landed)
    }

    pub(crate) async fn wait(self) -> Result<bool, TerminalResidual> {
        match self.0? {
            Some(receipt) => receipt.wait().await.map(|()| true),
            None => Ok(self.1),
        }
    }
}

pub(crate) fn submit_terminal_live(
    terminal: &TerminalConfig,
    event_bus: Option<&Arc<GatewayEventBus>>,
    source: Option<&Arc<TerminalCapabilitySource>>,
    explicit_reload: bool,
) -> TerminalLiveApply {
    let receipt = match (source, event_bus) {
        (Some(source), Some(_)) => source.submit_terminal_config(terminal, explicit_reload),
        (Some(source), None) if !terminal.enabled => {
            let receipt = source.submit_terminal_shutdown();
            source.update_idle_timeout(terminal.idle_timeout_seconds);
            receipt
        }
        _ => Ok(None),
    };
    TerminalLiveApply(receipt, !terminal.enabled)
}

/// Hot-apply the sections of `cfg` named by `top_sections` onto the running
/// runtime, returning the sections that actually landed.
///
/// `top_sections` are top-level `config.toml` section names (the
/// `applied_sections` of a patch, or every live section after a whole-file
/// rollback). Unknown / non-live names are ignored — this function never
/// decides *whether* a section is live, it only executes the table.
///
/// A declared-live section whose runtime handle is absent is logged and
/// omitted from the return value; it is NOT reported as a separate list,
/// because "declared live minus applied" already says it and a field nobody
/// reads is a field that will eventually be wrong.
pub async fn apply_live_sections(
    cfg: &Config,
    top_sections: &[&str],
    event_bus: Option<&Arc<GatewayEventBus>>,
    terminal_source: Option<&Arc<TerminalCapabilitySource>>,
) -> Vec<&'static str> {
    let voice = submit_voice_live(cfg, top_sections);
    let mut applied = apply_live_sections_without_terminal(cfg, top_sections);
    if voice_landed(voice).await {
        applied.push(VOICE_ENABLE_TARGET);
    }
    let requested = top_sections
        .iter()
        .any(|section| dotted_prefix_matches(section, TERMINAL_TARGET));
    if requested
        && terminal_landed(submit_terminal_live(
            &cfg.effective_terminal(),
            event_bus,
            terminal_source,
            false,
        ))
        .await
    {
        applied.push(TERMINAL_TARGET);
    }
    if top_sections
        .iter()
        .any(|section| dotted_prefix_matches(section, COMPUTER_USE_TARGET))
        && computer_use_landed(&cfg.policies.computer_use).await
    {
        applied.push(COMPUTER_USE_TARGET);
    }
    applied
}

pub(crate) fn submit_voice_live(
    cfg: &Config,
    requested: &[&str],
) -> Option<Arc<VoiceProviderSupervisor>> {
    if !requested
        .iter()
        .any(|section| dotted_prefix_matches(section, VOICE_ENABLE_TARGET))
    {
        return None;
    }
    let provider = voice_provider()?;
    match provider.set_enabled(cfg.voice_local.enabled) {
        Ok(()) => Some(provider),
        Err(error) => {
            tracing::warn!(%error, "voice live application was refused");
            None
        }
    }
}

pub(crate) async fn voice_landed(provider: Option<Arc<VoiceProviderSupervisor>>) -> bool {
    let Some(provider) = provider else {
        return false;
    };
    match provider.wait_while_disabling().await {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "voice live application did not complete");
            false
        }
    }
}

pub(crate) async fn terminal_landed(apply: TerminalLiveApply) -> bool {
    match apply.wait().await {
        Ok(landed) => landed,
        Err(error) => {
            tracing::warn!(%error, "terminal live application did not complete");
            false
        }
    }
}

pub(crate) fn apply_live_sections_without_terminal(
    cfg: &Config,
    top_sections: &[&str],
) -> Vec<&'static str> {
    let mut applied = Vec::new();

    for target in LIVE_SECTIONS.iter().chain(LIVE_SUBSECTIONS.iter()) {
        // A target is requested by its own exact name — how the whole-config
        // callers pass it, via `reload_impact::live_targets()` — or by a
        // coarser ancestor: the single-patch caller (`patcher.rs`) only ever
        // knows the *top-level* section of the path it patched, so a write
        // to "policies.spend.per_user_usd" reaches this function as
        // `top_sections = ["policies"]`. `dotted_prefix_matches` is the one
        // prefix-matching primitive this module's sibling declares; see its
        // doc for why this call uses the arguments in the opposite order
        // from `live_target_for` below — this asks "does any requested name
        // cover this declared target", not "which declared target covers
        // this specific path".
        let requested = top_sections
            .iter()
            .any(|&s| dotted_prefix_matches(s, target));
        if !requested {
            continue;
        }
        let landed = match *target {
            // New admission caps bind on the next run admission.
            "execution" => {
                // W27 — the sub-agent fan-out cap is a process-global atomic
                // read by `SubagentTool::new`, so it always lands (there is no
                // handle that can be missing). It is applied first and its
                // success is deliberately NOT folded into `landed`: the
                // section's honest-downgrade verdict tracks the run-admission
                // caps, which are the part that needs a live engine. Reporting
                // `Live` because a knob that cannot fail succeeded would be the
                // mirror of the bug this module exists to fix.
                crate::agents::subagent_tool::set_max_concurrent_subagents(
                    cfg.execution.max_concurrent_subagents,
                );
                crate::gateway::execution_engine::concurrency_handle::reconfigure_global(
                    cfg.execution.max_runs_global,
                    cfg.execution.max_runs_per_agent,
                )
            }
            // `behavior` needs no poke: every run path re-reads `output_mode`
            // fresh from the shared `Config` that the patcher already swapped
            // (`handlers::agent::resolved_output_mode` and the inbound-router
            // executor). Its liveness is a property of the *reader*, not of a
            // handle — so it is live unconditionally, and saying otherwise
            // would be the mirror of the bug this module fixes.
            "behavior" | "thought_translation" => true,
            // `[policies.spend]`'s handle is a hot-swappable `ArcSwap`
            // seeded at boot by `spend::install_policy`; storing the newly
            // patched policy into it is what makes a ceiling change live —
            // `spend::check`'s very next call (floor arm or admission arm)
            // reads it fresh via `spend::current_policy`. A missing handle
            // (a CLI process, most tests, or any process before boot installs
            // it) makes `spend::update_policy` return `false`, so the
            // verdict downgrades to `Restart` honestly instead of claiming a
            // store that did not happen — the same reasoning as the
            // `[search]` arm below.
            //
            // Note this arm can fire on a patch to a *sibling* of
            // `policies.spend` (e.g. `policies.tool_permissions.foo`, which
            // arrives here as `top_sections = ["policies"]` too): it then
            // re-stores `cfg.policies.spend` unchanged, which is a harmless
            // idempotent no-op — `cfg` already carries spend's current
            // value either way. No false `Live` escapes from this: the
            // verdict for that sibling path is decided by `classify`, which
            // returns `Restart` before `classify_verified` ever consults
            // this function's return value (see `reload_impact::classify`'s
            // doc on the bare "policies" path).
            "policies.spend" => crate::spend::update_policy(cfg.policies.spend.clone()),
            VOICE_ENABLE_TARGET
            | COMPUTER_USE_TARGET
            | TERMINAL_TARGET
            | BROWSER_POLICY_TARGET
            | BROWSER_SETTINGS_TARGET
            | SKILLS_PROVIDER_TARGET
            | MCP_PROVIDER_TARGET
            | GRAPH_RECOMPUTE_TARGET
            | SANDBOX_TARGET => continue,
            MCP_EXPOSE_TARGET => reconcile_mcp_expose(cfg),
            // `[search]`'s handle is a boot-installed `SearchHandle`: an
            // `ArcSwap` over the whole `SearchRegistry` plus the vault handle
            // the rebuild needs, because `SearchBackendConfig::api_key` is
            // `skip_serializing` and a patched `Config` provably carries no
            // keys. The `search` tool reads a fresh snapshot off the cell on
            // every call, so the store inside `apply_config` is what "live"
            // means. A rebuild that cannot resolve its secrets keeps the old
            // registry serving and returns `false` — the verdict downgrades
            // to `Restart` rather than claiming a swap that did not happen,
            // the same honesty rule the `[policies.spend]` arm above uses. A
            // missing handle
            // (CLI process, tests, or a boot without the agent stack) is the
            // other `false`.
            "search" => match crate::search::handle::try_global_search_handle() {
                Some(handle) => handle.apply_config(cfg),
                None => false,
            },
            // Unreachable while the guard test below passes: a new entry in
            // LIVE_SECTIONS/LIVE_SUBSECTIONS without an arm here fails at
            // compile-review time via that test, not silently at runtime.
            _ => false,
        };
        if landed {
            applied.push(*target);
        } else {
            tracing::debug!(
                section = *target,
                "config section is declared live but runtime application did not complete; \
                 the change is persisted and is not verified live"
            );
        }
    }

    applied
}

pub(crate) fn reconcile_mcp_expose(config: &Config) -> bool {
    let Some(face) = crate::gateway::mcp_face::try_mcp_face() else {
        return false;
    };
    face.apply_expose(&config.mcp_server.expose);
    true
}

/// Classify `config_path`, downgrading a `Live` verdict to `Restart` when the
/// hot-apply **for that section** did not actually happen.
///
/// This is the honest version of [`ReloadImpact::classify`] for callers that
/// have just performed a write: `classify` answers "is this section *the kind
/// of thing* that applies live", which is all a dry-run preview can know;
/// after a real write we also know whether the runtime was there to receive
/// it, and reporting `Live` when it was not is precisely the silent failure
/// the conservative default was chosen to avoid.
///
/// The match is target-exact (section OR subsection, via
/// [`live_target_for`]) rather than "did anything apply at all". Today a
/// patch carries one section so the two agree, but a predicate that answers a
/// question adjacent to the one asked is how the next multi-section caller
/// gets a `Live` verdict for a section that never landed.
#[must_use]
pub fn classify_verified(config_path: &str, live_applied: &[&'static str]) -> ReloadImpact {
    let impact = ReloadImpact::classify(config_path);
    if impact != ReloadImpact::Live {
        return impact;
    }
    match live_target_for(config_path) {
        Some(target) if live_applied.contains(&target) => ReloadImpact::Live,
        _ => ReloadImpact::Restart,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The guard that keeps the declaration and the action from drifting.
    ///
    /// A section (or subsection) added to `LIVE_SECTIONS`/`LIVE_SUBSECTIONS`
    /// without an arm here would advertise "no restart needed" on every
    /// write surface and do nothing — the exact failure this module was
    /// created to close, reintroduced one const entry at a time.
    #[test]
    fn every_live_section_has_an_apply_arm() {
        let known_arms = [
            "execution",
            "behavior",
            "thought_translation",
            "policies.spend",
            "policies.terminal",
            COMPUTER_USE_TARGET,
            "search",
            BROWSER_POLICY_TARGET,
            BROWSER_SETTINGS_TARGET,
            GRAPH_RECOMPUTE_TARGET,
            SKILLS_PROVIDER_TARGET,
            MCP_PROVIDER_TARGET,
            MCP_EXPOSE_TARGET,
            VOICE_ENABLE_TARGET,
            SANDBOX_TARGET,
        ];
        for target in LIVE_SECTIONS.iter().chain(LIVE_SUBSECTIONS.iter()) {
            assert!(
                known_arms.contains(target),
                "'{target}' is declared live in ReloadImpact but apply_live_sections has no \
                 arm for it — the Live claim would be unbacked"
            );
        }
        for arm in known_arms {
            assert!(
                LIVE_SECTIONS.contains(&arm) || LIVE_SUBSECTIONS.contains(&arm),
                "apply_live_sections handles '{arm}' but ReloadImpact does not call it live — \
                 the runtime would be poked while the response says 'restart required'"
            );
        }
    }

    #[tokio::test]
    async fn non_live_sections_are_ignored() {
        let cfg = Config::default();
        assert!(
            apply_live_sections(&cfg, &["providers", "memory"], None, None)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn behavior_is_live_without_any_registered_handle() {
        // `behavior` liveness comes from readers re-reading the shared config,
        // which the patcher already swapped — no boot-time handle involved.
        let cfg = Config::default();
        assert_eq!(
            apply_live_sections(&cfg, &["behavior"], None, None).await,
            vec!["behavior"]
        );
    }

    /// W27 — the `execution` arm must actually push the sub-agent cap into the
    /// enforcement point, not merely be declared live.
    ///
    /// Asserted by reading the value back out of `agents::subagent_tool`, which
    /// is what `SubagentTool::new` consults: dropping the `set_…` call from the
    /// arm leaves `every_live_section_has_an_apply_arm` and every clamp test
    /// green while a patched `config.toml` changes nothing.
    #[tokio::test]
    #[serial_test::serial(subagent_concurrency_cap)]
    async fn the_execution_arm_installs_the_subagent_concurrency_cap() {
        use crate::agents::subagent_tool::{
            max_concurrent_subagents, set_max_concurrent_subagents,
        };

        let restore = max_concurrent_subagents();
        let mut cfg = Config::default();
        cfg.execution.max_concurrent_subagents = 11;
        let _ = apply_live_sections(&cfg, &["execution"], None, None).await;
        let observed = max_concurrent_subagents();
        set_max_concurrent_subagents(restore);
        assert_eq!(
            observed, 11,
            "[execution] max_concurrent_subagents must reach the fan-out semaphore's source"
        );
    }

    #[test]
    fn search_without_a_registered_handle_downgrades_to_restart() {
        // In a CLI process, a test, or a daemon
        // whose boot never built the agent stack, no `SearchHandle` is
        // installed and nothing received the `[search]` change. The swap-side
        // failure (a rebuild that cannot resolve its secrets keeps the old
        // registry and reports `false`) is pinned on the handle itself —
        // `search::handle::tests::a_rebuild_that_cannot_resolve_its_secrets_keeps_the_old_registry`
        // — and reaches this verdict through exactly the empty `live_applied`
        // list asserted here.
        assert_eq!(classify_verified("search", &[]), ReloadImpact::Restart);
        assert_eq!(
            classify_verified("search.backends.searxng.base_url", &[]),
            ReloadImpact::Restart
        );
        assert_eq!(
            classify_verified("search.max_results", &["search"]),
            ReloadImpact::Live
        );
    }

    /// The arm itself, exercised end to end through `apply_live_sections`:
    /// with the process-global handle installed, a patched `[search]` lands
    /// and the very next snapshot the tool would read carries the change.
    ///
    /// ⚠️ Installs the process-global handle, which no test may un-install.
    /// That is safe only because nothing in this binary asserts the handle's
    /// ABSENCE through `apply_live_sections` — the no-handle half is pinned
    /// against `classify_verified` directly, in
    /// `search_without_a_registered_handle_downgrades_to_restart` (see its doc).
    /// Serialised so no second writer can race the install or the swap.
    #[tokio::test]
    #[serial_test::serial(search_live_handle)]
    async fn the_search_arm_lands_through_apply_live_sections() {
        use crate::config::types::{SearchBackendConfig, SearchConfigInternal};

        let dir = tempfile::tempdir().expect("tempdir");
        let store = std::sync::Arc::new(
            crate::gateway::security::SecurityStore::in_memory().expect("store"),
        );
        let vault = std::sync::Arc::new(crate::gateway::security::SharedTokenManager::new(
            store,
            dir.path().join("t.vault"),
        ));
        vault.generate_token().expect("token");
        let handle = std::sync::Arc::new(crate::search::SearchHandle::new(
            std::sync::Arc::new(crate::search::SearchRegistry::new("none")),
            vault,
        ));
        // Idempotent by contract; only this test installs this slot.
        let _ = crate::search::install_global_search_handle(handle.clone());

        let cfg = Config {
            search: Some(SearchConfigInternal {
                enabled: true,
                default_provider: "ddg".to_string(),
                fallback_providers: None,
                max_results: 9,
                timeout_seconds: 10,
                backends: std::collections::HashMap::from([(
                    "ddg".to_string(),
                    SearchBackendConfig {
                        provider_type: "duckduckgo".to_string(),
                        api_key: None,
                        base_url: None,
                        engine_id: None,
                        engines: None,
                        min_request_interval_ms: None,
                        verified: false,
                        allow_private_upstream: false,
                    },
                )]),
                ..Default::default()
            }),
            ..Config::default()
        };

        let applied = apply_live_sections(&cfg, &["search"], None, None).await;
        assert_eq!(applied, vec!["search"]);
        assert_eq!(
            classify_verified("search.max_results", &applied),
            ReloadImpact::Live
        );
        let observed = crate::search::handle::try_global_search_handle()
            .expect("installed above")
            .snapshot()
            .default_options()
            .max_results;
        // Another test could not have swapped a DIFFERENT value in — this
        // slot's only writer is this binary's `[search]` apply path, and the
        // serial key keeps the other handle-touching test out — but a
        // whole-config rollback test shares this binary, so assert membership
        // of the just-applied generation rather than pointer identity.
        assert_eq!(
            observed, 9,
            "the tool's next read must see the new defaults"
        );
    }

    #[test]
    fn a_landed_live_apply_keeps_the_live_verdict() {
        assert_eq!(
            classify_verified("behavior.output_mode", &["behavior"]),
            ReloadImpact::Live
        );
    }

    #[test]
    fn classify_verified_matches_the_section_not_merely_any_success() {
        // A sibling section landing must NOT vouch for this one. The two agree
        // today (a patch carries one section), so only this assertion keeps the
        // predicate answering the question that was asked.
        assert_eq!(
            classify_verified("behavior.output_mode", &["execution"]),
            ReloadImpact::Restart
        );
        assert_eq!(
            classify_verified("execution.max_runs_global", &["execution"]),
            ReloadImpact::Live
        );
    }

    #[test]
    fn classify_verified_never_upgrades_a_non_live_section() {
        // Restart verdicts are untouched by what did or did not apply.
        assert_eq!(
            classify_verified("providers.openai", &["behavior"]),
            ReloadImpact::Restart
        );
    }

    /// The single-patch caller (`patcher.rs`) only ever knows the *top-level*
    /// segment of the path it patched — a write to
    /// `"policies.spend.per_user_usd"` reaches `apply_live_sections` as
    /// `top_sections = ["policies"]`, never `["policies.spend"]`. Without
    /// `dotted_prefix_matches`'s ancestor check this arm would never fire
    /// from that path — exactly the mismatch the controller ruling called
    /// out.
    ///
    /// `"policies.terminal"` also fires from this same coarse name. Terminal
    /// may be absent or still joining; spend success is independent.
    /// That is not a false positive: the sibling-does-not-earn-a-verdict
    /// guarantee comes from `classify`/`classify_verified` matching the
    /// *specific* target, not from this function only ever applying one
    /// thing at a time — see `a_sibling_policies_subsection_does_not_earn_a_live_verdict`.
    /// ⚠️ Serialised with every other test that WRITES `GLOBAL_POLICY`.
    /// `apply_live_sections`'s spend arm calls `spend::update_policy`, which
    /// overwrites a process-wide `ArcSwap` shared by the whole `--lib` test
    /// binary — so two such tests running concurrently are two writers to one
    /// cell, and the loser reads the winner's value. The precedent is
    /// `the_execution_arm_installs_the_subagent_concurrency_cap` in this same
    /// file, which takes the same annotation for the same shape.
    #[tokio::test]
    #[serial_test::serial(pty_global_manager)]
    #[serial_test::serial(spend_global_policy)]
    async fn policies_spend_arm_fires_from_the_coarse_top_level_name() {
        crate::spend::install_policy(crate::config::types::policies::SpendPolicy::default());
        let cfg = Config::default();
        assert!(apply_live_sections(&cfg, &["policies"], None, None)
            .await
            .contains(&"policies.spend"));
    }

    /// A sibling subsection under the same top-level parent (e.g. a patch to
    /// `policies.tool_permissions.foo`) also arrives as
    /// `top_sections = ["policies"]` and therefore also runs this arm — a
    /// harmless idempotent re-store of `cfg.policies.spend`'s current value.
    /// No false `Live` escapes from that: `classify` (not `classify_verified`)
    /// decides the sibling path's verdict, and returns `Restart` before
    /// `classify_verified` ever looks at what this function applied.
    #[test]
    fn a_sibling_policies_subsection_does_not_earn_a_live_verdict() {
        assert_eq!(
            classify_verified("policies.tool_permissions.foo", &["policies.spend"]),
            ReloadImpact::Restart
        );
    }

    /// G14 — `[policies.spend]`'s honest live-apply.
    ///
    /// Positive: with the process-wide handle installed, applying a patched
    /// `policies.spend.per_user_usd` reports `Live`, and `spend::check`'s
    /// very next call — no restart, no new process — sees the new ceiling.
    ///
    /// Negative: when the section did not land, the verdict must downgrade
    /// to `Restart` rather than lie. `GLOBAL_POLICY` is a
    /// `MutableCapabilitySlot` (`spend::update_policy`'s handle) that this
    /// binary's other tests may already have installed by the time this test
    /// runs, in an order this crate does not control, and a slot cannot be
    /// uninstalled — see `spend::update_policy`'s doc. So this exercises the
    /// downgrade decision directly, against a synthetic empty `live_applied`,
    /// which is exactly what `apply_live_sections` produces when the arm's
    /// `update_policy` call returns `false` — pinned in isolation,
    /// independent of process-global ordering, by
    /// `capability::tests::update_before_install_returns_false_and_changes_nothing`.
    /// ⚠️ Serialised with every other test that WRITES `GLOBAL_POLICY`.
    /// `apply_live_sections`'s spend arm calls `spend::update_policy`, which
    /// overwrites a process-wide `ArcSwap` shared by the whole `--lib` test
    /// binary — so two such tests running concurrently are two writers to one
    /// cell, and the loser reads the winner's value. The precedent is
    /// `the_execution_arm_installs_the_subagent_concurrency_cap` in this same
    /// file, which takes the same annotation for the same shape.
    #[tokio::test]
    #[serial_test::serial(pty_global_manager)]
    #[serial_test::serial(spend_global_policy)]
    async fn g14_spend_arm_applies_live_and_reaches_check_with_no_restart() {
        // A handle merely needs to exist for `update_policy` (which the arm
        // calls) to succeed — idempotent, so this is safe even if another
        // test in this binary already installed one; `update_policy` always
        // overwrites regardless of who installed it first.
        crate::spend::install_policy(crate::config::types::policies::SpendPolicy::default());

        let principal = crate::spend::Principal::User("u-g14-live-apply-spend-arm".to_string());
        let now_ms = chrono::Utc::now().timestamp_millis();
        let period_start_ms = crate::spend::period::period_start_ms(
            now_ms,
            crate::config::types::policies::SpendPeriod::Month,
        );
        // A brand-new principal key starts at zero spend in the shared
        // ledger, so recording exactly $5 gives a figure this test fully
        // controls, unaffected by any other test sharing the same
        // process-wide ledger.
        crate::spend::global_ledger()
            .record(&principal, period_start_ms, crate::spend::Delta::Usd(5.0))
            .expect("record");

        let mut cfg = Config::default();
        cfg.policies.spend.per_user_usd = Some(10.0);

        // The single-patch caller's exact shape: `top_sections` carries only
        // the coarse top-level segment, never "policies.spend" itself.
        // The sibling Terminal arm may be absent or joining; spend still lands.
        let applied = apply_live_sections(&cfg, &["policies"], None, None).await;
        assert!(applied.contains(&"policies.spend"));
        assert_eq!(
            classify_verified("policies.spend.per_user_usd", &applied),
            ReloadImpact::Live
        );
        // $5 spent against a $10 ceiling: allowed.
        assert!(matches!(
            crate::spend::check(&principal, now_ms),
            crate::spend::Verdict::Allowed(_)
        ));

        // Lower the ceiling below what is already spent — live, with no
        // restart and no new process. `check`'s very next call must see it.
        cfg.policies.spend.per_user_usd = Some(1.0);
        let applied = apply_live_sections(&cfg, &["policies"], None, None).await;
        assert!(applied.contains(&"policies.spend"));
        assert!(matches!(
            crate::spend::check(&principal, now_ms),
            crate::spend::Verdict::Denied { .. }
        ));

        // Negative: a section that did not land must downgrade honestly.
        // See this test's doc for why the process-wide handle cannot be
        // forced absent here.
        assert_eq!(
            classify_verified("policies.spend.per_user_usd", &[]),
            ReloadImpact::Restart
        );
    }

    /// Every dedicated `*_config.update` handler that persists a wholly-live
    /// section must also run the declaration table.
    ///
    /// `every_live_section_has_an_apply_arm` above proves the *arm* exists. It
    /// cannot prove that every write surface reaches it, and the dedicated
    /// handlers under `gateway/handlers/` are all outside `ConfigPatcher` — the
    /// chokepoint `reload_impact::LIVE_SECTIONS`'s doc assumes is the only
    /// caller. `execution_config::handle_update` sat in that gap: it wrote
    /// `max_runs_global` to disk, answered `{"success": true}`, and the running
    /// `ConcurrencyLimiter` kept admitting at the boot-time cap for the rest of
    /// the process, while the *same* change made through `config.patch` applied
    /// instantly and reported `Live`.
    ///
    /// The section list is read from `LIVE_SECTIONS`, and the handler set is
    /// read off the filesystem, so a fourth live section — or a fourth
    /// dedicated handler — is covered without editing this test. That is the
    /// whole point: an enumerated version of this test would have been written
    /// listing the handlers that existed on the day it was written, which is
    /// the same shape as the bug.
    ///
    /// # The exemption falsifies itself
    ///
    /// One handler legitimately does not call the executor today, and the
    /// exemption below asserts the *reason* still holds rather than the name.
    /// A list that only named files would rot into a licence: the day someone
    /// gives `behavior` a real runtime handle, the exemption must go — and it
    /// goes red instead of quietly vouching for a handler that has become
    /// non-compliant.
    #[test]
    fn every_dedicated_config_handler_that_saves_a_live_section_calls_apply_live_sections() {
        // `strip_comment_lines`, NOT `code_text`: the thing being searched for
        // IS a string literal (`save_incremental(&["execution"])`), and
        // `code_text` deletes literal payloads by design. Comments are still
        // stripped so a doc comment naming the call cannot vouch for a handler
        // that does not make it, and `production_prefix` drops each file's own
        // test module for the same reason.
        use crate::utils::source_scan::{production_prefix, strip_comment_lines};

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let handlers = root.join("src/gateway/handlers");

        // Read this module's own production half so the exemption checks below
        // cannot be satisfied by a string sitting in this very test.
        let live_apply_src = strip_comment_lines(&production_prefix(
            &std::fs::read_to_string(root.join("src/config/live_apply.rs")).expect("live_apply.rs"),
        ));
        let behavior_needs_no_handle = live_apply_src
            .lines()
            .filter_map(|line| line.trim().strip_suffix("=> true,"))
            .any(|patterns| {
                patterns
                    .split('|')
                    .any(|pattern| pattern.trim() == "\"behavior\"")
            });

        let mut files: Vec<std::path::PathBuf> = Vec::new();
        let mut stack = vec![handlers.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("handlers dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                    files.push(path);
                }
            }
        }
        assert!(
            files.len() > 20,
            "only {} handler files found — the walk stopped matching, so this \
             test's green would mean nothing",
            files.len()
        );

        // The enclosing item of a write: everything from the last top-level
        // `fn` header before it to the next one. Bounded by the file's own
        // syntax rather than by a line count, which drifts onto a
        // neighbouring declaration the first time something above it grows.
        fn enclosing_body(src: &str, at: usize) -> &str {
            let start = ["\npub async fn ", "\npub fn ", "\nasync fn ", "\nfn "]
                .iter()
                .filter_map(|kw| src[..at].rfind(kw))
                .max()
                .unwrap_or(0);
            let end = ["\npub async fn ", "\npub fn ", "\nasync fn ", "\nfn "]
                .iter()
                .filter_map(|kw| src[at..].find(kw).map(|i| at + i))
                .min()
                .unwrap_or(src.len());
            &src[start..end]
        }

        let mut checked = 0usize;
        let mut missing: Vec<String> = Vec::new();
        for path in &files {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let src = strip_comment_lines(&production_prefix(
                &std::fs::read_to_string(path).expect("handler source"),
            ));

            for section in LIVE_SECTIONS {
                let save = format!("save_incremental(&[\"{section}\"])");
                let Some(at) = src.find(&save) else { continue };
                checked += 1;

                let body = enclosing_body(&src, at);

                if body.contains("apply_live_sections") {
                    continue;
                }

                // Exemption: `behavior` has no handle to poke — its arm in
                // this file is the literal `true`, because every reader
                // re-reads `output_mode` from the shared `Config`. Derived from
                // that arm's source, so giving `behavior` a real handle turns
                // this red and forces `behavior_config` to be wired.
                if name == "behavior_config.rs"
                    && *section == "behavior"
                    && behavior_needs_no_handle
                {
                    continue;
                }

                missing.push(format!("{name} saves [{section}]"));
            }

            // The same question for the SUBSECTIONS. A live subsection hangs
            // under a top-level section that is not itself live
            // (`policies.spend` under `policies`), so a handler that persists
            // the top-level section can write a live field without
            // hot-applying it — and the loop above never sees it, because
            // `policies` is not in `LIVE_SECTIONS`.
            //
            // Only a handler that actually touches the live leaf owes the
            // executor a call: a handler that writes OTHER fields under the
            // same top-level section has nothing to hot-apply. The leaf name
            // is a proxy for "touches that field" — coarse, but it fails
            // toward demanding the call rather than toward hiding it.
            for subsection in LIVE_SUBSECTIONS {
                let Some((top, leaf)) = subsection.split_once('.') else {
                    continue;
                };
                let save = format!("save_incremental(&[\"{top}\"])");
                let Some(at) = src.find(&save) else { continue };
                let body = enclosing_body(&src, at);
                if !body.contains(leaf) {
                    continue;
                }
                checked += 1;

                if body.contains("apply_live_sections") {
                    continue;
                }

                missing.push(format!("{name} saves [{top}] and touches {subsection}"));
            }
        }

        assert!(
            checked >= 3,
            "expected a write site for every live section ({LIVE_SECTIONS:?}); \
             found {checked} — the scan stopped matching"
        );
        assert!(
            missing.is_empty(),
            "these handlers persist a section declared live but never run \
             `apply_live_sections`, so the change lands on disk while the \
             running process keeps its boot-time values under a success \
             response: {missing:?}"
        );
    }

    #[tokio::test]
    async fn terminal_live_apply_requires_the_mounted_source_for_enable() {
        let mut config = Config::default();
        config.policies.terminal.enabled = true;
        let applied = apply_live_sections(&config, &["policies.terminal"], None, None).await;
        assert!(!applied.contains(&"policies.terminal"));
        config.policies.terminal.enabled = false;
        let applied = apply_live_sections(&config, &["policies.terminal"], None, None).await;
        assert!(applied.contains(&"policies.terminal"));
    }
}

#[cfg(test)]
mod computer_use_live_apply_tests {
    use super::*;
    use crate::capability::computer_use::{
        ComputerUseAdmission, ComputerUseError, ComputerUseResidual, ComputerUseRuntime,
    };
    use crate::config::ComputerUseConfig;
    use crate::gateway::desktop_capability::provider::{ComputerUseDriver, ComputerUseIntent};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    struct Driver {
        starts: AtomicUsize,
        stops: Arc<AtomicUsize>,
    }
    struct Runtime {
        revision: String,
        stops: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl ComputerUseRuntime for Runtime {
        fn revision(&self) -> &str {
            &self.revision
        }
        async fn retire(&self, _: Instant) -> Result<(), ComputerUseResidual> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl ComputerUseDriver for Driver {
        async fn start(
            &self,
            _: u64,
            revision: Option<&str>,
            _: CancellationToken,
        ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            if matches!(
                revision,
                Some("missing" | "digest-mismatch" | "protocol-mismatch")
            ) {
                return Err(ComputerUseError::Unavailable(revision.unwrap().into()));
            }
            Ok(Arc::new(Runtime {
                revision: revision.unwrap_or("one").into(),
                stops: self.stops.clone(),
            }))
        }
    }

    #[tokio::test]
    async fn computer_use_live_apply_cold_disable_replacement_and_probe_failures() {
        let driver = Arc::new(Driver {
            starts: AtomicUsize::new(0),
            stops: Arc::new(AtomicUsize::new(0)),
        });
        let provider = Arc::new(ComputerUseProvider::new(
            driver.clone(),
            ComputerUseIntent::default(),
        ));
        let mut config = ComputerUseConfig::default();
        assert!(
            reconcile_computer_use_with_provider(&config, Some(provider.clone()))
                .await
                .unwrap()
        );
        assert!(!provider.snapshot().ready);
        assert_eq!(driver.starts.load(Ordering::SeqCst), 0);
        config.enabled = false;
        assert!(
            reconcile_computer_use_with_provider(&config, Some(provider.clone()))
                .await
                .unwrap()
        );
        assert!(provider
            .clone()
            .acquire(
                CancellationToken::new(),
                Instant::now() + Duration::from_secs(1)
            )
            .await
            .is_err());
        assert_eq!(driver.starts.load(Ordering::SeqCst), 0);
        config.enabled = true;
        assert!(
            reconcile_computer_use_with_provider(&config, Some(provider.clone()))
                .await
                .unwrap()
        );
        let call = provider
            .clone()
            .acquire(
                CancellationToken::new(),
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .unwrap();
        drop(call);
        for revision in ["missing", "digest-mismatch", "protocol-mismatch"] {
            let incumbent = provider.snapshot();
            config.provider_revision = Some(revision.into());
            assert!(
                reconcile_computer_use_with_provider(&config, Some(provider.clone()))
                    .await
                    .is_err()
            );
            let status = provider.snapshot();
            assert_eq!(status.intent.revision.as_deref(), Some(revision));
            assert_eq!(status.generation, incumbent.generation);
            assert_eq!(status.active_revision, incumbent.active_revision);
            assert!(status.ready);
        }
        config.provider_revision = Some("two".into());
        assert!(
            reconcile_computer_use_with_provider(&config, Some(provider.clone()))
                .await
                .unwrap()
        );
        assert_eq!(provider.snapshot().active_revision.as_deref(), Some("two"));
        assert_eq!(driver.stops.load(Ordering::SeqCst), 1);
        config.enabled = false;
        assert!(
            reconcile_computer_use_with_provider(&config, Some(provider.clone()))
                .await
                .unwrap()
        );
        assert!(!provider.snapshot().ready);
        assert_eq!(driver.stops.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn computer_use_live_apply_missing_handle_never_claims_applied() {
        for enabled in [true, false] {
            assert!(!reconcile_computer_use_with_provider(
                &ComputerUseConfig {
                    enabled,
                    provider_revision: None
                },
                None
            )
            .await
            .unwrap());
        }
        assert_eq!(
            ReloadImpact::classify("policies.computer_use.provider_revision"),
            ReloadImpact::Live
        );
        assert_eq!(
            classify_verified("policies.computer_use.enabled", &[]),
            ReloadImpact::Restart
        );
    }
}
