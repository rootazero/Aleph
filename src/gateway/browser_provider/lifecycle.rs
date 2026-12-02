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
use tokio::process::{Child, Command};
#[cfg(any(windows, all(unix, not(target_os = "linux"))))]
use tokio::time::sleep;
use tokio::time::{timeout_at, Instant};

use crate::gateway::pty::provider_install::{resolve_browser_provider, InstalledTerminalProvider};

use super::client::Client;
use super::{BrowserProviderDesired, BrowserProviderError, EventSink};

#[cfg(target_os = "linux")]
#[path = "ownership_linux.rs"]
mod ownership;

#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;

const START_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(any(windows, all(unix, not(target_os = "linux"))))]
const POLL_INTERVAL: Duration = Duration::from_millis(30);

pub(super) struct Worker {
    pub(super) child: Child,
    #[cfg(target_os = "linux")]
    evidence: ownership::Evidence,
    #[cfg(target_os = "linux")]
    _state_lock: ownership::StateLock,
    #[cfg(unix)]
    process_group: u32,
    #[cfg(windows)]
    job: ManagedJob,
}

pub(super) fn verify(
    server: &Path,
    desired: &BrowserProviderDesired,
) -> Result<InstalledTerminalProvider, BrowserProviderError> {
    resolve_browser_provider(server, desired.policy.provider_revision.as_deref())
        .map_err(|error| BrowserProviderError::Installation(error.to_string()))
}

pub(super) fn recover(_state_dir: &Path, _deadline: Instant) -> Result<(), BrowserProviderError> {
    #[cfg(target_os = "linux")]
    ownership::StateLock::acquire(_state_dir)
        .and_then(|lock| lock.recover(_deadline.into_std()))
        .map_err(cleanup_error)?;
    Ok(())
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
        #[cfg(unix)]
        command.process_group(0);
        installed
            .revalidate()
            .map_err(|error| BrowserProviderError::Installation(error.to_string()))?;
        #[cfg(windows)]
        let job = ManagedJob::new().map_err(startup_error)?;
        #[cfg(target_os = "linux")]
        let (state_lock, evidence) = {
            let lock = ownership::StateLock::acquire(_state_dir).map_err(cleanup_error)?;
            lock.recover(_deadline.into_std()).map_err(cleanup_error)?;
            let evidence = ownership::Evidence::create(&lock).map_err(cleanup_error)?;
            (lock, evidence)
        };
        #[cfg(target_os = "linux")]
        command.env(ownership::TOKEN_ENV, evidence.token());
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                #[cfg(target_os = "linux")]
                evidence.remove().map_err(cleanup_error)?;
                return Err(startup_error(error));
            }
        };
        Ok(Self {
            #[cfg(unix)]
            process_group: child.id().expect("spawned child has a process ID"),
            child,
            #[cfg(target_os = "linux")]
            evidence,
            #[cfg(target_os = "linux")]
            _state_lock: state_lock,
            #[cfg(windows)]
            job,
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
        #[cfg(windows)]
        {
            let handle = self.child.raw_handle().ok_or_else(|| {
                BrowserProviderError::Startup("browser provider process is missing".into())
            })?;
            self.job.assign(handle).map_err(startup_error)?;
        }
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
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing browser provider stdin"))
            .map_err(startup_error)?;
        let mut output = self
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
        #[cfg(target_os = "macos")]
        stop_macos_group(&mut self.child, self.process_group, deadline).await?;
        #[cfg(all(unix, not(target_os = "macos")))]
        if self.child.id().is_some() {
            // Signal the private group while its unreaped leader still pins the ID.
            signal_group(self.process_group, libc::SIGKILL).map_err(cleanup_error)?;
        }
        #[cfg(windows)]
        if self.job.active_processes().map_err(cleanup_error)? != 0 {
            self.job.terminate().map_err(cleanup_error)?;
        }
        #[cfg(not(target_os = "macos"))]
        self.child.start_kill().map_err(cleanup_error)?;
        timeout_at(deadline, self.child.wait())
            .await
            .map_err(|_| BrowserProviderError::Cleanup("worker exit is unconfirmed".into()))?
            .map_err(cleanup_error)?;

        #[cfg(target_os = "linux")]
        {
            let evidence = self.evidence.clone();
            tokio::task::spawn_blocking(move || evidence.settle(deadline.into_std()))
                .await
                .map_err(cleanup_error)?
                .map_err(cleanup_error)?;
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        while group_has_processes(self.process_group)? {
            wait_for_poll(deadline).await?;
        }
        #[cfg(windows)]
        while self.job.active_processes().map_err(cleanup_error)? != 0 {
            wait_for_poll(deadline).await?;
        }
        Ok(())
    }
}

#[cfg(any(windows, all(unix, not(target_os = "linux"))))]
async fn wait_for_poll(deadline: Instant) -> Result<(), BrowserProviderError> {
    if Instant::now() >= deadline {
        return Err(BrowserProviderError::Cleanup(
            "descendant exit is unconfirmed".into(),
        ));
    }
    sleep(POLL_INTERVAL).await;
    Ok(())
}

#[cfg(target_os = "macos")]
async fn stop_macos_group(
    child: &mut tokio::process::Child,
    group: u32,
    deadline: Instant,
) -> Result<(), BrowserProviderError> {
    while child.id().is_some() {
        // The unreaped leader pins the group ID. Darwin reports EPERM when
        // only zombies remain, including just after graceful worker shutdown.
        match signal_group(group, libc::SIGKILL) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                if child.try_wait().map_err(cleanup_error)?.is_some() {
                    break;
                }
                wait_for_poll(deadline).await?;
            }
            Err(error) => return Err(cleanup_error(error)),
        }
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn group_has_processes(group: u32) -> Result<bool, BrowserProviderError> {
    match signal_group(group, 0) {
        // A zombie or inaccessible group is still present. Only ESRCH
        // confirms that the group has disappeared.
        #[cfg(target_os = "macos")]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(true),
        result => result.map_err(cleanup_error),
    }
}

#[cfg(unix)]
fn signal_group(group: u32, signal: i32) -> io::Result<bool> {
    let group = i32::try_from(group).map_err(io::Error::other)?;
    // The worker is the leader of a private group created at spawn.
    if unsafe { libc::kill(-group, signal) } == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(false);
    }
    Err(error)
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[tokio::test]
    async fn reaps_a_gracefully_exited_group_leader() {
        let mut command = Command::new("/usr/bin/true");
        command.process_group(0).kill_on_drop(true);
        let mut child = command.spawn().unwrap();
        let group = child.id().unwrap();
        // Observe the exit without consuming the status. Tokio still owns the child.
        let mut status = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
        let waited = unsafe {
            libc::waitid(
                libc::P_PID,
                group,
                status.as_mut_ptr(),
                libc::WEXITED | libc::WNOWAIT,
            )
        };
        assert_eq!(waited, 0, "{}", io::Error::last_os_error());
        assert!(group_has_processes(group).unwrap());

        stop_macos_group(&mut child, group, Instant::now() + Duration::from_secs(2))
            .await
            .unwrap();
        assert!(child.wait().await.unwrap().success());
        assert!(!group_has_processes(group).unwrap());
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
