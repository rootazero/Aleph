use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use aleph_browser_provider_ipc::{
    read_frame, write_frame, BulkEndpoint, BulkHello, Hello, Ready, CONTROL_FRAME_LIMIT,
    PROTOCOL_VERSION,
};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::time::{timeout_at, Instant};

use crate::gateway::pty::provider_install::{resolve_browser_provider, InstalledTerminalProvider};

use super::client::Client;
use super::{BrowserProviderDesired, BrowserProviderError, EventSink};

use crate::gateway::provider_process::{ManagedProviderProcess, ProcessError, BROWSER_OWNER};

const START_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) struct Worker(ManagedProviderProcess);

pub(super) fn verify(
    server: &Path,
    desired: &BrowserProviderDesired,
) -> Result<InstalledTerminalProvider, BrowserProviderError> {
    resolve_browser_provider(server, desired.policy.provider_revision.as_deref())
        .map_err(|error| BrowserProviderError::Installation(error.to_string()))
}

pub(super) fn recover(_state_dir: &Path, _deadline: Instant) -> Result<(), BrowserProviderError> {
    ManagedProviderProcess::recover(_state_dir, BROWSER_OWNER, _deadline).map_err(cleanup_error)
}

impl Worker {
    pub(super) fn launch(
        installed: &InstalledTerminalProvider,
        _state_dir: &Path,
        _deadline: Instant,
    ) -> Result<Self, BrowserProviderError> {
        let mut command = Command::new(&installed.executable);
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
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        installed
            .revalidate()
            .map_err(|error| BrowserProviderError::Installation(error.to_string()))?;
        ManagedProviderProcess::launch(command, _state_dir, BROWSER_OWNER, _deadline)
            .map(Self)
            .map_err(|error| match error {
                ProcessError::Spawn(error) => startup_error(error),
                ProcessError::Ownership(error) => cleanup_error(error),
            })
    }

    pub(super) async fn handshake(
        &mut self,
        generation: u64,
        config_revision: u64,
        revision: &str,
        desired: BrowserProviderDesired,
        event_sink: Arc<std::sync::OnceLock<EventSink>>,
    ) -> Result<Arc<Client>, BrowserProviderError> {
        self.0.assign().map_err(startup_error)?;
        let deadline = Instant::now() + START_TIMEOUT;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(startup_error)?;
        let hello = Hello {
            protocol: PROTOCOL_VERSION,
            generation,
            revision: revision.to_string(),
            config_revision,
            settings: desired.settings,
            bulk: BulkEndpoint {
                addr: listener.local_addr().map_err(startup_error)?,
                challenge: rand::random(),
            },
        };
        let mut input = self
            .0
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing browser provider stdin"))
            .map_err(startup_error)?;
        let mut output = self
            .0
            .child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing browser provider stdout"))
            .map_err(startup_error)?;
        timeout_at(deadline, async {
            write_frame(&mut input, &hello, CONTROL_FRAME_LIMIT).await?;
            let (mut bulk, address) = listener.accept().await?;
            drop(listener);
            let proof = read_frame::<BulkHello>(&mut bulk, CONTROL_FRAME_LIMIT).await?;
            if !address.ip().is_loopback()
                || proof
                    != Some(BulkHello {
                        generation,
                        challenge: hello.bulk.challenge,
                    })
            {
                return Err(io::Error::other("invalid browser bulk handshake"));
            }
            let ready = read_frame::<Ready>(&mut output, CONTROL_FRAME_LIMIT)
                .await?
                .ok_or_else(|| io::Error::other("browser provider exited before Ready"))?;
            ready.validate(&hello).map_err(io::Error::other)?;
            Ok(Client::start(
                generation, true, input, output, bulk, event_sink,
            ))
        })
        .await
        .map_err(|_| BrowserProviderError::Startup("browser provider handshake timed out".into()))?
        .map_err(startup_error)
    }

    pub(super) async fn stop(&mut self, deadline: Instant) -> Result<(), BrowserProviderError> {
        self.0.stop(deadline).await.map_err(cleanup_error)
    }
}

fn startup_error(error: impl std::fmt::Display) -> BrowserProviderError {
    BrowserProviderError::Startup(error.to_string())
}

fn cleanup_error(error: impl std::fmt::Display) -> BrowserProviderError {
    BrowserProviderError::Cleanup(error.to_string())
}

const ENVIRONMENT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TMPDIR",
    "TMP",
    "TEMP",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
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
    "ALEPH_CHROME_PATH",
    "ALEPH_FFMPEG",
];
