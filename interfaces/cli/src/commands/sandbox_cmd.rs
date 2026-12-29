//! Local wrappers for the Server's operator and native debug commands.
//! Management never uses the Gateway or opens the user registry in this process.

use std::process::Command;

use aleph_client::{CliError, CliResult};

use super::{cli_args::SandboxAdmin, daemon::find_server_binary};

pub fn admin(request: &SandboxAdmin) -> CliResult<()> {
    // Never let an executable in the project or on PATH receive this approval.
    let binary = std::env::current_exe()
        .map_err(|e| CliError::Other(format!("cannot locate the local CLI: {e}")))?
        .with_file_name(format!("aleph-server{}", std::env::consts::EXE_SUFFIX));
    let message = serde_json::to_string(request).map_err(|e| CliError::Other(e.to_string()))?;
    let status = Command::new(binary)
        .arg("sandbox-admin")
        .arg(message)
        .status()
        .map_err(|e| CliError::Other(format!("cannot start the sibling aleph-server: {e}")))?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

/// Forward to `aleph-server sandbox-debug --show-summary`.
pub fn info() -> CliResult<()> {
    let binary = find_server_binary();
    let status = Command::new(&binary)
        .arg("sandbox-debug")
        .arg("--show-summary")
        .status()
        .map_err(|e| CliError::Other(format!("failed to invoke {}: {}", binary.display(), e)))?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

/// Forward to `aleph-server sandbox-debug [flags] -- <command>`.
#[allow(clippy::too_many_arguments)]
pub fn run(
    network: Option<&str>,
    fs_write: &[String],
    fs_read: &[String],
    log_denials: bool,
    command: &[String],
) -> CliResult<()> {
    if command.is_empty() {
        return Err(CliError::Other(
            "sandbox run: missing command to execute (use `--` to separate flags)".into(),
        ));
    }

    let binary = find_server_binary();
    let mut cmd = Command::new(&binary);
    cmd.arg("sandbox-debug");

    if let Some(policy) = network {
        cmd.arg("--network").arg(policy);
    }
    for path in fs_write {
        cmd.arg("--fs-write").arg(path);
    }
    for path in fs_read {
        cmd.arg("--fs-read").arg(path);
    }
    if log_denials {
        cmd.arg("--log-denials");
    }
    cmd.arg("--");
    for arg in command {
        cmd.arg(arg);
    }

    let status = cmd
        .status()
        .map_err(|e| CliError::Other(format!("failed to invoke {}: {}", binary.display(), e)))?;

    // Propagate the inner exit code so shell pipelines can react.
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}
