//! Fixed invocation shared by native Git launchers.

use std::collections::HashMap;

pub const ARGS: [&str; 3] = [
    "--no-replace-objects",
    "cat-file",
    "--batch-check=%(objecttype)",
];

pub fn output_handles(
    stdin: &std::fs::File,
    terminal: bool,
) -> Result<(std::process::Stdio, std::process::Stdio), super::SandboxError> {
    use std::process::Stdio;
    if !terminal {
        return Ok((Stdio::piped(), Stdio::null()));
    }
    let duplicate = || {
        stdin
            .try_clone()
            .map(Stdio::from)
            .map_err(|e| super::SandboxError::Io(e.to_string()))
    };
    Ok((duplicate()?, duplicate()?))
}

pub fn environment(git_dir: String) -> HashMap<String, String> {
    [
        ("GIT_DIR", git_dir.clone()),
        ("GIT_COMMON_DIR", git_dir),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_CONFIG_COUNT", "1".into()),
        ("GIT_CONFIG_KEY_0", "core.fsmonitor".into()),
        ("GIT_CONFIG_VALUE_0", "false".into()),
        ("GIT_NO_LAZY_FETCH", "1".into()),
        ("GIT_ALLOW_PROTOCOL", String::new()),
        ("GIT_PROTOCOL_FROM_USER", "0".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
        ("GIT_OPTIONAL_LOCKS", "0".into()),
        ("LC_ALL", "C".into()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}

#[cfg(target_os = "macos")]
pub use aleph_sandbox_provider_ipc::git_workspace::trusted_macos_git;
