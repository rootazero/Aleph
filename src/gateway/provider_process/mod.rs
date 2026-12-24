//! Process-tree ownership shared by the private provider supervisors.

use std::io;
use std::path::Path;
use tokio::process::{Child, Command};
use tokio::time::{timeout_at, Instant};

#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;
#[cfg(any(windows, unix))]
use {std::time::Duration, tokio::time::sleep};

#[cfg(target_os = "linux")]
mod guardian_linux;
#[cfg(target_os = "linux")]
mod ownership_linux;
#[cfg(target_os = "linux")]
use guardian_linux::GuardianReceipts;
#[cfg(target_os = "linux")]
use ownership_linux::{Evidence, StateLock};

#[derive(Clone, Copy)]
pub(super) struct OwnerIdentity {
    #[cfg(target_os = "linux")]
    name: &'static str,
    #[cfg(target_os = "linux")]
    token_env: &'static str,
    #[cfg(target_os = "linux")]
    uses_guardians: bool,
}

pub(super) const BROWSER_OWNER: OwnerIdentity =
    owner("browser", "ALEPH_BROWSER_PROVIDER_OWNER_TOKEN", false);
pub(super) const MCP_OWNER: OwnerIdentity =
    owner("MCP provider", "ALEPH_MCP_PROVIDER_OWNER_TOKEN", true);
pub(super) const NATIVE_PLUGIN_OWNER: OwnerIdentity = owner(
    "native plugin host",
    "ALEPH_NATIVE_PLUGIN_OWNER_TOKEN",
    false,
);

const fn owner(
    _name: &'static str,
    _token_env: &'static str,
    _uses_guardians: bool,
) -> OwnerIdentity {
    OwnerIdentity {
        #[cfg(target_os = "linux")]
        name: _name,
        #[cfg(target_os = "linux")]
        token_env: _token_env,
        #[cfg(target_os = "linux")]
        uses_guardians: _uses_guardians,
    }
}

pub(super) enum ProcessError {
    Spawn(io::Error),
    Ownership(io::Error),
}

pub(super) struct ManagedProviderProcess {
    pub(super) child: Child,
    #[cfg(target_os = "linux")]
    evidence: Evidence,
    #[cfg(target_os = "linux")]
    _state_lock: StateLock,
    #[cfg(target_os = "linux")]
    guardian_receipts: Option<GuardianReceipts>,
    #[cfg(unix)]
    process_group: u32,
    #[cfg(windows)]
    job: ManagedJob,
}

impl ManagedProviderProcess {
    pub(super) fn recover(
        _state_dir: &Path,
        _owner: OwnerIdentity,
        _deadline: Instant,
    ) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        StateLock::acquire(_state_dir, _owner)?.recover(_deadline.into_std())?;
        Ok(())
    }

    pub(super) fn launch(
        mut command: Command,
        _state_dir: &Path,
        _owner: OwnerIdentity,
        _deadline: Instant,
    ) -> Result<Self, ProcessError> {
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        let job = ManagedJob::new().map_err(ProcessError::Spawn)?;
        #[cfg(target_os = "linux")]
        let guardian_input = if _owner.uses_guardians {
            Some(GuardianReceipts::attach(&mut command).map_err(ProcessError::Spawn)?)
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let (state_lock, evidence) = {
            let lock = StateLock::acquire(_state_dir, _owner).map_err(ProcessError::Ownership)?;
            lock.recover(_deadline.into_std())
                .map_err(ProcessError::Ownership)?;
            let dir = _owner
                .uses_guardians
                .then(|| _state_dir.canonicalize())
                .transpose()
                .map_err(ProcessError::Ownership)?;
            let evidence = Evidence::create(&lock).map_err(ProcessError::Ownership)?;
            command.env(_owner.token_env, evidence.token());
            if let Some(dir) = dir {
                command.env("ALEPH_MCP_GUARDIAN_STATE_DIR", dir);
            }
            (lock, evidence)
        };
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                #[cfg(target_os = "linux")]
                evidence.remove().map_err(ProcessError::Ownership)?;
                return Err(ProcessError::Spawn(error));
            }
        };
        #[cfg(target_os = "linux")]
        let guardian_receipts = guardian_input.map(|input| {
            GuardianReceipts::start(input, child.id().expect("spawned child has a process ID"))
        });
        Ok(Self {
            #[cfg(unix)]
            process_group: child.id().expect("spawned child has a process ID"),
            child,
            #[cfg(target_os = "linux")]
            evidence,
            #[cfg(target_os = "linux")]
            _state_lock: state_lock,
            #[cfg(target_os = "linux")]
            guardian_receipts,
            #[cfg(windows)]
            job,
        })
    }

    pub(super) fn assign(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        {
            let handle = self
                .child
                .raw_handle()
                .ok_or_else(|| io::Error::other("browser provider process is missing"))?;
            self.job.assign(handle)?;
        }
        Ok(())
    }

    pub(super) async fn wait_guardian_ready(&mut self, _deadline: Instant) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(receipts) = &mut self.guardian_receipts {
            receipts.wait_ready(_deadline).await?;
        }
        Ok(())
    }

    /// Observe a Unix leader without reaping it so retirement can still signal
    /// its private process group. The Windows Job remains pinned independently.
    pub(super) fn leader_exited(&mut self) -> io::Result<bool> {
        #[cfg(unix)]
        {
            unix_leader_exited(&self.child)
        }
        #[cfg(not(unix))]
        self.child.try_wait().map(|status| status.is_some())
    }

    pub(super) async fn stop(&mut self, deadline: Instant) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        stop_macos_group(&mut self.child, self.process_group, deadline).await?;
        #[cfg(all(unix, not(target_os = "macos")))]
        if self.child.id().is_some() {
            // The unreaped leader pins the private group ID.
            signal_group(self.process_group, libc::SIGKILL)?;
        }
        #[cfg(windows)]
        if self.job.active_processes()? != 0 {
            self.job.terminate()?;
        }
        #[cfg(not(target_os = "macos"))]
        self.child.start_kill()?;
        timeout_at(deadline, self.child.wait())
            .await
            .map_err(|_| io::Error::other("worker exit is unconfirmed"))??;

        #[cfg(target_os = "linux")]
        {
            if let Some(receipts) = &mut self.guardian_receipts {
                if let Err(error) = receipts.settle(deadline).await {
                    if receipts.failed_permanently() {
                        self.evidence.record_unconfirmed()?;
                    }
                    return Err(error);
                }
            }
            let evidence = self.evidence.clone();
            tokio::task::spawn_blocking(move || evidence.settle(deadline.into_std())).await??;
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        wait_group_exit(self.process_group, deadline).await?;
        #[cfg(windows)]
        while self.job.active_processes()? != 0 {
            wait_for_poll(deadline).await?;
        }
        Ok(())
    }
}

#[cfg(any(windows, unix))]
const POLL_INTERVAL: Duration = Duration::from_millis(30);

#[cfg(any(windows, unix))]
async fn wait_for_poll(deadline: Instant) -> Result<(), io::Error> {
    if Instant::now() >= deadline {
        return Err(io::Error::other("descendant exit is unconfirmed"));
    }
    sleep(POLL_INTERVAL).await;
    Ok(())
}

#[cfg(target_os = "macos")]
async fn stop_macos_group(
    child: &mut tokio::process::Child,
    group: u32,
    deadline: Instant,
) -> Result<(), io::Error> {
    while child.id().is_some() {
        // The unreaped leader pins the group ID. Darwin reports EPERM when
        // only zombies remain, including just after graceful worker shutdown.
        match signal_group(group, libc::SIGKILL) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                if child.try_wait()?.is_some() {
                    break;
                }
                wait_for_poll(deadline).await?;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn stop_preview_group(
    child: &mut Child,
    group: u32,
    deadline: Instant,
) -> io::Result<()> {
    // Once reaped, the leader no longer pins the PGID. Retries may only poll.
    if child.id() == Some(group) {
        #[cfg(target_os = "macos")]
        stop_macos_group(child, group, deadline).await?;
        #[cfg(not(target_os = "macos"))]
        signal_group(group, libc::SIGKILL)?;
    }
    timeout_at(deadline, child.wait())
        .await
        .map_err(|_| io::Error::other("preview leader exit is unconfirmed"))??;
    wait_group_exit(group, deadline).await
}

#[cfg(unix)]
async fn wait_group_exit(group: u32, deadline: Instant) -> io::Result<()> {
    while group_has_processes(group)? {
        wait_for_poll(deadline).await?;
    }
    Ok(())
}

#[cfg(unix)]
fn group_has_processes(group: u32) -> Result<bool, io::Error> {
    match signal_group(group, 0) {
        // A zombie or inaccessible group is still present. Only ESRCH
        // confirms that the group has disappeared.
        #[cfg(target_os = "macos")]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(true),
        result => result,
    }
}

#[cfg(unix)]
pub(crate) fn unix_leader_exited(child: &tokio::process::Child) -> io::Result<bool> {
    let Some(pid) = child.id() else {
        return Ok(true);
    };
    let mut status = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    // waitid writes siginfo on success. WNOWAIT preserves the child for Tokio.
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            status.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == 0 {
        return Ok(unsafe { status.assume_init().si_pid() } != 0);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::Interrupted {
        return Ok(false);
    }
    Err(error)
}

#[cfg(unix)]
pub(crate) fn signal_group(group: u32, signal: i32) -> io::Result<bool> {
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
    async fn worktree_preview_ownership_waits_for_descendants_after_leader_exit() {
        let mut command = Command::new("python3");
        command
            .args(["-c", "import subprocess; subprocess.Popen(['sleep', '1'])"])
            .process_group(0)
            .kill_on_drop(true);
        let mut leader = command.spawn().unwrap();
        let group = leader.id().unwrap();
        leader.wait().await.unwrap();
        assert!(stop_preview_group(&mut leader, group, Instant::now())
            .await
            .is_err());
        stop_preview_group(&mut leader, group, Instant::now() + Duration::from_secs(3))
            .await
            .unwrap();
        assert!(!group_has_processes(group).unwrap());
    }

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
