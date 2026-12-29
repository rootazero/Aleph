//! Bash execution tool - a convenience wrapper around `CodeExecTool`
//!
//! This tool provides a simplified interface for executing bash commands,
//! automatically routing to `CodeExecTool` with language=shell.
//!
//! This exists to maintain compatibility with AI prompts and skills that
//! reference "bash" as a tool name instead of "`code_exec`".
//!
//! Phase 3 Task 8: like `CodeExecTool`, this wrapper now carries the shared
//! `Arc<dyn Sandbox>` transitively — all subprocess execution routes through
//! `WorkspaceSandbox::execute`.

use crate::sync_primitives::Arc;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::code_exec::{
    clamp_foreground_timeout, merge_advisory, AutomationShell, CodeExecArgs, CodeExecOutput,
    CodeExecTool, Language,
};
use super::partial_output::{self, PartialView};
use super::process_completion;
use super::process_journal::{self, JobPhase, RecoveredJob, Tombstone, Verdict};
use super::process_registry::{
    encode_session_label, process_registry, KillOutcome, LiveProcessState, PollOutcome,
    ReadOutcome, RegisterOutcome, WaitOutcome,
};
use crate::error::Result;
use crate::sandbox::context::{LIVE_TAIL, SESSION_ID};
use crate::sandbox::live_tail::{LiveSnapshot, LiveTail};
use crate::sandbox::{current_session, Sandbox};
use crate::tools::AlephTool;

/// Default wall-clock timeout (seconds) applied to a **background** job when
/// the caller does not pass an explicit `timeout`.
///
/// Foreground calls default to 60s (`DEFAULT_CODE_EXEC_TIMEOUT`) and are capped
/// at the 180s tool budget. Background calls escape that budget wrapper (they
/// return a `process_id` immediately), so inheriting the 60s foreground default
/// would SIGKILL a backgrounded `cargo build` / `pip install` long before it
/// finishes — defeating the entire point of background mode. Give unspecified
/// background jobs a generous one-hour ceiling instead; an explicit `timeout`
/// still wins, and the job stays killable via `process_action: "kill"`.
const BACKGROUND_DEFAULT_TIMEOUT_SECS: u64 = 3600;

/// Default wait window (seconds) for `process_action: "wait"` when the caller
/// passes no `timeout`. A `wait` blocks the *foreground* tool call, so it lives
/// under the same 180s tool budget — we keep the default modest and cap it
/// below the ceiling so the wait returns a clean `running`/`done` verdict
/// rather than being SIGKILLed by the budget wrapper mid-wait.
const WAIT_DEFAULT_TIMEOUT_SECS: u64 = 60;

/// Hard ceiling for a `wait` window. Stays under the 180s foreground tool
/// budget so an over-eager `timeout` can't push the blocking wait past the
/// point where the budget wrapper kills the whole call.
///
/// `pub(crate)` for `builtin_tools::terminal`, whose `wait` action answers to
/// the same budget: its own ceiling is asserted to stay under this one rather
/// than restating "180 s minus some slack" a second time (判据 §1).
pub(crate) const WAIT_MAX_TIMEOUT_SECS: u64 = 170;

/// Arguments for bash execution tool
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct BashExecArgs {
    /// Command to run. Omit when managing a job.
    #[serde(default)]
    pub cmd: String,
    /// Working directory. Defaults to the session workspace.
    #[serde(default)]
    pub working_dir: Option<String>,
    // The wire name is `timeout` — the spelling the description teaches —
    // because schemars is blind to serde aliases, so a schema naming
    // `timeout_seconds` would contradict the prose the model reads. Serde
    // keeps accepting the canonical `timeout_seconds` spelling too, so saved
    // calls written against either name still parse.
    //
    // A plain comment, not a doc comment: schemars renders doc comments into
    // the parameter schema's `description`, and that text ships to the model
    // on every request. This rationale is for the maintainer of this file,
    // not for the model — the model needs the field NAME, which the rename
    // below provides, and nothing about serde aliases.
    /// Timeout in seconds. Defaults to 60 in the foreground.
    #[serde(default, alias = "timeout")]
    #[schemars(rename = "timeout")]
    pub timeout_seconds: Option<u64>,
    /// Request approval to use the network.
    #[serde(default)]
    pub allow_network: bool,
    /// Legacy compatibility field.
    #[serde(default)]
    pub allow_subprocess: bool,
    /// Additional paths to request write access to.
    #[serde(default)]
    pub extra_writable_paths: Vec<PathBuf>,
    /// Start a background job and return its process ID.
    #[serde(default)]
    pub background: bool,
    /// Wake the conversation on job exit or configured inactivity.
    #[serde(default)]
    pub monitor: Option<BashWakeupMonitor>,
    /// Launch or incremental read observation window (ms), independent of timeout.
    #[serde(default)]
    #[schemars(range(min = 1, max = 10000))]
    pub yield_ms: Option<u64>,
    /// `poll`, `wait`, `read`, `kill`, or `list` a session's jobs.
    #[serde(default)]
    pub process_action: Option<String>,
    /// Job ID. Required for every process action except `list`.
    #[serde(default)]
    pub process_id: Option<u64>,
    /// Continuation cursor from `read`. Omit to start from zero.
    #[serde(default)]
    pub cursor: Option<String>,
    /// Reason shown to the approver when requesting escalation.
    #[serde(default)]
    pub justification: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct BashWakeupMonitor {
    pub prompt: String,
    pub idle_ms: Option<u64>,
}

/// Bash execution tool - wraps `CodeExecTool` for bash/shell commands
#[derive(Clone)]
pub struct BashExecTool {
    inner: CodeExecTool,
}

impl BashExecTool {
    /// Create a new bash execution tool without a sandbox wired in yet.
    /// Boot wiring attaches the shared `Arc<dyn Sandbox>` via
    /// [`BashExecTool::with_sandbox`]; unconfigured instances refuse execution
    /// with a structured error (delegated to `CodeExecTool`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: CodeExecTool::new(),
        }
    }

    /// Attach a shared `Arc<dyn Sandbox>`. Delegates to the inner
    /// `CodeExecTool` — both wrappers share the same sandbox instance.
    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.inner = self.inner.with_sandbox(sandbox);
        self
    }
}

impl Default for BashExecTool {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// `bash`'s DESCRIPTION, assembled from platform-invariant prose plus the three
// slots where the two shells genuinely differ.
//
// The interpreter this tool spawns is `bash` on Unix and PowerShell 7 (`pwsh`)
// on Windows, and most of what the model needs to know does not depend on
// which: statelessness, `working_dir`, the timeout clamp, truncation,
// capability escalation, BACKGROUND MODE. Two whole `#[cfg]`-ed copies of that
// half would be one fact written twice, and the copy nobody compiles on their
// own machine is the one that rots (判据 §1). So the shared prose exists once
// and only three slots — preamble, search steer, exit-code contract — carry two
// spellings. These are macros rather than consts because `concat!` takes
// literals, and a const is not one.
//
// Both assemblies stay at or below the byte count the single string had (4_796
// compiled bytes): `definitions.rs::CATALOG_DESCRIPTION_CEILING_BYTES` is a
// flush ratchet over the whole catalogue and it has to hold on BOTH platforms,
// so a Windows-only addition that fits on this developer's machine but not in
// the ceiling would go red only for whoever builds on the other one.
// ---------------------------------------------------------------------------

/// Slot 1 (Unix): which shell, its inline-script idioms, and statelessness.
#[cfg(not(windows))]
macro_rules! bash_desc_preamble {
    () => {
        r#"Execute bash/shell commands in a per-session sandboxed workspace.

Multi-line scripts are first-class — newlines, heredocs (`cat <<'EOF' ... EOF`),
loops, and pipelines all work. If you need 10 commands in a row, write them as
ONE multi-line `cmd` instead of 10 calls; that runs in a single bash process
with shared variables and exit-on-error semantics. Scripts larger than 32 KB
are automatically piped via `bash -s` + stdin so you never hit ARG_MAX.

Sessions are stateless: each call spawns a fresh bash process. `cd`, exported
variables, `set -e`, `source`, etc. do NOT carry over to the next call. If you
need cross-call state, write the state into a file under `working_dir` and
read it back in the next script, or just put everything into one cmd.
"#
    };
}

/// Slot 1 (Windows): which shell, and what a model that assumes bash gets
/// wrong here.
///
/// It says "PowerShell", never "PowerShell 7", because this is a `const` and
/// the interpreter is a *probe* result (`utils::shell::resolve`: `pwsh` →
/// `powershell` → `cmd`). A const that named one of those would disagree with
/// the `- **Shell**:` line in the same prompt on every host that resolved a
/// different one — one fact, two spellings, and only the const can be wrong.
/// So it points at that line instead of restating it, and spends its bytes on
/// the delta that actually bites: MEASURED on `powershell` 5.1.28000.2704,
/// `Write-Output a && Write-Output b` is a parse error at char 16, and so is
/// the `? :` ternary; `pwsh` 7.6.5 accepts both.
///
/// The `2>/dev/null` line earns its bytes by being the only listed trap that
/// fails SILENTLY — PowerShell creates the file, suppresses nothing and still
/// exits 0, so nothing downstream ever goes red. The `&&` one fails loudly by
/// comparison (though on 5.1 the parse error arrives in the host ANSI code
/// page, before our UTF-8 prologue can have run, so "loudly" means mojibake).
#[cfg(windows)]
macro_rules! bash_desc_preamble {
    () => {
        r#"Execute PowerShell commands in a per-session sandboxed workspace; the
Environment block's `- **Shell**:` line names which one, and if it says `cmd`
none of this applies. NOT bash: POSIX syntax does not apply; GNU coreutils are
absent.

Works: `$( )`, backtick escapes, single-quoted paths with spaces, `@"..."@`
here-strings. `&&`, `||` and `? :` need `pwsh` (7); under `powershell` (5.1)
they are parse errors. Fails: `ls -la` (`ls` is Get-ChildItem, POSIX flags
rejected); no `grep`/`sed`/`awk`/`python3` binaries. `npm` and
`.cmd`/`.bat`/`.ps1` on PATH resolve (PATHEXT).

`2>/dev/null` FAILS SILENTLY: PowerShell makes a literal file named
`/dev/null`, suppresses nothing, and still exits 0. Write `2>$null`.

Multi-line scripts are first-class: 10 commands in a row belong in ONE `cmd`,
not 10 calls (one process, shared variables).

Sessions are stateless: each call spawns a fresh PowerShell process — `cd`,
`$env:` variables and dot-sourced files do NOT carry over. Keep it in a file,
or in one cmd.
"#
    };
}

/// Slot 2 (shared): the repeat-command advisory.
macro_rules! bash_desc_repeat_advisory {
    () => {
        r#"A command you already ran this session comes back with an `advisory` field
flagging the repeat; a re-run returns the same result, so prefer BACKGROUND
MODE's `wait`/`poll` for things that change over time.
"#
    };
}

/// Slot 3 (Unix): search and read belong in the purpose-built tools.
#[cfg(not(windows))]
macro_rules! bash_desc_search {
    () => {
        r#"SEARCH AND READ DO NOT BELONG HERE. `grep` and `find` beat `grep -r` / `rg` /
`find` / `ls -R`: they obey .gitignore, skip `.git` and binaries, cap and page
their output, and take several terms as ONE call via regex alternation
(`grep{pattern: "foo|bar|baz"}`). A shell search does none of that — one
recursive run pours every hit under node_modules/, target/ and dist/ straight
into the context window. Likewise `file_read` beats `cat`/`sed -n`/`head`,
including for a file outside the workspace whose path you already know, and
`file_edit` beats a `sed -i`. If a search genuinely has to run in the shell,
use `rg` rather than `grep` — it honours ignore files and skips binaries, so
its output is roughly an order of magnitude smaller — and bound it with a
`| head -n` or a `-m` cap.
"#
    };
}

/// Slot 3 (Windows): the same steer, spelled for a host where the `grep` and
/// `find` *binaries* do not exist — hence the parenthetical separating the
/// Aleph tools from the programs the preamble just said are absent.
#[cfg(windows)]
macro_rules! bash_desc_search {
    () => {
        r#"SEARCH AND READ DO NOT BELONG HERE. The `grep` and `find` tools (Aleph's, not
the absent binaries) obey .gitignore, skip `.git` and binaries, cap and page
output, and take several terms as ONE call via alternation
(`grep{pattern: "foo|bar|baz"}`). A shell search does none of that:
`Select-String` pours node_modules/ and target/ into context. `file_read`
beats `Get-Content`, even outside the workspace; `file_edit` beats rewriting
a file.
"#
    };
}

/// Slot 4 (shared): `working_dir`, the timeout clamp, stripping and truncation.
macro_rules! bash_desc_limits {
    () => {
        r#"`working_dir` (optional) resolves inside the session workspace; paths
outside the workspace are denied by the sandbox. If omitted the call lands
at the workspace root.

`timeout` defaults to 60s. Foreground calls are clamped to ~170s (just under
the 180s tool budget) so an over-long `timeout` returns a clean
`exit_code = 124` (the `timeout(1)` convention) with partial output
preserved in `stdout` / `stderr` — even a runaway script tells you what it
accomplished. For longer runs use BACKGROUND MODE below.

ANSI colour codes and stray binary control bytes are stripped automatically
(no need for `--color=never` or `cat`); when a stream overflows its cap we
keep both the head and the tail with a `…[N bytes elided]…` marker between
them, and the response also carries `stdout_truncated_bytes` /
`stderr_truncated_bytes` so you know exactly how much was elided.
"#
    };
}

/// Slot 5 (Unix): signal deaths, which is how a POSIX child reports dying.
#[cfg(not(windows))]
macro_rules! bash_desc_exit_codes {
    () => {
        r#"Signal deaths surface as `exit_code = 128 + N` with a `stderr` note naming the
signal — `137` (SIGKILL, usually OOM), `139` (SIGSEGV, a crash), `134`
(SIGABRT, an assertion/panic abort).
"#
    };
}

/// Slot 5 (Windows): PowerShell drops a native child's exit code unless asked,
/// so the runtime appends an epilogue that propagates it — and that epilogue's
/// own divergence from bash (the last NATIVE command wins, stickily) is a fact
/// about THIS runtime that no amount of PowerShell knowledge supplies.
///
/// The named signals are gone from the retraction on purpose: once the text has
/// said there are no POSIX signals, listing three that do not arrive is bytes
/// spent on the empty set. Unix still names them, because there they happen.
#[cfg(windows)]
macro_rules! bash_desc_exit_codes {
    () => {
        r#"Exit codes: PowerShell drops a native child's code; our epilogue propagates it.
Divergence from bash: the last NATIVE command's code wins even if a later
cmdlet succeeded — `cmd /c exit 3; Write-Output done` reports 3, bash 0. Reset
`$global:LASTEXITCODE = 0` if ignoring a failure. No POSIX signals: no
`128 + N`.
"#
    };
}

/// Slot 6 (shared): capability escalation, BACKGROUND MODE, injected env.
macro_rules! bash_desc_background {
    () => {
        r#"Capability escalations (`allow_network`, `extra_writable_paths`) trigger an
approval prompt the first time per session; subsequent same-or-narrower
requests reuse the grant. Forking is not one. When you
escalate, pass `justification` with a one-line reason WHY (e.g. "clone the
repo over https") — it is shown to the human approver so they can decide.

For protected operations, use an advertised shell_access target or initiate the
matching native_action yourself. Wait for the local operator to complete the
advertised consent flow on the trusted device. Never ask for passwords,
keys, tokens or device codes, send them to stdin, or hand the user a command.
Respect denial. If the desktop is unavailable, report the missing capability,
keep progress and continue independent work. Never retry an uncertain effect
before verifying its result.

BACKGROUND MODE — for commands that outlive the 180s ceiling (builds,
long test runs). Set `background: true` and the call returns a
`process_id` immediately. Background jobs escape the 180s foreground
ceiling: with no explicit `timeout` they get a generous 1-hour default
(pass `timeout` to raise or lower it), and you can stop one anytime with
`process_action: "kill"`. `yield_ms` (1–10000) optionally returns when the first observation window ends, without changing the execution timeout. Manage a returned process ID with `process_action`:
- `{"process_action": "poll", "process_id": N}` → status + an 8 KB
  `partial_stdout`/`partial_stderr` tail while running, or the full
  {exit_code, stdout, stderr} once finished.
- `{"process_action": "wait", "process_id": N}` → block until it finishes
  and return its full output, or the same `running` status if it is still going
  after the wait window (default 60s, set `timeout` to extend up to 170s).
  Prefer `wait` over a tight `poll` loop — it costs no round-trips while
  the job runs.
- `{"process_action": "read", "process_id": N, "cursor": "..."}` → read bounded output without consuming it. Omit the cursor initially, then pass `next_cursor`. Inspect each stream's `lost`, `withheld`, and `pending` fields. Use `yield_ms` to wait for new output or exit instead of repeating an empty read.
- `{"process_action": "kill", "process_id": N}` → request cancellation. `stopping` is not cleanup confirmation.
- `{"process_action": "list"}` → enumerate this session's background processes.
Background processes are scoped to your session; you cannot see or kill
another session's processes, and each session may have at most 8 running at
once — if you hit that cap, poll/kill an existing one before starting
another. Prefer foreground (blocking) execution for anything that finishes
quickly — backgrounding is only worth it past ~the timeout ceiling.

The child shell sees `ALEPH_SESSION_ID` (the per-session workspace key) and
`ALEPH_TOOL_NAME=bash` so scripts can self-identify.
"#
    };
}

/// Implementation of `AlephTool` trait for `BashExecTool`
#[async_trait]
impl AlephTool for BashExecTool {
    const NAME: &'static str = "bash";
    const DESCRIPTION: &'static str = concat!(
        bash_desc_preamble!(),
        "\n",
        bash_desc_repeat_advisory!(),
        "\n",
        bash_desc_search!(),
        "\n",
        bash_desc_limits!(),
        "\n",
        bash_desc_exit_codes!(),
        "\n",
        bash_desc_background!(),
    );

    type Args = BashExecArgs;
    type Output = super::code_exec::CodeExecOutput;

    fn validate_json_args(&self, args: &serde_json::Value) -> Result<()> {
        if super::bash_interaction::has_terminal_fields(args) {
            return Err(crate::error::AlephError::Validation(
                "interactive input requires a negotiated Shell terminal".into(),
            ));
        }
        if crate::tools::protected_input::is_protected(Self::NAME, args) {
            return Err(crate::error::AlephError::Validation(
                "fixed JSONL input requires an eligible paired Bash call".into(),
            ));
        }
        Ok(())
    }

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let yield_window = match args.yield_ms {
            None => None,
            Some(1..=10_000) if matches!(args.process_action.as_deref(), None | Some("read")) => {
                args.yield_ms.map(Duration::from_millis)
            }
            Some(_) => {
                return Ok(error_output(
                    "bash: `yield_ms` must be 1–10000 and is only accepted on launch or read",
                ))
            }
        };
        if args.cursor.is_some() && args.process_action.as_deref() != Some("read") {
            return Ok(error_output(
                "bash: `cursor` is only accepted by `process_action: read`",
            ));
        }
        if args.monitor.is_some() && (!args.background || args.process_action.is_some()) {
            return Ok(error_output("bash: `monitor` requires a background launch"));
        }
        if args.process_action.as_deref() == Some("read") {
            return Ok(read_process(
                args.process_id,
                args.cursor.as_deref(),
                yield_window.unwrap_or_default(),
            )
            .await);
        }
        // Background-process management never runs a command — handle first.
        if let Some(action) = args.process_action.as_deref() {
            return Ok(handle_process_action(action, args.process_id, args.timeout_seconds).await);
        }

        if args.cmd.is_empty() {
            return Ok(error_output(
                "bash: `cmd` is required (or set `process_action` to manage a background process)",
            ));
        }

        let mut code_exec_args = CodeExecArgs {
            language: Language::Shell,
            code: args.cmd,
            working_dir: args.working_dir,
            timeout_seconds: args.timeout_seconds,
            allow_network: args.allow_network,
            allow_subprocess: args.allow_subprocess,
            extra_writable_paths: args.extra_writable_paths,
            justification: args.justification,
        };

        if args.background || yield_window.is_some() {
            if let Some(output) = self.inner.check_native_mode("background or yield_ms") {
                return Ok(output);
            }
            if crate::sandbox::context::current_exec_workspace_binding()
                .is_some_and(|workspace| workspace.is_owned_worktree())
            {
                return Ok(error_output(
                    "bash: background commands cannot outlive an owned worktree; run without background or yield_ms",
                ));
            }
            // The observation window is independent of execution policy.
            code_exec_args.timeout_seconds = if args.background {
                const BACKGROUND_MAX_TIMEOUT_SECS: u64 = 4 * 3600;
                Some(
                    code_exec_args
                        .timeout_seconds
                        .unwrap_or(BACKGROUND_DEFAULT_TIMEOUT_SECS)
                        .min(BACKGROUND_MAX_TIMEOUT_SECS),
                )
            } else {
                clamp_foreground_timeout(code_exec_args.timeout_seconds)
            };
            let id = match self
                .spawn_background(code_exec_args, args.monitor, None, None)
                .await
            {
                Ok((id, _)) => id,
                Err(output) => return Ok(output),
            };
            let Some(window) = yield_window else {
                return Ok(info_output(serde_json::json!({
                    "process_id": id,
                    "status": "starting",
                    "background": true,
                    "message": format!("Reserved shell process {id}. Poll or wait for its status."),
                })));
            };
            let caller = session_label();
            return Ok(
                match process_registry().wait(id, caller.as_deref(), window).await {
                    WaitOutcome::Done(output) => *output,
                    WaitOutcome::Killed => {
                        info_output(serde_json::json!({ "process_id": id, "status": "killed" }))
                    }
                    WaitOutcome::TimedOut {
                        state,
                        elapsed_ms,
                        partial,
                    } => info_output(running_payload(id, state, elapsed_ms, partial, None)),
                    WaitOutcome::NotFound => {
                        error_output("bash: the shell result is no longer retained")
                    }
                },
            );
        }

        // Foreground (default) — delegate to CodeExecTool, blocking.
        self.inner.call(code_exec_args).await
    }
}

pub(super) enum AutomationExecution {
    Finished(CodeExecOutput),
    Started {
        id: u64,
        pid: Option<u32>,
        log_path: Option<std::path::PathBuf>,
    },
}

impl BashExecTool {
    pub(super) async fn launch_automation(
        &self,
        shell: AutomationShell,
        script: String,
        background: bool,
        log_path: Option<std::path::PathBuf>,
    ) -> Result<AutomationExecution> {
        if current_session().is_none() {
            return Ok(AutomationExecution::Finished(error_output(
                "Automation shell requires an active Aleph session",
            )));
        }
        if background
            && crate::sandbox::context::current_exec_workspace_binding()
                .is_some_and(|workspace| workspace.is_owned_worktree())
        {
            return Ok(AutomationExecution::Finished(error_output(
                "Automation background commands cannot outlive an owned worktree",
            )));
        }
        let args = CodeExecArgs {
            language: Language::Shell,
            code: script,
            working_dir: None,
            timeout_seconds: Some(120),
            allow_network: false,
            allow_subprocess: false,
            extra_writable_paths: Vec::new(),
            justification: None,
        };
        if background {
            let log = match log_path {
                Some(path) => match self.inner.open_automation_log(path).await {
                    Ok(log) => Some(log),
                    Err(error) => {
                        return Ok(AutomationExecution::Finished(error_output(
                            error.to_string(),
                        )))
                    }
                },
                None => None,
            };
            let log_path = log.as_ref().map(|log| log.path().to_path_buf());
            return Ok(
                match self.spawn_background(args, None, Some(shell), log).await {
                    Ok((id, pid)) => AutomationExecution::Started { id, pid, log_path },
                    Err(output) => AutomationExecution::Finished(output),
                },
            );
        }
        if log_path.is_some() {
            return Ok(AutomationExecution::Finished(error_output(
                "Only background automation accepts a log path",
            )));
        }
        self.inner
            .call_automation(args, shell, None)
            .await
            .map(AutomationExecution::Finished)
    }

    /// Reserve before launching so even a fast command settles the same row.
    async fn spawn_background(
        &self,
        code_exec_args: CodeExecArgs,
        monitor: Option<BashWakeupMonitor>,
        automation: Option<AutomationShell>,
        mut log: Option<crate::sandbox::automation_log::AutomationLog>,
    ) -> std::result::Result<(u64, Option<u32>), CodeExecOutput> {
        use crate::tools::turn_context::{
            current_originator, current_turn_context, with_originator, TURN_CONTEXT,
        };

        let registry = process_registry();
        let sid = current_session();
        let workspace = crate::sandbox::context::current_exec_workspace_binding();
        let identity = crate::approval::current_call_identity();
        let turn = current_turn_context();
        let originator = current_originator();
        let delivery_locale = crate::gateway::i18n::current_delivery_locale();
        let command = crate::builtin_tools::partial_output::with_global_policy(|policy| {
            crate::builtin_tools::partial_output::publish_bounded(
                code_exec_args.code.as_bytes(),
                false,
                policy,
            )
        });
        let control = Arc::new(crate::sandbox::shell_lifecycle::ShellLifecycle::default());
        let id = match registry.reserve_shell(command.clone(), session_label(), control.clone()) {
            RegisterOutcome::Registered(id) => id,
            RegisterOutcome::TooManyRunning { limit } => {
                return Err(error_output(format!(
                    "bash: the active process cap ({limit}) was reached; wait for an existing process to finish or stop before retrying"
                )));
            }
            RegisterOutcome::AdmissionClosed => {
                return Err(error_output("bash: shell launch is closed during shutdown"));
            }
        };
        let monitored = monitor.is_some();
        let mut reservation = UnstartedShell {
            id,
            control: Some(control.clone()),
        };
        if let Some(monitor) = monitor {
            crate::looping::monitor::bind_owned_process(id, monitor.prompt, monitor.idle_ms)
                .await
                .map_err(error_output)?;
        }
        let live = Arc::new(LiveTail::for_shell());
        registry.attach_live(id, live.clone());
        let inner = self.inner.clone();
        let child = live.clone();
        let live_for_status = live.clone();
        let launch_control = control.clone();
        let submission = crate::sandbox::context::shell_submission();
        let background = async move {
            // Task locals do not cross tokio::spawn. These are for admission
            // of the original launch only, not authority for later calls.
            let launch = async {
                let execute = async {
                    match automation {
                        Some(shell) => {
                            inner
                                .call_automation(code_exec_args, shell, Some(&control))
                                .await
                        }
                        None => inner.call_controlled(code_exec_args, &control).await,
                    }
                };
                let execute = async {
                    match sid.clone() {
                        Some(session) => SESSION_ID.scope(session, execute).await,
                        None => execute.await,
                    }
                };
                LIVE_TAIL
                    .scope(
                        live,
                        crate::sandbox::context::with_exec_workspace_binding(workspace, execute),
                    )
                    .await
            };
            let launch =
                crate::sandbox::context::SHELL_SUBMISSION.scope(submission.clone(), launch);
            let launch =
                crate::approval::with_call_identity(identity, with_originator(originator, launch));
            let launch = crate::gateway::i18n::with_delivery_locale(delivery_locale, launch);
            let result = match turn {
                Some(turn) => TURN_CONTEXT.scope(turn, launch).await,
                None => launch.await,
            };
            let mut output = result.unwrap_or_else(|error| {
                error_output(format!("bash: background task error: {error}"))
            });
            let unconfirmed = automation.is_some() && live_for_status.child_pid().is_none();
            if unconfirmed && output.success {
                output = error_output("Automation background command ended without a provider PID");
            }
            if let Some(log) = log.as_mut() {
                if let Err(error) = log.write(&output.stdout, &output.stderr).await {
                    note_automation_log_error(&mut output, error.kind());
                }
            }
            let startup_error = unconfirmed.then(|| output.clone());
            let announcement = sid.as_ref().filter(|_| !monitored).map(|_| {
                process_completion::completion_event(
                    id,
                    &command,
                    output.exit_code,
                    &output.stdout,
                    &output.stderr,
                )
            });
            if let (true, Some(sid), Some(event)) =
                (registry.complete(id, output), sid, announcement)
            {
                crate::sandbox::context::SHELL_SUBMISSION
                    .scope(submission, process_completion::broadcast(&sid, event))
                    .await;
            }
            startup_error
        };
        let mut job = tokio::spawn(crate::session::continuity::export::carry_scope(background));
        reservation.control = None;
        if automation.is_some() {
            let started = tokio::select! {
                biased;
                _ = child.wait_for_child_pid() => true,
                finished = &mut job => return match finished {
                    Ok(Some(output)) => Err(output),
                    Ok(None) => Ok((id, child.child_pid())),
                    Err(_) => Err(error_output("Automation background supervisor stopped before launch")),
                },
                _ = tokio::time::sleep(Duration::from_secs(120)) => false,
            };
            if !started {
                launch_control.request_cancel();
                return Err(error_output("Automation background launch timed out"));
            }
        }
        Ok((id, child.child_pid()))
    }
}

/// Release a native reservation when binding a monitored launch fails or is cancelled.
struct UnstartedShell {
    id: u64,
    control: Option<Arc<crate::sandbox::shell_lifecycle::ShellLifecycle>>,
}

impl Drop for UnstartedShell {
    fn drop(&mut self) {
        if let Some(control) = self.control.take() {
            let error = control.cancel_before_spawn();
            process_registry().complete(self.id, error_output(error.to_string()));
        }
    }
}

async fn read_process(id: Option<u64>, cursor: Option<&str>, window: Duration) -> CodeExecOutput {
    let Some(id) = id else {
        return error_output("bash: process_action=read requires `process_id`");
    };
    let Some(session) = current_session() else {
        return error_output("bash: no readable shell process with that id");
    };
    match process_registry()
        .read_for(id, &session, cursor, window)
        .await
    {
        ReadOutcome::View {
            status,
            next_cursor,
            merged_pty,
            stdout,
            stderr,
        } => {
            let mut payload = serde_json::json!({
                "process_id": id,
                "status": status,
                "next_cursor": next_cursor,
                "stdout": stdout,
            });
            if merged_pty {
                payload["merged_pty"] = serde_json::json!(true);
            } else {
                payload["stderr"] = serde_json::json!(stderr);
            }
            info_output(payload)
        }
        ReadOutcome::InvalidCursor => {
            error_output("bash: invalid shell cursor; omit it to restart the read")
        }
        ReadOutcome::NotFound => error_output("bash: no readable shell process with that id"),
    }
}

/// Session label used to scope the process registry. Mirrors the JSON form the
/// sandbox uses for its workspace key so the value is stable for a session.
pub(crate) fn session_label() -> Option<String> {
    current_session().as_ref().map(encode_session_label)
}

/// Recover the owning session from a label [`session_label`] wrote.
///
/// Lives next to its producer because it is that function's inverse and the two
/// are only correct together. The label is **serde JSON**, not
/// `SessionKey::to_key_string()` — reaching for `from_key_string` here returns
/// `None` for every row, which reads exactly like "this job had no session".
///
/// The live announce path never needs this: it holds the captured `SessionId`.
/// The boot handback does — a row on disk is all a later daemon has.
pub(crate) fn session_key_from_label(label: &str) -> Option<crate::session::service::SessionId> {
    serde_json::from_str(label).ok()
}

/// Seal new shell launches and await verified settlement of existing jobs.
/// Return the number without confirmation; leave their journal rows unsettled.
pub async fn shutdown_background_jobs() -> usize {
    let registry = process_registry();
    let unconfirmed = registry.shutdown_shells(Duration::from_secs(5)).await;
    let aborted = registry.shutdown();
    if aborted > 0 {
        tracing::info!(
            aborted,
            "aborted legacy installer jobs during daemon shutdown"
        );
    }
    unconfirmed
}

/// Dispatch a `poll` / `wait` / `kill` / `list` management action against the
/// registry, scoped to the caller's session. `wait` is the only async branch
/// (it parks on the registry's completion notifier); the rest are synchronous
/// table reads.
async fn handle_process_action(
    action: &str,
    process_id: Option<u64>,
    timeout: Option<u64>,
) -> CodeExecOutput {
    let registry = process_registry();
    let caller = session_label();
    match action {
        "list" => {
            let rows = registry.list(caller.as_deref());
            let live: Vec<u64> = rows.iter().map(|r| r.id).collect();
            let mut payload = serde_json::Map::new();
            payload.insert("processes".into(), serde_json::json!(rows));
            let recovered = resolve_forgotten(None, caller.as_deref(), &live);
            if !recovered.is_empty() {
                payload.insert(
                    "recovered".into(),
                    serde_json::Value::Array(
                        recovered
                            .iter()
                            .map(|job| serde_json::Value::Object(recovered_row(job)))
                            .collect(),
                    ),
                );
                payload.insert(
                    "recovered_note".into(),
                    serde_json::json!(
                        "`recovered` rows come from the on-disk execution journal, not from a \
                         live handle: they outlive the daemon that started them. Read each \
                         row's `status` and `advisory` before acting on it."
                    ),
                );
            }
            info_output(serde_json::Value::Object(payload))
        }
        "poll" => {
            let Some(id) = process_id else {
                return error_output("bash: process_action=poll requires `process_id`");
            };
            match registry.poll(id, caller.as_deref()) {
                // Surface the captured tool output verbatim once finished.
                PollOutcome::Done(out) => *out,
                PollOutcome::Running {
                    state,
                    elapsed_ms,
                    partial,
                } => info_output(running_payload(id, state, elapsed_ms, partial, None)),
                PollOutcome::Killed => info_output(serde_json::json!({
                    "process_id": id,
                    "status": "killed",
                })),
                PollOutcome::NotFound => recovered_or_unknown(id, caller.as_deref(), None),
            }
        }
        "wait" => {
            let Some(id) = process_id else {
                return error_output("bash: process_action=wait requires `process_id`");
            };
            // Clamp the wait window under the foreground tool budget so the
            // blocking wait always returns a verdict instead of being killed.
            let secs = timeout
                .unwrap_or(WAIT_DEFAULT_TIMEOUT_SECS)
                .clamp(1, WAIT_MAX_TIMEOUT_SECS);
            // A mid-loop steer lands in the session log and the running loop
            // reads it at its next turn boundary — but this park *is* the turn,
            // for up to `WAIT_MAX_TIMEOUT_SECS`. Without this arm the user's
            // "actually, skip the integration tests" is durably written, the
            // send is reported successful, and the agent ignores it for the
            // rest of the build. Same rule `subagent{action:"wait"}` follows;
            // the registry's own `wait` stays untouched, because a second
            // signal in its signature would be a second source for six other
            // call sites that do not want one.
            //
            // Armed before the `select!` so a steer landing in the gap between
            // here and the first poll is remembered rather than dropped.
            let mut steer = crate::session::steer_signal::watch_current_turn();
            let outcome = tokio::select! {
                biased;
                () = steer.steered() => {
                    // Re-read rather than report from before the park: what the
                    // model gets must be the frontier as of the moment we let
                    // go — the same reason the registry's own timeout arm
                    // re-polls instead of extrapolating.
                    match registry.poll(id, caller.as_deref()) {
                        PollOutcome::Running { state, elapsed_ms, partial } => {
                            return info_output(running_payload(
                                id,
                                state,
                                elapsed_ms,
                                partial,
                                Some(format!(
                                    "The user sent new input, so this wait returned early \
                                     instead of using its full {secs}s window — their \
                                     message is in your context, read it before deciding \
                                     what to do next. This wait did not cancel the process. \
                                     Wait again with \
                                     {{\"process_action\":\"wait\",\"process_id\":{id}}}."
                                )),
                            ));
                        }
                        // Finished on the very instant we were woken: the result
                        // beats the interruption. Reporting "still running" for
                        // a job that is done would cost the model another whole
                        // turn to discover otherwise.
                        PollOutcome::Done(out) => return *out,
                        PollOutcome::Killed => WaitOutcome::Killed,
                        PollOutcome::NotFound => WaitOutcome::NotFound,
                    }
                }
                outcome = registry.wait(id, caller.as_deref(), Duration::from_secs(secs)) => outcome,
            };
            match outcome {
                // Finished within the window — surface the captured output.
                WaitOutcome::Done(out) => *out,
                WaitOutcome::Killed => info_output(serde_json::json!({
                    "process_id": id,
                    "status": "killed",
                })),
                WaitOutcome::TimedOut {
                    state,
                    elapsed_ms,
                    partial,
                } => info_output(running_payload(
                    id,
                    state,
                    elapsed_ms,
                    partial,
                    Some(format!(
                        "No terminal result after waiting {secs}s. Wait again or poll later with \
                         {{\"process_action\":\"poll\",\"process_id\":{id}}}."
                    )),
                )),
                WaitOutcome::NotFound => recovered_or_unknown(id, caller.as_deref(), None),
            }
        }
        "kill" => {
            let Some(id) = process_id else {
                return error_output("bash: process_action=kill requires `process_id`");
            };
            match registry.kill(id, caller.as_deref()) {
                KillOutcome::Killed => info_output(serde_json::json!({
                    "process_id": id,
                    "status": "killed",
                })),
                KillOutcome::Stopping => info_output(serde_json::json!({
                    "process_id": id,
                    "status": "stopping",
                    "message": "Cancellation requested; poll or wait for cleanup confirmation."
                })),
                KillOutcome::AlreadyFinished => info_output(serde_json::json!({
                    "process_id": id,
                    "status": "already_finished",
                })),
                // An owner-supervised child (browser_companion): nothing was
                // killed. Aborting it here would skip the close-first ordering.
                KillOutcome::Managed => error_output(
                    "bash: this process is owned by a managed tool (browser_companion); stop it with the owning stop action - nothing was killed",
                ),
                // A journaled job has no `AbortHandle` in this process, so the
                // kill is NOT attempted — and saying so is the whole point:
                // silence here would read as "terminated". When the boot probe
                // found the orphan still running, the note carries the exact
                // stop command; this face still runs nothing (U5).
                KillOutcome::NotFound => {
                    let recovered = resolve_forgotten(Some(id), caller.as_deref(), &[]);
                    let job = recovered.first();
                    let stop_command = job
                        .and_then(process_journal::tombstone_report)
                        .and_then(|r| r.stop_command);
                    let note = match (stop_command, job.map(|j| j.record.tombstone)) {
                        (Some(cmd), _) => format!(
                            "kill was NOT attempted: this process holds no handle for this job. \
                             Its OS process was still running as of the last server start; to \
                             stop it run `{cmd}`."
                        ),
                        (None, Some(Some(Tombstone::ExitedDuringRestart))) => {
                            "kill was NOT attempted: this process holds no handle for this job, \
                             and its OS process has already exited."
                                .to_string()
                        }
                        _ => "kill was NOT attempted: this process holds no handle for this job. \
                              If its OS process is still alive, terminate it yourself (e.g. \
                              `pkill -f`)."
                            .to_string(),
                    };
                    recovered_or_unknown(id, caller.as_deref(), Some(&note))
                }
            }
        }
        other => error_output(format!(
            "bash: unknown process_action '{other}' (expected poll|wait|read|kill|list)"
        )),
    }
}

/// **The** answer to "the in-memory registry cannot answer for this id".
///
/// One resolver for all four `process_action` faces: `poll` / `wait` / `kill`
/// ask it by id from their `NotFound` arms, `list` asks it (with `target =
/// None`) for everything this caller owns that the live table did not already
/// show. Answering that question per face is how a directory ends up
/// contradicting itself — the sub-agent tool shipped exactly that bug, `list`
/// rendering an id as recovered while `check_status` on the same id said "no
/// such thing", and `agents::subagent_tool::recovery::resolve_forgotten` is the
/// single-chokepoint shape being copied here.
///
/// Scoping is the journal's, which is strict equality on the owning session
/// label and refuses an unscoped caller outright.
fn resolve_forgotten(target: Option<u64>, caller: Option<&str>, live: &[u64]) -> Vec<RecoveredJob> {
    match target {
        Some(id) => process_journal::lookup(id, caller).into_iter().collect(),
        None => process_journal::list_for_scope(caller, live),
    }
}

/// Render a journaled job for a by-id face, or fall back to the pre-existing
/// unknown-id error when the journal has nothing either.
///
/// **Always [`info_output`], never [`error_output`].** A restart is not a
/// verdict on the call the model is making now: `success: false` /
/// `exit_code: -1` would teach it that *this* poll failed, when the poll
/// succeeded and its answer is "that job belonged to a daemon that is gone".
///
/// `skipped` names an action this face could not perform on a recovered row
/// (P7 / house rule: a fail-soft skip has to be stated in the result the model
/// reads, not inferred from a missing key).
fn recovered_or_unknown(id: u64, caller: Option<&str>, skipped: Option<&str>) -> CodeExecOutput {
    let Some(job) = resolve_forgotten(Some(id), caller, &[]).into_iter().next() else {
        return error_output(format!(
            "bash: no background process #{id} for this session"
        ));
    };
    let mut row = recovered_row(&job);
    if let Some(note) = skipped {
        row.insert("skipped".into(), serde_json::json!(note));
    }
    info_output(serde_json::Value::Object(row))
}

/// One journal row as the model sees it.
///
/// The advisory rides in the *response* rather than in the tool DESCRIPTION on
/// purpose (R9, second ruler): it is a runtime fact about one specific id, so
/// paying for it in every request's prompt would buy nothing.
fn recovered_row(job: &RecoveredJob) -> serde_json::Map<String, serde_json::Value> {
    let record = &job.record;
    let mut obj = serde_json::Map::new();
    obj.insert("process_id".into(), serde_json::json!(record.id));
    obj.insert(
        "status".into(),
        serde_json::json!(process_journal::settled_label(record)),
    );
    obj.insert("recovered".into(), serde_json::json!(true));
    obj.insert("command".into(), serde_json::json!(record.command));
    obj.insert("started_at_ms".into(), serde_json::json!(record.started_ms));
    if let Some(ended) = record.ended_ms {
        obj.insert("ended_at_ms".into(), serde_json::json!(ended));
    }
    if let Some(outcome) = record.outcome.as_deref() {
        obj.insert("outcome".into(), serde_json::json!(outcome));
    }
    // Deliberately NOT the envelope's `exit_code`: `info_output` stamps 0, and
    // two exit codes in one response is how the model learns the wrong one.
    if let Some(code) = record.exit_code {
        obj.insert("recorded_exit_code".into(), serde_json::json!(code));
    }
    if job.recorded_output.is_empty() {
        obj.insert(
            "recorded_output_absent".into(),
            serde_json::json!(no_output_reason(record.phase, record.outcome.as_deref())),
        );
    } else {
        obj.insert(
            "recorded_output".into(),
            serde_json::json!(job.recorded_output),
        );
        // A live capture is a WINDOW, not a result. Handing it over unlabelled
        // is how a model concludes a build succeeded because the last line it
        // can see happens not to be an error.
        if job.output_is_live_capture {
            obj.insert("recorded_output_is_partial".into(), serde_json::json!(true));
            obj.insert(
                "recorded_output_note".into(),
                serde_json::json!(
                    "`recorded_output` is a snapshot of what this job had printed while it was \
                     still running — NOT its final output. It holds at most the last 8 KB per \
                     stream, so the beginning is likely missing, anything printed after the last \
                     snapshot is absent, and there is no exit code behind it. Treat it as \
                     evidence of progress, never as a result."
                ),
            );
            obj.insert(
                "recorded_output_as_of_ms".into(),
                serde_json::json!(job.last_activity_ms),
            );
        }
    }
    obj.insert("advisory".into(), serde_json::json!(advisory(job)));
    // Only a row the previous server owned carries these — a settled row
    // gains no key, not even `lost_with_restart: false`, so every reader of
    // the pre-existing shape sees the bytes it always saw.
    if let Some(report) = process_journal::tombstone_report(job) {
        obj.insert("lost_with_restart".into(), serde_json::json!(true));
        if let Some(pid) = report.pid {
            obj.insert("pid".into(), serde_json::json!(pid));
        }
        if let Some(cmd) = report.stop_command {
            obj.insert("stop_command".into(), serde_json::json!(cmd));
        }
    }
    obj
}

/// Why a recovered row carries no output. Silence would read as "the command
/// printed nothing", which is a different (and usually false) claim.
///
/// Each arm names the mechanism that would have produced output, and why it did
/// not: a job that outran no snapshot interval and a job that genuinely printed
/// nothing are the same empty string, and the model cannot tell them apart
/// without being told.
fn no_output_reason(phase: JobPhase, outcome: Option<&str>) -> &'static str {
    match (phase, outcome) {
        // The word comes from the writer's own vocabulary, never from a literal
        // spelled again here: two spellings of one verdict is one drift away
        // from an arm that quietly stops matching.
        (JobPhase::Settled, Some(o)) if o == Verdict::Killed.label() => {
            "No output was recorded: the job was killed before it produced a final result, and \
             the snapshot taken as it was stopped was empty — either it had printed nothing yet, \
             or what it had printed was withheld by the secret gate."
        }
        (JobPhase::Settled, _) => {
            "This job recorded no output — its stdout and stderr were both empty."
        }
        _ => {
            "No output was recorded. A job that does not reach a terminal state in the daemon \
             that ran it can only leave behind a periodic snapshot of its live output, and this \
             one has none: most likely it stopped within the first snapshot interval, or it had \
             printed nothing by then."
        }
    }
}

/// What the model must understand about a row that came off disk.
///
/// The interrupted case says more than the sub-agent sidecar's equivalent
/// because a background `bash` child is a real OS process that can outlive a
/// `SIGKILL`ed daemon: the journal records the child's pid
/// (`process_journal::record_child`, via the live tail), the boot probe
/// writes what it learned onto the row as its `tombstone`, and
/// [`process_journal::tombstone_report`] turns that into the one sentence
/// every face gives for such a row — exited, still running (with the stop
/// command; nothing here runs it), or not answered. That sentence has ONE
/// owner, there, and is not spelled again here (criterion #1). Only the
/// report's `text` is rendered — its `output_clause` would repeat the bytes
/// [`recovered_row`] already hands over under `recorded_output`.
///
/// Takes the whole job rather than the phase for the same reason
/// [`process_journal::settled_label`] takes the record: a terminal row is
/// either a completion or a `kill`, and the sentence that tells the model what
/// it is looking at may not answer the same way for both.
fn advisory(job: &RecoveredJob) -> String {
    if let Some(report) = process_journal::tombstone_report(job) {
        return report.text;
    }
    match (job.record.phase, job.record.outcome.as_deref()) {
        (JobPhase::Settled, Some(o)) if o == Verdict::Killed.label() => {
            "Recovered from the on-disk execution journal: this job was STOPPED — Aleph killed \
             it, either on a `kill` action or when the daemon shut down. It did not run to \
             completion, so whatever output is here is partial by construction, and nothing about \
             the command itself was judged. Decide for yourself whether the work still needs doing."
        }
        (JobPhase::Settled, Some(o)) if o == Verdict::Completed.label() => {
            "Recovered from the on-disk execution journal: this job reached a terminal state \
             either in an earlier daemon or before its live entry was evicted. The fields here \
             are what was recorded then; there is no live handle to it."
        }
        (JobPhase::Settled, _) => {
            "Recovered from the on-disk execution journal: this row reached a terminal state but \
             recorded no outcome this daemon recognises, so it cannot tell you whether the job \
             finished or was stopped. Treat the fields below as evidence, not as a result."
        }
        // `Interrupted` is answered above, always — `tombstone_report` is
        // `Some` for every such row. `Running` off disk is a row this
        // process never owned and the boot has not (yet) tombstoned.
        (JobPhase::Interrupted | JobPhase::Running, _) => {
            "This job's journal row is not terminal, but this process holds no handle for it. \
             Aleph did NOT check whether the OS process is still alive."
        }
    }
    .to_string()
}

/// Assemble a nonterminal `poll` / `wait` response.
///
/// The partial bytes go under their own `partial_stdout` / `partial_stderr`
/// keys and are deliberately NOT promoted into the envelope's `stdout` /
/// `stderr`: [`info_output`] hardcodes `success: true` / `exit_code: 0`, and an
/// `exit_code: 0` sitting next to a compiler error — while the tool description
/// teaches the model to read exit codes — is a worse bug than the silence this
/// replaces.
fn running_payload(
    id: u64,
    state: LiveProcessState,
    elapsed_ms: u64,
    partial: Option<LiveSnapshot>,
    message: Option<String>,
) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    obj.insert("process_id".into(), serde_json::json!(id));
    obj.insert("status".into(), serde_json::json!(state.label()));
    obj.insert("elapsed_ms".into(), serde_json::json!(elapsed_ms));
    if let Some(msg) = message {
        obj.insert("message".into(), serde_json::json!(msg));
    }
    if let Some(snap) = partial {
        let merged_pty = process_registry().merged_pty(id);
        if merged_pty {
            obj.insert("merged_pty".into(), serde_json::json!(true));
        }
        let counts = |stdout: u64, stderr: u64| {
            if merged_pty {
                serde_json::json!({ "stdout": stdout })
            } else {
                serde_json::json!({ "stdout": stdout, "stderr": stderr })
            }
        };
        // Full byte counts, ring-independent: `bytes_so_far` minus what the
        // tail shows is what scrolled past.
        obj.insert(
            "bytes_so_far".into(),
            counts(snap.stdout_total, snap.stderr_total),
        );
        let out_elided = snap.stdout_total.saturating_sub(snap.stdout.len() as u64);
        let err_elided = snap.stderr_total.saturating_sub(snap.stderr.len() as u64);
        if out_elided > 0 || err_elided > 0 {
            obj.insert(
                "partial_elided_bytes".into(),
                counts(out_elided, err_elided),
            );
        }
        match partial_output::gate(&snap) {
            // Running, nothing printed yet: `bytes_so_far` already says 0/0.
            PartialView::Empty => {}
            PartialView::Text { stdout, stderr } => {
                if !stdout.is_empty() {
                    obj.insert("partial_stdout".into(), serde_json::json!(stdout));
                }
                if !stderr.is_empty() {
                    obj.insert("partial_stderr".into(), serde_json::json!(stderr));
                }
            }
            // Say what was skipped — silence here would read as "it printed
            // nothing", which is the opposite of what happened.
            PartialView::Withheld => {
                obj.insert(
                    "partial_withheld".into(),
                    serde_json::json!(partial_output::WITHHELD_NOTE),
                );
            }
        }
    }
    serde_json::Value::Object(obj)
}

/// Build a successful informational `CodeExecOutput` whose `stdout` carries a
/// JSON payload. Keeps the tool's Output type stable — background/management
/// responses ride inside the existing envelope rather than a new struct.
fn info_output(payload: serde_json::Value) -> CodeExecOutput {
    CodeExecOutput {
        success: true,
        exit_code: 0,
        stdout: payload.to_string(),
        stderr: String::new(),
        duration_ms: 0,
        language: "shell".to_string(),
        truncated: None,
        stdout_truncated_bytes: 0,
        stderr_truncated_bytes: 0,
        advisory: None,
    }
}

fn note_automation_log_error(output: &mut CodeExecOutput, kind: std::io::ErrorKind) {
    output.advisory = merge_advisory(
        output.advisory.take(),
        Some(format!("Automation log write failed: {kind}")),
    );
}

/// Build a failed `CodeExecOutput` carrying a human-readable error in `stderr`.
fn error_output(message: impl Into<String>) -> CodeExecOutput {
    CodeExecOutput {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: partial_output::publish_bounded(
            message.into().as_bytes(),
            false,
            partial_output::PublicationPolicy::SecretFloor,
        ),
        duration_ms: 0,
        language: "shell".to_string(),
        truncated: None,
        stdout_truncated_bytes: 0,
        stderr_truncated_bytes: 0,
        advisory: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::live_tail::LIVE_TAIL_BYTES;

    /// TDD RED: `timeout_seconds` is the canonical spelling; the legacy bare
    /// `timeout` must still parse via `#[serde(alias = "timeout")]` so saved
    /// calls / prompts don't break (deserialize-only, no schema change).
    #[test]
    fn bash_exec_timeout_accepts_canonical_and_legacy_alias() {
        let a: BashExecArgs =
            serde_json::from_value(serde_json::json!({ "cmd": "true", "timeout_seconds": 30 }))
                .unwrap();
        assert_eq!(a.timeout_seconds, Some(30));
        let b: BashExecArgs =
            serde_json::from_value(serde_json::json!({ "cmd": "true", "timeout": 30 })).unwrap();
        assert_eq!(b.timeout_seconds, Some(30));
    }

    /// The description teaches `timeout`, so the schema the model is shown
    /// must declare that name: a schema naming a different spelling hands the
    /// model a surface its own instructions never mention. Schemars is blind
    /// to serde aliases, so the rename lives on the schema side.
    #[test]
    fn bash_exec_schema_declares_the_timeout_spelling_the_description_teaches() {
        let schema = serde_json::to_value(schemars::schema_for!(BashExecArgs)).unwrap();
        let props = schema["properties"]
            .as_object()
            .expect("BashExecArgs must render an object schema");
        assert!(
            props.contains_key("timeout"),
            "the schema must declare the `timeout` parameter the description teaches"
        );
        assert!(
            !props.contains_key("timeout_seconds"),
            "the schema must not declare `timeout_seconds`: the description never names it"
        );
    }

    /// R9 (Intelligence Lives in the Prompt): the bash description is
    /// how the model learns the surface area. Lock the load-bearing
    /// teaching points so future edits can't accidentally drop them.
    #[test]
    fn description_teaches_stateless_sessions_and_partial_output() {
        let d = <BashExecTool as AlephTool>::DESCRIPTION;
        for instruction in [
            "native_action",
            "shell_access",
            "local operator",
            "device codes",
            "Never retry",
        ] {
            assert!(
                d.contains(instruction),
                "missing authorization guidance: {instruction}"
            );
        }
        // Stateless reality
        assert!(
            d.contains("stateless"),
            "should warn about stateless sessions"
        );
        assert!(
            d.contains("do NOT carry over"),
            "should call out lost state"
        );
        // Multi-line encouragement, plus the platform's inline-script idiom.
        // "write one script, not ten calls" holds on both shells; the idiom
        // that carries it does not — a heredoc is bash syntax and pwsh spells
        // the same thing `@"..."@` — so only the shared half is asserted here.
        assert!(d.contains("Multi-line scripts"), "should bless multi-line");
        #[cfg(not(windows))]
        assert!(d.contains("heredoc"), "should mention heredoc pattern");
        #[cfg(windows)]
        assert!(
            d.contains("here-string"),
            "should mention the here-string pattern"
        );
        // 32KB stdin auto-pipe. The mechanism IS `bash -s` and there is no
        // pwsh analogue, so this pair is asserted only where the promise is
        // true: making the Windows description say it would be the string
        // advertising a fallback the runtime does not have.
        #[cfg(not(windows))]
        assert!(
            d.contains("32 KB") || d.contains("32KB"),
            "should mention the stdin-pipe threshold"
        );
        #[cfg(not(windows))]
        assert!(d.contains("ARG_MAX"), "should explain why the pipe exists");
        // Timeout + exit-code-124 contract
        assert!(
            d.contains("60s") || d.contains("60 seconds"),
            "default timeout"
        );
        assert!(d.contains("180s"), "ceiling");
        assert!(d.contains("124"), "POSIX timeout exit code");
        // Partial-output guarantee
        assert!(
            d.contains("preserved"),
            "should promise partial output on kill"
        );
        assert!(
            d.contains("justification"),
            "should teach passing a justification when escalating"
        );
    }

    /// Windows: the facts a model that already knows PowerShell still cannot
    /// supply, because they are properties of THIS runtime rather than of the
    /// language.
    ///
    /// `2>/dev/null` is the one that must survive every future edit. It is the
    /// only listed trap that fails *silently* — pwsh creates a file literally
    /// named `/dev/null`, suppresses nothing, and the command still exits 0 —
    /// so a description that quietly loses the line produces no error
    /// anywhere, just a model that believes it silenced stderr.
    #[cfg(windows)]
    #[test]
    fn windows_description_carries_the_pwsh_traps() {
        let d = <BashExecTool as AlephTool>::DESCRIPTION;
        assert!(d.contains("pwsh"), "should name the interpreter it spawns");
        assert!(
            d.contains("2>/dev/null") && d.contains("2>$null"),
            "should carry the silent-redirect trap AND the spelling that works"
        );
        assert!(
            d.contains("LASTEXITCODE"),
            "should teach resetting the sticky native exit code"
        );
        assert!(
            d.contains("No POSIX signals"),
            "should retract the `128 + N` contract, which is Unix-only"
        );
        assert!(
            !d.contains("ARG_MAX") && !d.contains("bash -s"),
            "the bash stdin-pipe fallback does not exist on this platform"
        );
    }

    #[test]
    fn description_teaches_background_mode() {
        let d = <BashExecTool as AlephTool>::DESCRIPTION;
        assert!(
            d.contains("BACKGROUND MODE"),
            "should document backgrounding"
        );
        assert!(d.contains("process_id"), "should mention the handle");
        assert!(
            d.contains("process_action"),
            "should mention management verbs"
        );
        assert!(
            d.contains("\"poll\"")
                && d.contains("\"wait\"")
                && d.contains("\"kill\"")
                && d.contains("\"list\""),
            "should enumerate poll/wait/kill/list"
        );
        assert!(
            d.contains("1-hour"),
            "should teach the generous background timeout default"
        );
        assert!(
            d.contains("at most 8 running"),
            "should teach the per-session running cap"
        );
    }

    /// C (description hardening): the model should learn not to waste turns
    /// re-running identical commands, and to reach for the purpose-built tools.
    #[test]
    fn description_discourages_wasteful_repeats() {
        let d = <BashExecTool as AlephTool>::DESCRIPTION;
        assert!(
            d.contains("advisory"),
            "should teach the repeat-advisory field"
        );
        assert!(
            d.contains("already ran"),
            "should discourage re-running the same command"
        );
        assert!(
            d.contains("file_read") && d.contains("search"),
            "should redirect to the purpose-built read/search tools"
        );
    }

    /// The description promises an "8 KB" tail; the ring is sized by
    /// `LIVE_TAIL_BYTES`. Two statements of one fact — pin them together so a
    /// resize cannot leave the model reading a stale promise.
    #[test]
    fn description_partial_tail_size_matches_the_ring() {
        let d = <BashExecTool as AlephTool>::DESCRIPTION;
        assert_eq!(LIVE_TAIL_BYTES, 8 * 1024);
        assert!(d.contains("8 KB"), "should state the tail size");
        assert!(
            d.contains("partial_stdout") && d.contains("partial_stderr"),
            "should name the keys the model has to read"
        );
        assert!(
            !d.contains("not streamed mid-run"),
            "the old claim that output is only captured at the end is now false"
        );
    }

    fn snapshot(stdout: &[u8], stderr: &[u8], out_total: u64, err_total: u64) -> LiveSnapshot {
        LiveSnapshot {
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
            stdout_total: out_total,
            stderr_total: err_total,
            withhold: false,
        }
    }

    #[test]
    fn running_payload_carries_partial_under_its_own_keys() {
        let v = running_payload(
            7,
            LiveProcessState::Running,
            1234,
            Some(snapshot(b"Compiling\n", b"warning: x\n", 10, 11)),
            None,
        );
        assert_eq!(v["status"], "running");
        assert_eq!(v["partial_stdout"], "Compiling\n");
        assert_eq!(v["partial_stderr"], "warning: x\n");
        assert_eq!(v["bytes_so_far"]["stdout"], 10);
        assert_eq!(v["bytes_so_far"]["stderr"], 11);
        // Nothing elided yet, so the key stays off the wire.
        assert!(v.get("partial_elided_bytes").is_none());
        // The envelope must NOT be told these are the command's real streams:
        // `info_output` stamps exit_code 0, and a 0 next to a compiler error
        // would teach the model the build passed.
        assert!(v.get("stdout").is_none() && v.get("stderr").is_none());
        let envelope = info_output(v);
        assert_eq!(envelope.exit_code, 0);
        assert!(
            envelope.stdout.contains("partial_stdout"),
            "partial rides inside the JSON payload, not the envelope streams"
        );
    }

    #[test]
    fn running_payload_reports_how_much_scrolled_past_the_ring() {
        let v = running_payload(
            1,
            LiveProcessState::Running,
            0,
            Some(snapshot(b"tail", b"", 4096, 0)),
            None,
        );
        assert_eq!(v["bytes_so_far"]["stdout"], 4096);
        assert_eq!(v["partial_elided_bytes"]["stdout"], 4092);
        assert_eq!(v["partial_elided_bytes"]["stderr"], 0);
    }

    #[test]
    fn running_payload_with_no_output_yet_says_zero_not_nothing() {
        let v = running_payload(
            1,
            LiveProcessState::Running,
            5,
            Some(snapshot(b"", b"", 0, 0)),
            None,
        );
        assert_eq!(v["bytes_so_far"]["stdout"], 0);
        assert!(v.get("partial_stdout").is_none());
        assert!(v.get("partial_withheld").is_none());
    }

    /// No live tail attached (a job registered before the tail was wired, or a
    /// backend that never tees) ⇒ no partial keys at all. An empty
    /// `partial_stdout` would claim the child printed nothing.
    #[test]
    fn running_payload_without_a_tail_omits_every_partial_key() {
        let v = running_payload(1, LiveProcessState::Running, 5, None, None);
        assert!(v.get("bytes_so_far").is_none());
        assert!(v.get("partial_stdout").is_none());
    }

    #[test]
    fn bash_interaction_split_secret_is_never_published() {
        let token = b"ghp_0123456789abcdefghijklmnopqrstuvwx\n";
        for split in 1..token.len() {
            let first = running_payload(
                1,
                LiveProcessState::Running,
                0,
                Some(snapshot(&token[..split], b"", split as u64, 0)),
                None,
            );
            assert!(first["partial_stdout"]
                .as_str()
                .unwrap_or_default()
                .is_empty());
        }
        let complete = running_payload(
            1,
            LiveProcessState::Running,
            0,
            Some(snapshot(token, b"", token.len() as u64, 0)),
            None,
        );
        assert!(complete["partial_stdout"]
            .as_str()
            .is_some_and(|s| s.contains("[REDACTED:")));
        assert!(!complete
            .to_string()
            .contains("0123456789abcdefghijklmnopqrstuvwx"));
    }

    #[test]
    fn guided_marker_absent_across_publications() {
        let marker = "ghp_0123456789abcdefghijklmnopqrstuvwx";
        let raw = format!("token={marker}\n");
        let tail = snapshot(b"", raw.as_bytes(), 0, raw.len() as u64);
        let replay = partial_output::durable_text(&tail).expect("journal text");
        let live = running_payload(1, LiveProcessState::Running, 0, Some(tail), None);
        let error = error_output(format!("provider failed: {marker}"));
        for published in [live.to_string(), replay, error.stderr] {
            assert!(!published.contains(marker));
            assert!(published.contains("[REDACTED:"));
        }
    }

    #[test]
    fn guided_resume_event_allows_only_identity_and_revision() {
        use crate::approval::guided::{
            coordinator::Delegation, recovery::ResumeEvent, Observation,
        };
        use crate::gateway::security::store::guided::tests::{
            actor, context, fixture, origin, ready,
        };

        let (_dir, store) = fixture();
        let coordinator = context(&store, "step");
        let grant = coordinator
            .issue(&actor(&store, "alice"), Delegation::default())
            .unwrap();
        let (id, revision) = ready(&coordinator, &store, grant);
        assert!(coordinator.claim_for_test(id, revision, &origin()).is_ok());
        store.record_observation(id, Observation::Verified).unwrap();
        let events = store.pending_resumes().unwrap();
        // Keep the literal exhaustive so new publication fields require review.
        assert_eq!(
            events,
            vec![ResumeEvent {
                attempt: id,
                task: "root".into(),
                step: "step".into(),
                tenant: "tenant".into(),
                requester: "alice".into(),
                session: "session".into(),
                revision: revision + 2, // Submission and observation each advance once.
            }]
        );
    }

    #[test]
    fn partial_output_is_scrubbed_like_the_finished_path() {
        let raw = b"token=ghp_0123456789abcdefghijklmnopqrstuvwx\n";
        let v = running_payload(
            1,
            LiveProcessState::Running,
            0,
            Some(snapshot(raw, b"", raw.len() as u64, 0)),
            None,
        );
        let shown = v["partial_stdout"].as_str().expect("partial shown");
        assert!(
            !shown.contains("ghp_0123456789abcdefghijklmnopqrstuvwx"),
            "raw secret must not survive the scrub: {shown}"
        );
        assert!(shown.contains("[REDACTED:"), "redaction marker: {shown}");
    }

    /// ...and block-class material (which makes the FINISHED call fail closed)
    /// refuses the partial outright rather than handing back redacted text.
    /// The refusal is stated, not silent — silence would read as "no output".
    #[test]
    fn block_class_secret_withholds_the_partial_instead_of_redacting_it() {
        let raw = b"-----BEGIN RSA PRIVATE KEY-----\nMIIE...\n";
        let v = running_payload(
            1,
            LiveProcessState::Running,
            0,
            Some(snapshot(raw, b"", raw.len() as u64, 0)),
            None,
        );
        assert!(v.get("partial_stdout").is_none(), "must not render it");
        assert!(
            v["partial_withheld"]
                .as_str()
                .is_some_and(|s| s.contains("withheld")),
            "the skip must be stated in the result the model reads"
        );
        // Still a plain running status — the job itself is unaffected.
        assert_eq!(v["status"], "running");
        assert_eq!(v["bytes_so_far"]["stdout"], raw.len());
    }

    /// ANSI colour codes from a live build must be stripped on the partial path
    /// too — the finished path already does it, and a half-cleaned twin is how
    /// two views of one stream drift.
    #[test]
    fn partial_output_is_ansi_sanitized() {
        let raw = b"\x1b[32mok\x1b[0m\n";
        let v = running_payload(
            1,
            LiveProcessState::Running,
            0,
            Some(snapshot(raw, b"", raw.len() as u64, 0)),
            None,
        );
        assert_eq!(v["partial_stdout"], "ok\n");
    }

    fn bash(args: BashExecArgs) -> impl std::future::Future<Output = CodeExecOutput> {
        let tool = BashExecTool::new();
        async move { tool.call(args).await.expect("structured output, not Err") }
    }

    fn args_action(action: &str, id: Option<u64>) -> BashExecArgs {
        BashExecArgs {
            cmd: String::new(),
            working_dir: None,
            timeout_seconds: None,
            allow_network: false,
            allow_subprocess: false,
            extra_writable_paths: Vec::new(),
            background: false,
            monitor: None,
            yield_ms: None,
            process_action: Some(action.to_string()),
            process_id: id,
            cursor: None,
            justification: None,
        }
    }

    #[tokio::test]
    async fn poll_without_id_is_a_clear_error() {
        let out = bash(args_action("poll", None)).await;
        assert!(!out.success);
        assert!(
            out.stderr.contains("requires `process_id`"),
            "{}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn kill_without_id_is_a_clear_error() {
        let out = bash(args_action("kill", None)).await;
        assert!(!out.success);
        assert!(
            out.stderr.contains("requires `process_id`"),
            "{}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn unknown_action_is_rejected() {
        let out = bash(args_action("frobnicate", None)).await;
        assert!(!out.success);
        assert!(
            out.stderr.contains("unknown process_action"),
            "{}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn poll_unknown_id_reports_not_found() {
        let out = bash(args_action("poll", Some(u64::MAX))).await;
        assert!(!out.success);
        assert!(
            out.stderr.contains("no background process"),
            "{}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn wait_without_id_is_a_clear_error() {
        let out = bash(args_action("wait", None)).await;
        assert!(!out.success);
        assert!(
            out.stderr.contains("requires `process_id`"),
            "{}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn wait_unknown_id_reports_not_found() {
        // A bounded wait on an unknown id resolves immediately to NotFound
        // (no busy spin) — proves the wait branch is wired through `call`.
        let out = bash(args_action("wait", Some(u64::MAX))).await;
        assert!(!out.success);
        assert!(
            out.stderr.contains("no background process"),
            "{}",
            out.stderr
        );
    }

    /// A (repeat advisory): a byte-identical foreground shell command run
    /// twice in the same session is unflagged the first time and carries a
    /// repeat `advisory` the second — and it still executes both times
    /// (advisory only, never a gate). Unique ephemeral session keeps the
    /// process-global ledger isolated from other tests.
    #[tokio::test]
    async fn repeated_foreground_command_surfaces_advisory() {
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-repeat-advisory");
        SESSION_ID
            .scope(session, async {
                let tool = BashExecTool::new();
                let mk = || BashExecArgs {
                    cmd: "echo hi".to_string(),
                    working_dir: None,
                    timeout_seconds: None,
                    allow_network: false,
                    allow_subprocess: false,
                    extra_writable_paths: Vec::new(),
                    background: false,
                    monitor: None,
                    yield_ms: None,
                    process_action: None,
                    process_id: None,
                    cursor: None,
                    justification: None,
                };
                let first = tool.call(mk()).await.unwrap();
                assert!(first.advisory.is_none(), "first run is not a repeat");
                let second = tool.call(mk()).await.unwrap();
                let note = second.advisory.expect("second identical run is flagged");
                assert!(
                    note.contains("already ran this exact command"),
                    "advisory text: {note}"
                );
            })
            .await;
    }

    #[test]
    fn automation_log_error_preserves_sandbox_advisory() {
        let mut output = error_output("unchanged stderr");
        output.advisory = Some("sandbox.backend_unavailable: backend unavailable".into());
        note_automation_log_error(&mut output, std::io::ErrorKind::PermissionDenied);
        let note = output.advisory.unwrap();
        assert!(note.contains("sandbox.backend_unavailable"));
        assert!(note.contains("Automation log write failed"));
        assert!(note.starts_with("sandbox.backend_unavailable"));
        assert_eq!(output.stderr, "unchanged stderr");
    }

    #[tokio::test]
    async fn sandbox_advisory_precedes_repeat_in_foreground_bash() {
        use crate::sandbox::{SandboxCommand, SandboxError, SandboxOutput};

        struct Unavailable;
        #[async_trait]
        impl Sandbox for Unavailable {
            async fn execute(
                &self,
                _cmd: SandboxCommand,
            ) -> std::result::Result<SandboxOutput, SandboxError> {
                Err(SandboxError::BackendUnavailable {
                    platform: "macos",
                    reason: "unavailable".into(),
                })
            }
        }

        let session = crate::routing::session_key::SessionKey::ephemeral("bash-backend-repeat");
        SESSION_ID
            .scope(session, async {
                let tool = BashExecTool::new().with_sandbox(Arc::new(Unavailable));
                let args = || BashExecArgs {
                    background: false,
                    ..args_background("echo hi")
                };
                let first = tool.call(args()).await.unwrap().advisory.unwrap();
                let second = tool.call(args()).await.unwrap().advisory.unwrap();
                let code = "sandbox.backend_unavailable";
                assert!(first.starts_with(code));
                assert!(second.starts_with(&first));
                assert_eq!(second.matches(code).count(), 1);
                assert!(second.contains("already ran this exact command"));
            })
            .await;
    }

    #[tokio::test]
    async fn empty_cmd_without_action_errors() {
        let out = bash(BashExecArgs {
            cmd: String::new(),
            working_dir: None,
            timeout_seconds: None,
            allow_network: false,
            allow_subprocess: false,
            extra_writable_paths: Vec::new(),
            background: false,
            monitor: None,
            yield_ms: None,
            process_action: None,
            process_id: None,
            cursor: None,
            justification: None,
        })
        .await;
        assert!(!out.success);
        assert!(out.stderr.contains("`cmd` is required"), "{}", out.stderr);
    }

    #[tokio::test]
    async fn owned_worktree_rejects_detached_bash_before_job_creation() {
        use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace};

        let session = crate::routing::session_key::SessionKey::ephemeral("bash-owned-lifetime");
        SESSION_ID
            .scope(
                session,
                with_exec_workspace_binding(
                    Some(ExecWorkspace::worktree_fixture(
                        "/tmp/owned".into(),
                        "/tmp/source".into(),
                    )),
                    async {
                        let args = serde_json::from_value(serde_json::json!({
                            "cmd": "echo hi",
                            "background": true
                        }))
                        .unwrap();
                        let output = BashExecTool::new().call(args).await.unwrap();
                        assert!(!output.success && output.stdout.is_empty());
                        assert!(output.stderr.contains("cannot outlive an owned worktree"));
                        let listed = handle_process_action("list", None, None).await;
                        let jobs: serde_json::Value = serde_json::from_str(&listed.stdout).unwrap();
                        assert_eq!(jobs["processes"], serde_json::json!([]));
                    },
                ),
            )
            .await;
    }

    fn active_shell_output(stdout: &str) -> bool {
        serde_json::from_str::<serde_json::Value>(stdout).is_ok_and(|payload| {
            matches!(
                payload["status"].as_str(),
                Some("starting" | "running" | "stopping")
            )
        })
    }

    /// End-to-end background round-trip with no sandbox wired: the spawned task
    /// completes with `CodeExecTool`'s structured "sandbox not configured"
    /// error, which `poll` then surfaces verbatim. Scoped under a unique
    /// session so the process-global registry stays isolated from other tests.
    #[tokio::test]
    async fn background_spawn_then_poll_round_trips_output() {
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-bg-e2e");
        let out = SESSION_ID
            .scope(session.clone(), async {
                let tool = BashExecTool::new();
                // Spawn.
                let spawn = tool
                    .call(BashExecArgs {
                        cmd: "echo hi".to_string(),
                        working_dir: None,
                        timeout_seconds: None,
                        allow_network: false,
                        allow_subprocess: false,
                        extra_writable_paths: Vec::new(),
                        background: true,
                        monitor: None,
                        yield_ms: None,
                        process_action: None,
                        process_id: None,
                        cursor: None,
                        justification: None,
                    })
                    .await
                    .unwrap();
                assert!(spawn.success);
                let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
                let id = v["process_id"].as_u64().expect("process_id");

                // Poll until it finishes (the no-sandbox path returns instantly).
                for _ in 0..200 {
                    let polled = tool
                        .call(BashExecArgs {
                            cmd: String::new(),
                            working_dir: None,
                            timeout_seconds: None,
                            allow_network: false,
                            allow_subprocess: false,
                            extra_writable_paths: Vec::new(),
                            background: false,
                            monitor: None,
                            yield_ms: None,
                            process_action: Some("poll".to_string()),
                            process_id: Some(id),
                            cursor: None,
                            justification: None,
                        })
                        .await
                        .unwrap();
                    // While running the poll envelope reports status=running in
                    // stdout; once done, the captured tool output surfaces (here
                    // a structured error because no sandbox is wired).
                    if !active_shell_output(&polled.stdout) {
                        return polled;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                panic!("background process never completed");
            })
            .await;

        assert!(
            out.stderr.contains("sandbox not configured"),
            "poll should surface the captured task output verbatim: {}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn yield_keeps_foreground_execution_budget_and_returns_completion() {
        use crate::sandbox::{test_util::MockSandbox, SandboxOutput};
        let sandbox = MockSandbox::new(SandboxOutput {
            stdout: b"done\n".to_vec(),
            exit_code: Some(0),
            ..Default::default()
        });
        let tool = BashExecTool::new().with_sandbox(sandbox.clone());
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-yield-budget");
        SESSION_ID
            .scope(session, async {
                for (background, timeout_seconds) in [
                    (false, None),
                    (false, Some(600)),
                    (true, None),
                    (true, Some(u64::MAX)),
                ] {
                    let mut args = args_background("echo done");
                    args.background = background;
                    args.timeout_seconds = timeout_seconds;
                    args.yield_ms = Some(1_000);
                    let output = tool.call(args).await.unwrap();
                    assert_eq!(output.stdout.trim(), "done", "{output:?}");
                }
            })
            .await;
        let actual: Vec<_> = sandbox
            .calls
            .lock()
            .await
            .iter()
            .map(|cmd| cmd.timeout.unwrap().as_secs())
            .collect();
        assert_eq!(actual, [60, 170, 3600, 14400]);
    }

    #[tokio::test]
    async fn yield_rejects_invalid_values_and_management_before_effects() {
        let tool = BashExecTool::new();
        for requested in [0, 10_001] {
            let mut args = args_background("echo not run");
            args.yield_ms = Some(requested);
            let result = tool.call(args).await.unwrap();
            assert!(!result.success && result.stderr.contains("yield_ms"));
        }
        let mut args = args_action("list", None);
        args.yield_ms = Some(1);
        let result = tool.call(args).await.unwrap();
        assert!(!result.success && result.stderr.contains("yield_ms"));
    }

    /// A sandbox that writes into whatever live tail is in scope and then
    /// blocks until released — i.e. it behaves like a build that has printed
    /// its first lines but is nowhere near done.
    struct TeeThenBlockSandbox {
        release: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl Sandbox for TeeThenBlockSandbox {
        async fn execute(
            &self,
            _cmd: crate::sandbox::SandboxCommand,
        ) -> std::result::Result<crate::sandbox::SandboxOutput, crate::sandbox::SandboxError>
        {
            let tail = crate::sandbox::context::current_live_tail()
                .expect("the background spawner must re-enter LIVE_TAIL inside the spawned task");
            tail.push(crate::sandbox::LiveStream::Stdout, b"Compiling alephcore\n");
            self.release.notified().await;
            Ok(crate::sandbox::SandboxOutput {
                stdout: b"Finished\n".to_vec(),
                exit_code: Some(0),
                ..Default::default()
            })
        }

        async fn execute_controlled(
            &self,
            cmd: crate::sandbox::SandboxCommand,
            control: &crate::sandbox::shell_lifecycle::ShellLifecycle,
        ) -> std::result::Result<crate::sandbox::SandboxOutput, crate::sandbox::SandboxError>
        {
            control.spawn(|| Ok(()))?;
            control.ready();
            let result = tokio::select! {
                result = self.execute(cmd) => result,
                () = control.cancelled() => {
                    control.reaped(true);
                    return Err(crate::sandbox::SandboxError::ExecutionFailed("cancelled".into()));
                }
            };
            control.reaped(false);
            result
        }
    }

    /// The whole wire, end to end: `background: true` scopes a live tail inside
    /// the detached task (task-locals do not cross `tokio::spawn`), the sandbox
    /// sees it, the registry holds it, and `poll` renders a partial for a job
    /// that has NOT finished — the black box this change exists to open.
    #[tokio::test]
    async fn polling_a_still_running_background_job_shows_partial_output() {
        let release = Arc::new(tokio::sync::Notify::new());
        let sandbox: Arc<dyn Sandbox> = Arc::new(TeeThenBlockSandbox {
            release: release.clone(),
        });
        let tool = BashExecTool::new().with_sandbox(sandbox);
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-bg-partial");

        SESSION_ID
            .scope(session, async {
                let spawn = tool
                    .call(BashExecArgs {
                        cmd: "cargo build".to_string(),
                        working_dir: None,
                        timeout_seconds: None,
                        allow_network: false,
                        allow_subprocess: false,
                        extra_writable_paths: Vec::new(),
                        background: true,
                        monitor: None,
                        yield_ms: None,
                        process_action: None,
                        process_id: None,
                        cursor: None,
                        justification: None,
                    })
                    .await
                    .unwrap();
                let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
                let id = v["process_id"].as_u64().expect("process_id");

                // Poll until the detached task has reached the sandbox. The job
                // is still blocked, so this is a genuinely mid-run poll.
                let mut partial = None;
                for _ in 0..400 {
                    let polled = tool.call(args_action("poll", Some(id))).await.unwrap();
                    let v: serde_json::Value = serde_json::from_str(&polled.stdout).unwrap();
                    assert!(matches!(v["status"].as_str(), Some("starting" | "running")));
                    if v.get("partial_stdout").is_some() {
                        assert_eq!(
                            v["status"], "running",
                            "output must follow native readiness"
                        );
                        partial = Some(v);
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                let v = partial.expect("a running job must surface its output so far");
                assert_eq!(v["partial_stdout"], "Compiling alephcore\n");
                assert_eq!(v["bytes_so_far"]["stdout"], 20);

                // Release it: the final output takes over and the partial keys
                // are gone (the finished envelope is the authoritative answer).
                release.notify_one();
                for _ in 0..400 {
                    let polled = tool.call(args_action("poll", Some(id))).await.unwrap();
                    if !active_shell_output(&polled.stdout) {
                        assert_eq!(polled.exit_code, 0);
                        assert_eq!(polled.stdout, "Finished\n");
                        assert!(!polled.stdout.contains("partial_stdout"));
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                panic!("released job never completed");
            })
            .await;
    }

    /// Round-10 — a parked `wait` must come back when the user interjects.
    ///
    /// `wait` sleeps for up to `WAIT_MAX_TIMEOUT_SECS` (170 s). A mid-loop steer
    /// is written to the session log and the running loop reads that log at its
    /// next turn boundary — but this park *is* the turn, so without the steer
    /// arm the user's correction sits unread for the rest of the build while
    /// the client is told the send succeeded.
    ///
    /// Asserted on the consumer end and against a wall clock: the wait really
    /// returned early, it says why, and it says the process is untouched.
    /// Removing the `steer.steered()` arm makes this run the full 170 s and
    /// blow the 15 s bound.
    #[tokio::test]
    async fn a_steer_cuts_a_parked_process_wait_short() {
        use crate::routing::session_key::SessionKey;
        use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};

        let release = Arc::new(tokio::sync::Notify::new());
        let sandbox: Arc<dyn Sandbox> = Arc::new(TeeThenBlockSandbox {
            release: release.clone(),
        });
        let tool = BashExecTool::new().with_sandbox(sandbox);
        let session = SessionKey::ephemeral("bash-steer-wait");
        let turn = TurnContext {
            session_key: session.clone(),
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };

        SESSION_ID
            .scope(session.clone(), async {
                let spawn = tool
                    .call(BashExecArgs {
                        cmd: "cargo build".to_string(),
                        working_dir: None,
                        timeout_seconds: None,
                        allow_network: false,
                        allow_subprocess: false,
                        extra_writable_paths: Vec::new(),
                        background: true,
                        monitor: None,
                        yield_ms: None,
                        process_action: None,
                        process_id: None,
                        cursor: None,
                        justification: None,
                    })
                    .await
                    .unwrap();
                let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
                let id = v["process_id"].as_u64().expect("process_id");

                let steered = session.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    crate::session::steer_signal::note_steer(&steered);
                });

                // `TURN_CONTEXT` is what production scopes at the tool-dispatch
                // chokepoint, and it is where the watch reads its session.
                // Bounded, not merely measured: with the arm removed this parks
                // for its full 170 s, and a test that wedges costs the suite its
                // signal — a red test has to be red quickly.
                let out = tokio::time::timeout(
                    std::time::Duration::from_secs(15),
                    TURN_CONTEXT.scope(turn, handle_process_action("wait", Some(id), Some(170))),
                )
                .await
                .expect("a steered wait must not run out its window");

                let v: serde_json::Value = serde_json::from_str(&out.stdout)
                    .unwrap_or_else(|_| panic!("wait did not answer with a payload: {out:?}"));
                assert_eq!(
                    v["status"], "running",
                    "the job keeps running; only the wait ended"
                );
                let msg = v["message"].as_str().unwrap_or_default();
                assert!(
                    msg.contains("user sent new input"),
                    "the report must say WHY it came back early, or a 3-second wait \
                     reads as 'everything finished': {msg}"
                );
                assert!(
                    msg.contains("This wait did not cancel the process"),
                    "the report must distinguish ending the wait from cancelling the process: {msg}"
                );
                release.notify_one();
            })
            .await;
    }

    /// The other half of the same arm: with no `TURN_CONTEXT` (cron, internal
    /// runs, every other test in this file) the watch is inert and the wait
    /// must park normally. An inert arm that resolved immediately would turn
    /// every headless `wait` into a hot loop.
    #[tokio::test]
    async fn an_unscoped_process_wait_still_parks_for_its_window() {
        use crate::routing::session_key::SessionKey;

        let release = Arc::new(tokio::sync::Notify::new());
        let sandbox: Arc<dyn Sandbox> = Arc::new(TeeThenBlockSandbox {
            release: release.clone(),
        });
        let tool = BashExecTool::new().with_sandbox(sandbox);
        let session = SessionKey::ephemeral("bash-steer-inert");

        SESSION_ID
            .scope(session, async {
                let spawn = tool
                    .call(BashExecArgs {
                        cmd: "cargo build".to_string(),
                        working_dir: None,
                        timeout_seconds: None,
                        allow_network: false,
                        allow_subprocess: false,
                        extra_writable_paths: Vec::new(),
                        background: true,
                        monitor: None,
                        yield_ms: None,
                        process_action: None,
                        process_id: None,
                        cursor: None,
                        justification: None,
                    })
                    .await
                    .unwrap();
                let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
                let id = v["process_id"].as_u64().expect("process_id");

                let out = handle_process_action("wait", Some(id), Some(1)).await;
                let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
                assert_eq!(v["status"], "running");
                assert!(
                    v["message"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("No terminal result after waiting"),
                    "an unscoped wait must report its own timeout, not a steer: {}",
                    out.stdout
                );
                release.notify_one();
            })
            .await;
    }

    // ========================================================================
    // R5 completion announce — the producer half
    // ========================================================================

    /// Watches the global bus for `ProcessCompleted` events.
    ///
    /// Attached **before** the job is spawned: the announce is broadcast from
    /// the detached task the instant it settles, and a receiver that subscribes
    /// afterwards sees nothing — which would make every one of these tests pass
    /// for the wrong reason.
    struct CompletionWatch {
        rx: tokio::sync::broadcast::Receiver<crate::event::GlobalEvent>,
    }

    impl CompletionWatch {
        fn attach() -> Self {
            Self {
                rx: crate::event::GlobalBus::global().subscribe_broadcast(),
            }
        }

        /// Every completion announced for `id`, after draining the bus for
        /// `grace`. Drains for the whole window rather than returning on the
        /// first hit, because "exactly one" is the assertion that matters.
        async fn seen_for(
            &mut self,
            id: u64,
            grace: std::time::Duration,
        ) -> Vec<(String, crate::event::ProcessCompletionEvent)> {
            let deadline = std::time::Instant::now() + grace;
            let mut out = Vec::new();
            while std::time::Instant::now() < deadline {
                // Everything else is a non-event: `Closed` is impossible (the
                // bus holds the sender), `Lagged` only means other tests were
                // noisy, and the elapsed timeout is just an idle tick — all
                // three keep draining until the window is up.
                if let Ok(Ok(ev)) =
                    tokio::time::timeout(std::time::Duration::from_millis(20), self.rx.recv()).await
                {
                    if let crate::event::AlephEvent::ProcessCompleted(done) = &ev.event {
                        if done.process_id == id {
                            out.push((ev.source_session_id.clone(), done.clone()));
                        }
                    }
                }
            }
            out
        }
    }

    /// The gap this closes: a background job that finishes after the run which
    /// started it has ended used to reach nobody. One natural completion, one
    /// announce, addressed to the session that owns the job.
    ///
    /// RED without the broadcast in `spawn_background`: zero events.
    #[tokio::test]
    async fn a_session_scoped_job_announces_its_completion_exactly_once() {
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-announce-one");
        let mut watch = CompletionWatch::attach();

        let (id, seen) = SESSION_ID
            .scope(session.clone(), async {
                let tool = BashExecTool::new();
                let spawn = tool
                    .call(args_background("echo hi"))
                    .await
                    .expect("spawn succeeds");
                let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
                let id = v["process_id"].as_u64().expect("process_id");
                let seen = watch.seen_for(id, std::time::Duration::from_secs(2)).await;
                (id, seen)
            })
            .await;

        assert_eq!(
            seen.len(),
            1,
            "a natural completion must announce exactly once"
        );
        let (announced_to, done) = &seen[0];
        assert_eq!(
            announced_to,
            &session.to_key_string(),
            "the announce must be addressed with the session key the announcer parses, \
             not the registry's serialized owner label"
        );
        assert_eq!(done.process_id, id);
        assert!(
            done.command.contains("echo hi"),
            "the notice names the job: {}",
            done.command
        );
    }

    /// A killed job is the owner's own synchronous action — its outcome is
    /// already in that tool call's return, so announcing it would spend a whole
    /// parent turn telling a session about a job it had just stopped. The
    /// registry's `Killed` verdict also wins over any late natural completion,
    /// so there is nothing to announce even if the task got that far.
    #[tokio::test]
    async fn a_killed_job_announces_nothing() {
        let release = Arc::new(tokio::sync::Notify::new());
        let sandbox: Arc<dyn Sandbox> = Arc::new(TeeThenBlockSandbox {
            release: release.clone(),
        });
        let tool = BashExecTool::new().with_sandbox(sandbox);
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-announce-kill");
        let mut watch = CompletionWatch::attach();

        SESSION_ID
            .scope(session, async {
                let spawn = tool
                    .call(args_background("cargo build"))
                    .await
                    .expect("spawn succeeds");
                let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
                let id = v["process_id"].as_u64().expect("process_id");

                let killed = tool.call(args_action("kill", Some(id))).await.unwrap();
                assert!(
                    killed.stdout.contains("\"status\":\"stopping\""),
                    "{killed:?}"
                );

                release.notify_one();
                let seen = watch.seen_for(id, std::time::Duration::from_secs(1)).await;
                assert!(
                    seen.is_empty(),
                    "you asked for it to stop, so its outcome is not news: {seen:?}"
                );
            })
            .await;
    }

    /// No session means nobody to announce to. A CLI or library caller still
    /// gets the job, the registry entry and the poll face — it simply produces
    /// no event, because an event scoped to nothing has no addressee.
    #[tokio::test]
    async fn an_unscoped_job_announces_nothing() {
        let mut watch = CompletionWatch::attach();
        let tool = BashExecTool::new();

        let spawn = tool
            .call(args_background("echo hi"))
            .await
            .expect("spawn succeeds");
        let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
        let id = v["process_id"].as_u64().expect("process_id");

        // The job really does run and settle — this is not a test that passes
        // because nothing happened.
        let mut settled = false;
        for _ in 0..200 {
            if matches!(
                process_registry().poll(id, None),
                PollOutcome::Done(_) | PollOutcome::Killed
            ) {
                settled = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(
            settled,
            "the unscoped job must still reach a terminal state"
        );

        let seen = watch
            .seen_for(id, std::time::Duration::from_millis(500))
            .await;
        assert!(seen.is_empty(), "no session, no addressee: {seen:?}");
    }

    /// The label written into the registry and the journal is serde JSON, not
    /// `SessionKey::to_key_string()`. The boot handback is the one reader that
    /// has nothing but the label, so the two functions have to be inverses —
    /// and reaching for `from_key_string` there returns `None` for every row,
    /// which reads exactly like "this job had no session".
    #[tokio::test]
    async fn the_owner_label_round_trips_back_to_its_session_key() {
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-label-rt");
        let label = SESSION_ID
            .scope(session.clone(), async { session_label() })
            .await
            .expect("a scoped call has a label");

        assert_eq!(
            session_key_from_label(&label),
            Some(session.clone()),
            "session_label and session_key_from_label must be inverses"
        );
        assert!(
            crate::routing::session_key::SessionKey::from_key_string(&label).is_none(),
            "the label is NOT a key string; pinning this is what stops the boot \
             handback from silently deciding every recovered job is unowned"
        );
    }

    /// Spawn args for a background job.
    fn args_background(cmd: &str) -> BashExecArgs {
        BashExecArgs {
            cmd: cmd.to_string(),
            working_dir: None,
            timeout_seconds: None,
            allow_network: false,
            allow_subprocess: false,
            extra_writable_paths: Vec::new(),
            background: true,
            monitor: None,
            yield_ms: None,
            process_action: None,
            process_id: None,
            cursor: None,
            justification: None,
        }
    }

    /// Drive one background job (with the given explicit `timeout`) to
    /// completion through a `MockSandbox` and report the wall-clock timeout
    /// the inner `CodeExecTool` actually handed to the sandbox.
    async fn background_sandbox_timeout(explicit: Option<u64>) -> Option<std::time::Duration> {
        use crate::sandbox::test_util::MockSandbox;
        use crate::sandbox::{Sandbox, SandboxOutput};

        let mock = MockSandbox::new(SandboxOutput {
            stdout: b"ok\n".to_vec(),
            exit_code: Some(0),
            duration_ms: 1,
            ..Default::default()
        });
        let sandbox: crate::sync_primitives::Arc<dyn Sandbox> = mock.clone();
        let tool = BashExecTool::new().with_sandbox(sandbox);
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-bg-timeout");

        SESSION_ID
            .scope(session, async {
                let spawn = tool
                    .call(BashExecArgs {
                        cmd: "echo ok".to_string(),
                        working_dir: None,
                        timeout_seconds: explicit,
                        allow_network: false,
                        allow_subprocess: false,
                        extra_writable_paths: Vec::new(),
                        background: true,
                        monitor: None,
                        yield_ms: None,
                        process_action: None,
                        process_id: None,
                        cursor: None,
                        justification: None,
                    })
                    .await
                    .unwrap();
                let v: serde_json::Value = serde_json::from_str(&spawn.stdout).unwrap();
                let id = v["process_id"].as_u64().expect("process_id");
                // Poll until the detached task has invoked the sandbox + finished.
                for _ in 0..200 {
                    let polled = tool.call(args_action("poll", Some(id))).await.unwrap();
                    if !active_shell_output(&polled.stdout) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await;

        let calls = mock.calls.lock().await;
        calls.first().and_then(|c| c.timeout)
    }

    /// W5: every `process_action` face must reach the one journal resolver.
    ///
    /// A face left unwired keeps its own not-found arm, and bash reproduces
    /// verbatim the self-contradiction the sub-agent recovery module documents:
    /// `list` showing an id while `poll` on that same id insists it never
    /// existed. Each assertion names the face it is speaking for.
    #[tokio::test]
    async fn every_process_action_face_reaches_the_journal_resolver() {
        let _g = process_journal::test_gate();
        let tmp = tempfile::tempdir().unwrap();
        let session = crate::routing::session_key::SessionKey::ephemeral("bash-journal-faces");
        // Reconciliation raises the live allocator's floor. Reserve even the later
        // fixtures before the first reboot so concurrent jobs cannot claim them.
        let [lost_id, foreign_id, running_id, settled_id, failed_id] =
            process_registry().reserve_test_ids();

        SESSION_ID
            .scope(session, async {
                let owner = session_label().expect("the test runs inside a session scope");

                // A job the previous daemon left running...
                process_journal::enable_for_test(tmp.path().to_path_buf());
                process_journal::record_spawn(lost_id, "cargo build --release", Some(&owner));
                process_journal::disable_for_test();
                // ...and a fresh daemon booting over the same directory.
                process_journal::init_and_reconcile(tmp.path().to_path_buf());

                for face in ["poll", "wait", "kill"] {
                    let out = handle_process_action(face, Some(lost_id), Some(1)).await;
                    let v: serde_json::Value =
                        serde_json::from_str(&out.stdout).unwrap_or_else(|_| {
                            panic!("`{face}` did not answer with a payload: {out:?}")
                        });
                    assert_eq!(
                        v["status"], "interrupted_by_restart_liveness_unknown",
                        "`{face}` never reached the journal resolver: {}",
                        out.stdout
                    );
                    // The envelope has to be the `info_output` one: `error_output`
                    // stamps success:false / exit_code:-1, i.e. a verdict on the
                    // call the model is making right now.
                    assert!(out.success, "`{face}`: {}", out.stderr);
                    assert_eq!(out.exit_code, 0, "`{face}` used the failure envelope");
                    assert!(
                        out.stderr.is_empty(),
                        "`{face}` used the failure envelope: {}",
                        out.stderr
                    );
                }
                // `kill` additionally has to admit it did not kill anything.
                let killed = handle_process_action("kill", Some(lost_id), None).await;
                assert!(
                    killed.stdout.contains("kill was NOT attempted"),
                    "`kill` must state the skip, not imply success: {}",
                    killed.stdout
                );

                let listed = handle_process_action("list", None, None).await;
                let v: serde_json::Value = serde_json::from_str(&listed.stdout).unwrap();
                assert!(
                    v["recovered"]
                        .as_array()
                        .is_some_and(|rows| rows.iter().any(|r| r["process_id"] == lost_id)),
                    "`list` never reached the journal resolver: {}",
                    listed.stdout
                );

                // Scoping still holds on the recovered path: an id that exists
                // for somebody else is still an unknown id here.
                process_journal::enable_for_test(tmp.path().to_path_buf());
                process_journal::record_spawn(foreign_id, "sleep 9", Some("another-session"));
                let foreign = handle_process_action("poll", Some(foreign_id), None).await;
                assert!(
                    !foreign.success && foreign.stderr.contains("no background process"),
                    "another session's journaled job must stay invisible: {foreign:?}"
                );
                process_journal::disable_for_test();

                // A job whose pid the boot probe found STILL RUNNING: the row
                // says so, names the pid, and hands the model the stop
                // command — and `kill` on it kills nothing (U5).
                process_journal::enable_for_test(tmp.path().to_path_buf());
                process_journal::record_spawn(running_id, "sleep 300", Some(&owner));
                process_journal::record_child(running_id, std::process::id());
                process_journal::record_partial(running_id, "[stdout]\nbuilt 3 crates\n");
                process_journal::disable_for_test();
                process_journal::init_and_reconcile_with_probe(
                    tmp.path().to_path_buf(),
                    &|_, _| process_journal::Liveness::StillRunning,
                );
                let v: serde_json::Value = serde_json::from_str(
                    &handle_process_action("poll", Some(running_id), None)
                        .await
                        .stdout,
                )
                .unwrap();
                assert_eq!(
                    (&v["status"], &v["lost_with_restart"], &v["pid"]),
                    (
                        &serde_json::json!("still_running_unattached"),
                        &serde_json::json!(true),
                        &serde_json::json!(std::process::id())
                    ),
                    "{v}"
                );
                let advisory = v["advisory"].as_str().unwrap();
                assert!(
                    advisory.contains(&format!("pid {}", std::process::id())),
                    "{v}"
                );
                // The snapshot rides `recorded_output` once; the advisory
                // must not carry the same bytes a second time.
                assert!(
                    v["recorded_output"]
                        .as_str()
                        .is_some_and(|o| o.contains("built 3 crates"))
                        && !advisory.contains("built 3 crates"),
                    "{v}"
                );
                let k: serde_json::Value = serde_json::from_str(
                    &handle_process_action("kill", Some(running_id), None)
                        .await
                        .stdout,
                )
                .unwrap();
                let note = k["skipped"].as_str().unwrap();
                assert!(
                    note.contains("kill was NOT attempted")
                        && note.contains(v["stop_command"].as_str().unwrap()),
                    "{note}"
                );
                // A settled row stays byte-identical: no key, not `false`.
                process_journal::enable_for_test(tmp.path().to_path_buf());
                process_journal::record_spawn(settled_id, "echo", Some(&owner));
                process_journal::record_settled(settled_id, Verdict::Completed, Some(0), "", "");
                let settled = handle_process_action("poll", Some(settled_id), None).await;
                assert!(settled.success, "{settled:?}");
                let row: serde_json::Value = serde_json::from_str(&settled.stdout).unwrap();
                assert_eq!(row["status"], "completed", "{row}");
                assert!(row.get("lost_with_restart").is_none(), "{row}");

                // A legacy record has only untrusted text, even if it names a sandbox error.
                let text = "sandbox.backend_unavailable sandbox.unsupported_policy";
                process_journal::record_spawn(failed_id, "echo", Some(&owner));
                process_journal::record_settled(failed_id, Verdict::Completed, Some(-1), "", text);
                let failed = handle_process_action("poll", Some(failed_id), None).await;
                let row: serde_json::Value = serde_json::from_str(&failed.stdout).unwrap();
                assert!(row["recorded_output"].as_str().unwrap().contains(text));
                assert!(!row["advisory"].as_str().unwrap().contains("sandbox."));
                assert!(failed.advisory.is_none());
                process_journal::disable_for_test();
            })
            .await;
    }

    /// With the journal off (every test, every non-daemon binary) the four
    /// faces answer exactly as they did before it existed.
    #[tokio::test]
    async fn an_unknown_id_is_still_an_error_while_the_journal_is_off() {
        let _g = process_journal::test_gate();
        process_journal::disable_for_test();
        let out = bash(args_action("poll", Some(u64::MAX))).await;
        assert!(!out.success);
        assert!(
            out.stderr.contains("no background process"),
            "{}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn background_without_timeout_gets_generous_default() {
        // Regression: a backgrounded build with no explicit timeout must NOT
        // inherit the 60s foreground default (which would SIGKILL it early).
        let t = background_sandbox_timeout(None).await;
        assert_eq!(
            t,
            Some(std::time::Duration::from_secs(
                BACKGROUND_DEFAULT_TIMEOUT_SECS
            )),
            "background default should be the generous ceiling, not 60s"
        );
    }

    #[tokio::test]
    async fn background_honours_explicit_timeout() {
        // An explicit `timeout` always wins over the background default.
        let t = background_sandbox_timeout(Some(30)).await;
        assert_eq!(t, Some(std::time::Duration::from_secs(30)));
    }
}
