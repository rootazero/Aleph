//! The shell Aleph spawns — one probe, one answer.
//!
//! Two facts made this module necessary. First, the agent's shell used to be a
//! `const fn` returning `"bash"` on every platform, so on Windows the prompt's
//! `- **Shell**: bash` line was a claim about a binary that need not exist —
//! the same defect [`crate::utils::host`] documents one field over, where the
//! host name was read from a variable no service manager exports. Second, the
//! "prefer `pwsh`, fall back to `powershell`" ladder was hand-copied into four
//! call sites, so a fix to one could never reach the others.
//!
//! [`ResolvedShell::program`] is the **absolute** path, not the bare name: the
//! sandbox `env_clear()`s its children (`sandbox::platforms::windows::driver`),
//! so a child resolved through `PATH` is a child resolved through whatever
//! `PATH` we happened to pass, and on Windows we pass a rebuilt one.
//!
//! Cached for the process lifetime: a shell does not appear or vanish while the
//! daemon runs, and this sits on the per-turn prompt-assembly path
//! (`RuntimeContext::collect_in`) as well as every `code_exec` spawn.

use std::path::PathBuf;
use std::sync::OnceLock;

/// Threshold above which a `bash` script switches from `bash -c <script>` to
/// `bash -s` reading the script from stdin. Linux's `ARG_MAX` for a single
/// argv element (`MAX_ARG_STRLEN`) is typically 128 KiB; we keep a 4× margin to
/// leave room for the rest of the argv vector plus env.
///
/// PowerShell guards a different limit — see [`PWSH_STDIN_THRESHOLD`].
pub const STDIN_PIPE_THRESHOLD: usize = 32 * 1024;

/// Wrapped-script length above which a PowerShell call switches from
/// `-Command <script>` to a length-delimited script on stdin.
///
/// This defends a **different limit from [`STDIN_PIPE_THRESHOLD`]**, and the
/// two must not be merged. `CreateProcess` caps the entire command line at
/// 32,767 chars — the program path, every flag and the whole wrapped script
/// together — where the bash constant caps one argv element. 32 KiB of script
/// sits under the bash threshold and already over this one, so sharing a
/// number would fail in the unsafe direction.
///
/// MEASURED (`qa/winshell/run.sh length`): a bare spawn carried 32,320 chars
/// and failed at 32,384 with `ENAMETOOLONG`; prologue + epilogue + argv cost
/// 379 of the budget. The value below is far under that on purpose — under the
/// sandbox the same command line also carries
/// `sandbox-init-windows --policy <json> --`, whose JSON is unbounded from
/// here, so the true headroom is not knowable at this layer. Deliberately not
/// the limit itself.
pub const PWSH_STDIN_THRESHOLD: usize = 8 * 1024;

/// Statements prepended to every PowerShell script we run.
///
/// * `$ErrorActionPreference='Continue'` keeps bash-like semantics: one failing
///   statement does not abort the rest of the script.
/// * The two encoding lines are not belt-and-braces. MEASURED on Windows 11 /
///   pwsh 7.6, both invocation forms from one parent: the child's
///   `[Console]::OutputEncoding.CodePage` came back as the **parent console's**
///   code page both times (936 on that host — the number is the console's, not
///   a constant), and nothing about how we invoke it changes that. So
///   UTF-8 has to be *stated*; a child left alone writes the host ANSI page and
///   every non-ASCII byte we capture is mojibake. (An earlier reading of 65001
///   was taken from inside an already-prologued script, i.e. it measured this
///   line's own effect.)
/// * `$global:LASTEXITCODE=0` because [`PS_EPILOGUE`] reads it unconditionally
///   and it is undefined until the first native command runs.
///
/// Deliberately NOT here: `$PSStyle.OutputRendering = 'PlainText'`. pwsh 7 does
/// colourise its errors even with stderr redirected (MEASURED: 32-88 escape
/// sequences for one error; 5.1 emits none), which looks like a reason to add
/// it — but `tool_output::sanitize::sanitize_command_output` already strips
/// ANSI from all four output paths before the model sees anything. Adding it
/// would be a second mechanism for one fact, paid for on every command line.
const PS_PROLOGUE: &str = concat!(
    "$ErrorActionPreference='Continue'\n",
    // `try`/`catch` around the two encoding lines, ported from codex's
    // `UTF8_OUTPUT_PREFIX` (`shell-command/src/powershell.rs:12`). Assigning
    // `[Console]::OutputEncoding` throws in a host with no console attached,
    // and a terminating error in the prologue would take the user's whole
    // script with it — the prologue would kill the command it exists to make
    // readable. Mojibake is the worse-but-survivable outcome, so the failure
    // here has to be swallowed rather than propagated.
    "try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\n",
    "try { $OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\n",
    // AppContainer may allow the workspace but deny listing its ancestors.
    // A process-local drive resolves relative paths from the inherited OS cwd.
    "if ($env:ALEPH_SANDBOX -eq 'token' -and $PWD.ProviderPath -cne [Environment]::CurrentDirectory) {\n",
    "  $null = New-PSDrive -Name Aleph -PSProvider FileSystem -Root ([Environment]::CurrentDirectory) -ErrorAction Stop\n",
    "  Set-Location -LiteralPath 'Aleph:/' -ErrorAction Stop\n",
    "}\n",
    // Not wrapped: assigning a global cannot throw, and a `try` around it
    // would only suggest to the next reader that it can.
    "$global:LASTEXITCODE=0",
);

/// Statements appended to every PowerShell script we run, to give the caller a
/// POSIX-shaped exit code.
///
/// Without it a failing *native* child is invisible: MEASURED, `pwsh -Command
/// 'cmd /c exit 3'` exits **1**, not 3 — PowerShell reports "the pipeline
/// failed", and the child's own code survives only in `$LASTEXITCODE`.
///
/// Both values are captured into locals on the first two lines because reading
/// them later re-reads them: `$?` is the success of the *previous statement*,
/// so any statement of ours between the user's script and the test would answer
/// for itself instead of for the script.
const PS_EPILOGUE: &str = concat!(
    "$__aleph_ok=$?\n",
    "$__aleph_rc=$LASTEXITCODE\n",
    "if ($null -ne $__aleph_rc -and $__aleph_rc -ne 0) { exit $__aleph_rc }\n",
    "if ($__aleph_ok) { exit 0 }\n",
    "exit 1",
);

/// Prefix for the `cmd.exe` arm: without it the child writes in the host ANSI
/// code page and every non-ASCII byte we capture is mojibake.
const CMD_UTF8_PREFIX: &str = "chcp 65001>nul&";

/// A shell Aleph knows how to drive. The variant determines the argv shape —
/// see [`ShellKind::invocation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// POSIX `bash`. The only shell on non-Windows.
    Bash,
    /// PowerShell 7+ (`pwsh`), cross-platform, preferred on Windows.
    Pwsh,
    /// Windows PowerShell 5.1 (`powershell`), present on every Windows host.
    WindowsPowerShell,
    /// `cmd.exe` — the floor, reached only if neither PowerShell resolves.
    Cmd,
}

/// Read exactly the UTF-8 script prefix, leaving the pipe open for the job.
/// `-Command -` would parse later input as commands and requires EOF. The
/// explicit loop also works on Windows PowerShell, which lacks ReadExactly.
/// Return the script block from a child scope so its reader locals are gone
/// before the outer call operator runs the script.
fn powershell_stdin_command(bytes: usize) -> String {
    format!(
        r#"& (& {{
$ErrorActionPreference = 'Stop'
$stream = [Console]::OpenStandardInput()
$scriptBytes = [byte[]]::new({bytes})
$offset = 0
while ($offset -lt $scriptBytes.Length) {{
    $read = $stream.Read($scriptBytes, $offset, $scriptBytes.Length - $offset)
    if ($read -eq 0) {{ throw 'Incomplete PowerShell script' }}
    $offset += $read
}}
[scriptblock]::Create([Text.Encoding]::UTF8.GetString($scriptBytes))
}})"#
    )
}

impl ShellKind {
    /// The bare program name. Doubles as the human/prompt label, so
    /// [`ResolvedShell::label`] is derived from this rather than spelled a
    /// second time.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Pwsh => "pwsh",
            Self::WindowsPowerShell => "powershell",
            Self::Cmd => "cmd",
        }
    }

    /// The `(args, stdin)` pair for running `script` under this shell. The
    /// program itself is [`ResolvedShell::program`].
    ///
    /// The PowerShell arms wrap the script in `PS_PROLOGUE` / `PS_EPILOGUE`
    /// joined with **newlines, never `;`** — a script whose last line is a `#`
    /// comment would swallow a `;`-joined epilogue and silently lose the exit
    /// code (pinned by `trailing_comment_cannot_swallow_the_epilogue`).
    ///
    /// Both families branch on size, for **different limits** — which is why
    /// they do not share a constant. `Bash` guards Linux's per-argv-element
    /// `MAX_ARG_STRLEN` ([`STDIN_PIPE_THRESHOLD`]); PowerShell guards
    /// `CreateProcess`'s cap on the *whole command line*
    /// ([`PWSH_STDIN_THRESHOLD`]), which also counts the program path, our
    /// flags, the prologue and the epilogue. A single constant would be wrong
    /// in the unsafe direction: 32 KiB of script is under the bash threshold
    /// and already over the Windows one.
    ///
    /// The PowerShell stdin form reads only the wrapper and script bytes.
    /// Interactive input follows them on the same pipe.
    ///
    /// Why a threshold far below the measured ceiling rather than just under
    /// it: `qa/winshell/run.sh length` puts a bare spawn's largest carried
    /// script at 32,320 chars, but that is the ceiling for THIS argv. Under the
    /// sandbox the real command line also carries
    /// `sandbox-init-windows --policy <json> --`, and that JSON policy is
    /// unbounded from here — so the headroom a caller actually has is not
    /// knowable at this layer. The threshold is set low enough that the
    /// difference cannot matter instead of tracking a number it cannot see.
    #[must_use]
    pub fn invocation(&self, script: &str) -> (Vec<String>, Option<Vec<u8>>) {
        match self {
            Self::Bash => {
                if script.len() > STDIN_PIPE_THRESHOLD {
                    (vec!["-s".to_string()], Some(script.as_bytes().to_vec()))
                } else {
                    (vec!["-c".to_string(), script.to_string()], None)
                }
            }
            // No `-ExecutionPolicy Bypass`: it is irrelevant to `-Command`
            // (which never loads a script file) and would match our own
            // `win_execution_policy_bypass` rule in
            // `sandbox::command_policy::rules`. Likewise no `-EncodedCommand`,
            // which `win_encoded_command` warns on.
            Self::Pwsh | Self::WindowsPowerShell => {
                // A PATH shim may lead to an older host. Check in the selected
                // process before any user code, without a second launch.
                let require_version = if cfg!(windows) && *self == Self::Pwsh {
                    "if ($PSVersionTable.PSVersion.Major -ne 7) { [Console]::Error.WriteLine('PowerShell 7 is required'); exit 1 }\n"
                } else {
                    ""
                };
                let wrapped = format!("{PS_PROLOGUE}\n{require_version}{script}\n{PS_EPILOGUE}");
                let mut args = vec![
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-Command".to_string(),
                ];
                // The wrapped length is what the command line has to carry, so
                // that — not the caller's `script` — is what the threshold is
                // measured against.
                if wrapped.len() > PWSH_STDIN_THRESHOLD {
                    args.push(powershell_stdin_command(wrapped.len()));
                    (args, Some(wrapped.into_bytes()))
                } else {
                    args.push(wrapped);
                    (args, None)
                }
            }
            // `/D` skips AutoRun registry commands (a per-machine hook we must
            // not inherit); `/S` fixes the quote-stripping rule so the script
            // is taken verbatim.
            Self::Cmd => (
                vec![
                    "/D".to_string(),
                    "/S".to_string(),
                    "/C".to_string(),
                    format!("{CMD_UTF8_PREFIX}{script}"),
                ],
                None,
            ),
        }
    }
}

/// A shell resolved on this host.
#[derive(Debug, Clone)]
pub struct ResolvedShell {
    /// Which shell it is — decides the argv shape.
    pub kind: ShellKind,
    /// Absolute path when resolution succeeded, the bare name as the P7 floor.
    pub program: PathBuf,
    /// Short name for humans and for the prompt's environment envelope.
    pub label: String,
}

impl ResolvedShell {
    fn new(kind: ShellKind, program: PathBuf) -> Self {
        Self {
            kind,
            program,
            label: kind.label().to_string(),
        }
    }

    /// P7 floor: nothing resolved, so hand back the bare name and let the
    /// spawn produce the OS's own "not found" instead of panicking here.
    fn bare(kind: ShellKind) -> Self {
        Self::new(kind, PathBuf::from(kind.label()))
    }

    #[must_use]
    pub fn invocation(&self, script: &str) -> (Vec<String>, Option<Vec<u8>>) {
        self.kind.invocation(script)
    }

    #[must_use]
    pub fn program_string(&self) -> String {
        self.program.to_string_lossy().into_owned()
    }
}

static AGENT_SHELL: OnceLock<ResolvedShell> = OnceLock::new();
static PWSH: OnceLock<Option<ResolvedShell>> = OnceLock::new();
static WINDOWS_POWERSHELL: OnceLock<Option<ResolvedShell>> = OnceLock::new();

/// Is this a Microsoft Store *alias* rather than a real installed program?
///
/// `%LOCALAPPDATA%\Microsoft\WindowsApps` holds zero-byte reparse points that
/// `which` resolves happily and that then behave nothing like the program they
/// name. Two ways they bite us, both measured on this host:
///
/// * `python3` there exits **49** with no output — so `code_exec{python}`
///   reports a failure the model cannot act on, for a Python that was never run.
/// * A Store PowerShell is not readable by a restricted-token child, which is
///   exactly what `sandbox::platforms::windows` spawns.
///
/// codex carries the same guard (`shell_detect.rs:137`,
/// `is_inaccessible_windows_apps_powershell_path`); it is here for both
/// PowerShell and Python because one predicate is cheaper to keep true than two.
#[cfg(windows)]
fn is_windows_apps_alias(path: &std::path::Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("WindowsApps"))
    })
}

/// Inspect the version resource without running a PATH candidate during discovery.
#[cfg(windows)]
fn is_powershell_7(path: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FFI_SIGNATURE,
        VS_FIXEDFILEINFO,
    };

    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: name is NUL-terminated. The buffer holds the reported number of
    // bytes and remains live while the root version record points into it.
    unsafe {
        let size = GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return false;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(name.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0 {
            return false;
        }
        let mut record = std::ptr::null_mut();
        let mut len = 0;
        if VerQueryValueW(
            data.as_ptr().cast(),
            windows_sys::core::w!("\\"),
            &mut record,
            &mut len,
        ) == 0
            || record.is_null()
            || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>()
        {
            return false;
        }
        let info = record.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        info.dwSignature == VS_FFI_SIGNATURE as u32 && info.dwFileVersionMS >> 16 == 7
    }
}

#[cfg(windows)]
fn locate_windows(
    kind: ShellKind,
    path: Option<&std::ffi::OsStr>,
    install_root: &std::path::Path,
) -> Option<ResolvedShell> {
    let installed = match kind {
        ShellKind::Pwsh => install_root.join(r"PowerShell\7\pwsh.exe"),
        ShellKind::WindowsPowerShell => {
            install_root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
        }
        ShellKind::Cmd => install_root.join(r"System32\cmd.exe"),
        ShellKind::Bash => return None,
    };
    let filename = format!("{}.exe", kind.label());
    path.into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(&filename))
        .chain(std::iter::once(installed))
        .find(|p| {
            p.is_absolute()
                && !is_windows_apps_alias(p)
                && p.is_file()
                && (kind != ShellKind::Pwsh || is_powershell_7(p))
        })
        .map(|program| ResolvedShell::new(kind, program))
}

#[cfg(windows)]
fn locate(kind: ShellKind) -> Option<ResolvedShell> {
    let (key, default) = match kind {
        ShellKind::Pwsh => ("ProgramFiles", r"C:\Program Files"),
        _ => ("SystemRoot", r"C:\Windows"),
    };
    let root = std::env::var_os(key)
        .map(PathBuf::from)
        .unwrap_or_else(|| default.into());
    locate_windows(kind, std::env::var_os("PATH").as_deref(), &root)
}

#[cfg(not(windows))]
fn locate(kind: ShellKind) -> Option<ResolvedShell> {
    which::which(kind.label())
        .ok()
        .map(|program| ResolvedShell::new(kind, program))
}

/// The `name` Aleph should spawn on this Unix host: the first match on
/// `path_var` that the OS sandbox can execute, else the first match at all.
///
/// First-on-`PATH` alone is wrong here. With Homebrew ahead of the system dirs,
/// `bash` resolved to `/opt/homebrew/bin/bash` — a symlink seatbelt refuses to
/// read at `execvp` — so every `bash` tool call exited 71 before printing a
/// byte, and `python3` did the same for any Homebrew / venv interpreter. The
/// roots come from the driver's own list ([`aleph_sandbox_provider_ipc::platform::exec_read_roots`]),
/// not a copy of it. The system directories are tried even when `path_var`
/// lacks them: the sandbox is the one constraint, the server's `PATH` is not.
///
/// The fallback keeps the old answer where no runnable candidate exists (P7):
/// the spawn then reports the OS's own refusal, as it did before. The price of
/// the preference is that the agent gets the system build over a newer one the
/// user installed — `/bin/bash` is 3.2 on macOS — which is the build the
/// sandbox was ever able to run.
#[cfg(not(windows))]
fn locate_runnable(name: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    let on_path: Vec<PathBuf> = which::which_in_all(name, path_var, cwd)
        .map(Iterator::collect)
        .unwrap_or_default();
    pick_runnable(
        &on_path,
        name,
        aleph_sandbox_provider_ipc::platform::exec_read_roots(),
    )
}

/// [`locate_runnable`]'s decision, over explicit candidates and roots.
///
/// A candidate counts only if BOTH its own path and its canonical path lie
/// under a root: seatbelt checks the path as spelled (a symlink is read at
/// exec), and the loader then works from the file it lands on. The mode is
/// checked here too — `which` filtered the `PATH` hits, the root candidates
/// are this function's own.
#[cfg(not(windows))]
fn pick_runnable(on_path: &[PathBuf], name: &str, roots: &[&str]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let under_roots = |p: &std::path::Path| roots.iter().any(|root| p.starts_with(root));
    let runnable = |p: &PathBuf| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            && under_roots(p)
            && std::fs::canonicalize(p).is_ok_and(|real| under_roots(&real))
    };
    on_path
        .iter()
        .cloned()
        .chain(
            roots
                .iter()
                .map(|root| std::path::Path::new(root).join(name)),
        )
        .find(runnable)
        .or_else(|| on_path.first().cloned())
}

/// PowerShell 7 (`pwsh`) if it is installed.
pub fn pwsh() -> Option<&'static ResolvedShell> {
    PWSH.get_or_init(|| locate(ShellKind::Pwsh)).as_ref()
}

/// Windows PowerShell 5.1 (`powershell`) if it is installed.
pub fn windows_powershell() -> Option<&'static ResolvedShell> {
    WINDOWS_POWERSHELL
        .get_or_init(|| locate(ShellKind::WindowsPowerShell))
        .as_ref()
}

/// The best available PowerShell host, or `None` on a machine with neither.
///
/// Distinct from [`resolve`]: this never degrades to `cmd`, because its callers
/// pass PowerShell-only argv (`-NoProfile -File`, `-Command`) that `cmd` would
/// misread as file names.
pub fn powershell_host() -> Option<&'static ResolvedShell> {
    pwsh().or_else(windows_powershell)
}

/// `cmd.exe`, preferring the OS's own answer in `%COMSPEC%` over a `PATH` walk.
#[cfg(windows)]
fn cmd_shell() -> Option<ResolvedShell> {
    if let Some(path) = std::env::var_os("COMSPEC").map(PathBuf::from) {
        if path.is_absolute() && path.is_file() {
            return Some(ResolvedShell::new(ShellKind::Cmd, path));
        }
    }
    locate(ShellKind::Cmd)
}

/// The shell the agent's `bash` / `code_exec` tool runs under, resolved once.
///
/// Windows order is `pwsh` → `powershell` → `cmd`: PowerShell 7 first because
/// it is the one shell whose behaviour matches its cross-platform
/// documentation (5.1 aliases `curl`/`wget` to `Invoke-WebRequest`, so scripts
/// written for a POSIX-ish shell misbehave in ways that read as our bug).
/// Unix takes the first `bash` the OS sandbox can run (`locate_runnable`).
pub fn resolve() -> &'static ResolvedShell {
    AGENT_SHELL.get_or_init(|| {
        #[cfg(windows)]
        {
            let pwsh_resolved = powershell_host().is_some();
            powershell_host()
                .cloned()
                .or_else(|| {
                    if !pwsh_resolved {
                        tracing::warn!(
                            "utils::shell: no PowerShell resolved on PATH; \
                             falling back to cmd.exe ladder"
                        );
                    }
                    cmd_shell()
                })
                .or_else(|| {
                    tracing::warn!(
                        "utils::shell: neither PowerShell nor cmd resolved; \
                         spawn will fail with ENOENT until one is installed"
                    );
                    None
                })
                // Neither PowerShell nor cmd on a Windows box is not a state we
                // can repair; name the one we would have preferred so the error
                // the spawn raises says something useful.
                .unwrap_or_else(|| ResolvedShell::bare(ShellKind::Pwsh))
        }
        #[cfg(not(windows))]
        {
            resolve_in(std::env::var_os("PATH").as_deref())
        }
    })
}

/// [`resolve`]'s Unix answer for an explicit `PATH`, uncached — the seam the
/// live seatbelt test drives with a `PATH` it built.
#[cfg(not(windows))]
pub(crate) fn resolve_in(path_var: Option<&std::ffi::OsStr>) -> ResolvedShell {
    locate_runnable(ShellKind::Bash.label(), path_var)
        .map(|program| ResolvedShell::new(ShellKind::Bash, program))
        .unwrap_or_else(|| ResolvedShell::bare(ShellKind::Bash))
}

/// A resolved interpreter: the program to spawn plus any args that must
/// precede the caller's own (`py` needs `-3` before `-c`).
#[derive(Debug, Clone)]
pub struct ResolvedInterpreter {
    /// Absolute path when resolution succeeded, the bare name as the P7 floor.
    pub program: PathBuf,
    /// Args inserted before the caller's — empty for every candidate but `py`.
    pub leading: Vec<String>,
}

static PYTHON3: OnceLock<ResolvedInterpreter> = OnceLock::new();

/// The Python 3 this host actually has.
///
/// `"python3"` was hardcoded for every platform, and on Windows that is the
/// wrong name: python.org ships `python.exe` and the `py` launcher, and the
/// only `python3` most Windows boxes have on `PATH` is the Store alias, which
/// exits 49 without running anything (`is_windows_apps_alias`). So
/// `code_exec{language:"python"}` reported a failure for a Python that was
/// never started.
///
/// Windows order is `py -3` (the official launcher, and the one name that
/// stays right across installs) → `python` → `python3`. Unix takes the first
/// `python3` the OS sandbox can run (`locate_runnable`). When nothing
/// resolves we fall back to `python3` rather than inventing a new error: the
/// caller then gets exactly the "not found" it got before, instead of a
/// message that only this round would explain.
pub fn python3() -> &'static ResolvedInterpreter {
    PYTHON3.get_or_init(|| {
        #[cfg(windows)]
        {
            for (name, leading) in [("py", &["-3"][..]), ("python", &[]), ("python3", &[])] {
                if let Ok(program) = which::which(name) {
                    if !is_windows_apps_alias(&program) {
                        return ResolvedInterpreter {
                            program,
                            leading: leading.iter().map(|s| (*s).to_string()).collect(),
                        };
                    }
                }
            }
            bare_python3()
        }
        #[cfg(not(windows))]
        {
            python3_in(std::env::var_os("PATH").as_deref())
        }
    })
}

/// [`python3`]'s Unix answer for an explicit `PATH`, uncached — the seam the
/// live seatbelt test drives with a `PATH` it built.
#[cfg(not(windows))]
pub(crate) fn python3_in(path_var: Option<&std::ffi::OsStr>) -> ResolvedInterpreter {
    locate_runnable("python3", path_var).map_or_else(bare_python3, |program| ResolvedInterpreter {
        program,
        leading: Vec::new(),
    })
}

fn bare_python3() -> ResolvedInterpreter {
    ResolvedInterpreter {
        program: PathBuf::from("python3"),
        leading: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_resolution() {
        let shell = resolve();
        assert_eq!(shell.kind, ShellKind::Pwsh);
        assert_eq!(shell.program, pwsh().unwrap().program);
        let (args, _) = shell.invocation("$PSVersionTable.PSVersion.Major");
        let output = std::process::Command::new(&shell.program)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        let major: u32 = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(major, 7);
    }

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_uses_process_cwd_when_provider_location_drifted() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("工作 [space]");
        std::fs::create_dir(&cwd).unwrap();
        let shell = pwsh().unwrap();
        let (mut args, _) = shell.invocation(
            "Set-Content -LiteralPath './marker' -Value 'written' -NoNewline -ErrorAction Stop",
        );
        args[3].insert_str(0, "Set-Location ..\n");
        let output = std::process::Command::new(&shell.program)
            .args(args)
            .current_dir(&cwd)
            .env("ALEPH_SANDBOX", "token")
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        assert!(!root.path().join("marker").exists());
        assert_eq!(
            std::fs::read_to_string(cwd.join("marker")).unwrap(),
            "written"
        );
    }

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_missing_explicit_pwsh() {
        let root = tempfile::tempdir().unwrap();
        let alias = root.path().join("WindowsApps");
        std::fs::create_dir(&alias).unwrap();
        let seven = &pwsh().unwrap().program;
        std::fs::copy(seven, alias.join("pwsh.exe")).unwrap();
        std::fs::write(root.path().join("powershell.exe"), []).unwrap();
        let path = std::env::join_paths([alias.as_path(), root.path()]).unwrap();
        let find = |kind| locate_windows(kind, Some(&path), root.path());
        assert!(find(ShellKind::Pwsh).is_none());
        assert_eq!(
            find(ShellKind::WindowsPowerShell).unwrap().label,
            "powershell"
        );
        let installed = root.path().join(r"PowerShell\7\pwsh.exe");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::copy(seven, &installed).unwrap();
        assert_eq!(find(ShellKind::Pwsh).unwrap().program, installed);
        let portable = root.path().join("pwsh.exe");
        std::fs::copy(seven, &portable).unwrap();
        assert_eq!(find(ShellKind::Pwsh).unwrap().program, portable);
    }

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_skips_wrong_major_before_fallback() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let later = root.path().join("later");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&later).unwrap();
        let path = std::env::join_paths([&first, &later]).unwrap();
        let find = |kind| locate_windows(kind, Some(&path), root.path());
        let old = windows_powershell().cloned().or_else(cmd_shell).unwrap();
        std::fs::copy(&old.program, first.join("pwsh.exe")).unwrap();
        std::fs::write(first.join("powershell.exe"), []).unwrap();
        let seven = &pwsh().unwrap().program;
        let portable = later.join("pwsh.exe");
        std::fs::copy(seven, &portable).unwrap();
        assert_eq!(find(ShellKind::Pwsh).unwrap().program, portable);
        std::fs::write(portable, []).unwrap();
        assert!(find(ShellKind::Pwsh).is_none());
        assert_eq!(
            find(ShellKind::WindowsPowerShell).unwrap().label,
            "powershell"
        );
        let installed = root.path().join(r"PowerShell\7\pwsh.exe");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::copy(seven, &installed).unwrap();
        assert_eq!(find(ShellKind::Pwsh).unwrap().program, installed);
    }

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_long_script_isolates_reader_variables() {
        let script = "if ($stream -or $scriptBytes -or $offset -or $read) { exit 23 }\n'clean'";
        for shell in [pwsh().unwrap()].into_iter().chain(windows_powershell()) {
            for size in [0, PWSH_STDIN_THRESHOLD] {
                let (args, stdin) = shell.invocation(&format!("# {}\n{script}", "x".repeat(size)));
                assert_eq!(stdin.is_some(), size != 0);
                let output = run_piped(shell, &args, &stdin.unwrap_or_default());
                assert_eq!(output.status.code(), Some(0));
                assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "clean");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_wrong_major_rejects_before_script() {
        let Some(legacy) = windows_powershell() else {
            return;
        };
        let (args, _) = ShellKind::Pwsh.invocation("'must not run'");
        let output = std::process::Command::new(&legacy.program)
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("PowerShell 7 is required"));
    }

    #[cfg(windows)]
    fn run_piped(shell: &ResolvedShell, args: &[String], input: &[u8]) -> std::process::Output {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(&shell.program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_long_script() {
        let script = format!(
            "# {}\nif ([Console]::ReadLine() -eq 'continue') {{\n 'Aleph 终端 🌱'\n}}\ncmd.exe /d /c exit 23",
            "长".repeat(36_000)
        );
        for shell in [pwsh().unwrap()].into_iter().chain(windows_powershell()) {
            let (args, stdin) = shell.invocation(&script);
            let mut input = stdin.unwrap();
            assert!(std::str::from_utf8(&input).unwrap().contains(&script));
            input.extend_from_slice(b"continue\n");
            let output = run_piped(shell, &args, &input);
            let exit_code = output.status.code().unwrap();
            assert_eq!(exit_code, 23);
            let stdout = String::from_utf8(output.stdout).unwrap();
            let line = stdout.trim();
            assert_eq!(line, "Aleph 终端 🌱");
        }
    }

    #[cfg(windows)]
    #[test]
    fn shell_policy_windows_short_read_does_not_execute() {
        let shell = pwsh().unwrap();
        let script = format!("'must not run'\n# {}", "x".repeat(PWSH_STDIN_THRESHOLD));
        let (args, stdin) = shell.invocation(&script);
        let input = stdin.unwrap();
        let output = run_piped(shell, &args, &input[..input.len() - 1]);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }

    /// The prompt shows `label`; the sandbox spawns `program`. If they can name
    /// different binaries the environment envelope is lying, so pin that the
    /// label is exactly the resolved file's stem (and the bare-name floor is
    /// trivially its own stem).
    #[test]
    fn label_is_the_stem_of_the_resolved_program() {
        let shell = resolve();
        let stem = shell
            .program
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert_eq!(stem, shell.label, "prompt label must name the spawned file");
    }

    #[cfg(windows)]
    #[test]
    fn resolve_prefers_pwsh_when_present() {
        if pwsh().is_some() {
            assert_eq!(resolve().kind, ShellKind::Pwsh);
            assert!(
                resolve().program.is_absolute(),
                "program must survive a child with a different PATH"
            );
        } else {
            // Still an assertion, not a skip — and a falsifiable one: `Pwsh` is
            // reachable here only through the bare-name floor, which means the
            // ladder skipped a `powershell` / `cmd` that does exist. Listing all
            // three variants instead would be a predicate that cannot go red.
            assert_ne!(
                resolve().kind,
                ShellKind::Pwsh,
                "pwsh is not installed, so it must not have been selected"
            );
        }
    }

    // The argv-shape tests below build the kind from a literal so they run on
    // every platform — they are about the contract, not about what is installed.

    #[test]
    fn bash_argv_shape() {
        let (args, stdin) = ShellKind::Bash.invocation("echo hi");
        assert_eq!(args, vec!["-c".to_string(), "echo hi".to_string()]);
        assert!(stdin.is_none());

        let big = "x".repeat(STDIN_PIPE_THRESHOLD + 1);
        let (args, stdin) = ShellKind::Bash.invocation(&big);
        assert_eq!(args, vec!["-s".to_string()]);
        assert_eq!(stdin.as_deref(), Some(big.as_bytes()));
    }

    #[test]
    fn powershell_argv_shape() {
        for kind in [ShellKind::Pwsh, ShellKind::WindowsPowerShell] {
            let (args, stdin) = kind.invocation("Write-Output hi");
            assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
            assert!(stdin.is_none(), "a small script stays on the command line");
            let wrapped = &args[3];
            assert!(wrapped.starts_with(PS_PROLOGUE));
            assert!(wrapped.ends_with(PS_EPILOGUE));
            assert!(wrapped.contains("Write-Output hi"));
            // Neither flag may appear: both match a rule of our own hard filter.
            assert!(!wrapped.contains("-EncodedCommand"));
            assert!(!args.iter().any(|a| a == "-ExecutionPolicy"));
        }
    }

    /// A script too big for `CreateProcess`'s command-line cap must move to
    /// stdin rather than fail at spawn with `ENAMETOOLONG` — an error that
    /// names a file the caller never mentioned.
    ///
    /// Goes red if the pwsh arm stops branching, if it branches on the raw
    /// `script` instead of the wrapped text (the wrapper is what the command
    /// line carries), or if the two thresholds are merged: `PWSH_STDIN` is a
    /// quarter of `STDIN_PIPE`, so a script between them proves this arm is
    /// not reading the bash constant.
    #[test]
    fn a_large_powershell_script_moves_to_stdin() {
        let big = "x".repeat(PWSH_STDIN_THRESHOLD + 1);
        assert!(
            big.len() < STDIN_PIPE_THRESHOLD,
            "the sample must sit BETWEEN the two thresholds or it proves nothing \
             about which one the pwsh arm reads",
        );

        for kind in [ShellKind::Pwsh, ShellKind::WindowsPowerShell] {
            let (args, stdin) = kind.invocation(&big);
            assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-Command"]);
            assert!(!args[3].contains(&big));

            let piped = String::from_utf8(stdin.expect("script must ride on stdin"))
                .expect("the wrapped script is UTF-8");
            // Same wrapper as the command-line form: the prologue and epilogue
            // are the contract, not an artefact of how the script is delivered.
            assert_eq!(args[3], powershell_stdin_command(piped.len()));
            assert!(piped.starts_with(PS_PROLOGUE));
            assert!(piped.ends_with(PS_EPILOGUE));
            assert!(piped.contains(&big));
        }
    }

    /// A `;`-joined epilogue would land inside the user's trailing comment and
    /// never run, so the exit code would silently revert to PowerShell's own
    /// (MEASURED: 1 for any failing native child, whatever its real code).
    #[test]
    fn trailing_comment_cannot_swallow_the_epilogue() {
        let (args, _) = ShellKind::Pwsh.invocation("Write-Output ok # trailing comment");
        let wrapped = &args[3];
        let epilogue_at = wrapped
            .find(PS_EPILOGUE)
            .expect("epilogue must be present verbatim");
        assert!(
            wrapped[..epilogue_at].ends_with('\n'),
            "epilogue must start on its own line, not after a `;`"
        );
        assert!(!wrapped.contains("comment;"));
    }

    #[test]
    fn cmd_argv_shape() {
        let (args, stdin) = ShellKind::Cmd.invocation("echo hi");
        assert_eq!(args[..3], ["/D", "/S", "/C"]);
        assert_eq!(args[3], format!("{CMD_UTF8_PREFIX}echo hi"));
        assert!(stdin.is_none());
    }

    /// Every variant must produce a non-empty argv, or the shell would be
    /// spawned with the script dropped — a "reports success, ran nothing".
    #[test]
    fn every_kind_carries_the_script() {
        for kind in [
            ShellKind::Bash,
            ShellKind::Pwsh,
            ShellKind::WindowsPowerShell,
            ShellKind::Cmd,
        ] {
            let (args, stdin) = kind.invocation("marker-token");
            let seen = args.iter().any(|a| a.contains("marker-token"))
                || stdin.is_some_and(|s| String::from_utf8_lossy(&s).contains("marker-token"));
            assert!(seen, "{kind:?} dropped the script");
        }
    }
}

#[cfg(all(test, not(windows)))]
mod runnable_tests {
    use std::path::{Path, PathBuf};

    use super::{pick_runnable, python3, resolve};
    use aleph_sandbox_provider_ipc::platform::exec_read_roots;

    /// `<dir>/<name>` as an executable file.
    fn file(dir: &Path, name: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, b"").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// The temp dir's own spelling can sit behind a symlink (`/var` is
    /// `/private/var` on macOS), and `pick_runnable` compares canonical paths
    /// against the roots, so the fixture's roots must be canonical too.
    fn canonical(p: &Path) -> PathBuf {
        std::fs::canonicalize(p).unwrap()
    }

    fn root(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    /// The Homebrew shape: the first `bash` on `PATH` is outside every root the
    /// sandbox can execute from. Taking it is the exit-71 defect.
    #[test]
    fn a_first_on_path_candidate_outside_the_roots_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let base = canonical(tmp.path());
        let sys_dir = base.join("sys");
        let brew = file(&base.join("brew"), "bash");
        let sys = file(&sys_dir, "bash");
        let roots = [root(&sys_dir)];
        assert_eq!(
            pick_runnable(&[brew, sys.clone()], "bash", &roots),
            Some(sys)
        );
    }

    /// Seatbelt reads the path as spelled, the loader the file it lands on: a
    /// link inside a root that points outside it is not runnable either.
    #[test]
    fn a_symlink_leaving_the_roots_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let base = canonical(tmp.path());
        let target = file(&base.join("brew"), "bash");
        let sys = base.join("sys");
        std::fs::create_dir_all(&sys).unwrap();
        let link = sys.join("bash");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let sys2_dir = base.join("sys2");
        let sys2 = file(&sys2_dir, "bash");
        let roots = [root(&sys), root(&sys2_dir)];
        assert_eq!(
            pick_runnable(&[link, sys2.clone()], "bash", &roots),
            Some(sys2)
        );
    }

    /// The server's `PATH` need not carry the system dirs at all; the roots are
    /// tried anyway, because the sandbox is the constraint, not `PATH`.
    #[test]
    fn the_roots_are_tried_when_path_lacks_them() {
        let tmp = tempfile::tempdir().unwrap();
        let base = canonical(tmp.path());
        let sys_dir = base.join("sys");
        let brew = file(&base.join("brew"), "bash");
        let sys = file(&sys_dir, "bash");
        let roots = [root(&sys_dir)];
        assert_eq!(pick_runnable(&[brew], "bash", &roots), Some(sys));
    }

    /// No runnable candidate: keep the old answer so the spawn reports the OS's
    /// own refusal rather than a "not found" for a program that exists.
    #[test]
    fn no_runnable_candidate_falls_back_to_first_on_path() {
        let tmp = tempfile::tempdir().unwrap();
        let base = canonical(tmp.path());
        let sys_dir = base.join("sys");
        let brew = file(&base.join("brew"), "bash");
        let roots = [root(&sys_dir)];
        assert_eq!(
            pick_runnable(std::slice::from_ref(&brew), "bash", &roots),
            Some(brew)
        );
        assert_eq!(pick_runnable(&[], "bash", &roots), None);

        // A non-executable file under a root is not a candidate either.
        let sys = file(&sys_dir, "bash");
        std::fs::set_permissions(&sys, std::os::unix::fs::PermissionsExt::from_mode(0o644))
            .unwrap();
        assert_eq!(pick_runnable(&[], "bash", &roots), None);
    }

    /// The two cached answers the sandboxed tools spawn, against this host's
    /// real roots and real `PATH`. Red on any host whose `PATH` puts a bash or
    /// python3 the sandbox cannot run ahead of the system one (Homebrew, a venv,
    /// pyenv) — which is exactly the host the defect lived on.
    #[test]
    fn cached_answers_are_runnable_when_the_host_has_a_runnable_candidate() {
        let roots = exec_read_roots();
        let under = |p: &Path| roots.iter().any(|r| p.starts_with(r));
        let has_candidate = |name: &str| roots.iter().any(|r| Path::new(r).join(name).is_file());
        if has_candidate("bash") {
            let program = &resolve().program;
            assert!(
                under(program),
                "bash resolved outside {roots:?}: {}",
                program.display()
            );
        }
        if has_candidate("python3") {
            let program = &python3().program;
            assert!(
                under(program),
                "python3 resolved outside {roots:?}: {}",
                program.display()
            );
        }
    }
}

#[cfg(all(test, windows))]
mod windows_alias_tests {
    use std::path::PathBuf;

    /// Exact match on the standard per-user Store alias directory.
    #[test]
    fn windowsapps_exact_match() {
        let path = PathBuf::from(r"C:\Users\foo\AppData\Local\Microsoft\WindowsApps\pwsh.exe");
        assert!(super::is_windows_apps_alias(&path));
    }

    /// The comparison is case-insensitive, so an all-uppercase component matches.
    #[test]
    fn windowsapps_uppercase() {
        let path = PathBuf::from(r"C:\WINDOWSAPPS\pwsh.exe");
        assert!(super::is_windows_apps_alias(&path));
    }

    /// The comparison is case-insensitive, so an all-lowercase component matches.
    #[test]
    fn windowsapps_lowercase() {
        let path = PathBuf::from(r"C:\windowsapps\pwsh.exe");
        assert!(super::is_windows_apps_alias(&path));
    }

    /// `WindowsApp` (singular) is a different directory name and must not match.
    #[test]
    fn similar_but_different() {
        let path = PathBuf::from(r"C:\Program Files\WindowsApp Tools\pwsh.exe");
        assert!(!super::is_windows_apps_alias(&path));
    }

    /// A path with no `WindowsApps` component at all must not match.
    #[test]
    fn no_windowsapps_component() {
        let path = PathBuf::from(r"C:\Users\foo\pwsh.exe");
        assert!(!super::is_windows_apps_alias(&path));
    }
}
