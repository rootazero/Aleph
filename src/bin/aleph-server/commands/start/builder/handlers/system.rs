use super::{
    group_chat_handlers, identity_handlers, oauth_handlers, Arc, GatewayServer, GroupChatExecutor,
    SharedIdentityCtx, SharedOrchestrator,
};

pub(in crate::commands::start) fn register_daemon_handlers(
    server: &mut GatewayServer,
    start_time: std::time::Instant,
    shutdown: Arc<tokio::sync::Notify>,
    daemon: bool,
) {
    use alephcore::gateway::handlers::daemon_control;

    // daemon.logs is already registered as stateless in HandlerRegistry::new()
    // Wire daemon.status with the actual start_time
    let start = start_time;
    server.handlers_mut().register("daemon.status", move |req| {
        let st = start;
        async move { daemon_control::handle_status(req, st).await }
    });

    register_handler!(
        server,
        "daemon.shutdown",
        daemon_control::handle_shutdown,
        shutdown
    );

    if !daemon {
        println!("Daemon methods:");
        println!("  - daemon.status   : Server runtime status");
        println!("  - daemon.shutdown : Graceful shutdown");
        println!("  - daemon.logs     : View recent logs");
        println!();
    }
}

/// Register the authenticated browser grant surface. Until core boot installs
/// the real backend, producer registry and explicit trusted public origin via
/// set_browser_viewer_backend, these handlers return only generic denial.
/// That setter re-registers after installation, so call order cannot fork state.
pub(in crate::commands::start) fn register_browser_viewer_handlers(server: &mut GatewayServer) {
    server.register_browser_viewer_handlers();
}

// ─── register_oauth_handlers ─────────────────────────────────────────────────

pub(in crate::commands::start) fn register_oauth_handlers(
    server: &mut GatewayServer,
    oauth_state: &oauth_handlers::SharedOAuthState,
    config: &Arc<tokio::sync::RwLock<alephcore::Config>>,
    vault: &Arc<alephcore::gateway::security::SharedTokenManager>,
    daemon: bool,
) {
    register_handler!(
        server,
        "providers.oauthLogin",
        oauth_handlers::handle_oauth_login,
        oauth_state,
        config,
        vault
    );
    register_handler!(
        server,
        "providers.oauthLogout",
        oauth_handlers::handle_oauth_logout,
        oauth_state,
        config,
        vault
    );
    register_handler!(
        server,
        "providers.oauthStatus",
        oauth_handlers::handle_oauth_status,
        oauth_state,
        config,
        vault
    );

    if !daemon {
        println!("OAuth methods:");
        println!("  - providers.oauthLogin  : Start browser OAuth login");
        println!("  - providers.oauthLogout : Clear OAuth token");
        println!("  - providers.oauthStatus : Check OAuth status");
        println!();
    }
}

// ─── register_identity_handlers ──────────────────────────────────────────────

pub(in crate::commands::start) fn register_identity_handlers(
    server: &mut GatewayServer,
    ctx: &SharedIdentityCtx,
) {
    register_handler!(server, "identity.get", identity_handlers::handle_get, ctx);
    register_handler!(server, "identity.set", identity_handlers::handle_set, ctx);
    register_handler!(
        server,
        "identity.clear",
        identity_handlers::handle_clear,
        ctx
    );
    register_handler!(server, "identity.list", identity_handlers::handle_list, ctx);
}

// ─── register_group_chat_handlers ───────────────────────────────────────────

pub(in crate::commands::start) fn register_group_chat_handlers(
    server: &mut GatewayServer,
    orch: &SharedOrchestrator,
    executor: &Arc<GroupChatExecutor>,
    daemon: bool,
) {
    register_handler!(
        server,
        "group_chat.start",
        group_chat_handlers::handle_start,
        orch,
        executor
    );
    register_handler!(
        server,
        "group_chat.continue",
        group_chat_handlers::handle_continue,
        orch,
        executor
    );
    register_handler!(
        server,
        "group_chat.mention",
        group_chat_handlers::handle_mention,
        orch,
        executor
    );
    register_handler!(
        server,
        "group_chat.end",
        group_chat_handlers::handle_end,
        orch
    );
    register_handler!(
        server,
        "group_chat.list",
        group_chat_handlers::handle_list,
        orch
    );
    register_handler!(
        server,
        "group_chat.history",
        group_chat_handlers::handle_history,
        orch
    );

    if !daemon {
        println!("Group Chat methods:");
        println!("  - group_chat.start    : Start a new group chat session");
        println!("  - group_chat.continue : Continue with new message");
        println!("  - group_chat.mention  : Mention specific personas");
        println!("  - group_chat.end      : End a session");
        println!("  - group_chat.list     : List active sessions");
        println!("  - group_chat.history  : Get conversation history");
        println!();
    }
}

// ─── register_agents_handlers ───────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use alephcore::gateway::protocol::JsonRpcRequest;
    use std::future::Future;

    #[tokio::test(start_paused = true)]
    async fn registered_daemon_shutdown_signals_owned_cleanup() {
        let mut server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let shutdown = Arc::new(tokio::sync::Notify::new());
        register_daemon_handlers(
            &mut server,
            std::time::Instant::now(),
            shutdown.clone(),
            true,
        );
        let response = server
            .handlers()
            .handle(&JsonRpcRequest::new("daemon.shutdown", None, None))
            .await;
        assert_eq!(response.result.unwrap()["status"], "shutting_down");
        tokio::time::timeout(std::time::Duration::from_secs(1), shutdown.notified())
            .await
            .expect("shutdown should notify the daemon after sending the response");
    }

    struct NoMcpTools;

    impl alephcore::executor::ToolRegistry for NoMcpTools {
        fn get_tool(&self, _name: &str) -> Option<&alephcore::tool_metadata::UnifiedTool> {
            None
        }

        fn execute_tool(
            &self,
            _name: &str,
            _arguments: serde_json::Value,
        ) -> std::pin::Pin<
            Box<dyn Future<Output = alephcore::error::Result<serde_json::Value>> + Send + '_>,
        > {
            Box::pin(async { unreachable!("the SSE shutdown test does not invoke tools") })
        }
    }

    #[tokio::test]
    async fn registered_daemon_shutdown_settles_terminal_with_open_plain_mcp_stream() {
        use crate::commands::start::{builder::StartupResources, helpers::setup_graceful_shutdown};
        use alephcore::capability::{
            ownership::OwnershipTree, projection_host::ProjectionHost, provider::ProviderState,
            tool_adapters::TerminalCapabilitySource,
        };
        use alephcore::gateway::{
            mcp_face::{http::SESSION_HEADER, McpFace, McpFaceConfig},
            pty,
            security::{DeviceTokenManager, SecurityStore},
        };
        use clap::Parser;
        use serde_json::json;
        use std::time::Duration;
        use tokio::{
            sync::RwLock,
            time::{sleep, timeout},
        };

        let temp = tempfile::tempdir().unwrap();
        let mut args = crate::cli::Args::parse_from(["aleph-server", "--daemon"]);
        args.pid_file = temp
            .path()
            .join("gateway.pid")
            .to_string_lossy()
            .into_owned();
        let shutdown = Arc::new(tokio::sync::Notify::new());
        let shutdown_rx = setup_graceful_shutdown(&args, shutdown.clone());

        let tree = Arc::new(OwnershipTree::new());
        let host =
            ProjectionHost::mount(alephcore::tools::ToolHandlerRegistry::new(), tree.clone());
        assert!(host.wait_until_ready().await);
        let facade = host.facade();
        let mut config = alephcore::Config::default();
        config.policies.terminal.enabled = true;
        let terminal = config.policies.terminal.clone();
        let source = Arc::new(TerminalCapabilitySource::new(
            host.specials(),
            facade.policy(),
            Arc::downgrade(&facade),
            Arc::new(RwLock::new(config)),
        ));
        facade
            .bind_terminal_source(Arc::downgrade(&source))
            .unwrap();
        source.bind_handler().unwrap();
        let mut resources = StartupResources::new();
        resources.install_ownership_tree(tree);
        resources.install_projection_host(host);
        resources.install_terminal_source(source.clone());

        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = port.local_addr().unwrap();
        let mut server = GatewayServer::new(addr);
        server.register_terminal_handlers(source.clone());
        register_daemon_handlers(&mut server, std::time::Instant::now(), shutdown, true);
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        server.set_security_store(store.clone());
        server.set_device_token_manager(Arc::new(DeviceTokenManager::new(store)));
        server.set_mcp_face(Arc::new(McpFace::new(
            &McpFaceConfig {
                enabled: true,
                expose: vec![],
            },
            Arc::new(NoMcpTools),
            Vec::new(),
            None,
            None,
            server.operator_presence_probe(),
        )));
        let server = Arc::new(server);
        drop(port);
        let gateway = server.clone();
        let running = tokio::spawn(async move {
            resources
                .run_gateway(&gateway, shutdown_rx, None)
                .await
                .unwrap();
            resources.cleanup().await.unwrap();
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://{addr}/mcp");
        let init = timeout(Duration::from_secs(5), async {
            loop {
                let response = client
                    .post(&url)
                    .json(&json!({
                        "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                            "protocolVersion": "2025-03-26", "capabilities": {},
                            "clientInfo": {"name": "shutdown-test", "version": "0"}
                        }
                    }))
                    .send()
                    .await;
                match response {
                    Ok(response) => break response.error_for_status().unwrap(),
                    Err(error) if error.is_connect() => sleep(Duration::from_millis(20)).await,
                    Err(error) => panic!("MCP initialize request: {error}"),
                }
            }
        })
        .await
        .expect("plain Gateway should accept the MCP initialize request");
        let session = init.headers()[SESSION_HEADER].clone();
        let mut stream = timeout(
            Duration::from_secs(5),
            client
                .get(&url)
                .header(SESSION_HEADER, session)
                .header("Accept", "text/event-stream")
                .send(),
        )
        .await
        .unwrap()
        .unwrap()
        .error_for_status()
        .unwrap();
        assert_eq!(stream.headers()["content-type"], "text/event-stream");
        assert!(timeout(Duration::from_millis(50), stream.chunk())
            .await
            .is_err());

        let manager = pty::try_manager().expect("terminal manager initialized by Gateway boot");
        let before = manager.lifecycle_snapshot();
        assert_eq!(before.state, ProviderState::Ready);
        assert!(before.driver_active);
        let response = server
            .handlers()
            .handle(&JsonRpcRequest::new(
                "daemon.shutdown",
                None,
                Some(json!(2)),
            ))
            .await;
        assert_eq!(response.result.unwrap()["status"], "shutting_down");

        let settled = timeout(Duration::from_secs(2), async {
            loop {
                let snapshot = manager.lifecycle_snapshot();
                if snapshot.state == ProviderState::Stopped {
                    break snapshot;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("terminal should settle before the open SSE drain deadline");
        assert_eq!(settled.generation, before.generation);
        assert!(!settled.driver_active);
        assert!(settled.failure.is_none());
        assert!(
            !running.is_finished(),
            "the SSE connection should still be draining"
        );
        assert!(source
            .apply_terminal_config(&terminal, server.event_bus().clone())
            .await
            .is_err());
        timeout(Duration::from_secs(5), running)
            .await
            .expect("the open SSE stream must not stall Gateway shutdown")
            .unwrap();
        let end = timeout(Duration::from_secs(1), stream.chunk())
            .await
            .expect("the listener must close the open SSE stream");
        assert!(!matches!(end, Ok(Some(_))));
    }
}
