use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{fs::OpenOptionsExt, net::UnixStream, process::CommandExt},
    },
    path::PathBuf,
    process::{Child as SyncChild, Command as SyncCommand, Stdio},
    sync::{Mutex, OnceLock},
    thread,
    time::Instant,
};

use aleph_mcp_provider_ipc::Diagnosis;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream as AsyncUnixStream,
};
use tokio_util::sync::CancellationToken;

use super::*;

const SUPERVISOR_ARGUMENT: &str = "--internal-stdio-supervisor";
const OBSERVER_FD: &str = "ALEPH_MCP_GUARDIAN_FD";
const OWNER_TOKEN: &str = "ALEPH_MCP_PROVIDER_OWNER_TOKEN";
const GUARDIAN_STATE_DIR: &str = "ALEPH_MCP_GUARDIAN_STATE_DIR";
const GUARDIAN_ROLE: &str = "ALEPH_MCP_PROVIDER_GUARDIAN";
const OBSERVE_EXIT: u8 = 1;
static OBSERVER: OnceLock<OwnedFd> = OnceLock::new();

pub(crate) fn start_guardian_observation() -> io::Result<()> {
    if let Some(observer) = inherited_observer()? {
        emit(&observer, 0)?;
        OBSERVER
            .set(observer)
            .map_err(|_| io::Error::from(io::ErrorKind::AlreadyExists))?;
    }
    Ok(())
}

fn inherited_observer() -> io::Result<Option<OwnedFd>> {
    let Some(fd) = std::env::var_os(OBSERVER_FD) else {
        return Ok(None);
    };
    let fd = fd
        .to_str()
        .and_then(|fd| fd.parse::<RawFd>().ok())
        .filter(|fd| *fd > libc::STDERR_FILENO)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    set_cloexec(fd, true)?;
    let observer = unsafe { OwnedFd::from_raw_fd(fd) };
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || (flags & libc::O_ACCMODE) != libc::O_WRONLY {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(fd, metadata.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    if (unsafe { metadata.assume_init() }.st_mode & libc::S_IFMT) != libc::S_IFIFO {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(observer))
}

fn set_cloexec(fd: RawFd, close: bool) -> io::Result<()> {
    let flags = if close { libc::FD_CLOEXEC } else { 0 };
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn emit(observer: &OwnedFd, tag: u8) -> io::Result<()> {
    // A single write below PIPE_BUF preserves records across concurrent guardians.
    let mut record = [tag; 5];
    record[1..].copy_from_slice(&std::process::id().to_le_bytes());
    loop {
        // Rust's executable entry point ignores SIGPIPE, so a lost observer is EPIPE.
        let written =
            unsafe { libc::write(observer.as_raw_fd(), record.as_ptr().cast(), record.len()) };
        if written == record.len() as libc::ssize_t {
            return Ok(());
        }
        if written >= 0 {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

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
        let server_group = unsafe { libc::getpgrp() };
        process.process_group(0);
        process
            .env(GUARDIAN_ROLE, "1")
            .env_remove(OWNER_TOKEN)
            .env_remove(OBSERVER_FD)
            .env_remove(GUARDIAN_STATE_DIR);
        if let Some(token) = std::env::var_os(OWNER_TOKEN) {
            process.env(OWNER_TOKEN, token);
        }
        if let Some(dir) = std::env::var_os(GUARDIAN_STATE_DIR) {
            process.env(GUARDIAN_STATE_DIR, dir);
        }
        let observer = OBSERVER.get().map(AsRawFd::as_raw_fd);
        if let Some(observer) = observer {
            process.env(OBSERVER_FD, observer.to_string());
        }
        #[cfg(not(test))]
        process
            .arg(SUPERVISOR_ARGUMENT)
            .arg(fd)
            .arg(server_group.to_string())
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
            process.env("ALEPH_TEST_SUPERVISOR_GROUP", server_group.to_string());
            process.env(
                "ALEPH_TEST_SUPERVISOR_COMMAND",
                serde_json::to_string(&(command, args)).unwrap(),
            );
        }
        // The socket is inherited only by this exec, never by unrelated launches.
        unsafe {
            process.as_std_mut().pre_exec(move || {
                set_cloexec(inherited.as_raw_fd(), false)?;
                if let Some(observer) = observer {
                    set_cloexec(observer, false)?;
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

    pub(in crate::transport) async fn probe_status(&mut self) -> io::Result<bool> {
        let control = self
            .control
            .get_mut()
            .unwrap()
            .as_mut()
            .ok_or(io::ErrorKind::NotConnected)?;
        control.write_u8(OBSERVE_EXIT).await?;
        match control.read_u8().await? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(io::ErrorKind::InvalidData.into()),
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
    let group = args
        .next()
        .and_then(|group| group.to_str()?.parse::<libc::pid_t>().ok());
    Some(match (fd, group, args.next()) {
        (Some(fd), Some(group), Some(command)) => supervise(fd, group, command, args).is_ok(),
        _ => false,
    })
}

fn supervise(
    fd: RawFd,
    group: libc::pid_t,
    command: OsString,
    args: impl Iterator<Item = OsString>,
) -> io::Result<()> {
    if fd <= libc::STDERR_FILENO || group <= 0 || group == unsafe { libc::getpgrp() } {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    set_cloexec(fd, true)?;
    let control = unsafe { UnixStream::from_raw_fd(fd) };
    if unsafe {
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
    let observer = inherited_observer()?;
    let pending = record_pending_guardian()?;
    if let Some(observer) = &observer {
        if let Err(error) = emit(observer, 1) {
            // No child has been admitted yet.
            confirm_guardian_cleanup(pending)?;
            return Err(error);
        }
    }
    let mut process = SyncCommand::new(command);
    process
        .args(args)
        .stderr(Stdio::null())
        .process_group(group)
        .env_remove(OBSERVER_FD)
        .env_remove(OWNER_TOKEN)
        .env_remove(GUARDIAN_STATE_DIR)
        .env_remove(GUARDIAN_ROLE);
    #[cfg(test)]
    process
        .env_remove("ALEPH_TEST_SUPERVISOR_FD")
        .env_remove("ALEPH_TEST_SUPERVISOR_GROUP")
        .env_remove("ALEPH_TEST_SUPERVISOR_COMMAND");
    let child = process.spawn();
    // Only the server and its descendants may hold the data pipes open.
    unsafe {
        libc::close(libc::STDIN_FILENO);
        libc::close(libc::STDOUT_FILENO);
    }
    let mut request = [0];
    let started = (&control).write_all(&[u8::from(child.is_ok())]);
    let probe_status = match child {
        Ok(mut child)
            if started.is_ok()
                && (&control).read_exact(&mut request).is_ok()
                && request == [OBSERVE_EXIT] =>
        {
            wait_probe_exit(&control, &mut child)
        }
        // EOF or a lost startup reply still requires cleaning the tree.
        _ => Ok(None),
    };
    reap_descendants()?;
    confirm_guardian_cleanup(pending)?;
    if let Some(observer) = &observer {
        // The per-binding proof is still valid if Core has already closed its reader.
        let _ = emit(observer, 2);
    }
    if let Some(success) = probe_status? {
        // The probe result is usable only after the same cleanup proof as a server.
        let _ = (&control).write_all(&[u8::from(success)]);
    }
    Ok(())
}

// Persist admission before spawning. A Guardian killed before ECHILD leaves
// evidence even if the Core's live observation pipe was lost in the same crash.
fn record_pending_guardian() -> io::Result<Option<PathBuf>> {
    let Some(dir) = std::env::var_os(GUARDIAN_STATE_DIR) else {
        return Ok(None);
    };
    let token = std::env::var(OWNER_TOKEN)
        .ok()
        .filter(|token| token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let dir = PathBuf::from(dir);
    let path = dir.join(format!("{token}.{}.guardian", std::process::id()));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.sync_all()?;
    File::open(dir)?.sync_all()?;
    Ok(Some(path))
}

fn confirm_guardian_cleanup(pending: Option<PathBuf>) -> io::Result<()> {
    if let Some(path) = pending {
        fs::remove_file(&path)?;
        File::open(path.parent().expect("guardian evidence has a parent"))?.sync_all()?;
    }
    Ok(())
}

fn wait_probe_exit(mut control: &UnixStream, child: &mut SyncChild) -> io::Result<Option<bool>> {
    control.set_read_timeout(Some(Duration::from_millis(20)))?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status.success()));
        }
        match control.read(&mut [0]) {
            Ok(_) => return Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error),
        }
    }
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
    let provider_group = std::env::var("ALEPH_TEST_SUPERVISOR_GROUP")
        .unwrap()
        .parse()
        .unwrap();
    std::process::exit(i32::from(
        supervise(
            fd,
            provider_group,
            command.into(),
            args.into_iter().map(OsString::from),
        )
        .is_err(),
    ));
}
