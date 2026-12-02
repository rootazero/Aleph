use super::{
    config_handlers, serve_webchat_on_listener, Arc, Args, ConfigEvent, ConfigWatcher,
    ConfigWatcherConfig, GatewayServer, PathBuf,
};

pub(in crate::commands::start) async fn setup_config_watcher(
    server: &mut GatewayServer,
    config_path: Option<PathBuf>,
    event_bus: &Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    daemon_mode: bool,
    app_config: Option<Arc<tokio::sync::RwLock<alephcore::Config>>>,
    channels: Arc<alephcore::gateway::channel_registry::ChannelRegistry>,
    browser: Arc<alephcore::capability::browser_source::BrowserCapabilitySource>,
    mcp_provider: alephcore::gateway::mcp_provider::McpProviderRuntime,
    sandbox_provider: Arc<alephcore::sandbox::provider::SandboxProvider>,
    patcher: Arc<alephcore::ConfigPatcher>,
) -> Option<(Arc<ConfigWatcher>, tokio::task::JoinHandle<()>)> {
    let path = config_path?;

    if !path.exists() {
        if !daemon_mode {
            println!(
                "No config file found at {}, hot reload disabled",
                path.display()
            );
            println!();
        }
        return None;
    }

    let watcher_config = ConfigWatcherConfig {
        config_path: path.clone(),
        debounce_duration: std::time::Duration::from_millis(500),
        channel_capacity: 16,
    };

    match ConfigWatcher::new(watcher_config) {
        Ok(watcher) => {
            let watcher = Arc::new(watcher);

            // Register config handlers
            if let Some(ref ac) = app_config {
                server.register_config_reload_handler_with_patcher(
                    watcher.clone(),
                    ac.clone(),
                    Some(channels),
                    Some(browser),
                    Some(mcp_provider),
                    Some(patcher),
                );
            } else {
                register_handler!(
                    server,
                    "config.reload",
                    config_handlers::handle_reload,
                    watcher.clone()
                );
            }
            register_handler!(
                server,
                "config.validate",
                config_handlers::handle_validate,
                watcher.clone()
            );
            register_handler!(
                server,
                "config.path",
                config_handlers::handle_path,
                watcher.clone()
            );

            if !daemon_mode {
                println!("Config methods:");
                println!("  - config.reload   : Force reload configuration");
                println!("  - config.get      : Get current configuration");
                println!("  - config.validate : Validate config file");
                println!("  - config.path     : Get config file path");
                println!();
            }

            // Start watching for config changes
            let watcher_for_watch = watcher.clone();
            let event_bus_for_config = event_bus.clone();
            let initial_privacy_config = watcher_for_watch.current_config().await.privacy.clone();
            let handle = tokio::spawn(async move {
                let mut config_rx = watcher_for_watch.subscribe();
                let mut last_privacy = initial_privacy_config;

                // Start the file watcher
                let watcher_handle = watcher_for_watch.clone().start_watching();

                // Process config events
                loop {
                    match config_rx.recv().await {
                        Ok(event) => match event {
                            ConfigEvent::Reloaded(new_config) => {
                                if !daemon_mode {
                                    println!(
                                        "Configuration reloaded: {} agents",
                                        new_config.agents.len()
                                    );
                                }

                                if let Some(config) = &app_config {
                                    if let Err(error) =
                                        config_handlers::reload_sandbox_selection_from_watcher(
                                            watcher_for_watch.config_path(),
                                            config,
                                            &sandbox_provider,
                                        )
                                        .await
                                    {
                                        tracing::warn!(%error, "Sandbox config watcher apply failed");
                                    }
                                }

                                // Hot-reload PII filtering config if privacy settings changed
                                if new_config.privacy != last_privacy {
                                    alephcore::pii::PiiEngine::reload(new_config.privacy.clone());
                                    if !daemon_mode {
                                        println!(
                                            "PII filtering config reloaded (enabled: {})",
                                            new_config.privacy.pii_filtering
                                        );
                                    }
                                    last_privacy = new_config.privacy.clone();
                                }

                                // Emit event to connected clients
                                use alephcore::gateway::TopicEvent;
                                let event = TopicEvent::new(
                                    "config.reloaded",
                                    serde_json::json!({
                                        "agents": new_config.agents.keys().collect::<Vec<_>>(),
                                        "timestamp": chrono::Utc::now().to_rfc3339(),
                                    }),
                                );
                                if let Err(e) = event_bus_for_config.publish_json(&event) {
                                    tracing::warn!(
                                        "Failed to publish config reloaded event: {}",
                                        e
                                    );
                                }
                            }
                            ConfigEvent::ValidationFailed(err) => {
                                if !daemon_mode {
                                    eprintln!("Config validation failed: {err}");
                                }
                                use alephcore::gateway::TopicEvent;
                                let event = TopicEvent::new(
                                    "config.error",
                                    serde_json::json!({
                                        "error": err,
                                        "timestamp": chrono::Utc::now().to_rfc3339(),
                                    }),
                                );
                                if let Err(e) = event_bus_for_config.publish_json(&event) {
                                    tracing::warn!("Failed to publish config error event: {}", e);
                                }
                            }
                            ConfigEvent::FileError(err) => {
                                if !daemon_mode {
                                    eprintln!("Config file error: {err}");
                                }
                            }
                        },
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!(
                                skipped = n,
                                "config hot-reload lagged, resuming from oldest retained event"
                            );
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }

                // Wait for watcher to finish (it won't unless there's an error)
                if let Err(e) = watcher_handle.await {
                    tracing::warn!("Config watcher task ended with error: {}", e);
                }
            });

            if !daemon_mode {
                println!("Hot config reload enabled: {}", path.display());
                println!();
            }

            Some((watcher, handle))
        }
        Err(e) => {
            tracing::warn!(error = %e, "Config watcher creation failed; config.reload/validate/path will be unavailable");
            if !daemon_mode {
                eprintln!("Warning: Failed to initialize config watcher: {e}");
            }
            None
        }
    }
}

// ─── start_webchat_server ────────────────────────────────────────────────────

pub(in crate::commands::start) async fn start_webchat_server(
    args: &Args,
    final_bind: &str,
    final_port: u16,
) -> Result<Option<tokio::task::JoinHandle<()>>, String> {
    use std::net::SocketAddr;

    let webchat_dir = args.webchat_dir.clone().or_else(|| {
        // Try default locations: ./interfaces/webchat/dist or ../interfaces/webchat/dist or ~/.aleph/webchat
        let mut candidates = vec![
            PathBuf::from("interfaces/webchat/dist"),
            PathBuf::from("../interfaces/webchat/dist"),
        ];
        if let Ok(config_dir) = alephcore::utils::paths::get_config_dir() {
            candidates.push(config_dir.join("webchat"));
        }
        candidates.into_iter().find(|p| p.exists())
    });

    let Some(webchat_path) = webchat_dir else {
        return Ok(None);
    };

    if !webchat_path.exists() {
        if !args.daemon {
            println!("WebChat directory not found: {}", webchat_path.display());
            println!();
        }
        return Ok(None);
    }

    let webchat_port = args.webchat_port.unwrap_or(final_port);
    let webchat_addr: SocketAddr = match final_bind.parse::<std::net::IpAddr>() {
        Ok(ip) => SocketAddr::new(ip, webchat_port),
        Err(e) => return Err(format!("Invalid webchat bind address '{final_bind}': {e}")),
    };

    // Only start separate HTTP server if port is different from WS port
    if webchat_port == final_port {
        if !args.daemon {
            println!("WebChat UI directory found: {}", webchat_path.display());
            println!("  Note: WebChat requires a separate HTTP port (use --webchat-port)");
            println!();
        }
        return Ok(None);
    }

    // Test and retain the listener before spawning so the startup check and the
    // long-lived server own the same socket. The task handle is joined by the
    // gateway shutdown path below.
    let listener = tokio::net::TcpListener::bind(webchat_addr)
        .await
        .map_err(|e| format!("WebChat listener failed to bind on {webchat_addr}: {e}"))?;
    if !args.daemon {
        println!("WebChat UI:");
        println!("  - URL: http://{webchat_addr}");
        println!("  - Static: {}", webchat_path.display());
        println!();
    }
    let handle = tokio::spawn(async move {
        if let Err(e) = serve_webchat_on_listener(listener, webchat_path).await {
            tracing::error!("WebChat server error: {}", e);
        }
    });
    Ok(Some(handle))
}

// ─── register_memory_handlers ────────────────────────────────────────────────
