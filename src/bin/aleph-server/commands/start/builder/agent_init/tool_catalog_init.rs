//! Unified dispatch registry (`ToolCatalog`) population + command/tool RPC
//! wiring.
//!
//! Extracted verbatim from `agent_init/mod.rs`. This block runs after the
//! real/simulated branch split — it is AI-provider-independent (it only maps
//! command names to metadata) and fills the `ToolCatalog` the caller built
//! before the first extension load and stores on
//! `AgentHandlersResult.tool_catalog`.
//!
//! Side effects preserved exactly: registers `commands.list` / `tools.catalog`
//! / `tools.invoke` / `tools.effective` / `tools.cancel_call` /
//! `tools.in_flight` handlers, injects the `CommandParser`
//! into the deferred `command_parser_cell`, and spawns the
//! `MemoryProducerScheduler` (handle intentionally leaked for server lifetime).

use alephcore::sync_primitives::{Arc, RwLock};

use alephcore::executor::BuiltinToolRegistry;
use alephcore::gateway::GatewayServer;

/// Fill the unified dispatch registry and wire the command/tool RPC handlers.
/// Returns the same `ToolCatalog` it was handed (the caller publishes it on
/// `AgentHandlersResult`).
#[allow(clippy::too_many_arguments)]
pub(super) async fn init_tool_catalog(
    server: &mut GatewayServer,
    generation_registry: &Arc<RwLock<alephcore::generation::GenerationProviderRegistry>>,
    app_config: &alephcore::Config,
    tool_reg_out: Option<Arc<BuiltinToolRegistry>>,
    command_parser_cell: &Arc<tokio::sync::RwLock<Option<Arc<alephcore::command::CommandParser>>>>,
    daemon: bool,
    tool_catalog: Arc<alephcore::tool_metadata::ToolCatalog>,
    canonical_tools: Arc<alephcore::tools::ToolHandlerRegistry>,
    facade: Option<Arc<alephcore::capability::zahir_facade::ZahirFacade>>,
    capability_policy: Arc<alephcore::capability::policy::PolicyEngine>,
    event_bus: Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    runtime_agents: Option<Arc<alephcore::gateway::agent_instance::AgentRegistry>>,
) -> Arc<alephcore::tool_metadata::ToolCatalog> {
    use alephcore::executor::BUILTIN_TOOL_DEFINITIONS;

    // Register curated multi-word slash commands (skill_read/skill_list,
    // groupchat, session_new, cron_manage, voice, goal, help).
    tool_catalog.register_builtin_tools().await;

    // Also register executor builtin tools as commands (search, screenshot, ocr, etc.)
    register_builtin_definitions(&tool_catalog).await;
    register_canonical_builtin_definitions(&tool_catalog, &canonical_tools).await;

    // Runtime-only shorthand targets: provider-gated generation tools
    // (video/audio/speech_generate) that are NOT in BUILTIN_TOOL_DEFINITIONS,
    // so the defs loop above never sees them. Seed a discovery entry per target
    // — driven by the same single alias source — so /video /audio /speech
    // surface on channels and in /help exactly like /image (whose
    // image_generate IS in defs). Without this the aliases resolve only on the
    // Panel/CLI fast path and stay invisible everywhere else.
    {
        use alephcore::tool_metadata::{
            shorthand_aliases_for, ToolSource as DToolSource, UnifiedTool as DUnifiedTool,
            RUNTIME_ONLY_ALIAS_TARGETS,
        };
        for &(target, description) in RUNTIME_ONLY_ALIAS_TARGETS {
            let aliases = shorthand_aliases_for(target);
            // Defensive: only seed when a shorthand row actually points here.
            // The executability guard test asserts this holds for every entry.
            if aliases.is_empty() {
                continue;
            }
            let tool = DUnifiedTool::new(
                format!("builtin:{target}"),
                target,
                description,
                DToolSource::Builtin,
            )
            .with_aliases(aliases);
            tool_catalog.register_with_conflict_resolution(tool).await;
        }
    }

    // ── Capability health probes (hermes-style runtime gating) ──────────
    // Attach probes to the catalog's shared `ToolHealthCache` so the LLM
    // tool list — and the `<tool_runtime_state>` hints — reflect live
    // capability, not just boot-time registration. The same `Arc` reaches the
    // per-request tool service (engine field -> `build_request_tool_service`
    // -> `ScopedToolService::with_health`), and
    // `ScopedToolService::refreshed_health_snapshot` is what actually runs the
    // probes, TTL-gated and concurrently. Probes are keyed by the executor's
    // LLM-facing tool name, so one fires even when the catalog stores a
    // different slash-command name.
    {
        use alephcore::generation::GenerationType;
        use alephcore::tools::probes::browser::BrowserRuntimeProbe;
        use alephcore::tools::probes::generation::GenerationProbe;

        // Browser: one shared probe gates the whole `browser_*` family — it
        // asks one prerequisite question per `BrowserDriver` (managed
        // playwright-cli / Chromium+npx / an obscura binary for the cdp
        // driver, which is the auto-injected default). Without any browser
        // runtime the LLM no longer sees the unusable `browser_*` family — the
        // loop three lines down is the census of it, so the size is not written
        // here; the last number that was said "~24" where the family is 26.
        //
        // This comment said "an obscura-or-Chromium engine" until `84b189111`
        // removed that second half from the gate: a `cdp` profile on
        // `Engine::Chromium` still needs `playwright-cli`, so a system Chromium
        // licenses nothing here. `probes::browser::GATE_REQUIREMENTS` is the
        // one author of the operator-facing sentence; this is prose about it
        // and has to be re-read when it moves.
        //
        // The obscura runtime config is handed over rather than re-read,
        // because the cdp question includes an operator's
        // `[general.browser.obscura] binary_path` pin and a gate blind to the
        // pin withholds 26 tools on a correctly-provisioned machine.
        let browser_probe = Arc::new(BrowserRuntimeProbe::new(
            app_config.general.browser.obscura.clone(),
        ));
        for def in BUILTIN_TOOL_DEFINITIONS {
            if def.name.starts_with("browser_") {
                tool_catalog.register_health_probe(def.name, browser_probe.clone());
            }
        }

        // Generation: gate each media tool on a live provider for its
        // type. Only register a probe when a provider exists at boot —
        // mirroring the static registration gate in `optional_tools`, so a
        // never-configured capability stays silent while a provider removed
        // mid-session is still caught at runtime by the probe.
        for (tool_name, gen_type) in [
            ("image_generate", GenerationType::Image),
            ("speech_generate", GenerationType::Speech),
            ("audio_generate", GenerationType::Audio),
            ("video_generate", GenerationType::Video),
        ] {
            let has_provider = {
                let reg = generation_registry
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                !reg.providers_for_type(gen_type).is_empty()
            };
            if has_provider {
                tool_catalog.register_health_probe(
                    tool_name,
                    Arc::new(GenerationProbe::new(generation_registry.clone(), gen_type)),
                );
            }
        }

        if !daemon {
            println!("  Capability probes: browser + generation wired to health cache");
        }
    }

    // Register custom commands from config routing rules
    if !app_config.rules.is_empty() {
        tool_catalog
            .register_custom_commands(&app_config.rules)
            .await;
    }

    // Register plugin tools from ExtensionManager (if initialized).
    {
        use alephcore::gateway::handlers::plugins::get_extension_manager;
        if let Ok(ext_manager) = get_extension_manager() {
            // Ensure extensions are discovered and loaded (skills + plugins)
            if let Err(e) = ext_manager.ensure_loaded().await {
                tracing::warn!("Failed to load extensions: {}", e);
            }

            // Register plugin tools from discovered manifests
            {
                let registry = ext_manager.get_plugin_registry().await;
                let plugin_tools: Vec<(String, String, String)> = registry
                    .list_plugins()
                    .into_iter()
                    .filter(|p| p.status.is_active())
                    .flat_map(|plugin| {
                        match alephcore::extension::manifest::parse_manifest_from_dir_cached_global(
                            &plugin.root_dir,
                        ) {
                            Ok(manifest) => manifest
                                .tools_v2
                                .unwrap_or_default()
                                .into_iter()
                                .map(|t| {
                                    (
                                        plugin.id.clone(),
                                        t.name.clone(),
                                        t.description.unwrap_or_default(),
                                    )
                                })
                                .collect::<Vec<_>>(),
                            Err(_) => Vec::new(),
                        }
                    })
                    .collect();

                if !plugin_tools.is_empty() {
                    tool_catalog.register_plugin_tools(&plugin_tools).await;
                    if !daemon {
                        println!(
                            "  Dispatch registry: {} plugin tools registered",
                            plugin_tools.len()
                        );
                    }
                }
            }
        }
    }

    if !daemon {
        println!("  Dispatch registry initialized");
    }

    // Wire commands.list to use unified dispatch registry instead of hardcoded builtins
    {
        let reg = tool_catalog.clone();
        server.handlers_mut().register("commands.list", move |req| {
            let registry = reg.clone();
            async move {
                let owner_visible =
                    alephcore::extension::visibility::manager_backed_owner_visible();
                alephcore::gateway::handlers::commands::handle_list_from_registry(
                    req,
                    &registry,
                    &owner_visible,
                )
                .await
            }
        });
        if !daemon {
            println!("  commands.list: wired to unified dispatch registry");
        }
    }

    // Wire tools.catalog to return all active tools grouped by source
    {
        let reg = tool_catalog.clone();
        server.handlers_mut().register("tools.catalog", move |req| {
            let registry = reg.clone();
            async move {
                alephcore::gateway::handlers::tools_visibility::handle_catalog(req, &registry).await
            }
        });
        if !daemon {
            println!("  tools.catalog: wired to unified dispatch registry");
        }
    }

    // Wire tools.invoke to execute a single builtin tool directly,
    // bypassing the LLM agent loop. Intended for E2E test harnesses
    // (note_layer probes, deterministic tool exercising). Production
    // callers should still go through agent.run.
    //
    // D2/P3 fix: pass the live AgentRegistry so handle_invoke can apply
    // the same allowlist that the LLM faces — preventing arbitrary
    // operators from bypassing per-agent tool scoping.
    //
    // Only wire when a real BuiltinToolRegistry is present (real mode);
    // in simulated mode the SERVICE_UNAVAILABLE placeholder from
    // HandlerRegistry::new remains.
    if let Some(reg) = tool_reg_out.clone() {
        let agents_for_invoke: std::sync::Arc<alephcore::agents::AgentRegistry> = {
            let r = std::sync::Arc::new(alephcore::agents::AgentRegistry::with_builtins());
            let aleph_home = alephcore::discovery::aleph_home_dir().ok();
            // B1-03: pass `None` for project_dir at boot. Project agents are
            // scoped per-run via lookup_with_overlay, not loaded into the
            // process-global registry.
            if let Some(home) = aleph_home.as_deref() {
                if let Err(e) = r.register_from_dirs(home, None) {
                    tracing::warn!(
                        error = %e,
                        "tools.invoke: failed to load user agent defs; allowlist degrades to builtins-only"
                    );
                }
            }
            r
        };
        let group_tool = facade.map(|facade| {
            alephcore::gateway::handlers::tools_invoke::group_tool_ingress(
                canonical_tools,
                facade,
                capability_policy.clone(),
            )
        });
        // V1 exposes this single operation through the same guarded tool
        // ingress. The generic tools.invoke method remains outside V1.
        {
            let registry = reg.clone();
            let agents = agents_for_invoke.clone();
            let policy = Arc::clone(&capability_policy);
            let event_bus = Arc::clone(&event_bus);
            server
                .handlers_mut()
                .register("teams.create_from_template", move |req| {
                    let registry = registry.clone();
                    let agents = Some(agents.clone());
                    let policy = Arc::clone(&policy);
                    let event_bus = Arc::clone(&event_bus);
                    async move {
                        let response = alephcore::gateway::handlers::tools_invoke::handle_create_from_template(
                            req, registry, agents, policy,
                        )
                        .await;
                        if let Some(team_id) = response.result.as_ref().and_then(|value| value.get("team_id")).and_then(serde_json::Value::as_str) {
                            let _ = event_bus.publish_frame(&alephcore::gateway::events::GatewayEventFrame::TeamChanged {
                                team_id: team_id.to_owned(),
                                change: alephcore::gateway::events::ChangeKind::Created,
                            });
                        }
                        response
                    }
                });
        }
        if let Some(runtime_agents) = runtime_agents {
            let registry = reg.clone();
            let policy = capability_policy.clone();
            let event_bus = event_bus.clone();
            server
                .handlers_mut()
                .register("teams.create_from_roster", move |req| {
                    let registry = registry.clone();
                    let agents = runtime_agents.clone();
                    let policy = policy.clone();
                    let event_bus = event_bus.clone();
                    async move {
                        let response =
                            alephcore::gateway::handlers::tools_invoke::handle_create_from_roster(
                                req, registry, agents, policy,
                            )
                            .await;
                        if let Some(team_id) = response
                            .result
                            .as_ref()
                            .and_then(|v| v.get("team_id"))
                            .and_then(serde_json::Value::as_str)
                        {
                            let _ = event_bus.publish_frame(
                                &alephcore::gateway::events::GatewayEventFrame::TeamChanged {
                                    team_id: team_id.to_owned(),
                                    change: alephcore::gateway::events::ChangeKind::Created,
                                },
                            );
                        }
                        response
                    }
                });
        }
        server.handlers_mut().register("tools.invoke", move |req| {
            let registry = reg.clone();
            let agents = Some(agents_for_invoke.clone());
            let policy = Arc::clone(&capability_policy);
            let group_tool = group_tool.clone();
            async move {
                alephcore::gateway::handlers::tools_invoke::handle_invoke_with_group(
                    req, registry, agents, policy, group_tool,
                )
                .await
            }
        });
        if !daemon {
            println!("  tools.invoke: wired with agent allowlist gating");
        }
    }

    // Wire tools.effective to return tools available to a specific agent.
    // D1 fix: previously rebuilt a builtins-only AgentRegistry per call,
    // hiding user-customized agents. Mirror the orchestrator's setup
    // (mod.rs ~1112 + orchestrator_init.rs:70) by loading user/project
    // AgentDefs from filesystem so the visibility surface matches what
    // the agent loop actually sees.
    {
        let reg = tool_catalog.clone();
        let agent_def_registry = {
            let r = std::sync::Arc::new(alephcore::agents::AgentRegistry::with_builtins());
            let aleph_home = alephcore::discovery::aleph_home_dir().ok();
            // B1-03: pass `None` for project_dir at boot. Project agents are
            // scoped per-run via lookup_with_overlay, not loaded into the
            // process-global registry.
            if let Some(home) = aleph_home.as_deref() {
                match r.register_from_dirs(home, None) {
                    Ok(shadows) => {
                        if !daemon && !shadows.is_empty() {
                            println!(
                                "  tools.effective: loaded user agents (+{} shadow overrides)",
                                shadows.len()
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "tools.effective: failed to load user agent defs; \
                             falling back to builtins-only"
                        );
                    }
                }
            }
            r
        };
        server
            .handlers_mut()
            .register("tools.effective", move |req| {
                let registry = reg.clone();
                let agents = agent_def_registry.clone();
                async move {
                    let agent_id = req
                        .params
                        .as_ref()
                        .and_then(|p| p.get("agent_id"))
                        .and_then(|v| v.as_str())
                        .map(std::string::ToString::to_string);
                    let agent_def = match &agent_id {
                        Some(id) => agents.get(id),
                        None => agents.get("main"),
                    };
                    alephcore::gateway::handlers::tools_visibility::handle_effective(
                        req,
                        &registry,
                        agent_def.as_ref(),
                    )
                    .await
                }
            });
        if !daemon {
            println!("  tools.effective: wired to unified dispatch registry + agent defs");
        }
    }

    // Wire tools.cancel_call + tools.in_flight against the process-wide
    // in-flight registry installed in `start/mod.rs` Gap-B-follow-up boot
    // path. `tools.cancel_call` fires the harness-issued per-call
    // CancellationToken keyed by `tool_call_id`; `tools.in_flight` lists
    // every live registration for CLI / panel diagnostics.
    if let Some(reg) = alephcore::tools::in_flight::global_in_flight_tool_calls() {
        let reg_cancel = reg.clone();
        server
            .handlers_mut()
            .register("tools.cancel_call", move |req| {
                let r = reg_cancel.clone();
                async move {
                    alephcore::gateway::handlers::tools_cancel::handle_cancel(req, r).await
                }
            });
        let reg_list = reg;
        server
            .handlers_mut()
            .register("tools.in_flight", move |req| {
                let r = reg_list.clone();
                async move {
                    alephcore::gateway::handlers::tools_cancel::handle_in_flight(req, r).await
                }
            });
        if !daemon {
            println!("  tools.cancel_call + tools.in_flight: wired to in-flight registry");
        }
    }

    // Build the one CommandParser and hand it to chat.send / agent.run via the
    // deferred cell (created earlier). `command.execute` — the second RPC face
    // for the same parser — was cut 2026-09-20 (zero clients).
    {
        let parser = Arc::new(alephcore::command::CommandParser::new(tool_catalog.clone()));
        let mut cell = command_parser_cell.write().await;
        *cell = Some(parser);
        if !daemon {
            println!("  CommandParser: injected into chat.send / agent.run");
        }
    }

    tool_catalog
}

/// Project registered builtin capabilities; the registry owns names and schemas.
async fn register_canonical_builtin_definitions(
    catalog: &alephcore::tool_metadata::ToolCatalog,
    registry: &alephcore::tools::ToolHandlerRegistry,
) {
    use alephcore::tool_metadata::{ToolSource, UnifiedTool};
    for descriptor in registry.descriptor_snapshot().values() {
        if !matches!(
            descriptor.source,
            alephcore::tools::service::ToolSource::Builtin
        ) || catalog.check_conflict(&descriptor.name).await.is_some()
        {
            continue;
        }
        let tool = UnifiedTool::new(
            format!("builtin:{}", descriptor.name),
            &descriptor.name,
            &descriptor.description,
            ToolSource::Builtin,
        )
        .with_parameters_schema(descriptor.input_schema.clone());
        catalog.register_with_conflict_resolution(tool).await;
    }
}

/// Register every entry in `BUILTIN_TOOL_DEFINITIONS` as a `ToolCatalog` row,
/// except for canonical names that the curated `register_builtin_tools` set
/// has already taken (`skill_list`, `skill_read`, `session_new`,
/// `cron_manage`). Without the skip-if-conflict guard, the same-priority
/// Builtin conflict resolves by renaming the defs entry to `name-system` — a
/// ghost the LLM cannot dispatch, and one that crowds the `/help` listing
/// with renamed lookalikes. The curated entry's metadata and aliases win
/// because it was registered first.
pub(super) async fn register_builtin_definitions(
    tool_catalog: &alephcore::tool_metadata::ToolCatalog,
) {
    use alephcore::executor::BUILTIN_TOOL_DEFINITIONS;
    use alephcore::tool_metadata::{
        shorthand_aliases_for, ToolSource as DToolSource, UnifiedTool as DUnifiedTool,
    };

    for def in BUILTIN_TOOL_DEFINITIONS {
        if tool_catalog.check_conflict(def.name).await.is_some() {
            continue;
        }
        let mut tool = DUnifiedTool::new(
            format!("builtin:{}", def.name),
            def.name,
            def.description,
            DToolSource::Builtin,
        );
        let aliases = shorthand_aliases_for(def.name);
        if !aliases.is_empty() {
            tool = tool.with_aliases(aliases);
        }
        tool_catalog.register_with_conflict_resolution(tool).await;
    }
}

#[cfg(test)]
mod tests {
    use super::register_builtin_definitions;
    use alephcore::tool_metadata::ToolCatalog;

    /// After curated `register_builtin_tools()` runs first, the defs loop
    /// must NOT register the overlapping builtins a second time —
    /// `skill_list`, `skill_read`, `session_new`, `cron_manage` are all
    /// already in the curated set, and a second `register_with_conflict_resolution`
    /// of a same-priority `Builtin` would rename the defs entry to
    /// `name-system`, producing a ghost the LLM cannot dispatch.
    #[tokio::test]
    async fn register_builtin_definitions_skips_curated_names() {
        let catalog = ToolCatalog::new();
        catalog.register_builtin_tools().await;

        register_builtin_definitions(&catalog).await;

        let names: Vec<String> = catalog
            .list_root_commands()
            .await
            .into_iter()
            .map(|t| t.name)
            .collect();
        let ghosts: Vec<&String> = names.iter().filter(|n| n.ends_with("-system")).collect();
        assert!(
            ghosts.is_empty(),
            "no `name-system` ghost renames after curated + defs: {names:?}"
        );
        for canonical in ["skill_list", "skill_read", "session_new", "cron_manage"] {
            assert!(
                catalog.check_conflict(canonical).await.is_some(),
                "curated entry for `{canonical}` must still be registered"
            );
        }
    }
}
