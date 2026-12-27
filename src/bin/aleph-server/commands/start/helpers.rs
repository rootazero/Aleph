//! Subsystem initializer helpers extracted from `start::start_server`.
//!
//! Each function handles one cohesive initialization concern. Visibility is
//! `pub(super)` so only the orchestrator in `start::mod` can call them.

use std::io::Read;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use alephcore::capability::policy::PolicyEngine;
use tokio::sync::{oneshot, Notify};

use crate::cli::Args;
use crate::daemon::{expand_path, remove_pid_file};

use alephcore::gateway::server::GatewayShutdown;
use alephcore::gateway::session_store::SessionStore;
use alephcore::gateway::{GatewayConfig as FullGatewayConfig, SessionManager};

/// How long the daemon waits for the bundled-content extraction before it
/// gives up waiting and boots anyway. The extraction is a `spawn_blocking`
/// task: timing out the wait does not cancel it, it only stops the BOOT from
/// depending on a network clone that may never answer.
const BUNDLED_EXTRACTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// Compile the operator's `[[security.mask_patterns]]` into the process-wide
/// redaction set, before any run can produce output.
///
/// Sits next to `PiiEngine::init` because it is the same shape: config reaching
/// a process global exactly once, so that the seven `SecretMasker::new()` sites
/// downstream inherit it without any of them being aware.
///
/// A pattern that fails to compile is logged at `error`, not dropped quietly —
/// the symptom of a silently-rejected redaction pattern is a secret printed in
/// the clear, which looks identical to "the operator never configured one".
pub(super) fn install_mask_patterns(config: &alephcore::Config) {
    let security = &config.security;
    if security.mask_patterns.is_empty() {
        return;
    }
    let (installed, rejected) = alephcore::exec::masker::install_operator_patterns(
        security
            .mask_patterns
            .iter()
            .map(|p| (p.pattern.as_str(), p.replacement.as_str())),
    );
    for (pattern, err) in &rejected {
        tracing::error!(
            %pattern,
            error = %err,
            "security.mask_patterns: invalid regex — this credential shape will NOT be redacted"
        );
    }
    tracing::info!(
        installed,
        rejected = rejected.len(),
        "installed operator secret-mask patterns"
    );
}

/// Validate that the resolved bind address (config host/port after CLI
/// overrides) is available, or return an error if not. Callers pass the same
/// `final_bind`/`final_port` the server will bind, so the probe matches reality.
pub(super) async fn validate_bind_address(
    bind: &str,
    port: u16,
    force: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let ip: std::net::IpAddr = bind
        .parse()
        .map_err(|e| format!("Invalid bind address '{bind}': {e}"))?;
    let addr = SocketAddr::new(ip, port);
    if !force {
        if let Err(e) = tokio::net::TcpListener::bind(addr).await {
            return Err(format!(
                "Error: Cannot bind to {addr}: {e}\nHint: Use --force to attempt to start anyway, or choose a different port with --port"
            )
            .into());
        }
    }
    Ok(())
}

/// Distinctive, grep-friendly token that begins every boot marker line.
const BOOT_MARKER_TAG: &str = "ALEPH-BOOT";

/// Format the single-line boot marker. Pure so the grep contract is testable.
fn boot_marker_line(ts: &str, pid: u32, version: &str) -> String {
    format!("{BOOT_MARKER_TAG} ts={ts} pid={pid} version={version}")
}

/// Emit one grep-friendly, timestamped boot marker to the raw stdout stream.
///
/// This is a plain `println!`, not a tracing event, on purpose: the redirected
/// `server.log` (a `--log-file` daemon redirect or a foreground shell `>`) only
/// captures raw stdout/stderr. The tracing console layer is dropped when stdout
/// is not a TTY (see `initialize_tracing`), and the tracing *file* layer writes
/// to the separate, already-rotated `~/.aleph/logs/` stream — so neither leaves
/// a timestamped boundary in `server.log`. That stream appends across restarts,
/// which makes an old boot's lines easy to mistake for the current boot's. This
/// marker gives every boot an unambiguous start line in every run mode:
///   grep ALEPH-BOOT ~/.aleph/server.log | tail -1
/// is the current boot; everything after it is this run.
pub(super) fn print_boot_marker() {
    println!(
        "{}",
        boot_marker_line(
            &chrono::Utc::now().to_rfc3339(),
            std::process::id(),
            env!("ALEPH_VERSION"),
        )
    );
}

/// Print the startup banner and available method list to stdout.
pub(super) fn print_startup_banner(addr: SocketAddr, full_config: &FullGatewayConfig) {
    println!(
        "PII filtering engine initialized (enabled: {})",
        full_config.privacy.pii_filtering
    );
    println!("╔═══════════════════════════════════════════════╗");
    println!(
        "║         Aleph Gateway v{}           ║",
        env!("ALEPH_VERSION")
    );
    println!("╠═══════════════════════════════════════════════╣");
    let ws_scheme = if full_config.gateway.tls.enabled {
        "wss"
    } else {
        "ws"
    };
    println!("║  WebSocket: {ws_scheme}://{addr}          ║");
    println!("║  Protocol:  JSON-RPC 2.0                      ║");
    println!("╚═══════════════════════════════════════════════╝");
    println!();
    println!("Available methods:");
    println!("  - health    : Check server health status");
    println!("  - echo      : Echo back parameters (testing)");
    println!("  - version   : Get server version info");
    println!("  - agent.run : Execute agent request with streaming");
    println!();
    println!(
        "Agents: {:?}",
        full_config.agents.keys().collect::<Vec<_>>()
    );
    println!();
}

/// Initialize the tracing subscriber with file + console logging.
///
/// Uses `aleph_logging::init_component_logging` which provides:
/// - Console output with PII scrubbing
/// - File output to `~/.aleph/logs/aleph-server.log.YYYY-MM-DD`
/// - Daily rotation and 7-day retention
pub(super) fn initialize_tracing(args: &Args) {
    let filter = format!("aleph_server={0},alephcore={0}", args.log_level);
    if let Err(e) = aleph_logging::init_component_logging("server", 7, &filter) {
        eprintln!("Warning: Failed to initialize file logging: {e}. Falling back to console only.");
        use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(true)
                    .with_thread_ids(false)
                    .with_file(false)
                    .with_line_number(false),
            )
            .with(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(&filter)),
            )
            .init();
    }
}

/// Load gateway configuration, apply CLI overrides, and return resolved values.
/// Returns (`full_config`, `final_bind`, `final_port`, `final_max_connections`).
pub(super) fn load_gateway_config(
    args: &Args,
) -> Result<(FullGatewayConfig, String, u16, usize), Box<dyn std::error::Error>> {
    let full_config = match &args.config {
        Some(config_path) => {
            let path = expand_path(&config_path.to_string_lossy());
            match FullGatewayConfig::load(&path) {
                Ok(cfg) => {
                    if !args.daemon {
                        println!("Loaded config from: {}", path.display());
                    }
                    cfg
                }
                Err(e) => {
                    return Err(
                        format!("Error loading config from {}: {}", path.display(), e).into(),
                    );
                }
            }
        }
        None => FullGatewayConfig::load_default()
            .map_err(|e| format!("Error loading default config: {e}"))?,
    };

    // CLI args override config file settings only when explicitly provided.
    let final_bind = args
        .bind
        .clone()
        .unwrap_or_else(|| full_config.gateway.host.clone());
    let final_port = args.port.unwrap_or(full_config.gateway.port);
    let final_max_connections = args
        .max_connections
        .unwrap_or(full_config.gateway.max_connections);

    Ok((full_config, final_bind, final_port, final_max_connections))
}

/// Initialize the session store backend based on configuration.
/// Selects by string: `"file"` enables the JSON/JSONL file backend and
/// `"sqlite"` selects `SQLite`; unknown values are rejected. The SHIPPED default
/// is `"file"` (`config::types::general::default_session_store_backend`), so the
/// file branch is the one a stock install takes.
/// Returns the trait object and an optional owned `SessionManager` for `SQLite`
/// so the caller can attach raw-memory writer and event bus before wrapping.
pub(super) async fn initialize_session_store(
    daemon: bool,
    backend: &str,
    primary: &std::path::Path,
    event_bus: Arc<alephcore::gateway::event_bus::GatewayEventBus>,
    raw_memory_writer: Option<Arc<dyn alephcore::memory::store::raw_memory::RawMemoryStore>>,
) -> Result<(Arc<dyn SessionStore>, Option<SessionManager>), Box<dyn std::error::Error>> {
    if backend == "file" {
        let config =
            alephcore::gateway::session_store::file_backend::FileSessionStoreConfig::default();
        match alephcore::gateway::session_store::file_backend::FileSessionStore::new(config) {
            Ok(mut store) => {
                store = store.with_event_bus(event_bus.clone());
                // Crash-window sweep: a delete_session archived on a previous
                // run may have crashed between the rename and the event
                // emission, leaving Panels showing a deleted conversation
                // until their next full refresh. Re-emit recent archives'
                // delete events now that the bus exists. Best-effort; never
                // blocks startup.
                store.sweep_archive_events().await;
                // Spec 1 G3-A: wire the session-end emit for the file
                // backend too (the SQLite path does this via
                // `with_raw_memory_writer` in start/mod.rs).
                if let Some(writer) = raw_memory_writer {
                    store = store.with_raw_memory_writer(writer);
                }
                // Heal session dirs whose on-disk names don't match this
                // platform's session_dir(key) form — e.g. a `~/.aleph` copied
                // from macOS (':' separators) onto Windows (':'→'_'), where the
                // transferred dir names no longer resolve so history lookups
                // miss. Idempotent; a no-op when names already match. Runs
                // before the legacy SQLite import, which writes canonical dir
                // names and folds its own per-peer `dm:` rows when it finishes.
                // Best-effort: never blocks startup.
                let normalized =
                    alephcore::gateway::session_store::migration::normalize_session_dir_names(
                        store.config().base_dir.as_path(),
                    )
                    .await;
                if normalized > 0 && !daemon {
                    println!("Normalized {normalized} migrated session directory name(s)");
                }
                // Repair damage persisted by already-fixed writer bugs: legacy
                // millisecond `last_active_at` values (they sort above every
                // seconds-stamped session, pinning new conversations below the
                // fold) and torn `metadata.json` documents (skipped by every
                // listing, so the conversation vanishes). Idempotent,
                // best-effort, never blocks startup.
                let repaired =
                    alephcore::gateway::session_store::migration::repair_session_metadata(
                        store.config().base_dir.as_path(),
                    )
                    .await;
                if repaired.did_work() && !daemon {
                    println!(
                        "Repaired session metadata: {} timestamp(s) normalized, {} rebuilt from transcript, {} quarantined",
                        repaired.timestamps_normalized,
                        repaired.rebuilt_from_transcript,
                        repaired.quarantined
                    );
                }
                if alephcore::gateway::session_store::migration::migration_needed(
                    &store.config().base_dir,
                ) {
                    if !daemon {
                        println!("Migrating legacy SQLite sessions to file backend ...");
                    }
                    if let Err(e) =
                        alephcore::gateway::session_store::migration::export_legacy_messages(&store)
                            .await
                    {
                        eprintln!("Warning: Session migration failed: {e}");
                    }
                }
                if !daemon {
                    println!("Session store initialized (file backend)");
                }
                Ok((Arc::new(store), None))
            }
            Err(e) => Err(format!("Error: Failed to initialize file session store: {e}").into()),
        }
    } else if backend == "sqlite" {
        let sm = match SessionManager::new(alephcore::gateway::SessionManagerConfig {
            db_path: primary.to_owned(),
            ..Default::default()
        }) {
            Ok(sm) => sm,
            Err(e) => {
                return Err(format!(
                    "Error: Failed to initialize SQLite session store: {e}. Sessions are required."
                )
                .into());
            }
        };
        if !daemon {
            println!("Session store initialized (SQLite backend)");
        }
        let dyn_store: Arc<dyn SessionStore> = Arc::new(sm.clone());
        Ok((dyn_store, Some(sm)))
    } else {
        Err(
            format!("Unknown session store backend '{backend}'; expected 'file' or 'sqlite'.")
                .into(),
        )
    }
}

/// Build a `SessionService` backed by the same `SQLite` file that the
/// `SessionManager` uses.
///
/// Opens a **dedicated** connection to the sessions DB, runs the
/// `session_events` migration, and returns an `InProcessActorSessionService`
/// around a `SqliteEventStore`. Uses a separate connection (not the one owned
/// by `SessionManager`) because `SessionManager` and `SqliteEventStore` use
/// different `Mutex` types.
///
/// Returns `None` on any failure — then no event log exists for this run:
/// `decline_global_session_service` / `decline_global_session_event_store`
/// say so on the capability roster, every reader of the two handles takes its
/// own `None` arm (`SESSION_SERVICE_READERS` / `SESSION_EVENT_STORE_READERS`
/// name each one), and the `messages` projection has nothing to project from.
/// Nothing writes the transcript in the log's place.
pub(super) fn build_sqlite_session_service(
    db_path: &std::path::Path,
    observer: Option<Arc<dyn alephcore::session::observer::SessionEventObserver>>,
    raw_store: Arc<dyn alephcore::memory::store::raw_memory::RawMemoryStore>,
) -> Option<(
    Arc<dyn alephcore::session::service::SessionService>,
    Arc<dyn alephcore::session::store::SessionEventStore>,
)> {
    let conn = match alephcore::utils::sqlite_open::open_sqlite_safe(db_path) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(
                path = ?db_path,
                error = %e,
                "failed to open the session_events connection; no event log this run"
            );
            return None;
        }
    };
    if let Err(e) = alephcore::session::store::migrate_add_session_events(&conn) {
        tracing::warn!(
            error = %e,
            "session_events migration failed; no event log this run"
        );
        return None;
    }
    let store: Arc<dyn alephcore::session::store::SessionEventStore> =
        Arc::new(alephcore::session::store::SqliteEventStore::new(conn));
    let svc = alephcore::session::in_process::InProcessActorSessionService::new(store.clone())
        .with_raw_memory_writer(raw_store);
    let svc = match observer {
        Some(o) => svc.with_observer(o),
        None => svc,
    };
    let service: Arc<dyn alephcore::session::service::SessionService> = Arc::new(svc);
    Some((service, store))
}

/// Initialize the `ExtensionManager` for the plugin system.
pub(super) async fn initialize_extension_manager(
    daemon: bool,
    ownership_tree: Arc<alephcore::capability::ownership::OwnershipTree>,
) -> Result<(), Box<dyn std::error::Error>> {
    let home = alephcore::utils::paths::get_config_dir()?;
    let extraction =
        tokio::task::spawn_blocking(move || alephcore::bundled::extract_bundled_plugins(&home));
    match tokio::time::timeout(BUNDLED_EXTRACTION_TIMEOUT, extraction).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(e))) => {
            tracing::error!(
                error = %e,
                "Bundled plugin marketplace extraction failed"
            );
        }
        Ok(Err(e)) => {
            tracing::error!(error = %e, "Bundled content extraction task failed");
        }
        Err(_) => {
            tracing::warn!(
                timeout_secs = BUNDLED_EXTRACTION_TIMEOUT.as_secs(),
                "Bundled content extraction is still running — continuing startup without it"
            );
        }
    }

    match alephcore::extension::ExtensionManager::with_defaults_with_ownership_tree(ownership_tree)
        .await
    {
        Ok(extension_manager) => {
            let manager = Arc::new(extension_manager);
            if let Err(_existing) = alephcore::gateway::init_extension_manager(manager) {
                if !daemon {
                    println!("Extension manager already initialized");
                }
            } else if !daemon {
                println!("Extension manager initialized");
            }
        }
        Err(e) => {
            // Warn-and-continue is a decline that never got stamped: without
            // this the plugin/skill/hook surface is simply absent, and every
            // reader of the manager sees the same `None` a boot that died
            // earlier would leave.
            alephcore::gateway::decline_extension_manager(
                "`ExtensionManager::with_defaults_with_ownership_tree()` failed, so no plugin, skill \
                 or hook is loaded this boot — the accompanying \"Failed to \
                 initialize extension manager\" message names the cause. Check \
                 that the extension tree under `$ALEPH_HOME` (else `~/.aleph`) \
                 is readable.",
            );
            // NOT gated on `!daemon`: `tracing` routes to the log file in
            // daemon mode, which is the production path, and the decline above
            // promises the operator a message that names the cause. The
            // `eprintln!` below cannot be that message — it is the interactive
            // nicety, and in daemon mode it never runs, taking `{e}` with it.
            // Same reasoning, written out, at `start/mod.rs`'s orchestrator arm.
            tracing::warn!(
                error = %e,
                "Failed to initialize extension manager; plugins, skills and hooks unavailable"
            );
            if !daemon {
                eprintln!("Warning: Failed to initialize extension manager: {e}. Plugin tools will be unavailable.");
            }
        }
    }
    Ok(())
}

/// Preserve the existing browser-specific stop budget. Memory cleanup is
/// awaited separately and has no process-wide deadline that can skip joins.
pub(super) const ORDERLY_BROWSER_STOP_BUDGET: std::time::Duration =
    std::time::Duration::from_millis(2500);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShutdownSource {
    DaemonRpc,
    DesktopHost,
    CtrlC,
    Sigterm,
}

enum ShutdownState {
    Listening(GatewayShutdown),
    Claimed(ShutdownSource),
    Finished,
}

pub(super) struct ShutdownRequest {
    state: Mutex<ShutdownState>,
    enrollment: Arc<alephcore::gateway::desktop_capability::EnrollmentLifetime>,
    policy: Option<Arc<PolicyEngine>>,
    sandbox_provider: Option<Arc<alephcore::sandbox::provider::SandboxProvider>>,
}

impl ShutdownRequest {
    pub(super) fn new(
        shutdown: GatewayShutdown,
        policy: Option<Arc<PolicyEngine>>,
        sandbox_provider: Option<Arc<alephcore::sandbox::provider::SandboxProvider>>,
    ) -> Self {
        Self {
            state: Mutex::new(ShutdownState::Listening(shutdown)),
            enrollment: Arc::default(),
            policy,
            sandbox_provider,
        }
    }

    pub(super) fn enrollment_lifetime(
        &self,
    ) -> Arc<alephcore::gateway::desktop_capability::EnrollmentLifetime> {
        Arc::clone(&self.enrollment)
    }

    fn claim(&self, source: ShutdownSource) -> Option<ShutdownSource> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match *state {
            ShutdownState::Claimed(winner) => return Some(winner),
            ShutdownState::Finished => return None,
            ShutdownState::Listening(_) => {}
        }
        self.enrollment.retire();
        let ShutdownState::Listening(shutdown) =
            std::mem::replace(&mut *state, ShutdownState::Claimed(source))
        else {
            unreachable!("the shutdown handle is still owned under this lock");
        };
        if let Some(provider) = &self.sandbox_provider {
            provider.seal_admission();
        }
        if source == ShutdownSource::DesktopHost {
            // Arbitrate with listener readiness before acquiring the policy gate.
            shutdown.cancel();
            self.stop_admission();
        } else {
            self.stop_admission();
            shutdown.cancel();
        }
        Some(source)
    }

    fn stop_admission(&self) {
        if let Some(policy) = &self.policy {
            policy.stop_admission();
        }
    }

    pub(super) fn spawn_desktop_reader(self: &Arc<Self>) -> oneshot::Receiver<()> {
        let (notify, received) = oneshot::channel();
        let request = Arc::downgrade(self);
        // A blocked read on the private pipe must not hold the run open.
        let _ = std::thread::Builder::new()
            .name("aleph-desktop-shutdown".into())
            .spawn(move || Self::read_desktop_request(std::io::stdin(), &request, notify));
        received
    }

    pub(super) fn read_desktop_request(
        mut input: impl Read,
        request: &std::sync::Weak<Self>,
        notify: oneshot::Sender<()>,
    ) {
        let mut byte = [0];
        if input.read_exact(&mut byte).is_err()
            || byte[0] != aleph_protocol::panel_shell::DESKTOP_SHUTDOWN_BYTE
        {
            return; // EOF and invalid input leave the Gateway running.
        }
        if let Some(request) = request.upgrade() {
            if request.claim(ShutdownSource::DesktopHost) == Some(ShutdownSource::DesktopHost) {
                let _ = notify.send(());
            }
        }
    }

    /// Retire ingress on listener exit unless a shutdown request already won.
    pub(super) fn finish_serving(&self) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, ShutdownState::Claimed(_)) {
            return true;
        }
        self.enrollment.retire();
        *state = ShutdownState::Finished;
        if let Some(provider) = &self.sandbox_provider {
            provider.seal_admission();
        }
        false
    }
}

pub(super) async fn wait_for_graceful_shutdown(
    args: &Args,
    daemon_shutdown: Arc<Notify>,
    request: &ShutdownRequest,
    desktop_rx: Option<oneshot::Receiver<()>>,
) {
    use alephcore::gateway::shutdown_forensics::snapshot_shutdown_context;

    let desktop_stop = async {
        if let Some(received) = desktop_rx {
            if received.await.is_ok() {
                return;
            }
        }
        std::future::pending::<()>().await;
    };
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::warn!("Failed to listen for Ctrl-C: {e}; Ctrl-C shutdown disabled");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let sigterm = async {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(e) => {
                tracing::warn!("Failed to listen for SIGTERM: {e}; SIGTERM shutdown disabled");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let sigterm = std::future::pending::<()>();

    let wake_source = tokio::select! {
        () = daemon_shutdown.notified() => ShutdownSource::DaemonRpc,
        () = desktop_stop => ShutdownSource::DesktopHost,
        () = ctrl_c => ShutdownSource::CtrlC,
        () = sigterm => ShutdownSource::Sigterm,
    };
    // The wake source may differ from the desktop reader's earlier cancellation claim.
    let Some(source) = request.claim(wake_source) else {
        return;
    };
    let (label, signal_num, with_parent_command) = match source {
        ShutdownSource::DaemonRpc => ("daemon_rpc", None, false),
        ShutdownSource::DesktopHost => ("desktop_host", None, true),
        ShutdownSource::CtrlC => ("ctrl_c", None, false),
        ShutdownSource::Sigterm => ("SIGTERM", Some(15), true),
    };
    let ctx = snapshot_shutdown_context(label, signal_num, with_parent_command);
    tracing::warn!("{}", ctx.as_log_line());
    if source == ShutdownSource::CtrlC && !args.daemon {
        println!("\nShutting down gateway...");
    }
    remove_pid_file(&args.pid_file);
}

/// Build an `HttpProvider` from a provider name and config.
///
/// Mirrors the logic of `providers::create_provider` but returns the concrete
/// `HttpProvider` type (needed for `stream_raw()` in the passthrough path).
pub(super) fn build_http_provider(
    name: &str,
    config: &alephcore::ProviderConfig,
) -> Result<alephcore::providers::http_provider::HttpProvider, Box<dyn std::error::Error>> {
    use alephcore::providers::http_provider::HttpProvider;
    use alephcore::providers::presets;

    let mut cfg = config.clone();
    let name_lower = name.to_lowercase();

    // Apply preset
    if let Some(preset) = presets::get_preset(&name_lower) {
        if cfg.base_url.is_none()
            || cfg
                .base_url
                .as_ref()
                .is_some_and(std::string::String::is_empty)
        {
            cfg.base_url = Some(preset.base_url.to_string());
        }
        if cfg.protocol.is_none() {
            cfg.protocol = Some(preset.protocol.to_string());
        }
    }

    let protocol_name = cfg.protocol();
    let registry = alephcore::providers::protocols::ProtocolRegistry::global();
    if registry.list_protocols().is_empty() {
        registry.register_builtin();
    }
    let adapter = registry
        .get(&protocol_name)
        .ok_or_else(|| format!("Unknown protocol: '{protocol_name}'"))?;

    HttpProvider::new(name.to_string(), cfg, adapter).map_err(std::convert::Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CapturedShutdownLogs(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedShutdownLogs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn shutdown_retires_local_enrollment_before_terminal_cleanup() {
        for source in [
            Some(ShutdownSource::DesktopHost),
            Some(ShutdownSource::DaemonRpc),
            Some(ShutdownSource::CtrlC),
            Some(ShutdownSource::Sigterm),
            None,
        ] {
            let (shutdown, _control, _ready) =
                alephcore::gateway::server::GatewayRunControl::channel();
            let request = ShutdownRequest::new(shutdown, None, None);
            let enrollment = request.enrollment_lifetime().child_token();
            assert!(!enrollment.is_cancelled());
            if let Some(source) = source {
                assert!(request.claim(source).is_some());
            } else {
                assert!(!request.finish_serving());
            }
            assert!(enrollment.is_cancelled());
        }
    }

    #[tokio::test]
    async fn shutdown_forensics_reports_claim_winner_when_daemon_wakes_waiter() {
        use alephcore::gateway::server::GatewayRunControl;
        use clap::Parser;

        for desktop_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut args = Args::parse_from(["aleph-server", "--desktop-shutdown-stdin"]);
            args.pid_file = dir
                .path()
                .join("gateway.pid")
                .to_string_lossy()
                .into_owned();
            std::fs::write(&args.pid_file, std::process::id().to_string()).unwrap();
            let (shutdown, _control, _ready) = GatewayRunControl::channel();
            let request = Arc::new(ShutdownRequest::new(shutdown, None, None));
            let (notify, mut received) = oneshot::channel();
            let read_desktop_request = |notify| {
                ShutdownRequest::read_desktop_request(
                    &[aleph_protocol::panel_shell::DESKTOP_SHUTDOWN_BYTE][..],
                    &Arc::downgrade(&request),
                    notify,
                );
            };
            let logs = Arc::new(Mutex::new(Vec::new()));
            let captured = logs.clone();
            let subscriber = tracing_subscriber::fmt()
                .without_time()
                .with_ansi(false)
                .with_writer(move || CapturedShutdownLogs(captured.clone()))
                .finish();
            let _subscriber = tracing::subscriber::set_default(subscriber);
            let daemon = Arc::new(Notify::new());
            daemon.notify_one();

            // Keep the desktop receiver out of the select so the daemon wake is deterministic.
            let expected_signal = if desktop_first {
                read_desktop_request(notify);
                assert_eq!(received.try_recv(), Ok(()));
                wait_for_graceful_shutdown(&args, daemon, &request, None).await;
                "desktop_host"
            } else {
                wait_for_graceful_shutdown(&args, daemon, &request, None).await;
                read_desktop_request(notify);
                assert_eq!(
                    received.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                );
                "daemon_rpc"
            };

            let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
            let forensic_lines: Vec<_> = logs
                .lines()
                .filter(|line| line.contains("[SHUTDOWN]"))
                .collect();
            assert_eq!(forensic_lines.len(), 1, "{logs}");
            assert!(forensic_lines[0].contains(&format!("signal={expected_signal} ")));
            assert!(!std::path::Path::new(&args.pid_file).exists());
        }
    }

    #[test]
    fn boot_marker_is_greppable_and_carries_fields() {
        let line = boot_marker_line("2026-07-24T00:00:00+00:00", 4242, "26.7.24");
        // The grep contract: a stable leading tag so `grep ALEPH-BOOT | tail -1`
        // always lands on a boot boundary, plus the three fields ops need.
        assert!(line.starts_with(BOOT_MARKER_TAG));
        assert!(line.contains("ts=2026-07-24T00:00:00+00:00"));
        assert!(line.contains("pid=4242"));
        assert!(line.contains("version=26.7.24"));
    }

    /// The single orderly funnel retains every existing child reaper.
    #[test]
    fn orderly_teardown_runs_every_reaper() {
        let src = include_str!("mod.rs").replace('\r', "");
        let prefix = alephcore::utils::source_scan::production_prefix(&src);
        assert!(
            prefix.len() < src.len(),
            "production boundary must exclude tests"
        );
        let production = alephcore::utils::source_scan::code_text(&prefix);
        assert!(production
            .contains("startup_resources.install_terminal_source(terminal_source.clone())"));
        assert!(production.contains("startup_resources.finish(result).await"));
        let cleanup_at = production
            .find(".cleanup_with_gateway_stop(quiesce_producers, gateway_stop)\n        .await")
            .expect("the orderly path must await owned cleanup");
        let scope_at = production
            .find("builtin_registration_scope.take()")
            .expect("the registry scope must remain owned until cleanup");
        assert!(cleanup_at < scope_at);

        let owner_src = include_str!("builder/startup_resources.rs").replace('\r', "");
        let owner_prefix = alephcore::utils::source_scan::production_prefix(&owner_src);
        assert!(owner_prefix.len() < owner_src.len());
        let owner = alephcore::utils::source_scan::code_text(&owner_prefix);
        let (_, cleanup) = owner
            .split_once("async fn cleanup_with_gateway_stop(")
            .expect("owned cleanup must remain");
        let seal_at = cleanup.find("provider.seal_admission()").unwrap();
        let group_seal_at = cleanup.find("group.close_admission().await").unwrap();
        let provider_stop_at = cleanup.find("provider.close().await").unwrap();
        let projection_stop_at = cleanup
            .find("host.clone().close_and_await().await")
            .unwrap();
        let browser_stop_at = cleanup.find("self.shutdown_browser().await").unwrap();
        assert!(seal_at < group_seal_at && group_seal_at < browser_stop_at);
        assert!(browser_stop_at < provider_stop_at);
        let (_, browser_cleanup) = owner.split_once("async fn shutdown_browser(").unwrap();
        let (browser_cleanup, _) = browser_cleanup
            .split_once("fn install_sandbox_provider(")
            .unwrap();
        assert!(browser_cleanup.contains("shutdown_all_companions()"));
        assert!(browser_cleanup
            .contains(".shutdown(super::super::helpers::ORDERLY_BROWSER_STOP_BUDGET)"));
        let shell_stop_at = cleanup.find("shutdown_background_jobs().await").unwrap();
        assert!(seal_at < shell_stop_at && shell_stop_at < provider_stop_at);
        assert!(provider_stop_at < projection_stop_at);
        assert!(owner.contains("self.terminal_source = Some(source)"));
        assert!(owner.contains("self.cleanup().await"));
        assert!(owner.contains("if let Some(source) = &self.terminal_source"));
        let stop_at = owner
            .find("source.shutdown_terminal().await")
            .expect("the installed terminal source must be stopped and joined");
        for teardown in [
            "events.close()",
            "bridge.clone().join().await",
            "host.clone().close_and_await().await",
        ] {
            let teardown_at = owner.find(teardown).expect("owned teardown must remain");
            assert!(stop_at < teardown_at, "PTY stop must precede {teardown}");
        }

        let terminal_src =
            include_str!("../../../../capability/tool_adapters.rs").replace('\r', "");
        let terminal_prefix = alephcore::utils::source_scan::production_prefix(&terminal_src);
        let terminal = alephcore::utils::source_scan::code_text(&terminal_prefix);
        let (submit, shutdown) = terminal
            .split_once("fn submit_terminal_shutdown(")
            .and_then(|(_, source)| source.split_once("fn shutdown_terminal(&self)"))
            .expect("the terminal source must own shutdown submission and settlement");
        assert!(submit.contains(".map(|manager| manager.submit_disable())"));
        assert!(shutdown.contains(
            "if let Some(receipt) = self.submit_terminal_shutdown()? {\n            receipt.wait().await?;"
        ));

        let pty_src = include_str!("../../../../gateway/pty/manager.rs").replace('\r', "");
        let pty_prefix = alephcore::utils::source_scan::production_prefix(&pty_src);
        assert!(pty_prefix.len() < pty_src.len());
        let pty = alephcore::utils::source_scan::code_text(&pty_prefix);
        assert!(pty.contains("self.runtime.submit_disable()"));

        let provider_src =
            include_str!("../../../../gateway/pty/provider/reconcile.rs").replace('\r', "");
        let provider_prefix = alephcore::utils::source_scan::production_prefix(&provider_src);
        let provider = alephcore::utils::source_scan::code_text(&provider_prefix);
        assert!(provider.contains("self.submit_intent(false, None, false)"));
        assert!(provider.contains("let result = time::timeout(CONFIG_WAIT, self.result).await"));
    }
}
