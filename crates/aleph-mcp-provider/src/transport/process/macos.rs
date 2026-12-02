use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    process::Command as SyncCommand,
};

use super::*;

const GATE_ARGUMENT: &str = "--internal-stdio-exec-gate";

pub(super) fn gated_command(
    command: &str,
    args: &[String],
    configure: impl FnOnce(&mut Command),
) -> Result<(Command, UnixStream)> {
    let (gate, inherited) = UnixStream::pair().map_err(|_| EngineError::Cleanup)?;
    let fd = inherited.as_raw_fd().to_string();
    let exe = std::env::current_exe().map_err(|_| EngineError::Cleanup)?;
    let mut process = Command::new(exe);
    configure(&mut process);
    process.kill_on_drop(true);
    #[cfg(not(test))]
    process.arg(GATE_ARGUMENT).arg(fd).arg(command).args(args);
    #[cfg(test)]
    {
        process.args([
            "--quiet",
            "--exact",
            "transport::process::macos::gate_test_entry",
        ]);
        process.env("ALEPH_TEST_GATE_FD", fd);
        process.env(
            "ALEPH_TEST_GATE_COMMAND",
            serde_json::to_string(&(command, args)).unwrap(),
        );
    }
    unsafe {
        process
            .as_std_mut()
            .pre_exec(move || set_cloexec(inherited.as_raw_fd(), false));
    }
    Ok((process, gate))
}

pub(super) fn release(mut gate: UnixStream) -> Result<()> {
    gate.write_all(&[1]).map_err(|_| EngineError::Cleanup)
}

pub(super) struct ForkWatch(OwnedFd);

impl ForkWatch {
    pub(super) fn new(pid: u32) -> Result<Self> {
        let queue = unsafe { libc::kqueue() };
        if queue == -1 {
            return Err(EngineError::Cleanup);
        }
        let queue = unsafe { OwnedFd::from_raw_fd(queue) };
        set_cloexec(queue.as_raw_fd(), true).map_err(|_| EngineError::Cleanup)?;
        let event = libc::kevent {
            ident: pid as libc::uintptr_t,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_ENABLE | libc::EV_CLEAR,
            fflags: libc::NOTE_FORK | libc::NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        if unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                &event,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        } != 0
        {
            return Err(EngineError::Cleanup);
        }
        Ok(Self(queue))
    }

    pub(super) fn exited_without_fork(&self) -> bool {
        let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
        let immediate = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        loop {
            match unsafe {
                libc::kevent(
                    self.0.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    event.as_mut_ptr(),
                    1,
                    &immediate,
                )
            } {
                1 => {
                    // XNU coalesces the watched NOTE_FORK and NOTE_EXIT flags.
                    // No event is consumed between registration and this read.
                    let event = unsafe { event.assume_init() };
                    return event.flags & libc::EV_ERROR == 0
                        && event.fflags & libc::NOTE_EXIT != 0
                        && event.fflags & libc::NOTE_FORK == 0;
                }
                -1 if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => continue,
                _ => return false,
            }
        }
    }
}

fn set_cloexec(fd: RawFd, close: bool) -> io::Result<()> {
    let flags = if close { libc::FD_CLOEXEC } else { 0 };
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) fn supervisor_main(args: impl Iterator<Item = OsString>) -> Option<bool> {
    let mut args = args.skip(1);
    if args.next().as_deref() != Some(GATE_ARGUMENT.as_ref()) {
        return None;
    }
    let fd = args
        .next()
        .and_then(|fd| fd.to_str()?.parse::<RawFd>().ok());
    Some(match (fd, args.next()) {
        (Some(fd), Some(command)) => gated_exec(fd, command, args).is_ok(),
        _ => false,
    })
}

fn gated_exec(
    fd: RawFd,
    command: OsString,
    args: impl Iterator<Item = OsString>,
) -> io::Result<()> {
    if fd <= libc::STDERR_FILENO {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut gate = unsafe { UnixStream::from_raw_fd(fd) };
    let mut start = [0];
    gate.read_exact(&mut start)?;
    if start[0] != 1 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    drop(gate);
    let mut process = SyncCommand::new(command);
    process.args(args);
    #[cfg(test)]
    process
        .env_remove("ALEPH_TEST_GATE_FD")
        .env_remove("ALEPH_TEST_GATE_COMMAND");
    Err(process.exec())
}

#[cfg(test)]
#[test]
fn gate_test_entry() {
    let Some(fd) = std::env::var("ALEPH_TEST_GATE_FD")
        .ok()
        .and_then(|fd| fd.parse().ok())
    else {
        return;
    };
    let command = std::env::var("ALEPH_TEST_GATE_COMMAND").unwrap();
    let (command, args): (OsString, Vec<OsString>) =
        serde_json::from_str::<(String, Vec<String>)>(&command)
            .map(|(command, args)| {
                (
                    command.into(),
                    args.into_iter().map(OsString::from).collect(),
                )
            })
            .unwrap();
    std::process::exit(if gated_exec(fd, command, args.into_iter()).is_ok() {
        0
    } else {
        1
    });
}
