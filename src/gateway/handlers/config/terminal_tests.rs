//! Real config write surfaces share the service-owned sources and existing Gateway bus.
use super::{handle_get_full_config, reload_with_terminal_source};
use crate::builtin_tools::self_config::SelfConfigArgs;
use crate::capability::provider::ProviderState;
use crate::config::backup::ConfigBackup;
use crate::config::patcher::ConfigPatcher;
use crate::config::Config;
use crate::executor::builtin_registry::{BuiltinToolConfig, BuiltinToolRegistry};
use crate::executor::ToolRegistry;
use crate::gateway::capability_terminal_tests::terminal_tool_domain_with_config;
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::hot_reload::{ConfigWatcher, ConfigWatcherConfig};
use crate::gateway::protocol::JsonRpcRequest;
use crate::gateway::pty::provider_install::tests::{install_metadata, stage_revision};
use crate::gateway::security::{SecurityStore, SharedTokenManager};
use crate::sync_primitives::Arc;
use serde_json::json;
use std::future::Future;
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use tokio::sync::RwLock;

fn rpc(method: &str) -> JsonRpcRequest {
    JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(1)),
        method: method.into(),
        params: None,
    }
}

fn child_only(test: &str, marker: &str) -> bool {
    if std::env::var_os(marker).is_some() {
        return true;
    }
    let home = tempfile::tempdir().unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env(marker, "1")
        .env("ALEPH_HOME", home.path())
        .output()
        .unwrap();
    assert!(
        result.status.success()
            && String::from_utf8_lossy(&result.stdout).contains(&format!("{marker}:completed")),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    false
}

fn watcher() -> Arc<ConfigWatcher> {
    let path =
        std::path::PathBuf::from(std::env::var_os("ALEPH_HOME").unwrap()).join("gateway.toml");
    std::fs::write(
        &path,
        "[gateway]\nport = 18790\n[agents.main]\nmodel = \"claude-sonnet-4-5\"\n",
    )
    .unwrap();
    Arc::new(
        ConfigWatcher::new(ConfigWatcherConfig {
            config_path: path,
            debounce_duration: Duration::from_millis(100),
            channel_capacity: 8,
        })
        .unwrap(),
    )
}

#[tokio::test]
async fn generation_and_embedding_revoked_before_patch_rollback_and_reload_return() {
    use crate::config::types::memory::{EmbeddingProviderConfig, EmbeddingSettings};
    use crate::generation::{GenerationError, GenerationProviderRegistry};
    use crate::memory::embedding_manager::EmbeddingManager;
    const MARKER: &str = "ALEPH_PROVIDER_SURFACES_CHILD";
    if !child_only("gateway::handlers::config::terminal_tests::generation_and_embedding_revoked_before_patch_rollback_and_reload_return", MARKER) {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("ALEPH_HOME").unwrap());
    let path = home.join("config.toml");
    let vault = Arc::new(SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        home.join("fixture.vault"),
    ));
    vault.generate_token().unwrap();
    vault.store_secret("gen:fixture", "test-key").unwrap();
    let endpoint = wiremock::MockServer::start().await;
    let mut provider = EmbeddingProviderConfig::ollama();
    provider.api_base = endpoint.uri();
    let mut enabled = Config::default();
    enabled.memory.embedding = EmbeddingSettings {
        active_provider_id: provider.id.clone(),
        providers: vec![provider],
    };
    enabled.generation.image_providers.insert(
        "fixture".into(),
        crate::GenerationProviderConfig::new("openai"),
    );
    let mut disabled = enabled.clone();
    disabled
        .generation
        .image_providers
        .get_mut("fixture")
        .unwrap()
        .enabled = false;
    disabled.memory.embedding.providers[0].enabled = false;
    let backup = ConfigBackup::new(home.join("backups"), 10);
    disabled.save_to_file(&path).unwrap();
    backup.create_snapshot(&path).unwrap();
    let timestamp = backup.resolve(None).unwrap().timestamp;
    enabled.save_to_file(&path).unwrap();
    let config = Arc::new(RwLock::new(enabled.clone()));
    let facade = crate::capability::zahir_facade::ZahirFacade::new(
        Default::default(),
        Arc::new(crate::capability::ownership::OwnershipTree::new()),
    );
    let registry = GenerationProviderRegistry::mount(
        &config,
        &config.read().await.generation,
        &vault,
        facade.clone(),
    )
    .unwrap();
    let manager =
        EmbeddingManager::mounted(enabled.memory.embedding.clone(), facade, &vault).unwrap();
    let patcher = Arc::new(
        ConfigPatcher::new(config.clone(), path.clone(), backup).with_vault(vault.clone()),
    );
    let mut server = crate::gateway::server::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    server.register_config_reload_handler_with_patcher(
        watcher(),
        config.clone(),
        None,
        None,
        None,
        Some(patcher.clone()),
    );
    server.register_config_patch_handler(patcher.clone(), vault);
    let _router = server.build_router();
    let reload = || async {
        let result = server
            .handlers()
            .handle(&rpc("config.reload"))
            .await
            .result
            .unwrap();
        assert!(result["reloaded"]
            .as_array()
            .unwrap()
            .iter()
            .any(|target| target == "app_config"));
    };
    for surface in ["patch", "rollback", "reload"] {
        if surface != "patch" {
            enabled.save_to_file(&path).unwrap();
            reload().await;
        }
        manager.init().await.unwrap();
        let image = registry.read().unwrap().get("openai-image").unwrap();
        let embedding = manager.require_active_provider().await.unwrap();
        match surface {
            "patch" => {
                for (key, value) in [
                    ("generation.image_providers.fixture.enabled", json!(false)),
                    (
                        "memory.embedding.providers",
                        json!(disabled.memory.embedding.providers),
                    ),
                ] {
                    let mut request = rpc("config.patch");
                    request.params = Some(json!({"path": key, "patch": value}));
                    let result = server.handlers().handle(&request).await;
                    assert_eq!(result.result.unwrap()["success"], true);
                    if key.starts_with("generation.") {
                        assert!(matches!(
                            image.cancel("stale").await,
                            Err(GenerationError::ProviderError {
                                status_code: Some(403),
                                ..
                            })
                        ));
                    }
                }
            }
            "rollback" => assert!(
                patcher
                    .rollback(Some(&timestamp), false)
                    .await
                    .unwrap()
                    .success
            ),
            _ => {
                disabled.save_to_file(&path).unwrap();
                reload().await;
            }
        }
        assert!(
            matches!(
                image.cancel("stale").await,
                Err(GenerationError::ProviderError {
                    status_code: Some(403),
                    ..
                })
            ),
            "{surface}"
        );
        assert!(
            registry.read().unwrap().get("fixture").is_none(),
            "{surface}"
        );
        assert!(
            manager.require_active_provider().await.is_err(),
            "{surface}"
        );
        assert!(embedding.embed("stale").await.is_err());
        assert!(
            endpoint.received_requests().await.unwrap().is_empty(),
            "{surface}"
        );
    }
    println!("{MARKER}:completed");
}

fn tool_update(enabled: bool) -> serde_json::Value {
    serde_json::to_value(SelfConfigArgs::UpdateConfig {
        config_path: "policies.terminal.enabled".into(),
        config_value: json!(enabled),
        dry_run: false,
        verify: false,
    })
    .unwrap()
}

#[test]
fn terminal_idle_timeout_accepts_only_values_through_one_day() {
    use crate::config::TerminalConfig;

    let legacy: TerminalConfig = toml::from_str("enabled = true").unwrap();
    assert_eq!(
        serde_json::to_value(legacy).unwrap()["idle_timeout_seconds"],
        60
    );
    for seconds in [0, 86_400] {
        let terminal: TerminalConfig =
            toml::from_str(&format!("idle_timeout_seconds = {seconds}")).unwrap();
        assert_eq!(
            serde_json::to_value(terminal).unwrap()["idle_timeout_seconds"],
            seconds
        );
    }
    assert!(toml::from_str::<TerminalConfig>("idle_timeout_seconds = 86401").is_err());
    let schema = schemars::schema_for!(TerminalConfig);
    let timeout = &schema.as_value()["properties"]["idle_timeout_seconds"];
    assert_eq!(timeout["minimum"], 0);
    assert_eq!(timeout["maximum"], 86_400);
}

#[tokio::test]
async fn config_get_projects_terminal_status_only_for_full_reads() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_facade, source, _, _) =
        terminal_tool_domain_with_config(Default::default(), config.clone());
    let (_installation, server, _) = install_metadata();
    let temp = tempfile::tempdir().unwrap();
    let vault = Arc::new(SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        temp.path().join("test.vault"),
    ));

    let unbound = handle_get_full_config(
        rpc("config.get"),
        config.clone(),
        vault.clone(),
        Some(source.clone()),
    )
    .await
    .result
    .unwrap();
    assert_eq!(
        unbound.get("terminal_provider"),
        Some(&serde_json::Value::Null)
    );
    assert!(source.native_lifecycle_snapshot().is_none());

    source
        .mount_terminal(server, Arc::new(GatewayEventBus::new()))
        .unwrap();
    let before = source.native_lifecycle_snapshot().unwrap();
    let full = handle_get_full_config(
        rpc("config.get"),
        config.clone(),
        vault.clone(),
        Some(source.clone()),
    )
    .await
    .result
    .unwrap();
    assert_eq!(
        full["terminal_provider"],
        json!({
            "state": "Cold",
            "generation": 0,
            "desired_revision": null,
            "active_revision": null,
        })
    );
    let mut section = rpc("config.get");
    section.params = Some(json!({"section": "policies"}));
    let section = handle_get_full_config(section, config, vault, Some(source.clone()))
        .await
        .result
        .unwrap();
    assert_eq!(section, full["config"]["policies"]);
    assert_eq!(section["terminal"]["idle_timeout_seconds"], 60);
    assert_eq!(source.native_lifecycle_snapshot().unwrap(), before);
}

#[tokio::test]
async fn terminal_idle_timeout_patches_leave_pending_revision_for_an_intent_retry() {
    use crate::gateway::protocol::INVALID_PARAMS;

    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }

    let (installation, executable, _) = install_metadata();
    let path = installation.path().join("config.toml");
    let initial = Config::default();
    initial.save_to_file(&path).unwrap();
    let config = Arc::new(RwLock::new(initial));
    let mut server = crate::gateway::server::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    let (_facade, source, _, _) =
        terminal_tool_domain_with_config(Default::default(), config.clone());
    let bus = server.event_bus().clone();
    source
        .mount_terminal(executable.clone(), bus.clone())
        .unwrap();
    let patcher = Arc::new(
        ConfigPatcher::new(
            config.clone(),
            path.clone(),
            ConfigBackup::new(installation.path().join("backups"), 10),
        )
        .with_event_bus(bus)
        .with_terminal_capability_source(source.clone()),
    );
    let vault = Arc::new(SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        installation.path().join("test.vault"),
    ));
    server.register_config_patch_handler(patcher.clone(), vault);
    let patch = |path: &str, value: serde_json::Value| {
        let mut patch = rpc("config.patch");
        patch.params = Some(json!({"path": path, "patch": value}));
        patch
    };

    let timeout_path = "policies.terminal.idle_timeout_seconds";
    let original = std::fs::read(&path).unwrap();
    let invalid = server
        .handlers()
        .handle(&patch(timeout_path, json!(86_401)))
        .await;
    assert_eq!(invalid.error.unwrap().code, INVALID_PARAMS);
    assert!(invalid.result.is_none());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(
        config.read().await.policies.terminal.idle_timeout_seconds,
        60
    );
    let revision = "26.9.2";
    let select = patch("policies.terminal.provider_revision", json!(revision));
    let selected = server.handlers().handle(&select).await.result.unwrap();
    assert!(selected.get("live_applied").is_none());
    assert!(source.terminal_config_pending(&config.read().await.policies.terminal));
    stage_revision(installation.path(), revision, &executable);

    for (request, changed) in [
        (patch(timeout_path, json!(0)), true),
        (patch(timeout_path, json!(0)), false),
        (
            patch("policies.terminal", json!({"idle_timeout_seconds": 86_400})),
            true,
        ),
        (
            patch("policies", json!({"terminal": {"idle_timeout_seconds": 0}})),
            true,
        ),
    ] {
        let response = server.handlers().handle(&request).await;
        let result = response
            .result
            .unwrap_or_else(|| panic!("{:?}", response.error));
        if changed {
            assert!(result["live_applied"]
                .as_array()
                .unwrap()
                .contains(&json!("policies.terminal")));
        } else {
            assert_eq!(result["diff"], json!([]));
            assert!(result.get("live_applied").is_none());
        }
        assert!(source.terminal_config_pending(&config.read().await.policies.terminal));
        assert_eq!(
            source.native_lifecycle_snapshot().unwrap().state,
            ProviderState::Cold
        );
    }
    let saved = Config::load_from_file(&path).unwrap();
    assert_eq!(saved.policies.terminal.idle_timeout_seconds, 0);

    let rollback = patcher.rollback(None, false).await.unwrap();
    assert!(rollback.live_applied.contains(&"policies.terminal"));
    assert_eq!(
        config.read().await.policies.terminal.idle_timeout_seconds,
        86_400
    );
    assert!(source.terminal_config_pending(&config.read().await.policies.terminal));

    let retry = server.handlers().handle(&select).await.result.unwrap();
    assert_eq!(retry["diff"], json!([]));
    assert_eq!(retry["live_applied"], json!(["policies.terminal"]));
    assert!(!source.terminal_config_pending(&config.read().await.policies.terminal));
    assert_eq!(
        source.native_lifecycle_snapshot().unwrap().state,
        ProviderState::Cold
    );
}

#[tokio::test]
#[serial_test::serial(spend_global_policy, search_live_handle, subagent_concurrency_cap)]
async fn terminal_cold_patch_self_config_noop_and_explicit_reload_recovery() {
    if !child_only("gateway::handlers::config::terminal_tests::terminal_cold_patch_self_config_noop_and_explicit_reload_recovery", "ALEPH_TERMINAL_SURFACES_CHILD") { return; }
    let home = std::path::PathBuf::from(std::env::var_os("ALEPH_HOME").unwrap());
    let path = home.join("config.toml");
    let mut initial = Config::default();
    initial.policies.terminal.enabled = false;
    initial.save_to_file(&path).unwrap();
    let config = Arc::new(RwLock::new(initial));
    let mut server = crate::gateway::server::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    let (_facade, source, _, _) =
        terminal_tool_domain_with_config(Default::default(), config.clone());
    server.register_terminal_handlers(source.clone());
    server.register_config_reload_handler(watcher(), config.clone());
    let bus = server.event_bus().clone();
    let patcher = Arc::new(
        ConfigPatcher::new(
            config.clone(),
            path.clone(),
            ConfigBackup::new(home.join("backups"), 10),
        )
        .with_event_bus(bus.clone())
        .with_terminal_capability_source(source.clone()),
    );
    let tools = BuiltinToolRegistry::with_config(BuiltinToolConfig {
        config: Some(config.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    tools.set_config_patcher(patcher.clone());
    assert!(tools.get_tool("self_config").is_some());
    let vault = Arc::new(SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        home.join("test.vault"),
    ));
    server.register_config_patch_handler(patcher.clone(), vault);
    let _router = server.build_router();
    let initial = source.native_lifecycle_snapshot().unwrap();
    assert_eq!(
        (initial.state, initial.generation),
        (ProviderState::Disabled, 0)
    );
    let mut patch = rpc("config.patch");
    patch.params = Some(json!({"path":"policies.terminal.enabled", "patch":true}));
    let result = server.handlers().handle(&patch).await.result.unwrap();
    assert_eq!(result["success"], true);
    assert_eq!(result["reload_impact"]["kind"], "live");
    let (provider, generation) = source.native_provider_generation().unwrap();
    assert_eq!(provider.snapshot(), (ProviderState::Cold, 0));
    let disabled_snapshot = patcher.list_backups().unwrap().pop().unwrap().timestamp;

    let disabled = tools
        .execute_tool("self_config", tool_update(false))
        .await
        .unwrap();
    assert_eq!(disabled["data"]["reload_impact"]["kind"], "live");
    assert_eq!(provider.snapshot(), (ProviderState::Disabled, generation));
    let saved = std::fs::read(&path).unwrap();
    let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    let backups = patcher.list_backups().unwrap().len();
    let noop = tools
        .execute_tool("self_config", tool_update(false))
        .await
        .unwrap();
    assert!(noop["message"]
        .as_str()
        .unwrap()
        .contains("no change applied"));
    assert_eq!(std::fs::read(&path).unwrap(), saved);
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    assert_eq!(patcher.list_backups().unwrap().len(), backups);
    patch.params = Some(json!({"path":"policies.terminal.enabled", "patch":false}));
    let no_retry = server.handlers().handle(&patch).await.result.unwrap();
    assert_eq!(no_retry["diff"], json!([]));
    assert!(no_retry.get("live_applied").is_none());

    let reloaded = server
        .handlers()
        .handle(&rpc("config.reload"))
        .await
        .result
        .unwrap();
    assert!(reloaded["reloaded"]
        .as_array()
        .unwrap()
        .contains(&json!("live:policies.terminal")));
    assert_eq!(provider.snapshot(), (ProviderState::Disabled, generation));
    let enabled = tools
        .execute_tool("self_config", tool_update(true))
        .await
        .unwrap();
    assert_eq!(enabled["data"]["reload_impact"]["kind"], "live");
    assert_eq!(provider.snapshot(), (ProviderState::Cold, generation));
    let args = serde_json::to_value(SelfConfigArgs::RollbackConfig {
        timestamp: Some(disabled_snapshot),
        dry_run: false,
    })
    .unwrap();
    let result = tools.execute_tool("self_config", args).await.unwrap();
    assert!(result["data"]["live_applied"]
        .as_array()
        .unwrap()
        .contains(&json!("policies.terminal")));
    assert!(!config.read().await.policies.terminal.enabled);
    assert_eq!(provider.snapshot(), (ProviderState::Disabled, generation));
    println!("ALEPH_TERMINAL_SURFACES_CHILD:completed");
}

#[tokio::test]
#[serial_test::serial(spend_global_policy, search_live_handle, subagent_concurrency_cap)]
async fn terminal_reload_releases_config_guard_before_the_lifecycle_receipt() {
    if !child_only("gateway::handlers::config::terminal_tests::terminal_reload_releases_config_guard_before_the_lifecycle_receipt", "ALEPH_TERMINAL_RELOAD_ORDER_CHILD") { return; }
    let path =
        std::path::PathBuf::from(std::env::var_os("ALEPH_HOME").unwrap()).join("config.toml");
    let mut disk = Config::default();
    disk.policies.terminal.enabled = false;
    disk.policies.terminal.idle_timeout_seconds = 0;
    disk.save_to_file(&path).unwrap();
    let config = Arc::new(RwLock::new(Config::default()));
    let bus = Arc::new(GatewayEventBus::new());
    let (_facade, source, _, _) =
        terminal_tool_domain_with_config(Default::default(), config.clone());
    let (_installation, server, _) = install_metadata();
    source.mount_terminal(server, bus.clone()).unwrap();
    let (provider, generation) = source.native_provider_generation().unwrap();
    let held_read = config.read().await;
    let mut reload = std::pin::pin!(reload_with_terminal_source(
        rpc("config.reload"),
        watcher(),
        config.clone(),
        bus.clone(),
        Some(source.clone()),
    ));
    // Keep the reload's installation write queued, then put another writer behind it.
    std::future::poll_fn(|cx| {
        assert!(reload.as_mut().poll(cx).is_pending());
        if config.try_read().is_err() {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
    let mut newer = std::pin::pin!(config.write());
    assert!(newer
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending());
    drop(held_read);
    assert!(
        reload
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending(),
        "reload should be waiting on the submitted lifecycle receipt"
    );
    let Poll::Ready(latest) = newer.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("reload retained the write guard across live apply")
    };
    assert!(
        !latest.policies.terminal.enabled,
        "reload installed disk intent first"
    );
    assert_eq!(latest.policies.terminal.idle_timeout_seconds, 0);
    drop(latest);
    let result = reload.await.result.unwrap();
    assert!(result["reloaded"]
        .as_array()
        .unwrap()
        .contains(&json!("live:policies.terminal")));
    assert!(!config.read().await.policies.terminal.enabled);
    assert_eq!(provider.snapshot(), (ProviderState::Disabled, generation));
    disk.policies.terminal.enabled = true;
    disk.policies.terminal.idle_timeout_seconds = 86_400;
    disk.save_to_file(&path).unwrap();
    let result = reload_with_terminal_source(
        rpc("config.reload"),
        watcher(),
        config.clone(),
        bus,
        Some(source),
    )
    .await
    .result
    .unwrap();
    assert!(result["reloaded"]
        .as_array()
        .unwrap()
        .contains(&json!("live:policies.terminal")));
    assert_eq!(result["terminal_provider"]["desired_revision"], "26.9.1");
    assert_eq!(
        config.read().await.policies.terminal.idle_timeout_seconds,
        86_400
    );
    assert!(result["terminal_provider"]["active_revision"].is_null());
    assert_eq!(provider.snapshot(), (ProviderState::Cold, generation));
    println!("ALEPH_TERMINAL_RELOAD_ORDER_CHILD:completed");
}

#[tokio::test]
#[ignore = "set ALEPH_TASK4A_COMPANION and ALEPH_TASK5A_REPLACEMENT to built companions"]
#[serial_test::serial(spend_global_policy, search_live_handle, subagent_concurrency_cap)]
async fn terminal_provider_registered_revision_patch_and_rollback_replace_the_active_generation() {
    use crate::gateway::pty::provider_install::tests::{install_companion, select_default};

    crate::session::in_process::install_test_session_service();
    let _journal = crate::builtin_tools::process_journal::test_gate();
    let (installed, executable) = install_companion();
    crate::builtin_tools::process_journal::init_and_reconcile(installed.path().join("journal"));
    let replacement = std::env::var_os("ALEPH_TASK5A_REPLACEMENT").unwrap();
    let alternate_revision = format!("{}-alt", env!("CARGO_PKG_VERSION"));
    stage_revision(
        installed.path(),
        &alternate_revision,
        std::path::Path::new(&replacement),
    );
    let mut initial = Config::default();
    initial.policies.terminal.enabled = true;
    initial.agents.defaults.workspace_root = Some(installed.path().join("workspace"));
    let path = installed.path().join("config.toml");
    initial.save_to_file(&path).unwrap();
    let config = Arc::new(RwLock::new(initial));
    let mut server = crate::gateway::server::GatewayServer::new("127.0.0.1:0".parse().unwrap());
    let (_facade, source, _, _) =
        terminal_tool_domain_with_config(Default::default(), config.clone());
    let bus = server.event_bus().clone();
    source.mount_terminal(executable, bus.clone()).unwrap();
    server.register_terminal_handlers(source.clone());
    let patcher = Arc::new(
        ConfigPatcher::new(
            config.clone(),
            path.clone(),
            ConfigBackup::new(installed.path().join("backups"), 10),
        )
        .with_event_bus(bus)
        .with_terminal_capability_source(source.clone()),
    );
    let vault = Arc::new(SharedTokenManager::new(
        Arc::new(SecurityStore::in_memory().unwrap()),
        installed.path().join("test.vault"),
    ));
    server.register_config_patch_handler(patcher.clone(), vault);
    let _router = server.build_router();
    let cold = config.read().await.policies.terminal.clone();
    source
        .submit_terminal_config(&cold, true)
        .unwrap()
        .unwrap()
        .wait()
        .await
        .unwrap();
    let cold = source.native_lifecycle_snapshot().unwrap();
    assert_eq!(cold.state, ProviderState::Cold);
    assert_eq!(cold.generation, 0);
    assert_eq!(
        cold.desired_revision.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(cold.active_revision, None);
    select_default(installed.path(), &alternate_revision);
    let response = server.handlers().handle(&rpc("pty.spawn")).await;
    assert!(response.result.is_some(), "{:?}", response.error);
    let (handle, first) = source.native_provider_generation().unwrap();
    let active = source.native_lifecycle_snapshot().unwrap();
    assert_eq!(active.state, ProviderState::Ready);
    assert_eq!(
        active.active_revision.as_deref(),
        Some(alternate_revision.as_str())
    );
    assert_eq!(active.desired_revision, active.active_revision);
    let mut patch = rpc("config.patch");
    patch.params = Some(
        json!({"path":"policies.terminal.provider_revision", "patch":env!("CARGO_PKG_VERSION")}),
    );
    let response = server.handlers().handle(&patch).await;
    let patched = response
        .result
        .unwrap_or_else(|| panic!("{:?}", response.error));
    assert_eq!(patched["reload_impact"]["kind"], "live", "{patched}");
    let active = source.native_lifecycle_snapshot().unwrap();
    assert_eq!(active.state, ProviderState::Ready);
    assert_eq!(active.generation, first + 1);
    assert_eq!(
        active.active_revision.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    let backup = patcher.list_backups().unwrap().pop().unwrap();
    let result = patcher
        .rollback(Some(&backup.timestamp), false)
        .await
        .unwrap();
    assert!(result.live_applied.contains(&"policies.terminal"));
    assert_eq!(
        config.read().await.policies.terminal.provider_revision,
        None
    );
    assert_eq!(
        Config::load_from_file(&path)
            .unwrap()
            .policies
            .terminal
            .provider_revision,
        None
    );
    let active = source.native_lifecycle_snapshot().unwrap();
    assert_eq!(active.state, ProviderState::Ready);
    assert_eq!(active.generation, first + 2);
    assert_eq!(
        active.desired_revision.as_deref(),
        Some(alternate_revision.as_str())
    );
    assert_eq!(active.active_revision, active.desired_revision);
    assert!(handle.same_instance(&source.native_provider_generation().unwrap().0));
    source.shutdown_terminal().await.unwrap();
}
