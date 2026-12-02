use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, RawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::{Command as SyncCommand, Stdio},
    sync::Mutex,
    thread,
    time::Instant,
};

use aleph_mcp_provider_ipc::Diagnosis;
use tokio::{io::AsyncReadExt, net::UnixStream as AsyncUnixStream};
use tokio_util::sync::CancellationToken;

use super::*;

const SUPERVISOR_ARGUMENT: &str = "--internal-stdio-supervisor";

pub(in crate::transport) struct ChildTree {
    control: Mutex<Option<AsyncUnixStream>>,
}

impl ChildTree {
    pub(in crate::transport) fn command(
        command: &str,
        args: &[String],
        configure: impl FnOnce(&mut Command),
    ) -> Result<(Command, Self)> {
        let (control, inherited) = UnixStream::pair().map_err(|_| EngineError::Cleanup)?;
        control
            .set_nonblocking(true)
            .map_err(|_| EngineError::Cleanup)?;
        let control = AsyncUnixStream::from_std(control).map_err(|_| EngineError::Cleanup)?;
        let fd = inherited.as_raw_fd().to_string();
        // Resolve the running image in the kernel, including after its install path changes.
        let mut process = Command::new("/proc/self/exe");
        configure(&mut process);
        #[cfg(not(test))]
        process
            .arg(SUPERVISOR_ARGUMENT)
            .arg(fd)
            .arg(command)
            .args(args);
        #[cfg(test)]
        {
            process.args([
                "--quiet",
                "--exact",
                "transport::process::linux::supervisor_test_entry",
            ]);
            process.env("ALEPH_TEST_SUPERVISOR_FD", fd);
            process.env(
                "ALEPH_TEST_SUPERVISOR_COMMAND",
                serde_json::to_string(&(command, args)).unwrap(),
            );
        }
        // The socket is inherited only by this exec, never by unrelated launches.
        unsafe {
            process.as_std_mut().pre_exec(move || {
                if libc::fcntl(inherited.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok((
            process,
            Self {
                control: Mutex::new(Some(control)),
            },
        ))
    }

    pub(in crate::transport) async fn wait_started(
        &mut self,
        stop: &CancellationToken,
        timeout: Duration,
    ) -> Result<()> {
        let control = self
            .control
            .get_mut()
            .unwrap()
            .as_mut()
            .ok_or(EngineError::Cleanup)?;
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err(EngineError::Local(Diagnosis::Cancelled)),
            result = tokio::time::timeout(timeout, control.read_u8()) => match result {
                Ok(Ok(1)) => Ok(()),
                Ok(Ok(0)) => Err(EngineError::Local(Diagnosis::ConnectionUnavailable)),
                Ok(Err(_)) | Ok(Ok(_)) => Err(EngineError::Cleanup),
                Err(_) => Err(EngineError::Local(Diagnosis::TimedOut)),
            },
        }
    }

    pub(in crate::transport) async fn close(&self, child: &mut Child) -> Result<()> {
        // EOF requests cleanup. Keep the supervisor alive until it proves ECHILD.
        drop(self.control.lock().unwrap().take());
        match tokio::time::timeout(CLEANUP_WAIT + Duration::from_millis(100), child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            _ => Err(EngineError::Cleanup),
        }
    }
}

pub(crate) fn supervisor_main(args: impl Iterator<Item = OsString>) -> Option<bool> {
    let mut args = args.skip(1);
    if args.next().as_deref() != Some(SUPERVISOR_ARGUMENT.as_ref()) {
        return None;
    }
    let fd = args
        .next()
        .and_then(|fd| fd.to_str()?.parse::<RawFd>().ok());
    Some(match (fd, args.next()) {
        (Some(fd), Some(command)) => supervise(fd, command, args).is_ok(),
        _ => false,
    })
}

fn supervise(fd: RawFd, command: OsString, args: impl Iterator<Item = OsString>) -> io::Result<()> {
    if fd <= libc::STDERR_FILENO {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let control = unsafe { UnixStream::from_raw_fd(fd) };
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1
        || unsafe {
            libc::prctl(
                libc::PR_SET_CHILD_SUBREAPER,
                1 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
                0 as libc::c_ulong,
            )
        } == -1
    {
        return Err(io::Error::last_os_error());
    }
    let mut process = SyncCommand::new(command);
    process.args(args).stderr(Stdio::null());
    #[cfg(test)]
    process
        .env_remove("ALEPH_TEST_SUPERVISOR_FD")
        .env_remove("ALEPH_TEST_SUPERVISOR_COMMAND");
    let started = process.spawn().is_ok();
    // Only the server and its descendants may hold the data pipes open.
    unsafe {
        libc::close(libc::STDIN_FILENO);
        libc::close(libc::STDOUT_FILENO);
    }
    if (&control).write_all(&[u8::from(started)]).is_ok() {
        // Also clean up if the provider dies or drops the socket without a request.
        let _ = (&control).read_exact(&mut [0]);
    }
    reap_descendants()
}

fn reap_descendants() -> io::Result<()> {
    let deadline = Instant::now() + CLEANUP_WAIT;
    loop {
        match unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG | libc::__WALL) } {
            -1 => {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::ECHILD) => return Ok(()),
                    Some(libc::EINTR) => continue,
                    _ => return Err(error),
                }
            }
            0 => {
                // Reparenting moves descendants to this dedicated subreaper. No
                // other thread reaps children here, so these PIDs cannot be reused
                // before we signal them. Iterate until the kernel proves none remain.
                for task in std::fs::read_dir("/proc/self/task")? {
                    let children = match std::fs::read_to_string(task?.path().join("children")) {
                        Ok(children) => children,
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error),
                    };
                    for pid in children.split_whitespace() {
                        let pid = pid
                            .parse::<libc::pid_t>()
                            .ok()
                            .filter(|pid| *pid > 0)
                            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
                        unsafe { libc::kill(pid, libc::SIGKILL) };
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
    }
}

#[cfg(test)]
#[test]
fn supervisor_test_entry() {
    let Some(fd) = std::env::var("ALEPH_TEST_SUPERVISOR_FD")
        .ok()
        .and_then(|fd| fd.parse().ok())
    else {
        return;
    };
    let (command, args): (String, Vec<String>) =
        serde_json::from_str(&std::env::var("ALEPH_TEST_SUPERVISOR_COMMAND").unwrap()).unwrap();
    std::process::exit(i32::from(
        supervise(fd, command.into(), args.into_iter().map(OsString::from)).is_err(),
    ));
}
