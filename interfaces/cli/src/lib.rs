//! Aleph CLI — reference implementation of the Aleph protocol client.
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────┐
//! │                        aleph-cli                             │
//! │  ┌─────────┐  ┌─────────┐  ┌─────────┐  ┌─────────────────┐ │
//! │  │  CLI    │  │ Client  │  │Commands │  │   aleph-tui     │ │
//! │  │ (clap)  │→ │(WS+RPC) │→ │ Handler │→ │   (library)     │ │
//! │  └─────────┘  └─────────┘  └─────────┘  └─────────────────┘ │
//! └───────────────────────────────┬─────────────────────────────┘
//!                                 │ WebSocket (JSON-RPC 2.0)
//!                                 ↓
//!                         Aleph Gateway Server
//! ```
//!
//! The CLI is intentionally a thin I/O layer (R4): every subcommand is a
//! straight argv → JSON-RPC translation followed by response rendering. No
//! business logic lives here; that all sits behind the gateway.
//!
//! The whole program lives in this library; [`main`] is its only public
//! item. The package ships it as two binaries, `al` (primary) and `aleph`,
//! each a one-line shim over [`main`], so the two names cannot drift apart.
//! Modules stay private on purpose: a `pub mod` in a library turns off
//! dead-code analysis for everything reachable through it.

mod commands;
pub(crate) mod output;

use std::{ffi::OsString, process::ExitCode};

use clap::Parser;
use tracing::info;
use tracing_subscriber::{fmt, fmt::writer::BoxMakeWriter, prelude::*, EnvFilter};

use aleph_client::{CliConfig, CliError, CliResult};

use commands::cli_args::{
    CallsAction, ChannelAction, ChannelsAction, ChatControlAction, Commands, ConfigAction,
    CronAction, DaemonAction, GatewayAction, HeartbeatAction, HooksAction, IdentityAction,
    LogsAction, MarketplaceAction, MemoryAction, PluginAction, ProjectsAction, ProvidersAction,
    ProxyAction, SandboxAction, SecretAction, ServicesAction, SessionAction, SkillsAction,
    ToolsAction, TraceAction, UsersAction, WebhookAction, WorkspaceAction,
};

/// Aleph CLI - Personal AI Assistant Client
#[derive(Parser)]
#[command(name = "aleph")]
#[command(author, version = env!("ALEPH_VERSION"), about, long_about = None)]
pub(crate) struct Cli {
    /// Gateway server URL
    ///
    /// Falls back to `server` in the config file, then to
    /// `ws://127.0.0.1:18790/ws`.
    ///
    /// Deliberately NOT a clap `default_value`: with one, this field is always
    /// `Some` and `CliConfig.server` — a documented, `#[serde(default)]`-backed
    /// config key — had no reader in this binary at all. Anyone pointing
    /// `~/.config/aleph-cli/config.toml` at a remote gateway was silently
    /// talking to loopback. `--ca-cert` two fields down already resolves
    /// flag ▸ file ▸ built-in; this is the same rule, and there is no reason
    /// for one connection setting to answer it differently from the other.
    #[arg(short, long)]
    server: Option<String>,

    /// Enable verbose logging
    #[arg(short, long)]
    verbose: bool,

    /// Configuration file path
    #[arg(short, long)]
    config: Option<String>,

    /// PEM certificate to trust for a `wss://` server, in addition to the
    /// system roots. Needed when the gateway serves its own self-signed
    /// certificate — point this at its `~/.aleph/data/tls/cert.pem`. On a
    /// loopback URL that file is found automatically and this is unnecessary.
    #[arg(long, value_name = "PATH")]
    ca_cert: Option<String>,

    /// Output in JSON format (applies to all subcommands)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

/// Entry point.
///
/// Returns [`ExitCode`] rather than `CliResult<()>` on purpose. The blanket
/// `Termination` impl for `Result` renders the error with **`Debug`**, so
/// returning one here printed `Error: Rpc { code: -32009, message: "..." }` and
/// every `#[error(...)]` string on [`aleph_client::CliError`] — all of them
/// written for a human — was dead text the CLI could not reach. The exit code
/// is unchanged: `Termination` for `Result` also exits 1.
#[tokio::main]
pub async fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            return commands::desktop::parse_error(&args, &error).unwrap_or_else(|| error.exit());
        }
    };
    match run(cli).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> CliResult<ExitCode> {
    if let Some(Commands::Sandbox {
        action: SandboxAction::Admin(request),
    }) = &cli.command
    {
        // Do not load a client profile or initialize any network connection.
        if cli.server.is_some() || cli.config.is_some() || cli.ca_cert.is_some() {
            return Err(CliError::Other(
                "sandbox management is local only and takes no connection or config options".into(),
            ));
        }
        commands::sandbox_cmd::admin(request)?;
        return Ok(ExitCode::SUCCESS);
    }
    if cli.server.is_some()
        && matches!(
            &cli.command,
            Some(Commands::Memory {
                action: MemoryAction::Delete {
                    desktop_ipc: Some(_),
                    ..
                },
            })
        )
    {
        return Err(CliError::Other(
            "--server conflicts with --desktop-ipc".into(),
        ));
    }

    let desktop_json = cli.json && matches!(&cli.command, Some(Commands::Desktop { .. }));
    let default_filter = if cli.verbose { "debug" } else { "info" };
    if let Err(e) = aleph_logging::init_component_logging("cli", 7, default_filter) {
        eprintln!("Failed to init file logging: {e}");
        let writer = if desktop_json {
            BoxMakeWriter::new(std::io::stderr)
        } else {
            BoxMakeWriter::new(std::io::stdout)
        };
        tracing_subscriber::registry()
            .with(fmt::layer().with_writer(writer))
            .with(if cli.verbose {
                EnvFilter::new("debug")
            } else {
                EnvFilter::new("info")
            })
            .init();
    }

    let mut config = match (CliConfig::load(cli.config.as_deref()), &cli.command) {
        (Err(err), Some(Commands::Desktop { action })) => {
            return Ok(commands::desktop::render_error(
                action.name(),
                commands::desktop::preflight_failure(err),
                cli.json,
            ));
        }
        (config, _) => config?,
    };
    // Flag beats file: `--ca-cert` is how you reach a server whose certificate
    // your config does not yet name, which is precisely the situation where
    // editing the config first is not an option.
    if cli.ca_cert.is_some() {
        config.ca_cert = cli.ca_cert.clone();
    }
    let config = config;
    let server_url = cli.server.clone().unwrap_or_else(|| config.server.clone());
    let json = cli.json;

    info!("Aleph CLI v{}", env!("ALEPH_VERSION"));

    match cli.command {
        Some(cmd) => dispatch(cmd, &server_url, &config, json, cli.verbose).await,
        // A bare `aleph` opens a NEW conversation, never yesterday's. Continuing
        // is opt-in (`aleph chat --continue`), matching codex `resume` and pi
        // `--continue`: silently appending to whatever was last active is the
        // one default that cannot be undone by the user noticing.
        None => {
            commands::chat::run(&server_url, None, None, false, &config, cli.verbose).await?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Dispatch the parsed top-level subcommand to its handler module.
///
/// Each arm is intentionally short: convert clap variants into the
/// JSON-RPC-shaped argv each module expects and forward. No branching policy
/// lives here.
fn dispatch<'a>(
    cmd: Commands,
    server_url: &'a str,
    config: &'a CliConfig,
    json: bool,
    verbose: bool,
) -> impl std::future::Future<Output = CliResult<ExitCode>> + 'a {
    // Clap's debug command builders and the async dispatcher's poll frame can
    // together exceed the default Windows main-thread stack. Generate completion
    // before entering that poll frame, without changing config/logging setup.
    if let Commands::Completion { shell } = &cmd {
        commands::completion::run(*shell);
    }
    dispatch_async(cmd, server_url, config, json, verbose)
}

async fn dispatch_async(
    cmd: Commands,
    server_url: &str,
    config: &CliConfig,
    json: bool,
    verbose: bool,
) -> CliResult<ExitCode> {
    match cmd {
        Commands::Desktop { action } => {
            return Ok(commands::desktop::run(action, server_url, config, json).await);
        }
        Commands::Health => commands::health::run(server_url, config, json).await,
        Commands::Info => commands::info::run(server_url, config, json).await,
        Commands::Tools { category, action } => {
            dispatch_tools(server_url, config, category, action, json).await
        }
        Commands::Calls { action } => dispatch_calls(server_url, config, action, json).await,
        Commands::Connect { device } => {
            commands::connect::run(server_url, &device, config, json).await
        }
        Commands::Ask {
            message,
            session,
            last,
            output_last_message,
        } => {
            // Headless parity with `echo x | aleph ask`: when stdin is piped,
            // fold it into the effective prompt (appended as context when an
            // explicit message is also given). Pure I/O — the merged string is
            // forwarded to the same `agent.run` path (R4).
            let piped = commands::ask::read_piped_stdin();
            let effective = commands::ask::merge_prompt(message.as_deref(), piped.as_deref())
                .ok_or_else(|| {
                    aleph_client::CliError::Other(
                        "no message provided — pass a message argument or pipe text on stdin"
                            .to_string(),
                    )
                })?;
            commands::ask::run(
                server_url,
                &effective,
                session.as_deref(),
                last,
                json,
                output_last_message.as_deref(),
                config,
            )
            .await
        }
        Commands::Chat {
            session,
            agent,
            continue_last,
        } => {
            commands::chat::run(
                server_url,
                agent.as_deref(),
                session.as_deref(),
                continue_last,
                config,
                verbose,
            )
            .await
        }
        Commands::Session { action } => dispatch_session(server_url, action, config, json).await,
        Commands::Config { action } => dispatch_config(server_url, action, config, json).await,
        Commands::Cron { action } => dispatch_cron(server_url, action, config, json).await,
        Commands::Heartbeat { action } => {
            dispatch_heartbeat(server_url, config, action, json).await
        }
        Commands::Channels { action } => dispatch_channels(server_url, action, config, json).await,
        Commands::Daemon { action } => dispatch_daemon(action, json),
        Commands::Providers { action } => {
            dispatch_providers(server_url, config, action, json).await
        }
        Commands::Memory { action } => dispatch_memory(server_url, config, action, json).await,
        Commands::Plugin { action } => dispatch_plugin(server_url, config, action, json).await,
        Commands::Services { action } => dispatch_services(server_url, config, action, json).await,
        Commands::Skills { action } => dispatch_skills(server_url, config, action, json).await,
        Commands::Workspace { action } => {
            dispatch_workspace(server_url, config, action, json).await
        }
        Commands::Users { action } => dispatch_users(server_url, config, action, json).await,
        Commands::Projects { action } => dispatch_projects(server_url, config, action, json).await,
        Commands::Audit {
            event_type,
            actor,
            since,
            limit,
        } => {
            commands::audit_cmd::query(
                server_url,
                config,
                event_type.as_deref(),
                actor.as_deref(),
                since.as_deref(),
                limit,
                json,
            )
            .await
        }
        Commands::Spend {} => commands::spend_cmd::query(server_url, config, json).await,
        Commands::Gateway { action } => dispatch_gateway(server_url, config, action, json).await,
        Commands::Logs { action } => dispatch_logs(server_url, config, action, json).await,
        Commands::Trace { action } => dispatch_trace(server_url, config, action, json).await,
        Commands::Identity { action } => dispatch_identity(server_url, config, action, json).await,
        Commands::Sandbox { action } => dispatch_sandbox(action),
        Commands::ChatControl { action } => {
            dispatch_chat_control(server_url, action, config, json).await
        }
        Commands::Doctor { fix } => commands::doctor::run(server_url, json, fix, config).await,
        // The synchronous dispatch entry has already generated the script.
        Commands::Completion { .. } => Ok(()),
        Commands::Secret { action } => dispatch_secret(server_url, config, action, json).await,
        Commands::Hooks { action } => dispatch_hooks(server_url, config, action, json).await,
        Commands::Webhook { action } => dispatch_webhook(action, json).await,
        Commands::Proxy { action } => dispatch_proxy(action, json).await,
        Commands::Open => commands::open_cmd::run(server_url, json).await,
        Commands::Watch { session } => {
            commands::watch::run(server_url, session.as_deref(), config, json).await
        }
    }
    .map(|()| ExitCode::SUCCESS)
}

async fn dispatch_webhook(action: WebhookAction, json: bool) -> CliResult<()> {
    use commands::webhook_cmd;
    match action {
        WebhookAction::List => webhook_cmd::list(json).await,
    }
}

async fn dispatch_proxy(action: ProxyAction, json: bool) -> CliResult<()> {
    use commands::proxy_cmd;
    match action {
        ProxyAction::Show => proxy_cmd::show(json).await,
    }
}

async fn dispatch_secret(
    server_url: &str,
    config: &CliConfig,
    action: SecretAction,
    json: bool,
) -> CliResult<()> {
    use commands::secret_cmd;
    match action {
        SecretAction::List => secret_cmd::list(server_url, config, json).await,
        SecretAction::Set { name, value } => {
            secret_cmd::set(server_url, config, &name, value.as_deref(), json).await
        }
        SecretAction::Delete { name } => secret_cmd::delete(server_url, config, &name, json).await,
        SecretAction::Verify { name } => secret_cmd::verify(server_url, config, &name, json).await,
        SecretAction::Providers => secret_cmd::providers(server_url, config, json).await,
    }
}

async fn dispatch_hooks(
    server_url: &str,
    config: &CliConfig,
    action: HooksAction,
    json: bool,
) -> CliResult<()> {
    use commands::hooks_cmd;
    match action {
        HooksAction::List => hooks_cmd::list(server_url, config, json).await,
        HooksAction::Add {
            event,
            command,
            prompt,
            agent,
            url,
            matcher,
            timeout_secs,
        } => {
            hooks_cmd::add(
                server_url,
                config,
                &event,
                command.as_deref(),
                prompt.as_deref(),
                agent.as_deref(),
                url.as_deref(),
                matcher.as_deref(),
                timeout_secs,
                json,
            )
            .await
        }
        HooksAction::Remove {
            event,
            command,
            index,
        } => hooks_cmd::remove(server_url, config, &event, command.as_deref(), index, json).await,
        HooksAction::Reload => hooks_cmd::reload(server_url, config, json).await,
        HooksAction::Events => hooks_cmd::events(server_url, config, json).await,
    }
}

async fn dispatch_tools(
    server_url: &str,
    config: &CliConfig,
    category: Option<String>,
    action: Option<ToolsAction>,
    json: bool,
) -> CliResult<()> {
    match action {
        // `aleph tools` (no subcommand) — preserve legacy list behaviour, honouring
        // the global `--category` shortcut.
        None => commands::tools::run(server_url, config, category.as_deref(), json).await,
        Some(ToolsAction::List { category: sub }) => {
            // Sub-flag wins; falls back to the parent --category if absent.
            let effective = sub.or(category);
            commands::tools::run(server_url, config, effective.as_deref(), json).await
        }
        Some(ToolsAction::Describe { name }) => {
            commands::tools::describe(server_url, config, &name, json).await
        }
        Some(ToolsAction::Invoke { name, args, agent }) => {
            commands::tools::invoke(
                server_url,
                config,
                &name,
                args.as_deref(),
                agent.as_deref(),
                json,
            )
            .await
        }
    }
}

async fn dispatch_calls(
    server_url: &str,
    config: &CliConfig,
    action: CallsAction,
    json: bool,
) -> CliResult<()> {
    match action {
        CallsAction::List => commands::calls::list(server_url, config, json).await,
        CallsAction::Cancel { call_id } => {
            commands::calls::cancel(server_url, config, &call_id, json).await
        }
    }
}

async fn dispatch_session(
    server_url: &str,
    action: SessionAction,
    config: &CliConfig,
    json: bool,
) -> CliResult<()> {
    use commands::session;
    match action {
        SessionAction::List => session::list(server_url, config, json).await,
        SessionAction::New { name } => {
            session::create(server_url, name.as_deref(), config, json).await
        }
        SessionAction::Delete { key } => session::delete(server_url, &key, config, json).await,
        SessionAction::Usage { key } => session::usage(server_url, &key, config, json).await,
        SessionAction::Compact { key, instructions } => {
            session::compact(server_url, &key, instructions.as_deref(), config, json).await
        }
        SessionAction::Truncate { key, keep } => {
            session::truncate(server_url, &key, keep, config, json).await
        }
        SessionAction::Export {
            key,
            output,
            format,
        } => session::export(server_url, &key, output.as_deref(), format, config, json).await,
    }
}

async fn dispatch_config(
    server_url: &str,
    action: ConfigAction,
    config: &CliConfig,
    json: bool,
) -> CliResult<()> {
    use commands::config_cmd;
    match action {
        ConfigAction::File => {
            config_cmd::file();
            Ok(())
        }
        ConfigAction::Get { section } => {
            config_cmd::get(server_url, section.as_deref(), config, json).await
        }
        ConfigAction::Set { path, value } => {
            config_cmd::set(server_url, &path, &value, config, json).await
        }
        ConfigAction::Capabilities { list, set, enabled } => {
            commands::capability_settings::run(server_url, config, json, list, set.zip(enabled))
                .await
        }
        ConfigAction::Validate => config_cmd::validate(server_url, config, json).await,
        ConfigAction::Reload => config_cmd::reload(server_url, config, json).await,
        ConfigAction::Schema { output } => {
            config_cmd::schema(server_url, output.as_deref(), config, json).await
        }
        ConfigAction::Edit => config_cmd::edit(),
    }
}

async fn dispatch_cron(
    server_url: &str,
    action: CronAction,
    config: &CliConfig,
    json: bool,
) -> CliResult<()> {
    use commands::cron_cmd;
    match action {
        CronAction::List => cron_cmd::list(server_url, config, json).await,
        CronAction::Status => cron_cmd::status(server_url, config, json).await,
        CronAction::Get { job_id } => cron_cmd::get(server_url, &job_id, config, json).await,
        CronAction::Run { job_id } => cron_cmd::run(server_url, &job_id, config, json).await,
        CronAction::Runs { job_id, limit } => {
            cron_cmd::runs(server_url, &job_id, limit, config, json).await
        }
        CronAction::Create {
            name,
            schedule,
            schedule_kind,
            agent,
            prompt,
            timezone,
            tags,
        } => {
            cron_cmd::create(
                server_url,
                &name,
                schedule.as_deref(),
                schedule_kind.as_deref(),
                &agent,
                &prompt,
                timezone.as_deref(),
                tags.as_deref(),
                config,
                json,
            )
            .await
        }
        CronAction::Update {
            job_id,
            name,
            agent,
            prompt,
            schedule,
            schedule_kind,
            timezone,
            tags,
            enable,
            disable,
            timeout_secs,
            clear_timeout,
        } => {
            cron_cmd::update(
                server_url,
                &job_id,
                name.as_deref(),
                agent.as_deref(),
                prompt.as_deref(),
                schedule.as_deref(),
                schedule_kind.as_deref(),
                timezone.as_deref(),
                tags.as_deref(),
                enable,
                disable,
                timeout_secs,
                clear_timeout,
                config,
                json,
            )
            .await
        }
        CronAction::Delete { job_id } => cron_cmd::delete(server_url, &job_id, config, json).await,
        CronAction::Toggle {
            job_id,
            enable,
            disable,
        } => cron_cmd::toggle(server_url, &job_id, enable, disable, config, json).await,
    }
}

async fn dispatch_heartbeat(
    server_url: &str,
    config: &CliConfig,
    action: HeartbeatAction,
    json: bool,
) -> CliResult<()> {
    use commands::heartbeat_cmd;
    match action {
        HeartbeatAction::List => heartbeat_cmd::list(server_url, config, json).await,
        HeartbeatAction::Get { task_id } => {
            heartbeat_cmd::get(server_url, config, &task_id, json).await
        }
        HeartbeatAction::Create {
            name,
            interval,
            tool,
            agent,
            params,
            trigger,
            disabled,
        } => {
            heartbeat_cmd::create(
                server_url,
                config,
                &name,
                &interval,
                &tool,
                &agent,
                params.as_deref(),
                trigger.as_deref(),
                disabled,
                json,
            )
            .await
        }
        HeartbeatAction::Update {
            task_id,
            name,
            agent,
            interval,
            enable,
            disable,
        } => {
            heartbeat_cmd::update(
                server_url,
                config,
                &task_id,
                name.as_deref(),
                agent.as_deref(),
                interval.as_deref(),
                enable,
                disable,
                json,
            )
            .await
        }
        HeartbeatAction::Delete { task_id } => {
            heartbeat_cmd::delete(server_url, config, &task_id, json).await
        }
        HeartbeatAction::Toggle {
            task_id,
            enable,
            disable,
        } => heartbeat_cmd::toggle(server_url, config, &task_id, enable, disable, json).await,
        HeartbeatAction::Wake { task_id, reason } => {
            heartbeat_cmd::wake(server_url, config, &task_id, reason.as_deref(), json).await
        }
        HeartbeatAction::Runs { task_id, limit } => {
            heartbeat_cmd::runs(server_url, config, &task_id, limit, json).await
        }
    }
}

async fn dispatch_channels(
    server_url: &str,
    action: ChannelsAction,
    config: &CliConfig,
    json: bool,
) -> CliResult<()> {
    use commands::channels_cmd;
    match action {
        ChannelsAction::List => channels_cmd::list(server_url, config, json).await,
        ChannelsAction::Status { name } => {
            channels_cmd::status(server_url, name.as_deref(), config, json).await
        }
    }
}

fn dispatch_daemon(action: DaemonAction, json: bool) -> CliResult<()> {
    use commands::daemon;
    match action {
        DaemonAction::Status => daemon::status(json),
        DaemonAction::Start {
            port,
            daemon: bg,
            config,
        } => daemon::start(port, bg, config.as_deref(), json),
        DaemonAction::Stop => daemon::stop(json),
        DaemonAction::Restart {
            port,
            daemon: bg,
            config,
        } => daemon::restart(port, bg, config.as_deref(), json),
        DaemonAction::Logs { lines, level } => daemon::logs(lines, level.as_deref(), json),
    }
}

async fn dispatch_providers(
    server_url: &str,
    config: &CliConfig,
    action: ProvidersAction,
    json: bool,
) -> CliResult<()> {
    use commands::providers_cmd;
    match action {
        ProvidersAction::List { query } => {
            providers_cmd::list(server_url, config, query.as_deref(), json).await
        }
        ProvidersAction::Get { name } => providers_cmd::get(server_url, config, &name, json).await,
        ProvidersAction::SetModels { name, models } => {
            providers_cmd::set_models(server_url, config, &name, &models, json).await
        }
        ProvidersAction::Add {
            name,
            r#type,
            api_key,
            base_url,
            models,
        } => {
            providers_cmd::add(
                server_url,
                config,
                &name,
                &r#type,
                api_key.as_deref(),
                base_url.as_deref(),
                &models,
                json,
            )
            .await
        }
        ProvidersAction::Test { name } => {
            providers_cmd::test(server_url, config, &name, json).await
        }
        ProvidersAction::Health => providers_cmd::health(server_url, config, json).await,
        ProvidersAction::Models { name, refresh } => {
            providers_cmd::models(server_url, config, name.as_deref(), refresh, json).await
        }
        ProvidersAction::SetDefault { name } => {
            providers_cmd::set_default(server_url, config, &name, json).await
        }
        ProvidersAction::Remove { name } => {
            providers_cmd::remove(server_url, config, &name, json).await
        }
    }
}

async fn dispatch_memory(
    server_url: &str,
    config: &CliConfig,
    action: MemoryAction,
    json: bool,
) -> CliResult<()> {
    use commands::memory_cmd;
    match action {
        MemoryAction::Search { query, limit } => {
            memory_cmd::search(server_url, config, &query, limit, json).await
        }
        MemoryAction::Stats => memory_cmd::stats(server_url, config, json).await,
        MemoryAction::Clear { facts_only } => memory_cmd::clear(facts_only),
        MemoryAction::Compress => memory_cmd::compress(server_url, config, json).await,
        MemoryAction::Dreaming => memory_cmd::dreaming(server_url, config, json).await,
        MemoryAction::Delete { id, desktop_ipc } => {
            memory_cmd::delete(server_url, config, &id, desktop_ipc.as_deref(), json).await
        }
    }
}

async fn dispatch_plugin(
    server_url: &str,
    config: &CliConfig,
    action: PluginAction,
    json: bool,
) -> CliResult<()> {
    use aleph_client::{AlephClient, CliError};
    use commands::{plugin_cmd, plugins_cmd};

    match action {
        // Lifecycle (server-connected)
        PluginAction::List => plugins_cmd::list(server_url, config, json).await,
        PluginAction::Install { source, scope } => {
            // Local-file / GitHub sources need client-side I/O (read the zip,
            // fetch the release) and stay here. Everything else is forwarded
            // raw to the daemon, which owns the marketplace-vs-git-url
            // classification (R4: the shell no longer decides).
            if source.starts_with("github:") || source.ends_with(".zip") {
                plugins_cmd::install_archive(server_url, config, &source, scope, json).await
            } else {
                let (client, _events) = AlephClient::connect(server_url, config).await?;
                let result: serde_json::Value = client
                    .call(
                        "plugin.install",
                        Some(aleph_protocol::plugins::PluginInstallUnifiedParams {
                            source,
                            scope: Some(scope),
                        }),
                    )
                    .await?;
                if json {
                    crate::output::print_json(&result);
                } else {
                    println!("{result}");
                }
                client.close().await?;
                Ok(())
            }
        }
        PluginAction::Uninstall { name } => {
            plugins_cmd::uninstall(server_url, config, &name, json).await
        }
        PluginAction::Enable {
            name,
            native_digest,
        } => plugins_cmd::enable(server_url, config, &name, native_digest, json).await,
        PluginAction::Disable { name, selector } => {
            plugins_cmd::disable(server_url, config, &name, selector, json).await
        }
        PluginAction::Call {
            plugin,
            tool,
            params,
        } => plugins_cmd::call(server_url, config, &plugin, &tool, params.as_deref(), json).await,
        PluginAction::Update { name } => plugins_cmd::update(server_url, config, &name, json).await,
        PluginAction::Reload { name } => plugins_cmd::reload(server_url, config, &name, json).await,
        PluginAction::Info { name, native } => {
            plugins_cmd::info(server_url, config, &name, native, json).await
        }
        // Dev tools (local, no server)
        PluginAction::Init {
            name,
            template,
            dir,
        } => {
            let tmpl: plugin_cmd::PluginTemplate =
                template.parse().map_err(|e: String| CliError::Other(e))?;
            let dir_path = dir.map(std::path::PathBuf::from);
            plugin_cmd::init(&name, tmpl, dir_path.as_deref())
        }
        PluginAction::Validate { path } => plugin_cmd::validate(std::path::Path::new(&path), json),
        PluginAction::Pack { path, output } => {
            let out = output.map(std::path::PathBuf::from);
            plugin_cmd::pack(std::path::Path::new(&path), out.as_deref())
        }
        PluginAction::Doctor => plugin_cmd::doctor(json),
        PluginAction::Sync => commands::skills_cmd::sync(server_url, config, "plugins", json).await,
        // Marketplace
        PluginAction::Marketplace { action } => {
            dispatch_marketplace(server_url, config, action, json).await
        }
    }
}

async fn dispatch_marketplace(
    server_url: &str,
    config: &CliConfig,
    action: MarketplaceAction,
    json: bool,
) -> CliResult<()> {
    use aleph_client::AlephClient;
    let (client, _events) = AlephClient::connect(server_url, config).await?;
    // Params are serialized from the shared contract types rather than written
    // as `json!` literals — the same rule that the rest of the plugin family
    // now follows. A hand-copied key here is the exact shape that made
    // `aleph plugin call` fail on every invocation it ever had.
    use aleph_protocol::plugins::{
        MarketplaceAddParams, MarketplaceBrowseParams, MarketplaceRemoveParams,
        MarketplaceUpdateParams,
    };
    let (method, params) = match action {
        MarketplaceAction::Add { source } => (
            "plugin.marketplace.add",
            serde_json::to_value(MarketplaceAddParams { source, name: None })?,
        ),
        MarketplaceAction::List => ("plugin.marketplace.list", serde_json::json!({})),
        MarketplaceAction::Browse { query, marketplace } => (
            "plugin.marketplace.browse",
            serde_json::to_value(MarketplaceBrowseParams { marketplace, query })?,
        ),
        MarketplaceAction::Update { name } => (
            "plugin.marketplace.update",
            serde_json::to_value(MarketplaceUpdateParams { name })?,
        ),
        MarketplaceAction::Remove { name } => (
            "plugin.marketplace.remove",
            serde_json::to_value(MarketplaceRemoveParams { name })?,
        ),
    };
    let result: serde_json::Value = client.call(method, Some(params)).await?;
    // Read before the render arms below consume `result`. The name comes from
    // the add response because the server derives it from the source; deriving
    // it here would be a second answer to what the row is called.
    let added_name = result
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    if json {
        crate::output::print_json(&result);
    } else if matches!(method, "plugin.marketplace.browse") {
        // Rendered through the contract type, so a renamed wire key is a
        // compile error here rather than a column of dashes. `providers list`
        // printed `type` and `default` for a whole release while the server
        // sent `provider_type` and `is_default`; nothing went red because a
        // missing key renders exactly like a missing value.
        let listing: aleph_protocol::plugins::MarketplaceBrowseResult =
            serde_json::from_value(result)?;
        // Problems first: an operator staring at an empty list needs to know
        // whether the marketplace is empty or was never fetched.
        for problem in &listing.problems {
            eprintln!("! {}: {}", problem.marketplace, problem.reason);
        }
        if listing.plugins.is_empty() {
            println!("No matching plugins.");
        }
        for row in &listing.plugins {
            let version = if row.version.is_empty() {
                String::new()
            } else {
                format!("  {}", row.version)
            };
            println!("{}@{}{}", row.name, row.marketplace, version);
            if !row.description.is_empty() {
                println!("    {}", row.description);
            }
            // Printed for exactly the rows `plugin install` would refuse, from
            // the server's own predicate — a listing that invites an action on
            // a row the action rejects is worse than one that says so.
            if let Some(reason) = &row.unavailable_reason {
                println!("    (not installable: {reason})");
            }
        }
    } else if matches!(method, "plugin.marketplace.list") {
        // Typed for the same reason `browse` above is: this was the last member
        // of the family the server built as a `json!` literal and the CLI
        // pretty-printed verbatim, so neither end could go red on a renamed
        // key. Raw JSON is still what `--json` prints.
        let listing: aleph_protocol::plugins::MarketplaceListResult =
            serde_json::from_value(result)?;
        if listing.marketplaces.is_empty() {
            println!("No marketplaces registered.");
        }
        for row in &listing.marketplaces {
            println!("{}  [{}]  {}", row.name, row.source_type, row.source);
            // Printed for exactly the rows `marketplace remove` would refuse,
            // from the server's own predicate — a listing that invites an
            // action the action rejects is worse than one that says so.
            if let Some(reason) = &row.unremovable_reason {
                println!("    (not removable: {reason})");
            }
        }
    } else {
        println!("{result}");
    }

    // `add` registers; it does not fetch. The Panel, the model-facing
    // `plugin_manage(marketplace_add)` and the shipped
    // `aleph-server plugin marketplace add` all follow it with an update, and
    // a fourth face that does not would leave the operator with a catalogue
    // that is registered and empty, with nothing on screen saying a second
    if matches!(method, "plugin.marketplace.add") && !json {
        let params = serde_json::to_value(MarketplaceUpdateParams { name: added_name })?;
        let synced: CliResult<serde_json::Value> =
            client.call("plugin.marketplace.update", Some(params)).await;
        match synced {
            Ok(_) => println!("Fetched its contents."),
            // Registered but not fetched is a real state, and saying so beats
            // an empty catalogue with no reason.
            Err(e) => eprintln!("! registered, but fetching its contents failed: {e}"),
        }
    }

    client.close().await?;
    Ok(())
}

async fn dispatch_services(
    server_url: &str,
    config: &CliConfig,
    action: ServicesAction,
    json: bool,
) -> CliResult<()> {
    use commands::services_cmd;
    match action {
        ServicesAction::List { plugin, state } => {
            services_cmd::list(
                server_url,
                config,
                plugin.as_deref(),
                state.as_deref(),
                json,
            )
            .await
        }
        ServicesAction::Status {
            plugin_id,
            service_id,
        } => services_cmd::status(server_url, config, &plugin_id, &service_id, json).await,
        ServicesAction::Start {
            plugin_id,
            service_id,
        } => services_cmd::start(server_url, config, &plugin_id, &service_id, json).await,
        ServicesAction::Stop {
            plugin_id,
            service_id,
        } => services_cmd::stop(server_url, config, &plugin_id, &service_id, json).await,
    }
}

async fn dispatch_skills(
    server_url: &str,
    config: &CliConfig,
    action: SkillsAction,
    json: bool,
) -> CliResult<()> {
    use commands::skills_cmd;
    match action {
        SkillsAction::List => skills_cmd::list(server_url, config, json).await,
        SkillsAction::Install { source } => {
            skills_cmd::install(server_url, config, &source, json).await
        }
        SkillsAction::Delete { name } => skills_cmd::delete(server_url, config, &name, json).await,
        SkillsAction::Sync => skills_cmd::sync(server_url, config, "skills", json).await,
    }
}

async fn dispatch_workspace(
    server_url: &str,
    config: &CliConfig,
    action: WorkspaceAction,
    json: bool,
) -> CliResult<()> {
    use commands::workspace_cmd;
    match action {
        WorkspaceAction::List { include_archived } => {
            workspace_cmd::list(server_url, config, include_archived, json).await
        }
        WorkspaceAction::Create {
            id,
            name,
            description,
            icon,
        } => {
            workspace_cmd::create(
                server_url,
                config,
                &id,
                name.as_deref(),
                description.as_deref(),
                icon.as_deref(),
                json,
            )
            .await
        }
        WorkspaceAction::Get { id } => workspace_cmd::get(server_url, config, &id, json).await,
        WorkspaceAction::Update {
            id,
            name,
            description,
            icon,
        } => {
            workspace_cmd::update(
                server_url,
                config,
                &id,
                name.as_deref(),
                description.as_deref(),
                icon.as_deref(),
                json,
            )
            .await
        }
        WorkspaceAction::Archive { id } => {
            workspace_cmd::archive(server_url, config, &id, json).await
        }
        WorkspaceAction::Unarchive { id } => {
            workspace_cmd::unarchive(server_url, config, &id, json).await
        }
    }
}

async fn dispatch_users(
    server_url: &str,
    config: &CliConfig,
    action: UsersAction,
    json: bool,
) -> CliResult<()> {
    use commands::users_cmd;
    match action {
        UsersAction::List => users_cmd::list(server_url, config, json).await,
        UsersAction::Create { display_name, role } => {
            users_cmd::create(server_url, config, &display_name, role.as_deref(), json).await
        }
        UsersAction::Show { user_id } => users_cmd::show(server_url, config, &user_id, json).await,
        UsersAction::Update {
            user_id,
            display_name,
            role,
            status,
        } => {
            users_cmd::update(
                server_url,
                config,
                &user_id,
                display_name.as_deref(),
                role.as_deref(),
                status.as_deref(),
                json,
            )
            .await
        }
    }
}

async fn dispatch_projects(
    server_url: &str,
    config: &CliConfig,
    action: ProjectsAction,
    json: bool,
) -> CliResult<()> {
    use commands::projects_cmd;
    match action {
        ProjectsAction::List => projects_cmd::list(server_url, config, json).await,
        ProjectsAction::Channel { action } => match action {
            ChannelAction::List { project_id } => {
                projects_cmd::channel_list(server_url, config, &project_id, json).await
            }
            ChannelAction::Bind {
                project_id,
                channel_id,
                peer_id,
                peer_kind,
                label,
            } => {
                projects_cmd::channel_bind(
                    server_url,
                    config,
                    &projects_cmd::BindSpec {
                        project_id: &project_id,
                        channel_id: &channel_id,
                        peer_id: &peer_id,
                        peer_kind: &peer_kind,
                        label: label.as_deref(),
                    },
                    json,
                )
                .await
            }
            ChannelAction::Unbind {
                channel_id,
                peer_id,
                peer_kind,
            } => {
                projects_cmd::channel_unbind(
                    server_url,
                    config,
                    &channel_id,
                    &peer_id,
                    &peer_kind,
                    json,
                )
                .await
            }
        },
    }
}

async fn dispatch_gateway(
    server_url: &str,
    config: &CliConfig,
    action: GatewayAction,
    json: bool,
) -> CliResult<()> {
    use commands::gateway_cmd;
    match action {
        GatewayAction::Call { method, params } => {
            gateway_cmd::call(server_url, config, &method, params.as_deref(), json).await
        }
    }
}

async fn dispatch_logs(
    server_url: &str,
    config: &CliConfig,
    action: LogsAction,
    json: bool,
) -> CliResult<()> {
    use commands::logs_cmd;
    match action {
        LogsAction::Level => logs_cmd::level(server_url, config, json).await,
        LogsAction::SetLevel { level } => {
            logs_cmd::set_level(server_url, config, &level, json).await
        }
        LogsAction::Dir => logs_cmd::dir(server_url, config, json).await,
    }
}

async fn dispatch_trace(
    server_url: &str,
    config: &CliConfig,
    action: TraceAction,
    json: bool,
) -> CliResult<()> {
    use commands::trace_cmd;
    match action {
        TraceAction::List { limit } => trace_cmd::list(server_url, config, limit, json).await,
        TraceAction::Show { task_id } => trace_cmd::show(server_url, config, &task_id, json).await,
    }
}

async fn dispatch_identity(
    server_url: &str,
    config: &CliConfig,
    action: IdentityAction,
    json: bool,
) -> CliResult<()> {
    use commands::identity_cmd;
    match action {
        IdentityAction::Get { agent } => {
            identity_cmd::get(server_url, config, agent.as_deref(), json).await
        }
        IdentityAction::Set {
            content,
            file,
            file_name,
            agent,
        } => {
            identity_cmd::set(
                server_url,
                config,
                content.as_deref(),
                file.as_deref(),
                file_name.as_deref(),
                agent.as_deref(),
                json,
            )
            .await
        }
        IdentityAction::Clear { file_name, agent } => {
            identity_cmd::clear(
                server_url,
                config,
                file_name.as_deref(),
                agent.as_deref(),
                json,
            )
            .await
        }
        IdentityAction::List { agent } => {
            identity_cmd::list(server_url, config, agent.as_deref(), json).await
        }
    }
}

fn dispatch_sandbox(action: SandboxAction) -> CliResult<()> {
    use commands::sandbox_cmd;
    match action {
        SandboxAction::Admin(_) => unreachable!("local command handled before connection setup"),
        SandboxAction::Info => sandbox_cmd::info(),
        SandboxAction::Run {
            network,
            fs_write,
            fs_read,
            log_denials,
            command,
        } => sandbox_cmd::run(
            network.as_deref(),
            &fs_write,
            &fs_read,
            log_denials,
            &command,
        ),
    }
}

async fn dispatch_chat_control(
    server_url: &str,
    action: ChatControlAction,
    config: &CliConfig,
    json: bool,
) -> CliResult<()> {
    use commands::chat_cmd;
    match action {
        ChatControlAction::Send {
            message,
            session,
            stream,
            thinking,
        } => {
            chat_cmd::send(
                server_url,
                &message,
                session.as_deref(),
                stream,
                thinking.as_deref(),
                config,
                json,
            )
            .await
        }
        ChatControlAction::Abort {
            run_id,
            session_key,
        } => chat_cmd::abort(server_url, &run_id, session_key.as_deref(), config, json).await,
        ChatControlAction::History { session_key, limit } => {
            chat_cmd::history(server_url, &session_key, limit, config, json).await
        }
        ChatControlAction::Clear {
            session_key,
            keep_system,
        } => chat_cmd::clear(server_url, &session_key, keep_system, config, json).await,
    }
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::{CommandFactory, Parser};

    #[test]
    fn sandbox_accepts_local_management_and_legacy_debug_commands() {
        for args in [
            "info",
            "run --network none --fs-read /a --fs-write /b --log-denials -- echo sample",
            "register package/adapter.json",
            "inspect demo --workspace /w",
            "select demo --workspace /w --digest abc --revision 0",
            "revoke demo",
            "reset --workspace /w --revision 9",
            "status",
            "ack-cleanup demo --revision 10",
        ] {
            Cli::try_parse_from(
                ["aleph", "sandbox"]
                    .into_iter()
                    .chain(args.split_whitespace()),
            )
            .unwrap_or_else(|e| panic!("{args}: {e}"));
        }
    }

    #[test]
    fn sandbox_rejects_incomplete_or_ambiguous_management() {
        for args in [
            "register",
            "inspect demo",
            "select demo --workspace /w --revision 1",
            "select demo --workspace /w --digest abc",
            "select demo --digest abc --revision 1",
            "reset --workspace /w",
            "reset --workspace /w --revision -1",
            "revoke",
            "ack-cleanup demo",
            "status --workspace /w",
            "status --root /tmp",
        ] {
            let argv = ["aleph", "sandbox"]
                .into_iter()
                .chain(args.split_whitespace());
            assert!(Cli::try_parse_from(argv).is_err(), "{args}");
        }
    }

    #[test]
    fn capability_settings_cli_accepts_interactive_and_scriptable_forms() {
        for args in [
            vec!["aleph", "config", "capabilities"],
            vec!["aleph", "config", "capabilities", "--list"],
            vec![
                "aleph",
                "config",
                "capabilities",
                "--set",
                "terminal:native",
                "false",
            ],
        ] {
            assert!(
                Cli::try_parse_from(&args).is_ok(),
                "failed to parse {args:?}"
            );
        }
        for args in [
            vec![
                "aleph",
                "config",
                "capabilities",
                "--set",
                "terminal:native",
                "off",
            ],
            vec![
                "aleph",
                "config",
                "capabilities",
                "--set",
                "terminal:native",
            ],
            vec![
                "aleph",
                "config",
                "capabilities",
                "--list",
                "--set",
                "terminal:native",
                "true",
            ],
        ] {
            assert!(Cli::try_parse_from(&args).is_err(), "accepted {args:?}");
        }
    }

    /// clap validates its own argument definitions with `debug_assert`s that
    /// only run inside `Args::parse()` — so a duplicate short flag is not a
    /// compile error, it is a panic before the first line of `main`, and a
    /// release build silently gives the letter to one of the two claimants
    /// instead. `aleph-tui` shipped exactly that (`-c` claimed by both
    /// `--config` and a new `--continue`): every debug invocation died on
    /// startup, and nothing in the workspace noticed, because this is not a
    /// compile error, `cargo check` does not build tests, and the repo's
    /// minimal verification set does not reach the client crates.
    ///
    /// Running clap's own validator as a test is the guard. It costs one
    /// assertion and covers every flag anyone adds afterwards.
    #[test]
    fn the_argument_definitions_pass_claps_own_validator() {
        Cli::command().debug_assert();
    }

    /// Clap's own validator proves the definitions are internally consistent;
    /// it does not prove the subcommand is reachable or that its arguments are
    /// where the dispatcher expects them. Registration is not dispatch — a
    /// tool once shipped registered three ways and answered "Unknown tool" on
    /// every call.
    #[test]
    fn parse_projects_channel_commands() {
        for argv in [
            vec!["aleph", "projects", "list"],
            vec!["aleph", "projects", "channel", "list", "p-1"],
            vec![
                "aleph", "projects", "channel", "bind", "p-1", "telegram", "C1",
            ],
            vec!["aleph", "projects", "channel", "unbind", "telegram", "C1"],
        ] {
            assert!(
                Cli::try_parse_from(argv.clone()).is_ok(),
                "{argv:?} must parse"
            );
        }
    }

    /// `--peer-kind` is optional and defaults to the wire's `group`.
    ///
    /// Asserted rather than assumed because the default is a string that is
    /// later parsed by `aleph_protocol`'s `FromStr`: a default of `"Group"`
    /// would make every invocation without the flag fail locally, and the
    /// clap validator has nothing to say about a default's *value*.
    #[test]
    fn peer_kind_defaults_to_the_wire_spelling() {
        let parsed = Cli::try_parse_from([
            "aleph", "projects", "channel", "bind", "p-1", "telegram", "C1",
        ])
        .expect("parses");
        let Some(crate::Commands::Projects {
            action: crate::ProjectsAction::Channel { action },
        }) = parsed.command
        else {
            panic!("expected a projects channel subcommand");
        };
        let crate::ChannelAction::Bind { peer_kind, .. } = action else {
            panic!("expected bind");
        };
        assert_eq!(
            peer_kind.parse::<aleph_protocol::projects::BindingPeerKind>(),
            Ok(aleph_protocol::projects::BindingPeerKind::Group),
            "the default must be a spelling the wire accepts, or every \
             invocation without the flag fails before it connects"
        );
    }

    #[test]
    fn parse_trace_list_command() {
        assert!(Cli::try_parse_from(["aleph", "trace", "list"]).is_ok());
    }

    #[test]
    fn parses_open_subcommand() {
        assert!(Cli::try_parse_from(["aleph", "open"]).is_ok());
    }

    #[test]
    fn parse_trace_show_command() {
        assert!(Cli::try_parse_from(["aleph", "trace", "show", "task-1"]).is_ok());
    }

    // === Backward-compatibility guards: every legacy command path must still parse. ===

    #[test]
    fn parse_tools_bare_remains_supported() {
        // `aleph tools` (no subcommand) preserves the original list-with-filter shape.
        assert!(Cli::try_parse_from(["aleph", "tools"]).is_ok());
    }

    #[test]
    fn parse_tools_legacy_category_flag_still_parses() {
        // Existing scripts using `aleph tools -c foo` must keep working.
        assert!(Cli::try_parse_from(["aleph", "tools", "-c", "memory"]).is_ok());
    }

    #[test]
    fn parse_tools_describe_subcommand() {
        assert!(Cli::try_parse_from(["aleph", "tools", "describe", "memory_search"]).is_ok());
    }

    #[test]
    fn parse_tools_invoke_with_args() {
        assert!(Cli::try_parse_from([
            "aleph",
            "tools",
            "invoke",
            "memory_search",
            "--args",
            r#"{"query":"x"}"#
        ])
        .is_ok());
    }

    #[test]
    fn parse_cron_create_minimum() {
        assert!(Cli::try_parse_from([
            "aleph",
            "cron",
            "create",
            "daily-job",
            "--schedule",
            "0 0 * * *"
        ])
        .is_ok());
    }

    #[test]
    fn parse_cron_update_with_enable() {
        assert!(Cli::try_parse_from([
            "aleph", "cron", "update", "id-1", "--name", "renamed", "--enable"
        ])
        .is_ok());
    }

    #[test]
    fn parse_cron_update_enable_and_disable_conflict() {
        let result =
            Cli::try_parse_from(["aleph", "cron", "update", "id-1", "--enable", "--disable"]);
        assert!(
            result.is_err(),
            "clap's conflicts_with should reject --enable --disable"
        );
    }

    #[test]
    fn parse_session_truncate() {
        assert!(Cli::try_parse_from(["aleph", "session", "truncate", "abc", "-n", "10"]).is_ok());
    }

    #[test]
    fn parse_heartbeat_create_basic() {
        assert!(Cli::try_parse_from([
            "aleph",
            "heartbeat",
            "create",
            "check-gmail",
            "-i",
            "5m",
            "-t",
            "memory_search"
        ])
        .is_ok());
    }

    #[test]
    fn parse_heartbeat_wake() {
        assert!(Cli::try_parse_from([
            "aleph",
            "heartbeat",
            "wake",
            "check-gmail",
            "-r",
            "manual probe"
        ])
        .is_ok());
    }

    #[test]
    fn parse_plugins_legacy_alias_removed() {
        // Confirm the deprecated `aleph plugins` variant no longer exists as a
        // top-level subcommand — only `aleph plugin` is recognised.
        let result = Cli::try_parse_from(["aleph", "plugins", "list"]);
        assert!(
            result.is_err(),
            "legacy `aleph plugins` should now be rejected; use `aleph plugin`"
        );
    }

    #[test]
    fn lan_trust_removed_auth_surfaces() {
        // LAN-trust revert (T6): the gateway has no auth, so the client's
        // auth/pairing/devices subcommands are gone. Confirm they no longer
        // parse as top-level commands.
        assert!(Cli::try_parse_from(["aleph", "pairing", "list"]).is_err());
        assert!(Cli::try_parse_from(["aleph", "devices", "list"]).is_err());
        assert!(Cli::try_parse_from(["aleph", "auth", "show-token"]).is_err());
        assert!(Cli::try_parse_from(["aleph", "guests", "list"]).is_err());
    }

    #[test]
    fn parse_secret_subcommands() {
        assert!(Cli::try_parse_from(["aleph", "secret", "list"]).is_ok());
        assert!(Cli::try_parse_from(["aleph", "secret", "providers"]).is_ok());
        // Set with inline value, and without (where the handler will prompt).
        assert!(Cli::try_parse_from(["aleph", "secret", "set", "OPENAI_API_KEY"]).is_ok());
        assert!(Cli::try_parse_from([
            "aleph",
            "secret",
            "set",
            "OPENAI_API_KEY",
            "--value",
            "sk-x"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["aleph", "secret", "delete", "OPENAI_API_KEY"]).is_ok());
        assert!(Cli::try_parse_from(["aleph", "secret", "verify", "OPENAI_API_KEY"]).is_ok());
        // delete/verify require a name
        assert!(Cli::try_parse_from(["aleph", "secret", "delete"]).is_err());
        assert!(Cli::try_parse_from(["aleph", "secret", "verify"]).is_err());
    }

    #[test]
    fn parse_hooks_subcommands() {
        assert!(Cli::try_parse_from(["aleph", "hooks", "list"]).is_ok());
        assert!(Cli::try_parse_from(["aleph", "hooks", "events"]).is_ok());
        assert!(Cli::try_parse_from(["aleph", "hooks", "reload"]).is_ok());
        assert!(Cli::try_parse_from([
            "aleph",
            "hooks",
            "add",
            "before_tool_call",
            "--command",
            "echo hi"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "aleph",
            "hooks",
            "remove",
            "before_tool_call",
            "--index",
            "0"
        ])
        .is_ok());
        // command/prompt/agent/url conflict — clap should refuse two at once
        assert!(Cli::try_parse_from([
            "aleph",
            "hooks",
            "add",
            "before_tool_call",
            "--command",
            "x",
            "--prompt",
            "y"
        ])
        .is_err());
        // remove must supply --command or --index
        assert!(Cli::try_parse_from(["aleph", "hooks", "remove", "before_tool_call"]).is_ok());
        // parses; handler rejects
    }

    /// Both surfaces are **read-only previews**: `WebhookAction` has only
    /// `List`, `ProxyAction` only `Show`, and `dispatch_webhook` /
    /// `dispatch_proxy` match exactly those.
    ///
    /// This asserted that `webhook add|remove` and `proxy set|clear` parsed,
    /// from the very commit that introduced it (`a8afcc57c`) — and neither
    /// variant has ever existed, so it has been red since the day it was
    /// written. Same shape as the `workspace create|archive` contract split:
    /// a test naming a surface it never actually reached.
    ///
    /// Asserting their **absence** keeps what the original assertions were
    /// really recording (someone intended to build these) while telling the
    /// truth about what shipped, and it turns red the day a variant is added —
    /// which is precisely when the dispatch arm and this test need to move
    /// together.
    #[test]
    fn parse_webhook_and_proxy_preview_surfaces() {
        assert!(Cli::try_parse_from(["aleph", "webhook", "list"]).is_ok());
        assert!(Cli::try_parse_from(["aleph", "proxy", "show"]).is_ok());

        for absent in [
            ["aleph", "webhook", "add"],
            ["aleph", "webhook", "remove"],
            ["aleph", "proxy", "set"],
            ["aleph", "proxy", "clear"],
        ] {
            assert!(
                Cli::try_parse_from(absent).is_err(),
                "{absent:?} parses now — add the dispatch arm and move this case \
                 up to the `is_ok` block in the same change"
            );
        }
    }
}
