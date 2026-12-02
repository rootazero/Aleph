use std::path::Path;
use std::process::Stdio;

use aleph_mcp_provider_ipc::{CoreFrame, Hello, ProviderFrame, Request, Response, WireError};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::time::{timeout_at, Instant};

use crate::gateway::provider_process::{ManagedProviderProcess, ProcessError, MCP_OWNER};
use crate::gateway::pty::provider_install::InstalledTerminalProvider;

use super::{
    framing::{read_frame, write_frame},
    ProviderError,
};

pub(super) fn launch(
    install: InstalledTerminalProvider,
    state_dir: &Path,
    deadline: Instant,
) -> Result<(ManagedProviderProcess, String), ProviderError> {
    let mut command = Command::new(&install.executable);
    command
        .arg("--stdio")
        .env_clear()
        .envs(
            ENVIRONMENT
                .iter()
                .filter_map(|name| std::env::var_os(name).map(|value| (*name, value))),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // Startup and IPC diagnostics are fixed classifications. Never relay
        // provider stderr, which can include remote error text or credentials.
        .stderr(Stdio::null())
        .kill_on_drop(true);
    install
        .revalidate()
        .map_err(|error| ProviderError::Installation(error.to_string()))?;
    ManagedProviderProcess::launch(command, state_dir, MCP_OWNER, deadline)
        .map(|worker| (worker, install.revision))
        .map_err(|error| match error {
            ProcessError::Spawn(error) => ProviderError::Startup(error.to_string()),
            ProcessError::Ownership(error) => ProviderError::Cleanup(error.to_string()),
        })
}

pub(super) async fn handshake(
    worker: &mut ManagedProviderProcess,
    generation: u64,
    deadline: Instant,
) -> Result<(ChildStdin, ChildStdout), ProviderError> {
    let mut input = worker
        .child
        .stdin
        .take()
        .ok_or_else(|| ProviderError::Startup("missing provider stdin".into()))?;
    let mut output = worker
        .child
        .stdout
        .take()
        .ok_or_else(|| ProviderError::Startup("missing provider stdout".into()))?;
    timeout_at(deadline, async {
        write_frame(
            &mut input,
            &CoreFrame::Request {
                id: 1,
                request: Request::Hello {
                    hello: Hello::new(generation),
                },
            },
        )
        .await?;
        let reply = read_frame::<ProviderFrame>(&mut output)
            .await?
            .ok_or(WireError::UnexpectedFrame)?
            .into_response(1)?
            .map_err(|_| WireError::UnexpectedFrame)?;
        match reply {
            Response::Hello { hello } => hello.validate(generation),
            _ => Err(WireError::UnexpectedFrame),
        }
    })
    .await
    .map_err(|_| ProviderError::Startup("provider handshake timed out".into()))?
    .map_err(|error| ProviderError::Startup(error.to_string()))?;
    worker
        .wait_guardian_ready(deadline)
        .await
        .map_err(|error| ProviderError::Startup(error.to_string()))?;
    Ok((input, output))
}

const ENVIRONMENT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_RUNTIME_DIR",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "SystemDrive",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];
