//! Native PTY launch and process-set cleanup.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use aleph_protocol::terminal_provider::TerminalSpawn;

#[cfg(unix)]
pub mod unix;
#[cfg(unix)]
mod unix_launch;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

const CLEANUP_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
pub enum NativeError {
    #[error("{0}")]
    Launch(#[source] io::Error),
    #[error("terminal cleanup: {0}")]
    Cleanup(#[source] io::Error),
}

#[derive(Debug, Clone, Copy)]
pub struct ExitEvidence {
    pub exit_code: Option<u32>,
}

pub struct ContainedTerminal {
    pub(crate) master: platform::Master,
    pub(crate) reader: Box<dyn Read + Send>,
    pub(crate) writer: Box<dyn Write + Send>,
    pub(crate) child: platform::ManagedChild,
    pub(crate) label: String,
}

impl ContainedTerminal {
    pub fn spawn(options: &TerminalSpawn) -> Result<Self, NativeError> {
        Self::spawn_with_owner(options, &platform::Owner::local())
    }

    pub(crate) fn spawn_with_owner(
        options: &TerminalSpawn,
        owner: &platform::Owner,
    ) -> Result<Self, NativeError> {
        #[cfg(unix)]
        return platform::spawn(options, owner);
        #[cfg(windows)]
        {
            let launch = Launch::new(options).map_err(NativeError::Launch)?;
            platform::spawn(launch, owner).map_err(NativeError::Launch)
        }
    }

    pub fn stop(&mut self) -> Result<ExitEvidence, NativeError> {
        let result = self.child.stop().map_err(NativeError::Cleanup);
        self.master.close();
        result
    }
}

pub(crate) use platform::{ManagedChild, Master, Owner};
#[cfg(windows)]
pub(crate) use windows::WriteCancellation;

#[cfg(windows)]
struct Launch {
    program: PathBuf,
    args: Vec<OsString>,
    env: BTreeMap<OsString, OsString>,
    cwd: PathBuf,
    label: String,
    rows: u16,
    cols: u16,
}

// Keep the shell baseline independent of Core's service and model credentials.
const SHELL_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "SHELL",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERNAME",
    "USERDOMAIN",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "PUBLIC",
    "SystemDrive",
    "OS",
    "PSModulePath",
];

fn baseline() -> BTreeMap<OsString, OsString> {
    SHELL_ENV
        .iter()
        .filter_map(|key| std::env::var_os(key).map(|value| ((*key).into(), value)))
        .collect()
}

pub(crate) fn dimensions(rows: u16, cols: u16) -> (u16, u16) {
    (
        if rows == 0 { 24 } else { rows },
        if cols == 0 { 80 } else { cols },
    )
}

pub fn shell_label(command: Option<&str>) -> String {
    command.map(str::to_owned).unwrap_or_else(|| {
        let env = baseline();
        #[cfg(windows)]
        let (_, label, _) = default_shell(&env);
        #[cfg(unix)]
        let label = default_cwd(&env)
            .and_then(|cwd| default_shell(&env, &cwd))
            .map_or_else(|_| "/bin/sh".into(), |(_, label, _)| label);
        label
    })
}

fn default_cwd(env: &BTreeMap<OsString, OsString>) -> io::Result<PathBuf> {
    let home_key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env.get(OsStr::new(home_key))
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .map(Ok)
        .unwrap_or_else(std::env::current_dir)
}

fn apply_environment(
    env: &mut BTreeMap<OsString, OsString>,
    overrides: &std::collections::HashMap<String, String>,
) -> io::Result<()> {
    for (key, value) in overrides {
        if key.is_empty() || key.contains(['=', '\0']) || value.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid shell environment",
            ));
        }
        #[cfg(windows)]
        env.retain(|existing, _| !existing.to_string_lossy().eq_ignore_ascii_case(key));
        env.insert(key.into(), value.into());
    }
    env.insert("TERM".into(), "xterm-256color".into());
    Ok(())
}

#[cfg(windows)]
impl Launch {
    fn new(options: &TerminalSpawn) -> io::Result<Self> {
        let params = &options.params;
        let mut env = baseline();
        let cwd = match &params.cwd {
            Some(cwd) => std::path::absolute(cwd)?,
            None => default_cwd(&env)?,
        };
        let (program, label, args) = match &params.command {
            Some(program) => (
                PathBuf::from(program),
                program.clone(),
                params.args.iter().map(OsString::from).collect(),
            ),
            None => default_shell(&env),
        };
        apply_environment(&mut env, &params.env)?;
        let path = env.get(OsStr::new("PATH"));
        #[cfg(windows)]
        let path = path.or_else(|| {
            env.iter().find_map(|(key, value)| {
                key.to_string_lossy()
                    .eq_ignore_ascii_case("PATH")
                    .then_some(value)
            })
        });
        let program = resolve_program(&program, &cwd, path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("shell program {label:?} was not found"),
            )
        })?;
        let (rows, cols) = dimensions(params.rows, params.cols);
        Ok(Self {
            program,
            args,
            env,
            cwd,
            label,
            rows,
            cols,
        })
    }
}

#[cfg(windows)]
fn resolve_program(program: &Path, cwd: &Path, path: Option<&OsString>) -> Option<PathBuf> {
    find_program(program, cwd, path, |path| {
        if path.is_file() {
            return Some(path);
        }
        #[cfg(windows)]
        if path.extension().is_none() && path.with_extension("exe").is_file() {
            return Some(path.with_extension("exe"));
        }
        None
    })
}

fn program_is_path(program: &Path) -> bool {
    program.is_absolute() || program.components().count() != 1 || program.as_os_str().is_empty()
}

fn find_program(
    program: &Path,
    cwd: &Path,
    path: Option<&OsString>,
    check: impl Fn(PathBuf) -> Option<PathBuf>,
) -> Option<PathBuf> {
    if program_is_path(program) {
        return check(cwd.join(program));
    }
    path.into_iter()
        .flat_map(std::env::split_paths)
        .find_map(|dir| check(cwd.join(dir).join(program)))
}

#[cfg(unix)]
fn default_shell(
    env: &BTreeMap<OsString, OsString>,
    cwd: &Path,
) -> io::Result<(PathBuf, String, Vec<OsString>)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let cwd = std::path::absolute(cwd)?;
    let path = env.get(OsStr::new("PATH"));
    let resolve = |name: &OsStr| {
        let program = find_program(Path::new(name), &cwd, path, |path| {
            if !path.is_file() {
                return None;
            }
            let name = CString::new(path.as_os_str().as_bytes()).ok()?;
            let status = unsafe {
                libc::faccessat(libc::AT_FDCWD, name.as_ptr(), libc::X_OK, libc::AT_EACCESS)
            };
            (status == 0).then_some(path)
        })?;
        Some((program, name.to_string_lossy().into_owned(), Vec::new()))
    };

    // Resolve each candidate once. Keep its original spelling for the label
    // and hand the checked absolute path to the native login-shell launch.
    default_shell_candidates(env, unix::Owner::local().account_shell())
        .flatten()
        .find_map(resolve)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no executable default shell"))
}

#[cfg(unix)]
fn default_shell_candidates<'a>(
    env: &'a BTreeMap<OsString, OsString>,
    account: Option<&'a OsStr>,
) -> impl Iterator<Item = Option<&'a OsStr>> {
    [
        env.get(OsStr::new("SHELL"))
            .and_then(|shell| shell.to_str())
            .map(OsStr::new),
        account,
        Some(OsStr::new("/bin/sh")),
    ]
    .into_iter()
}

#[cfg(unix)]
fn account_shell() -> Option<OsString> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;

    let mut account = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut buffer = vec![0; 16_384];
    loop {
        let status = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                account.as_mut_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut result,
            )
        };
        if status == libc::ERANGE && buffer.len() < 1024 * 1024 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if status != 0 || result.is_null() {
            return None;
        }
        let shell = unsafe { (*result).pw_shell };
        if shell.is_null() {
            return None;
        }
        let path = OsStr::from_bytes(unsafe { CStr::from_ptr(shell) }.to_bytes());
        return Some(path.to_owned());
    }
}

#[cfg(windows)]
fn default_shell(env: &BTreeMap<OsString, OsString>) -> (PathBuf, String, Vec<OsString>) {
    let path = env.get(OsStr::new("PATH"));
    let root = env
        .get(OsStr::new("SystemRoot"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let power_shell = env
        .get(OsStr::new("ProgramFiles"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
        .join(r"PowerShell\7\pwsh.exe");
    let candidates = [
        ("pwsh", "pwsh.exe", power_shell),
        (
            "powershell",
            "powershell.exe",
            root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        ),
    ];
    for (label, filename, fallback) in candidates {
        let installed = path
            .into_iter()
            .flat_map(std::env::split_paths)
            .map(|dir| dir.join(filename))
            .find(|path| {
                path.is_absolute()
                    && path.is_file()
                    && !path
                        .components()
                        .any(|component| component.as_os_str().eq_ignore_ascii_case("WindowsApps"))
            })
            .or_else(|| fallback.is_file().then_some(fallback));
        if let Some(program) = installed {
            return (program, label.into(), vec!["-NoLogo".into()]);
        }
    }
    let cmd = env
        .get(OsStr::new("COMSPEC"))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| root.join(r"System32\cmd.exe"));
    (cmd, "cmd".into(), Vec::new())
}
