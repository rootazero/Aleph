//! Aleph Server - Self-hosted AI Assistant Server
//!
//! A standalone server that provides the complete Aleph backend, including:
//! - Gateway Layer: WebSocket control plane (JSON-RPC 2.0)
//! - Control Plane: Configuration management UI
//! - Agent Loop: Observe-Think-Act-Feedback cycle
//! - Execution Layer: Tool execution, MCP, extensions
//! - Storage Layer: Memory, config, keychain
//!
//! # Architecture
//!
//! Aleph follows a server-centric architecture:
//! - **Server** (this binary): Self-contained AI engine — all execution happens here
//! - **Interfaces**: macOS App, TUI, CLI, Telegram, Discord (pure I/O)
//!
//! # Usage
//!
//! ```bash
//! # Run with default settings (127.0.0.1:18790)
//! cargo run --bin aleph-server
//!
//! # Specify custom bind address and port
//! cargo run --bin aleph-server -- --bind 0.0.0.0 --port 9000
//!
//! # Load configuration from file
//! cargo run --bin aleph-server -- --config ~/.aleph/gateway.toml
//!
//! # Run as daemon (background process)
//! cargo run --bin aleph-server -- --daemon
//!
//! # Stop a running daemon
//! cargo run --bin aleph-server -- stop
//!
//! # Check server status
//! cargo run --bin aleph-server -- status
//! ```
//!
//! # Testing
//!
//! Use `websocat` or any WebSocket client to connect:
//!
//! ```bash
//! # Health check
//! echo '{"jsonrpc":"2.0","method":"health","id":1}' | websocat ws://127.0.0.1:18790/ws
//!
//! # Echo test
//! echo '{"jsonrpc":"2.0","method":"echo","params":{"hello":"world"},"id":2}' | websocat ws://127.0.0.1:18790/ws
//!
//! # Version info
//! echo '{"jsonrpc":"2.0","method":"version","id":3}' | websocat ws://127.0.0.1:18790/ws
//! ```

// DI-heavy boot/builder fns; bundling args into a struct is pure churn.
#![allow(clippy::too_many_arguments)]

mod cli;
mod commands;
mod daemon;
mod server_init;

use clap::Parser;
use cli::{Args, Command, PluginAction, PluginsAction};

/// Entry point: parse args and daemonize BEFORE starting the tokio runtime.
///
/// `fork()` is not safe in a multi-threaded process. Since `#[tokio::main]`
/// spawns worker threads immediately, we must daemonize in a synchronous
/// `main()` and then build the tokio runtime manually.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "windows")]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref()
            == Some(std::ffi::OsStr::new(
                aleph_desktop_windows::OFFLINE_STT_WORKER_ARG,
            ))
        {
            if args.next().is_some() {
                return Err("unexpected argument in offline speech worker mode".into());
            }
            std::process::exit(aleph_desktop_windows::run_offline_stt_worker());
        }
    }
    let mut args = Args::parse();
    if args.desktop_ipc.is_some() || args.desktop_ipc_auto || args.desktop_ipc_only {
        if !aleph_client::local_ipc::AVAILABLE {
            return Err("Desktop IPC is unavailable on this platform".into());
        }
        if !matches!(args.command, Some(Command::Start) | None) {
            return Err("--desktop-ipc is only available when starting the Gateway".into());
        }
        #[cfg(windows)]
        if let Some(endpoint) = args.desktop_ipc.as_deref() {
            aleph_client::local_ipc::windows::validate_endpoint(endpoint)?;
        }
    }

    // Resolve local operator state before any project configuration, plugins,
    // network listener or asynchronous runtime can be initialized.
    if let Some(Command::SandboxAdmin { request }) = args.command {
        if args.config.is_some()
            || args.daemon
            || args.bind.is_some()
            || args.port.is_some()
            || args.desktop_local
            || args.desktop_enrollment.is_some()
        {
            return Err("sandbox management takes no server or configuration target".into());
        }
        return commands::sandbox_admin::run(request)
            .map_err(|error| error.to_string().escape_debug().to_string().into());
    }

    #[cfg(unix)]
    if let Some(Command::Recovery { action }) = args.command {
        return commands::recovery::run(action);
    }

    // `--config <path>` has to pin the config file for the WHOLE process, not
    // just for the gateway loader that is handed the flag. Do it here, before
    // anything else can resolve a config path: `ConfigPatcher`, `AgentManager`
    // and every `Config::load()` caller read the pin, and they are built deep
    // inside `handle_start`. Pinning late would leave the process split across
    // two files — which is exactly the bug this fixes.
    if let Some(path) = args.config.as_ref() {
        alephcore::Config::set_effective_path(daemon::expand_path(&path.to_string_lossy()))
            .expect("--config pinned twice; this is meant to be the only pin site");
    } else {
        // A pin and a missing pin read identically through `effective_path()`,
        // so the operator debugging "my --config was ignored" has no way to
        // tell "no flag was passed" from "the flag was passed and the pin never
        // happened". Say which.
        alephcore::Config::decline_effective_path(
            "no `--config <path>` was given on the command line: this process \
             reads and writes the default config file (`$ALEPH_HOME/config.toml`, \
             else `~/.aleph/config.toml`)",
        );
    }

    // Spec C Tasks 5 + 19: acquire the cross-process singleton lock as
    // the FIRST meaningful action on the `start` path. Other subcommands
    // run their own policy dispatch (see `src/cli/policy.rs` and the
    // per-handler `with_policy` / `run_no_lock` calls in
    // `commands/{secret,plugins,gateway,bootstrap_runtime}.rs`),
    // so we only need to acquire here when entering the long-running
    // server.
    //
    // Why in `main()` and not inside `handle_start`? `daemonize()` calls
    // `fork()`, which is unsafe in a multi-threaded process. The lock
    // must be acquired BEFORE the tokio runtime spawns its worker
    // threads — i.e., in this synchronous `main()`. The fcntl/flock is
    // held on a fd that survives `fork()`, so the daemonized child
    // continues to own the lock after the parent exits.
    let mut _instance_lock = match args.command {
        Some(Command::Start) | None => {
            use std::path::PathBuf;
            // Resolve the data dir through the single authoritative resolver
            // (honours ALEPH_HOME / $HOME) so the singleton lock lands in the
            // SAME ~/.aleph/data as config, vault and logs. Using dirs::home_dir()
            // here previously diverged on macOS (it ignores $HOME), letting an
            // isolated test server lock the real ~/.aleph.
            let data_dir = alephcore::utils::paths::get_data_dir().unwrap_or_else(|_| {
                eprintln!("Warning: cannot determine home directory; using /tmp/.aleph/data");
                PathBuf::from("/tmp/.aleph/data")
            });
            match alephcore::utils::instance_lock::try_acquire(&data_dir)? {
                alephcore::utils::instance_lock::AcquireOutcome::Acquired(lock) => Some(lock),
                alephcore::utils::instance_lock::AcquireOutcome::HeldByLive { pid, lock_path } => {
                    eprintln!(
                        "Another Aleph instance is already running (PID {pid}). \
                         Stop it first: kill {pid} or `aleph-server stop`. Lock file: {}",
                        lock_path.display(),
                    );
                    std::process::exit(64);
                }
                // Both arms below are still *held* locks (the OS reported
                // contention); only the holder record is stale or missing.
                // Never suggest removing the lock file here: on Unix the next
                // starter would lock a fresh inode and run alongside the
                // holder — the double-instance condition that corrupts the
                // vault. A genuinely stale sidecar with a free lock never
                // reaches this match (the lock is simply won and overwritten);
                // `aleph doctor` is the surface for that leftover.
                alephcore::utils::instance_lock::AcquireOutcome::HeldByOrphaned {
                    pid,
                    lock_path,
                } => {
                    eprintln!(
                        "Another Aleph instance holds the lock, but its holder record \
                         names PID {pid}, which is not running — the record is stale \
                         (usually a daemon whose PID was not rewritten after forking). \
                         Find the holder in your process list and stop it (`aleph-server stop`). \
                         Do not remove {} while it is held.",
                        lock_path.display(),
                    );
                    std::process::exit(64);
                }
                alephcore::utils::instance_lock::AcquireOutcome::HeldByUnknown {
                    lock_path,
                    holder_path,
                } => {
                    eprintln!(
                        "Another Aleph instance holds the lock, but its holder record ({}) \
                         is missing or unreadable, so its PID is unknown. Find the holder \
                         in your process list and stop it (`aleph-server stop`). \
                         Do not remove {} while it is held.",
                        holder_path.display(),
                        lock_path.display(),
                    );
                    std::process::exit(64);
                }
            }
        }
        #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "local-shell-auth"))]
        Some(Command::LocalShellAuth { .. }) => {
            use alephcore::utils::instance_lock::{try_acquire, AcquireOutcome};
            let dir = alephcore::utils::paths::get_data_dir()?;
            let AcquireOutcome::Acquired(lock) = try_acquire(&dir)? else {
                return Err("Stop the active Gateway before local authorization".into());
            };
            Some(lock)
        }
        _ => None,
    };

    // Handle synchronous subcommands that don't need tokio
    match args.command {
        Some(Command::Stop) => return daemon::handle_stop(&args.pid_file),
        Some(Command::Secret { action }) => return commands::handle_secret_command(action),
        // Read-only ledger inspection: opens security.db directly (WAL, so a
        // live daemon is unaffected), no runtime and no instance lock — the
        // point is that verification does not depend on the process that wrote
        // the records. Mirrors `secret` / `bootstrap-token`.
        Some(Command::Identity { action }) => return commands::handle_identity_command(action),
        Some(Command::Service { action }) => return commands::handle_service_command(action),
        // Print the shared Gateway token: pure read of the 0600 security.db,
        // no tokio runtime and no instance lock required (mirrors `secret`).
        Some(Command::BootstrapToken) => return commands::handle_bootstrap_token(),
        // Mint a pairing ticket: one INSERT into the same 0600 security.db
        // (WAL + busy_timeout), so it works with or without a live daemon.
        Some(Command::Pair {
            ttl,
            user,
            list,
            revoke,
        }) => return commands::handle_pair(args.config.clone(), ttl, user, list, revoke),
        // Version check + delegate to the official installer. Network/process
        // only — no tokio runtime, no instance lock (must not contend with a
        // running daemon).
        Some(Command::Update { check }) => return commands::handle_update(check),
        Some(Command::Status { json }) => return daemon::handle_status(&args.pid_file, json),
        // Forwards to the running server over the admin IPC route: reads the
        // endpoint file + bearer token, takes no lock, needs no tokio. The
        // server is the only thing that can resume a run, so there is
        // deliberately no local fallback.
        Some(Command::Resume { session_key, json }) => {
            return commands::handle_resume_command(session_key, json);
        }
        // Shell-hook consent: pure file IO against ~/.aleph/, no tokio
        // runtime and no instance lock required (the consent module guards
        // its file with fs2 + atomic rename).
        Some(Command::Hooks { action }) => {
            return commands::handle_hooks_command(action);
        }
        // Offline prompt-size introspection: no tokio, no network, no lock.
        Some(Command::PromptSize {
            path,
            mode,
            paradigm,
            bare,
            json,
        }) => {
            return commands::prompt_size::run(&path, &mode, &paradigm, bare, json);
        }
        other => {
            args.command = other;
        }
    }

    // Daemonize BEFORE starting tokio (fork is not multi-thread safe)
    if args.daemon && matches!(args.command, Some(Command::Start) | None) {
        use std::path::PathBuf;
        let log_file = args
            .log_file
            .clone()
            .or_else(|| Some(PathBuf::from(cli::DEFAULT_LOG_FILE)));
        daemon::daemonize(&args.pid_file, log_file.as_ref())?;
        // Only the daemonized grandchild reaches here (intermediate parents
        // exit inside `daemonize`). The flock fd survived the forks, but the
        // lock file content still names the original parent PID — rewrite it to
        // the live grandchild so lock diagnostics don't flag a running daemon
        // as a stale/orphaned lock.
        if let Some(lock) = _instance_lock.as_mut() {
            if let Err(e) = lock.rewrite_holder_pid() {
                eprintln!("Warning: failed to update instance lock PID after daemonize: {e}");
            }
        }
    }

    // Now build the tokio runtime in the (potentially forked) child process
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(worker_stack_size())
        .build()?;

    // `block_on` runs `async_main` on THIS thread, and `thread_stack_size`
    // does not reach it — it sizes the threads tokio creates, and the caller
    // of `block_on` is not one of them. So the future the comment below sizes
    // a stack for was the one future still running on whatever stack the OS
    // handed `main`.
    //
    // On Linux and macOS that is 8 MB and grows, which was enough for the
    // shallow paths and hid this completely. On Windows the main thread's
    // stack is fixed in the PE header at 1 MB, and `aleph-server` died at
    // startup with STATUS_STACK_OVERFLOW (0xc00000fd) — every one of the 13
    // `provider_rpc_probe` tests failed identically, because each of them
    // starts a server first.
    //
    // Run it on a thread we size ourselves, from the SAME function the worker
    // threads use. Setting a Windows linker `/STACK:` instead would have put
    // a second copy of this number in a second file with no way to keep the
    // two agreeing.
    let stack_size = worker_stack_size();
    let worker = std::thread::Builder::new()
        .name("aleph-main".to_string())
        // `Box<dyn Error>` is not `Send`, so the message crosses the join, not
        // the error object.
        .stack_size(stack_size)
        .spawn(move || rt.block_on(async_main(args)).map_err(|e| e.to_string()))?;
    match worker.join() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(message)) => Err(message.into()),
        // A panic has already printed its own message and location; this only
        // has to make the exit code non-zero rather than swallow it.
        Err(_) => Err("aleph-server terminated abnormally".into()),
    }
}

/// Stack size for tokio's worker and blocking threads.
///
/// The agent run path is one deep chain of `async fn`s — `engine.execute`'s
/// future alone measures ~350 KB — and an unoptimized build allocates a
/// full-size stack temporary for every nested future it constructs, with none
/// of the slot reuse LLVM applies at `opt-level > 0`. Measured on the minimal
/// `chat.send` path: a debug build overflowed the 2 MB platform default and
/// 4 MB on 2026-07-27, then overflowed the 32 MB floor itself on 2026-08-09
/// (multi-user round-3 QA — that session ran entirely under
/// `RUST_MIN_STACK=268435456`, the value now used as the debug floor); a
/// release build fits in the platform default. Real runs go deeper than that
/// measurement (tool execution, larger contexts, sub-agents), so each floor
/// is a multiple of its build's proven-insufficient mark.
///
/// The floors differ by profile rather than one value covering both: the old
/// "unconditional" argument was written when 32 MB served a release build at
/// zero cost, but reserving 256 MB for a build that fits in 2 MB buys
/// nothing — thread stacks are reserved address space committed lazily, so
/// the debug-only raise costs a release build literally nothing either way.
///
/// One setting covers both thread kinds — tokio launches multi-thread workers
/// through the blocking pool's spawner, which is where `thread_stack_size` is
/// consumed.
///
/// `RUST_MIN_STACK` still wins when it asks for more: `thread_stack_size`
/// overrides std's default outright, so taking the max keeps that escape hatch
/// from silently becoming a downgrade.
fn worker_stack_size() -> usize {
    #[cfg(debug_assertions)]
    const FLOOR: usize = 256 * 1024 * 1024;
    #[cfg(not(debug_assertions))]
    const FLOOR: usize = 32 * 1024 * 1024;
    std::env::var("RUST_MIN_STACK")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map_or(FLOOR, |requested| requested.max(FLOOR))
}

/// Async entry point — runs inside a tokio runtime that was created AFTER
/// daemonization completed.
async fn async_main(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    // Handle async subcommands
    match args.command {
        #[cfg(all(any(target_os = "macos", target_os = "linux"), feature = "local-shell-auth"))]
        Some(Command::LocalShellAuth { authorize_once }) => {
            alephcore::gateway::desktop_capability::local_consent_check(authorize_once).await?;
            #[cfg(target_os = "macos")]
            println!("Local key use verified and retired");
            #[cfg(target_os = "linux")]
            println!("Disposable Debian installation verified and retired");
            return Ok(());
        }
        Some(Command::Plugins { action }) => {
            return match action {
                PluginsAction::List => commands::handle_plugins_list().await,
                PluginsAction::Install { url } => commands::handle_plugins_install(&url).await,
                PluginsAction::Uninstall { name } => {
                    commands::handle_plugins_uninstall(&name).await
                }
                PluginsAction::Enable { name } => commands::handle_plugins_enable(&name).await,
                PluginsAction::Disable { name } => commands::handle_plugins_disable(&name).await,
            };
        }
        Some(Command::Gateway { action }) => {
            return commands::handle_gateway_command(action).await;
        }
        Some(Command::Doctor {
            fix,
            json,
            only,
            skip,
            tool_operation,
        }) => {
            return commands::handle_doctor_command(fix, json, only, skip, tool_operation).await;
        }
        Some(Command::Plugin { action }) => {
            return match action {
                PluginAction::List => commands::handle_plugins_list().await,
                PluginAction::Install { source, scope } => {
                    commands::handle_plugin_install(&source, &scope).await
                }
                PluginAction::Update { name, force, scope } => {
                    commands::handle_plugin_update(name, force, &scope).await
                }
                PluginAction::Uninstall { name } => commands::handle_plugins_uninstall(&name).await,
                PluginAction::Enable { name } => commands::handle_plugins_enable(&name).await,
                PluginAction::Disable { name } => commands::handle_plugins_disable(&name).await,
                PluginAction::Marketplace { action: mkt_action } => {
                    commands::handle_marketplace_command(mkt_action).await
                }
            };
        }
        Some(Command::BootstrapRuntime(br_args)) => {
            let code = commands::bootstrap_runtime::run(br_args).await;
            std::process::exit(code);
        }
        Some(Command::Node {
            center,
            name,
            tags,
            reset_identity,
        }) => {
            // The reset is a local, one-shot action on the node machine: it
            // needs no center, so it never opens a session.
            if reset_identity {
                return commands::node::reset_identity(&name);
            }
            // clap makes `--center` mandatory unless `--reset-identity` is
            // given; say so plainly rather than unwrapping a value clap
            // already guaranteed.
            let Some(center) = center else {
                return Err(
                    "`node` needs --center <URL> (or --reset-identity to forget the \
                     local identity file)"
                        .into(),
                );
            };
            commands::node::init_node_tracing();
            let config = load_standalone_config(args.config.is_some())?;
            return commands::node::handle_node(center, name, tags, &config).await;
        }
        Some(Command::SandboxDebug {
            network,
            fs_write,
            fs_read,
            show_summary,
            log_denials,
            command,
        }) => {
            let config = load_standalone_config(args.config.is_some())?;
            return commands::handle_sandbox_debug(
                &config,
                network,
                fs_write,
                fs_read,
                show_summary,
                log_denials,
                command,
            )
            .await;
        }
        Some(Command::Start) | None => {
            // Continue with start logic
        }
        // Sync commands already handled in main()
        Some(Command::SandboxAdmin { .. }) => unreachable!(),
        #[cfg(unix)]
        Some(Command::Recovery { .. }) => unreachable!(),
        Some(
            Command::Stop
            | Command::Secret { .. }
            | Command::Identity { .. }
            | Command::Service { .. }
            | Command::BootstrapToken
            | Command::Pair { .. }
            | Command::Update { .. }
            | Command::Status { .. }
            | Command::Hooks { .. }
            | Command::PromptSize { .. }
            | Command::Resume { .. },
        ) => unreachable!(),
    }

    // Start the gateway server
    commands::start_server(&args).await?;

    Ok(())
}

fn load_standalone_config(explicit: bool) -> anyhow::Result<alephcore::Config> {
    if explicit {
        Ok(alephcore::Config::load_from_file(
            alephcore::Config::effective_path(),
        )?)
    } else {
        Ok(alephcore::Config::load()?)
    }
}
