//! CLI argument definitions for Aleph Gateway
//!
//! This module contains all Clap-based command line argument parsing structures.

use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Default PID file location
pub const DEFAULT_PID_FILE: &str = "~/.aleph/gateway.pid";
/// Default log file location for daemon mode
pub const DEFAULT_LOG_FILE: &str = "~/.aleph/logs/gateway.log";

/// Aleph Gateway - WebSocket control plane for AI agents
#[derive(Parser, Debug)]
#[command(name = "aleph-server")]
#[command(version = env!("ALEPH_VERSION"), about, long_about = None)]
pub struct Args {
    /// Subcommand (start, stop, status)
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Configuration file path (TOML)
    #[arg(long, short = 'c')]
    pub config: Option<PathBuf>,

    /// Run as daemon (background process)
    #[arg(long, short = 'd')]
    pub daemon: bool,

    /// Use embedded content instead of fetching official content during first startup
    #[arg(long)]
    pub bundled_content_only: bool,

    /// Accept an explicit shutdown request on the desktop host’s private stdin pipe.
    #[arg(long, hide = true, conflicts_with = "daemon")]
    pub desktop_shutdown_stdin: bool,

    /// PID file path (for daemon mode)
    #[arg(long, default_value = DEFAULT_PID_FILE)]
    pub pid_file: String,

    /// Log file path (for daemon mode)
    #[arg(long)]
    pub log_file: Option<PathBuf>,

    /// Bind address
    #[arg(long)]
    pub bind: Option<String>,

    /// Port number
    #[arg(long)]
    pub port: Option<u16>,

    /// Opt in to Desktop IPC at an explicit local endpoint
    ///
    /// Unix requires a fresh absolute socket path in a caller-owned 0700 directory.
    #[arg(long, value_name = "ENDPOINT", group = "desktop_ipc_endpoint")]
    pub desktop_ipc: Option<PathBuf>,

    /// Let the bundled Gateway own its private Desktop IPC endpoint.
    #[arg(
        long,
        hide = true,
        requires = "desktop_shutdown_stdin",
        group = "desktop_ipc_endpoint",
        conflicts_with = "desktop_ipc"
    )]
    pub desktop_ipc_auto: bool,

    /// Serve only Desktop IPC. Requires an automatic or explicit IPC endpoint.
    #[arg(long, requires = "desktop_ipc_endpoint")]
    pub desktop_ipc_only: bool,

    /// Use the native Local network default with the bundled private endpoint.
    #[arg(
        long,
        hide = true,
        requires = "desktop_ipc_auto",
        conflicts_with = "desktop_ipc_only"
    )]
    pub desktop_local: bool,

    /// Connect the owned native launcher's one-shot enrollment transport.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[arg(
        long,
        hide = true,
        requires = "desktop_shutdown_stdin",
        conflicts_with = "desktop_ipc",
        value_name = "ENDPOINT"
    )]
    pub desktop_enrollment: Option<PathBuf>,

    /// Force start even if port appears to be in use
    #[arg(long)]
    pub force: bool,

    /// Log level (error, warn, info, debug, trace)
    #[arg(long, default_value = "info")]
    pub log_level: String,

    /// Maximum number of concurrent connections
    #[arg(long)]
    pub max_connections: Option<usize>,
}

#[cfg(unix)]
#[derive(Subcommand, Debug)]
pub enum RecoveryAction {
    /// List authorized sessions without message content.
    List(RecoveryFilter),
    /// Show verified positions, gaps and isolated ranges.
    Inspect(RecoveryFilter),
    /// Write verified, redacted public evidence to stdout as JSON.
    Export(RecoveryFilter),
}

#[cfg(unix)]
#[derive(clap::Args, Debug)]
pub struct RecoveryFilter {
    /// Absolute path to the protected replica root.
    #[arg(long)]
    pub root: PathBuf,
    /// Match the full session key exactly.
    #[arg(long)]
    pub id: Option<String>,
    #[arg(long)]
    pub workspace: Option<String>,
    /// Search verified message text, ignoring case.
    #[arg(long)]
    pub keyword: Option<String>,
}

/// Gateway subcommands
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Read local continuity evidence offline without starting the Gateway.
    #[cfg(unix)]
    Recovery {
        #[command(subcommand)]
        action: RecoveryAction,
    },
    /// Verify one local key use (macOS) or disposable data installation (Debian).
    #[cfg(all(
        any(target_os = "macos", target_os = "linux"),
        feature = "local-shell-auth"
    ))]
    LocalShellAuth {
        /// Request OS consent from the current graphical operator.
        #[arg(long)]
        authorize_once: bool,
    },
    /// Start the gateway (default)
    Start,
    /// Stop a running daemon
    Stop,
    /// Check gateway status
    Status {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Self-diagnose runtime health and optionally apply mechanical repairs.
    ///
    /// Runs the cold-process check registry (`DiagnosticEngine::default_registry`;
    /// each finding names its check id, which `--only` / `--skip` take).
    /// Read-only by default; `--fix` applies the mechanical repair each
    /// repairable finding names and re-verifies it — the finding is the list
    /// of what can be repaired, not this text.
    Doctor {
        /// Apply mechanical repairs for repairable findings.
        #[arg(long)]
        fix: bool,
        /// Emit a machine-readable JSON envelope instead of human output.
        #[arg(long)]
        json: bool,
        /// Run only these check ids (comma-separated, e.g. core/data-dir,core/vault).
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Skip these check ids (comma-separated). Ignored when --only is given.
        #[arg(long, value_delimiter = ',')]
        skip: Vec<String>,
        /// Read the status of one private tool operation using the local sessions database.
        #[arg(long, conflicts_with_all = ["fix", "only", "skip"])]
        tool_operation: Option<String>,
    },
    /// Inspect the assembled system-prompt size, broken down per layer.
    ///
    /// Offline diagnostic (no network, no daemon). Assembles the prompt the way
    /// the main loop does — `ResolvedContext` for the chosen paradigm, resolved
    /// provider-behavior name, iteration cap — so the report matches what the
    /// model actually receives. Per-session content (identity files, curated
    /// memory, skills, MCP instructions, tool schemas) is still excluded: this
    /// measures the fixed scaffold, which is the budget-tuning target. Silent
    /// layers are listed by name so "why isn't my layer here?" is answerable.
    /// hermes `prompt-size` analogue.
    PromptSize {
        /// Assembly path: basic (sub-agent inline) | cached (main loop).
        #[arg(long, default_value = "cached")]
        path: String,
        /// Prompt mode: full | compact | minimal.
        #[arg(long, default_value = "full")]
        mode: String,
        /// Interaction paradigm driving the `ResolvedContext`:
        /// background | cli | messaging | webrich | embedded.
        #[arg(long, default_value = "background")]
        paradigm: String,
        /// Assemble with a bare `PromptConfig` and no `ResolvedContext` — the
        /// pre-2026-07-26 reporting shape. Useful only for comparing against
        /// old numbers; it under-reports the live prompt.
        #[arg(long)]
        bare: bool,
        /// Emit a machine-readable JSON envelope instead of human output.
        #[arg(long)]
        json: bool,
    },
    /// Re-trigger the interrupted run in a session.
    ///
    /// The boot scan resumes interrupted runs once, when the daemon starts. A
    /// run interrupted while the daemon kept running — or one the boot scan
    /// skipped after a transient store error — has no second trigger; this is
    /// it. Requires a running server (resuming means re-entering the harness,
    /// which only the server can do), and works even when
    /// `[resume] enabled = false`: that switch governs the automatic scan, not
    /// an explicit request.
    Resume {
        /// Session key to resume, e.g. `gui:chat` or `telegram:12345`.
        session_key: String,
        /// Emit a machine-readable JSON envelope instead of human output.
        #[arg(long)]
        json: bool,
    },
    /// Manage plugins
    Plugins {
        #[command(subcommand)]
        action: PluginsAction,
    },
    /// Gateway RPC tools
    Gateway {
        #[command(subcommand)]
        action: GatewayAction,
    },
    /// Manage start-on-boot for the standalone server (launchd / systemd / Task Scheduler)
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Manage shell-hook consent (review/approve plugin shell hooks)
    Hooks {
        #[command(subcommand)]
        action: HooksAction,
    },
    /// Manage encrypted secrets
    Secret {
        #[command(subcommand)]
        action: SecretAction,
    },
    /// Read and verify the per-agent signed operation ledger (read-only;
    /// key lifecycle is the `agent_identity` tool)
    Identity {
        #[command(subcommand)]
        action: IdentityAction,
    },
    /// Plugin management (CC-compatible)
    Plugin {
        #[command(subcommand)]
        action: PluginAction,
    },
    /// Bootstrap runtime dependencies (fnm, node, uv, playwright-cli, chromium, venv)
    BootstrapRuntime(BootstrapRuntimeArgs),
    /// Mint a one-time pairing ticket + LAN URL for a remote Panel (headless
    /// equivalent of Settings → Security → "Pair new device"). Prefer this over
    /// `bootstrap-token`: the ticket expires, is single-use, and is exchanged
    /// for a per-device token you can revoke on its own.
    Pair {
        /// Ticket lifetime in seconds (default 300, clamped to 60..=86400).
        #[arg(long, value_name = "SECONDS", conflicts_with_all = ["list", "revoke"])]
        ttl: Option<u64>,
        /// Bind the ticket to a principal from `al users list` (`u-…`).
        ///
        /// Omit it to pair your own device: an unbound ticket resolves to the
        /// owner. Pass it to invite someone else — that is what makes the
        /// redeeming device a distinct subject for every isolation predicate.
        #[arg(long = "user", value_name = "USER_ID", conflicts_with_all = ["list", "revoke"])]
        user: Option<String>,
        /// List the outstanding pairing tickets instead of minting one.
        ///
        /// Prints each ticket's non-secret id, expiry and binding — never the
        /// ticket code, which is the credential itself.
        #[arg(long, conflicts_with = "revoke")]
        list: bool,
        /// Burn one outstanding ticket by the id `--list` prints.
        ///
        /// An outstanding ticket is a live device credential: `token rotate`
        /// only reaches devices that already paired, and deactivating a user
        /// cannot touch an UNBOUND ticket because it belongs to nobody.
        #[arg(long = "revoke", value_name = "TICKET_ID")]
        revoke: Option<String>,
    },
    /// Print the shared Gateway token — the recovery / manual-entry credential.
    ///
    /// It never expires, it is also the secret vault's master key, and any
    /// device you paste it into keeps it. Never put it in a URL or QR code; use
    /// `aleph-server pair` to authorize a device.
    BootstrapToken,
    /// Check for a newer Aleph release and update the standalone server.
    ///
    /// Queries GitHub for the latest published release and compares it with
    /// the running version. Without `--check`, re-runs the official installer
    /// (install.sh / install.ps1) to download and install the correct binary
    /// for this platform. The desktop app self-updates separately (Tauri).
    Update {
        /// Only report whether an update is available; do not install.
        #[arg(long)]
        check: bool,
    },
    /// Local-only adapter management invoked by `aleph sandbox`.
    #[command(hide = true)]
    SandboxAdmin {
        request: crate::commands::sandbox_admin::Request,
    },

    /// Smoke-test the active sandbox profile by running a command under it.
    /// Useful for diagnosing why a tool call failed under sandbox.
    ///
    /// Example: `aleph-server sandbox-debug --network none -- ls /tmp`
    SandboxDebug {
        /// Network policy: `none`, `all`, or omit for the default.
        #[arg(long, value_name = "POLICY")]
        network: Option<String>,
        /// Extra paths to grant write access to (repeatable).
        #[arg(long = "fs-write", value_name = "PATH")]
        fs_write: Vec<PathBuf>,
        /// Extra paths to grant read access to (repeatable).
        #[arg(long = "fs-read", value_name = "PATH")]
        fs_read: Vec<PathBuf>,
        /// Print active sandbox summary and exit (no command run).
        #[arg(long)]
        show_summary: bool,
        /// On macOS, stream sandbox denials from `log stream` for the
        /// duration of the command. Ignored on Linux/Windows.
        #[arg(long)]
        log_denials: bool,
        /// Command and arguments to execute under the sandbox. Use `--`
        /// to separate from sandbox-debug flags.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Run as a cluster node: dial out to a center, serve reverse-RPC tool.call,
    /// run bash in a LOCAL sandbox. Pure execution arm (no DB/LLM).
    Node {
        /// Center WebSocket base URL, e.g. <ws://127.0.0.1:18790>
        #[arg(long, value_name = "URL", required_unless_present = "reset_identity")]
        center: Option<String>,
        /// Human-readable node name shown in `environments.list`.
        #[arg(long, value_name = "NAME", default_value = "aleph-node")]
        name: String,
        /// Operator label for tag-based fan-out (repeatable), e.g.
        /// `--tag gpu --tag region=us`. Stored verbatim; shown in
        /// `environments.list` and used by `node_invoke_many`.
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
        /// Forget the persisted node identity and exit. The identity file
        /// (`~/.aleph/node/<name>.json`) IS the node's credential: once the
        /// center has revoked it, that credential is refused forever. This
        /// command is the executable form of "delete the identity file" — the
        /// next `aleph-server node --center <URL>` connects as a first boot
        /// and is re-enrolled. `--center` is not needed for it.
        #[arg(long)]
        reset_identity: bool,
    },
}

/// Plugins subcommands
#[derive(Subcommand, Debug)]
pub enum PluginsAction {
    /// List installed plugins
    List,
    /// Install a plugin from Git URL
    Install {
        /// Git URL of the plugin repository
        url: String,
    },
    /// Uninstall a plugin
    Uninstall {
        /// Plugin name
        name: String,
    },
    /// Enable a plugin
    Enable {
        /// Plugin name
        name: String,
    },
    /// Disable a plugin
    Disable {
        /// Plugin name
        name: String,
    },
}

/// Gateway subcommands
#[derive(Subcommand, Debug)]
pub enum GatewayAction {
    /// Call an RPC method on the Gateway
    Call {
        /// RPC method name (e.g., "health", "config.get")
        method: String,

        /// JSON parameters
        #[arg(long, short = 'p')]
        params: Option<String>,

        /// Gateway WebSocket URL
        #[arg(long, default_value = "ws://127.0.0.1:18790/ws")]
        url: String,

        /// Timeout in milliseconds
        #[arg(long, default_value = "30000")]
        timeout: u64,
    },
}

/// Service (start-on-boot) subcommands
#[derive(Subcommand, Debug)]
pub enum ServiceAction {
    /// Write the platform service descriptor, enable it, and start now
    Install,
    /// Stop and remove the service descriptor
    Uninstall,
    /// Arm the service to start on boot/login (no descriptor changes)
    Enable,
    /// Stop the service from starting on boot/login
    Disable,
    /// Report installed / enabled / running state
    Status,
}

/// Shell-hook consent subcommands.
///
/// Shell-command hooks shipped by plugins execute arbitrary code. The server
/// gates them behind the consent allowlist; these subcommands review and
/// manage that allowlist.
#[derive(Subcommand, Debug)]
pub enum HooksAction {
    /// List shell-command hooks and their consent status
    List,
    /// Run a hook's command to verify it, then optionally approve it
    Test {
        /// Hook fingerprint (a unique prefix is accepted)
        fingerprint: String,
    },
    /// Revoke consent for a hook (use `all` to revoke every approval)
    Revoke {
        /// Hook fingerprint (a unique prefix is accepted), or `all`
        fingerprint: String,
    },
    /// Diagnose the shell-hook consent registry
    Doctor,
}

/// Secret subcommands
#[derive(Subcommand, Debug)]
pub enum SecretAction {
    /// Initialize secret vault (uses token as master key)
    Init,
    /// Set a secret value (prompts when --value is omitted)
    Set {
        /// Secret name
        name: String,

        /// Secret value (avoid shell history by omitting and using prompt)
        #[arg(long)]
        value: Option<String>,
    },
    /// List stored secret names (never values)
    List,
    /// Delete a secret
    Delete {
        /// Secret name
        name: String,
    },
    /// Verify a secret exists
    Verify {
        /// Secret name
        name: String,
    },
    /// List configured secret providers and their status
    Providers,
}

/// Agent-identity subcommands.
///
/// Read-only by design: minting / rotating / revoking a key mutates state the
/// running daemon caches, so those live in the `agent_identity` tool. Reading
/// is what has to work when the daemon is stopped — or not trusted.
#[derive(Subcommand, Debug)]
pub enum IdentityAction {
    /// List agent identities: key fingerprint, chain length, revocation state
    List,
    /// Print recent ledger records, newest first
    Ledger {
        /// Only this agent (default: every agent)
        #[arg(long)]
        agent: Option<String>,
        /// Max records to print
        #[arg(long, default_value_t = 40)]
        limit: i64,
    },
    /// Recompute a chain and check every signature. Exits non-zero on a fault.
    ///
    /// With `--input` this needs no database, no vault and no Aleph
    /// installation at all — it checks an exported document on its own terms,
    /// which is the only form of the check an auditor who does not trust the
    /// host can run.
    Verify {
        /// Only this agent (default: verify every agent). Ignored with --input.
        #[arg(long)]
        agent: Option<String>,
        /// Verify an exported chain file instead of the local database.
        #[arg(long, value_name = "FILE")]
        input: Option<String>,
        /// Root fingerprint taken off-box, for use with --input. Repeatable.
        /// Without one, a clean verdict proves internal consistency only —
        /// whoever produced the document also chose the keys inside it.
        #[arg(long, value_name = "FINGERPRINT")]
        pin: Vec<String>,
        /// The head of the PREVIOUS export of this chain, as `<seq>:<hash>`
        /// (the `expect_head` value that export reported). The document must
        /// extend it. This is the only check that can catch a truncated tail:
        /// the anchor travels inside the file, so whoever produced the file
        /// edits it as freely as the rows.
        #[arg(long, value_name = "SEQ:HASH")]
        expect_head: Option<String>,
    },
    /// Write one agent's whole chain, its public keys and its anchor to a
    /// self-contained JSON document. Contains no private key and no tool
    /// arguments. Signed by the agent's active key when it has one.
    Export {
        /// Agent to export
        #[arg(long)]
        agent: String,
        /// Write here instead of stdout
        #[arg(long, value_name = "FILE")]
        out: Option<String>,
    },
    /// Check a file against its `.aleph-sig.json` signature envelope. Exits
    /// non-zero unless the verdict is `valid`.
    ///
    /// Read-only, and it needs only the public keys in security.db — never
    /// the vault: a revoked or retired key still verifies, a deleted one
    /// reports `unknown_signer`.
    VerifyArtifact {
        /// The artifact to check
        path: String,
        /// Read the envelope from here instead of `<path>.aleph-sig.json`
        #[arg(long, value_name = "FILE")]
        sig: Option<String>,
        /// Assert who must have signed
        #[arg(long)]
        agent: Option<String>,
    },
}

/// Plugin subcommands (unified, CC-compatible)
#[derive(Subcommand, Debug)]
pub enum PluginAction {
    /// List installed plugins
    List,
    /// Install a plugin from marketplace or URL
    Install {
        /// Plugin name or source URL
        source: String,
        /// Installation scope (user, project, local)
        #[arg(long, default_value = "user")]
        scope: String,
    },
    /// Update an installed plugin to the latest marketplace version
    Update {
        /// Plugin name (update all installed plugins if omitted)
        name: Option<String>,
        /// Re-install even if the version is unchanged
        #[arg(long)]
        force: bool,
        /// Installation scope (user, project, local)
        #[arg(long, default_value = "user")]
        scope: String,
    },
    /// Uninstall a plugin
    Uninstall {
        /// Plugin name
        name: String,
    },
    /// Enable a plugin
    Enable {
        /// Plugin name
        name: String,
    },
    /// Disable a plugin
    Disable {
        /// Plugin name
        name: String,
    },
    /// Marketplace management
    Marketplace {
        #[command(subcommand)]
        action: MarketplaceAction,
    },
}

/// `bootstrap-runtime` subcommand flags.
#[derive(clap::Args, Debug, Clone, Default)]
pub struct BootstrapRuntimeArgs {
    /// Install only the given capability (repeatable). Default set: uv, playwright-cli.
    #[arg(long)]
    pub only: Vec<String>,

    /// Skip the given capability (repeatable).
    #[arg(long)]
    pub skip: Vec<String>,

    /// Reinstall even if the ledger says Ready.
    #[arg(long)]
    pub force: bool,

    /// Exit 0 regardless of failures (install.sh / install.ps1 use this).
    #[arg(long)]
    pub best_effort: bool,

    /// Emit NDJSON progress events to stderr instead of pretty output.
    #[arg(long)]
    pub json: bool,

    /// Suppress per-step output; only errors.
    #[arg(long)]
    pub quiet: bool,
}

/// Marketplace subcommands
#[derive(Subcommand, Debug)]
pub enum MarketplaceAction {
    /// Add a marketplace source (GitHub owner/repo or local path)
    Add {
        /// Source: "owner/repo" for GitHub, path for local
        source: String,
    },
    /// List registered marketplaces
    List,
    /// Update marketplace cache
    Update {
        /// Marketplace name (update all if omitted)
        name: Option<String>,
    },
    /// Remove a marketplace
    Remove {
        /// Marketplace name
        name: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    /// Parse a synthetic argv or panic with the clap diagnostic. Every CLI
    /// parsing test wants the same shape — `try_parse_from(...).unwrap()` —
    /// and the small wrapper keeps the call sites focused on what they
    /// actually assert (the command / action shape), not on clap plumbing.
    fn parse(args: &[&str]) -> Args {
        Args::try_parse_from(args).expect("parses")
    }

    #[test]
    fn sandbox_local_management_keeps_debug_compatible() {
        parse(&["aleph-server", "sandbox-debug", "--show-summary"]);
        parse(&[
            "aleph-server",
            "sandbox-debug",
            "--network",
            "none",
            "--",
            "echo",
            "ok",
        ]);
        parse(&["aleph-server", "sandbox-admin", r#"{"action":"status"}"#]);
        assert!(Args::try_parse_from(["aleph-server", "sandbox-admin"]).is_err());
    }

    #[test]
    fn sandbox_local_management_rejects_forged_authority_and_missing_proofs() {
        for request in [
            r#"{"action":"status","root":"/tmp"}"#,
            r#"{"action":"register","manifest":"m","operator":true}"#,
            r#"{"action":"select","id":"demo","workspace":"/w","revision":1}"#,
            r#"{"action":"reset","workspace":"/w"}"#,
            r#"{"action":"ack-cleanup","id":"demo","revision":-1}"#,
            r#"{"action":"disable","id":"demo"}"#,
        ] {
            assert!(Args::try_parse_from(["aleph-server", "sandbox-admin", request]).is_err());
        }
    }

    #[test]
    fn embedded_content_policy_is_explicitly_opt_in() {
        for (argv, expected) in [
            (&["aleph-server", "start"][..], false),
            (&["aleph-server", "--daemon", "start"][..], false),
            (
                &["aleph-server", "--bundled-content-only", "start"][..],
                true,
            ),
            (
                &[
                    "aleph-server",
                    "--daemon",
                    "--bundled-content-only",
                    "start",
                ][..],
                true,
            ),
        ] {
            assert_eq!(parse(argv).bundled_content_only, expected);
        }
    }

    #[test]
    fn desktop_ipc_is_explicitly_opt_in() {
        let normal = parse(&["aleph-server", "start"]);
        assert!(normal.desktop_ipc.is_none());
        assert!(!normal.desktop_ipc_auto);
        let args = parse(&[
            "aleph-server",
            "--desktop-ipc",
            "/tmp/gateway.sock",
            "start",
        ]);
        assert_eq!(args.desktop_ipc, Some(PathBuf::from("/tmp/gateway.sock")));
        assert!(!args.desktop_ipc_auto);
    }

    #[test]
    fn desktop_only_requires_exactly_one_ipc_endpoint() {
        assert!(Args::try_parse_from(["aleph-server", "--desktop-ipc-only", "start"]).is_err());
        assert!(
            parse(&[
                "aleph-server",
                "--desktop-ipc-only",
                "--desktop-ipc",
                "/tmp/aleph.sock",
                "start",
            ])
            .desktop_ipc_only
        );
        assert!(
            parse(&[
                "aleph-server",
                "--desktop-shutdown-stdin",
                "--desktop-ipc-auto",
                "--desktop-ipc-only",
                "start",
            ])
            .desktop_ipc_only
        );
    }

    #[test]
    fn managed_ipc_requires_bundled_shutdown_and_no_explicit_socket() {
        assert!(
            parse(&[
                "aleph-server",
                "--desktop-shutdown-stdin",
                "--desktop-ipc-auto",
                "start",
            ])
            .desktop_ipc_auto
        );
        for flags in [
            &["--desktop-ipc-auto"][..],
            &[
                "--desktop-shutdown-stdin",
                "--desktop-ipc-auto",
                "--desktop-ipc",
                "/tmp/gw.sock",
            ],
        ] {
            let argv = std::iter::once("aleph-server")
                .chain(flags.iter().copied())
                .chain(std::iter::once("start"));
            assert!(Args::try_parse_from(argv).is_err());
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn private_enrollment_is_independent_of_listener_mode() {
        let endpoint = "/private/tmp/aleph-shell-fixture/core.sock";
        for flags in [
            &[][..],
            &[
                "--desktop-shutdown-stdin",
                "--desktop-ipc",
                endpoint,
                "--desktop-ipc-only",
            ][..],
        ] {
            let argv = std::iter::once("aleph-server")
                .chain(flags.iter().copied())
                .chain(["--desktop-enrollment", endpoint, "start"]);
            assert!(Args::try_parse_from(argv).is_err());
        }
        for mode in [
            &[][..],
            &["--desktop-ipc-auto", "--desktop-ipc-only"],
            &["--desktop-ipc-auto", "--desktop-local"],
        ] {
            let mut argv = vec!["aleph-server", "--desktop-shutdown-stdin"];
            argv.extend_from_slice(mode);
            argv.extend(["--desktop-enrollment", endpoint, "start"]);
            let bundled = parse(&argv);
            assert_eq!(bundled.desktop_enrollment, Some(PathBuf::from(endpoint)));
            assert_eq!(bundled.desktop_ipc_auto, !mode.is_empty());
            assert_eq!(bundled.desktop_local, mode.contains(&"--desktop-local"));
            assert_eq!(
                bundled.desktop_ipc_only,
                mode.contains(&"--desktop-ipc-only")
            );
        }
        assert!(parse(&["aleph-server", "start"])
            .desktop_enrollment
            .is_none());
    }

    #[test]
    fn test_cli_parses_plugins_list() {
        let args = parse(&["aleph", "plugins", "list"]);
        match args.command {
            Some(Command::Plugins { action }) => {
                assert!(matches!(action, PluginsAction::List));
            }
            _ => panic!("Expected Plugins command with List action"),
        }
    }

    #[test]
    fn test_cli_parses_plugins_install() {
        let args = parse(&[
            "aleph",
            "plugins",
            "install",
            "https://github.com/example/plugin.git",
        ]);
        match args.command {
            Some(Command::Plugins { action }) => {
                if let PluginsAction::Install { url } = action {
                    assert_eq!(url, "https://github.com/example/plugin.git");
                } else {
                    panic!("Expected PluginsAction::Install");
                }
            }
            _ => panic!("Expected Plugins command with Install action"),
        }
    }

    #[test]
    fn test_cli_parses_plugins_uninstall() {
        let args = parse(&["aleph", "plugins", "uninstall", "my-plugin"]);
        match args.command {
            Some(Command::Plugins { action }) => {
                if let PluginsAction::Uninstall { name } = action {
                    assert_eq!(name, "my-plugin");
                } else {
                    panic!("Expected PluginsAction::Uninstall");
                }
            }
            _ => panic!("Expected Plugins command with Uninstall action"),
        }
    }

    #[test]
    fn test_cli_parses_plugins_enable() {
        let args = parse(&["aleph", "plugins", "enable", "my-plugin"]);
        match args.command {
            Some(Command::Plugins { action }) => {
                if let PluginsAction::Enable { name } = action {
                    assert_eq!(name, "my-plugin");
                } else {
                    panic!("Expected PluginsAction::Enable");
                }
            }
            _ => panic!("Expected Plugins command with Enable action"),
        }
    }

    #[test]
    fn test_cli_parses_plugins_disable() {
        let args = parse(&["aleph", "plugins", "disable", "my-plugin"]);
        match args.command {
            Some(Command::Plugins { action }) => {
                if let PluginsAction::Disable { name } = action {
                    assert_eq!(name, "my-plugin");
                } else {
                    panic!("Expected PluginsAction::Disable");
                }
            }
            _ => panic!("Expected Plugins command with Disable action"),
        }
    }

    #[test]
    fn test_cli_parses_hooks_list() {
        let args = parse(&["aleph", "hooks", "list"]);
        match args.command {
            Some(Command::Hooks { action }) => assert!(matches!(action, HooksAction::List)),
            _ => panic!("Expected Hooks command with List action"),
        }
    }

    #[test]
    fn test_cli_parses_hooks_test() {
        let args = parse(&["aleph", "hooks", "test", "a1b2c3d4"]);
        match args.command {
            Some(Command::Hooks { action }) => {
                if let HooksAction::Test { fingerprint } = action {
                    assert_eq!(fingerprint, "a1b2c3d4");
                } else {
                    panic!("Expected HooksAction::Test");
                }
            }
            _ => panic!("Expected Hooks command with Test action"),
        }
    }

    #[test]
    fn test_cli_parses_hooks_revoke_all() {
        let args = parse(&["aleph", "hooks", "revoke", "all"]);
        match args.command {
            Some(Command::Hooks { action }) => {
                if let HooksAction::Revoke { fingerprint } = action {
                    assert_eq!(fingerprint, "all");
                } else {
                    panic!("Expected HooksAction::Revoke");
                }
            }
            _ => panic!("Expected Hooks command with Revoke action"),
        }
    }

    #[test]
    fn test_cli_parses_hooks_doctor() {
        let args = parse(&["aleph", "hooks", "doctor"]);
        match args.command {
            Some(Command::Hooks { action }) => assert!(matches!(action, HooksAction::Doctor)),
            _ => panic!("Expected Hooks command with Doctor action"),
        }
    }

    #[test]
    fn test_cli_parses_secret_set() {
        let args = parse(&[
            "aleph",
            "secret",
            "set",
            "openai.main",
            "--value",
            "sk-ant-test",
        ]);
        match args.command {
            Some(Command::Secret { action }) => {
                if let SecretAction::Set { name, value } = action {
                    assert_eq!(name, "openai.main");
                    assert_eq!(value.as_deref(), Some("sk-ant-test"));
                } else {
                    panic!("Expected SecretAction::Set");
                }
            }
            _ => panic!("Expected Secret command with Set action"),
        }
    }

    #[test]
    fn test_cli_parses_secret_verify() {
        let args = parse(&["aleph", "secret", "verify", "wallet.main"]);
        match args.command {
            Some(Command::Secret { action }) => {
                if let SecretAction::Verify { name } = action {
                    assert_eq!(name, "wallet.main");
                } else {
                    panic!("Expected SecretAction::Verify");
                }
            }
            _ => panic!("Expected Secret command with Verify action"),
        }
    }

    #[test]
    fn test_cli_parses_node_subcommand() {
        let args = parse(&[
            "aleph-server",
            "node",
            "--center",
            "ws://127.0.0.1:18790",
            "--name",
            "edge-1",
        ]);
        match args.command {
            Some(Command::Node { center, name, .. }) => {
                assert_eq!(center.as_deref(), Some("ws://127.0.0.1:18790"));
                assert_eq!(name, "edge-1");
            }
            _ => panic!("Expected Node command"),
        }
    }

    #[test]
    fn test_cli_node_name_defaults() {
        let args = parse(&["aleph-server", "node", "--center", "ws://127.0.0.1:18790"]);
        match args.command {
            Some(Command::Node { name, .. }) => assert_eq!(name, "aleph-node"),
            _ => panic!("Expected Node command"),
        }
    }

    #[test]
    fn node_command_collects_repeated_tags() {
        let cli = parse(&[
            "aleph-server",
            "node",
            "--center",
            "ws://127.0.0.1:18790",
            "--name",
            "gpu-1",
            "--tag",
            "gpu",
            "--tag",
            "region=us",
        ]);
        match cli.command {
            Some(Command::Node { tags, .. }) => {
                assert_eq!(tags, vec!["gpu".to_string(), "region=us".to_string()]);
            }
            _ => panic!("Expected Node command"),
        }
    }

    #[test]
    fn node_command_defaults_to_no_tags() {
        let cli = parse(&["aleph-server", "node", "--center", "ws://c"]);
        match cli.command {
            Some(Command::Node { tags, .. }) => assert!(tags.is_empty()),
            _ => panic!("Expected Node command"),
        }
    }

    #[test]
    fn test_cli_parses_update_check_flag() {
        let args = parse(&["aleph-server", "update", "--check"]);
        match args.command {
            Some(Command::Update { check }) => assert!(check),
            _ => panic!("Expected Update command"),
        }
    }

    #[test]
    fn test_cli_update_defaults_to_install() {
        let args = parse(&["aleph-server", "update"]);
        match args.command {
            Some(Command::Update { check }) => assert!(!check),
            _ => panic!("Expected Update command"),
        }
    }

    #[test]
    fn test_cli_parses_bootstrap_runtime_default() {
        let args = parse(&["aleph", "bootstrap-runtime"]);
        match args.command {
            Some(Command::BootstrapRuntime(a)) => {
                assert!(a.only.is_empty());
                assert!(a.skip.is_empty());
                assert!(!a.force);
                assert!(!a.best_effort);
                assert!(!a.json);
                assert!(!a.quiet);
            }
            _ => panic!("Expected BootstrapRuntime variant"),
        }
    }

    #[test]
    fn test_cli_parses_bootstrap_runtime_all_flags() {
        let args = parse(&[
            "aleph",
            "bootstrap-runtime",
            "--only",
            "uv",
            "--only",
            "playwright-cli",
            "--skip",
            "cargo",
            "--force",
            "--best-effort",
            "--json",
            "--quiet",
        ]);
        match args.command {
            Some(Command::BootstrapRuntime(a)) => {
                assert_eq!(a.only, vec!["uv", "playwright-cli"]);
                assert_eq!(a.skip, vec!["cargo"]);
                assert!(a.force);
                assert!(a.best_effort);
                assert!(a.json);
                assert!(a.quiet);
            }
            _ => panic!("Expected BootstrapRuntime variant"),
        }
    }

    /// The identity reset is a LOCAL action on the node machine: it needs no
    /// center, so `--center` must not be required when `--reset-identity` is
    /// given. The flag is the executable form of "delete the identity file",
    /// which is the only recovery from a revoked credential.
    #[test]
    fn test_cli_parses_node_reset_identity_without_a_center() {
        let args = parse(&["aleph", "node", "--reset-identity", "--name", "worker-1"]);
        match args.command {
            Some(Command::Node {
                center,
                name,
                reset_identity,
                ..
            }) => {
                assert!(reset_identity);
                assert_eq!(name, "worker-1");
                assert!(center.is_none(), "no center is needed for a reset");
            }
            _ => panic!("Expected Node variant"),
        }
    }

    /// Without the reset, the center is still mandatory — the reset flag must
    /// not have relaxed the normal connect path.
    #[test]
    fn test_cli_node_requires_a_center_without_the_reset_flag() {
        assert!(
            Args::try_parse_from(["aleph", "node", "--name", "worker-1"]).is_err(),
            "node must still demand --center"
        );
    }
}
