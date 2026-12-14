//! Native PTY launch and process-set cleanup.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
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

/// Journal intent before any native shell resolution.
pub fn shell_label(command: Option<&str>) -> String {
    command.unwrap_or("default shell").to_owned()
}

#[cfg(windows)]
fn default_cwd(env: &BTreeMap<OsString, OsString>) -> io::Result<PathBuf> {
    env.get(OsStr::new("USERPROFILE"))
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
    if program.as_os_str().eq_ignore_ascii_case("pwsh")
        || program.as_os_str().eq_ignore_ascii_case("pwsh.exe")
    {
        return find_program(Path::new("pwsh.exe"), cwd, path, |path| {
            (!is_windows_apps_alias(&path) && path.is_file()).then_some(path)
        });
    }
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

#[cfg(windows)]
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
fn is_windows_apps_alias(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str().eq_ignore_ascii_case("WindowsApps"))
}

#[cfg(windows)]
fn shell_on_path(path: Option<&OsString>, filename: &str) -> Option<PathBuf> {
    path.into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(filename))
        .find(|path| path.is_absolute() && !is_windows_apps_alias(path) && path.is_file())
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
        let installed = shell_on_path(path, filename)
            .or_else(|| (fallback.is_absolute() && fallback.is_file()).then_some(fallback));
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn terminal() -> TerminalSpawn {
        TerminalSpawn {
            session_id: "shell-resolution".into(),
            params: Default::default(),
            scrollback_lines: 50,
        }
    }

    #[test]
    fn shell_policy_windows_resolution() {
        let launch = Launch::new(&terminal()).unwrap();
        assert_eq!(launch.label, "pwsh");
        let output = std::process::Command::new(launch.program)
            .args(launch.args)
            .args(["-NoProfile", "-Command", "$PSVersionTable.PSVersion.Major"])
            .output()
            .unwrap();
        let major: u32 = String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(major, 7);
    }

    #[test]
    fn shell_policy_windows_explicit_pwsh_uses_launch_cwd_for_relative_path() {
        let root = tempfile::tempdir().unwrap();
        for dir in ["WindowsApps", "tools"] {
            let dir = root.path().join(dir);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("pwsh.exe"), []).unwrap();
        }
        let mut explicit = terminal();
        explicit.params.cwd = Some(root.path().to_string_lossy().into_owned());
        explicit
            .params
            .env
            .insert("PATH".into(), "WindowsApps;tools".into());
        for name in ["pwsh", "PWSH.EXE"] {
            explicit.params.command = Some(name.into());
            assert_eq!(
                Launch::new(&explicit).unwrap().program,
                root.path().join(r"tools\pwsh.exe")
            );
        }
    }

    #[test]
    fn shell_policy_windows_missing_explicit_pwsh() {
        let root = tempfile::tempdir().unwrap();
        let alias = root.path().join("WindowsApps");
        std::fs::create_dir(&alias).unwrap();
        std::fs::write(alias.join("pwsh.exe"), []).unwrap();
        std::fs::write(root.path().join("powershell.exe"), []).unwrap();
        let path = std::env::join_paths([alias.as_path(), root.path()]).unwrap();
        let mut env = BTreeMap::from([
            ("PATH".into(), path.clone()),
            ("ProgramFiles".into(), root.path().into()),
            ("SystemRoot".into(), root.path().into()),
        ]);
        assert_eq!(default_shell(&env).1, "powershell");
        let mut explicit = terminal();
        explicit.params.command = Some("pwsh".into());
        explicit
            .params
            .env
            .insert("PATH".into(), path.to_string_lossy().into_owned());
        assert!(matches!(Launch::new(&explicit), Err(e) if e.kind() == io::ErrorKind::NotFound));
        env.remove(OsStr::new("PATH"));
        assert_eq!(default_shell(&env).1, "cmd");
        let installed = root.path().join(r"PowerShell\7\pwsh.exe");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::write(&installed, []).unwrap();
        assert_eq!(default_shell(&env).0, installed);
        let portable = root.path().join("pwsh.exe");
        std::fs::write(&portable, []).unwrap();
        env.insert("PATH".into(), path.clone());
        assert_eq!(default_shell(&env).0, portable);
        assert_eq!(
            resolve_program(Path::new("PWSH.EXE"), root.path(), Some(&path)),
            Some(portable)
        );
    }
}
