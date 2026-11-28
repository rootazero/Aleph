use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{ContainedTerminal, ExitEvidence, Launch, CLEANUP_WAIT};

const POLL: Duration = Duration::from_millis(10);
const CHANNEL_FD: i32 = 3;
const REGISTER: u8 = 1;
const REAP: u8 = 2;

#[derive(Clone)]
pub(crate) enum Owner {
    Local,
    Remote(Arc<Guardian>),
}

impl Owner {
    pub(crate) fn local() -> Self {
        Self::Local
    }

    pub(crate) fn standalone() -> io::Result<Self> {
        if unsafe { libc::fcntl(CHANNEL_FD, libc::F_GETFD) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let connection = unsafe { UnixStream::from_raw_fd(CHANNEL_FD) };
        nonnegative(unsafe { libc::fcntl(CHANNEL_FD, libc::F_SETFD, libc::FD_CLOEXEC) })?;
        connection.set_read_timeout(Some(CLEANUP_WAIT + Duration::from_secs(1)))?;
        connection.set_write_timeout(Some(CLEANUP_WAIT))?;
        Ok(Self::Remote(Arc::new(Guardian {
            connection: Mutex::new(connection),
        })))
    }

    fn register(&self, session: Identity) -> io::Result<()> {
        match self {
            Self::Local => check_leader(session),
            Self::Remote(guardian) => guardian.send(REGISTER, session),
        }
    }

    fn reap(&self, session: Identity) -> io::Result<()> {
        match self {
            Self::Local => reap(session),
            Self::Remote(guardian) => guardian.send(REAP, session),
        }
    }
}

pub(crate) struct Guardian {
    connection: Mutex<UnixStream>,
}

impl Guardian {
    fn send(&self, command: u8, session: Identity) -> io::Result<()> {
        let mut connection = self
            .connection
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut message = [0; 13];
        message[0] = command;
        message[1..5].copy_from_slice(&session.pid.to_ne_bytes());
        message[5..].copy_from_slice(&session.birth.to_ne_bytes());
        connection.write_all(&message)?;
        let mut reply = [0];
        connection.read_exact(&mut reply)?;
        if reply[0] == 0 {
            Ok(())
        } else {
            Err(io::Error::other(
                "terminal guardian could not verify the session",
            ))
        }
    }
}

/// Supervise the executable's private execution child. Only that child can
/// write protocol frames. It must register a shell before releasing the gate.
pub fn supervise_stdio() -> io::Result<()> {
    #[cfg(target_os = "linux")]
    nonnegative(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) })?;
    let (mut connection, inherited) = UnixStream::pair()?;
    let fd = inherited.as_raw_fd();
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--terminal-execution")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit());
    unsafe {
        command.pre_exec(move || {
            nonnegative(libc::dup2(fd, CHANNEL_FD))?;
            nonnegative(libc::fcntl(CHANNEL_FD, libc::F_SETFD, 0))?;
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    drop(inherited);
    // Release the guardian's copy of the response pipe. It still observes
    // the Core input pipe for HUP without consuming any protocol bytes.
    let null = std::fs::OpenOptions::new().write(true).open("/dev/null")?;
    nonnegative(unsafe { libc::dup2(null.as_raw_fd(), libc::STDOUT_FILENO) })?;
    connection.set_read_timeout(Some(CLEANUP_WAIT))?;
    let mut sessions = HashMap::new();
    let result = guardian_loop(&mut connection, &mut sessions);
    drop(connection);
    let cleanup = reap_registered(&mut sessions, &mut HashSet::new());
    // The execution child owns std::process::Child handles for its leaders.
    // Once it exits, the Linux subreaper can also wait its adopted jobs.
    let status = child.wait()?;
    #[cfg(target_os = "linux")]
    reap_adopted()?;
    result.and(cleanup)?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "terminal execution child: {status}"
        )))
    }
}

fn reap_registered(
    sessions: &mut HashMap<i32, Identity>,
    settled: &mut HashSet<Identity>,
) -> io::Result<()> {
    let mut result = Ok(());
    sessions.retain(|_, identity| match reap(*identity) {
        Ok(()) => {
            settled.insert(*identity);
            false
        }
        Err(error) => {
            eprintln!(
                "terminal guardian: session {} cleanup: {error}",
                identity.pid
            );
            result = Err(error);
            true
        }
    });
    result
}

#[cfg(target_os = "linux")]
fn reap_adopted_job(pid: i32) -> io::Result<()> {
    match unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) } {
        result if result >= 0 => Ok(()),
        _ => match io::Error::last_os_error() {
            error if error.raw_os_error() == Some(libc::ECHILD) => Ok(()),
            error => Err(error),
        },
    }
}

#[cfg(target_os = "linux")]
fn reap_adopted() -> io::Result<()> {
    // An escaped session is outside this process owner's cleanup scope. Reap
    // exited adopted children without waiting on unrelated living programs.
    loop {
        let mut status = 0;
        match unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) } {
            0 => return Ok(()),
            pid if pid > 0 => continue,
            _ => match io::Error::last_os_error() {
                error if error.raw_os_error() == Some(libc::EINTR) => continue,
                error if error.raw_os_error() == Some(libc::ECHILD) => return Ok(()),
                error => return Err(error),
            },
        }
    }
}

fn guardian_loop(
    connection: &mut UnixStream,
    sessions: &mut HashMap<i32, Identity>,
) -> io::Result<()> {
    let mut core_open = true;
    let mut settled = HashSet::new();
    loop {
        let mut fds = [
            libc::pollfd {
                fd: connection.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if core_open { libc::STDIN_FILENO } else { -1 },
                events: 0,
                revents: 0,
            },
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        // EOF on either liveness pipe closes the launch gate and takes over
        // every registered session. Process their identities before exiting.
        let lost = libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
        if fds[0].revents & lost != 0 {
            return Ok(());
        }
        if fds[1].revents & lost != 0 {
            core_open = false;
            // Keep the control channel alive so the worker can consume the
            // reaping receipts and settle its readers after Core's pipe closes.
            let _ = reap_registered(sessions, &mut settled);
        }
        if fds[0].revents & libc::POLLIN == 0 {
            continue;
        }
        let mut message = [0; 13];
        match connection.read_exact(&mut message) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error),
        }
        let identity = Identity {
            pid: i32::from_ne_bytes(message[1..5].try_into().unwrap()),
            birth: u64::from_ne_bytes(message[5..].try_into().unwrap()),
        };
        let outcome = match message[0] {
            REGISTER if core_open && identity.pid > 0 && !sessions.contains_key(&identity.pid) => {
                check_leader(identity).map(|()| {
                    sessions.insert(identity.pid, identity);
                })
            }
            REAP if sessions.get(&identity.pid) == Some(&identity) => reap(identity).map(|()| {
                sessions.remove(&identity.pid);
            }),
            REAP if settled.remove(&identity) => Ok(()),
            _ => Err(io::Error::other("unexpected terminal guardian request")),
        };
        if let Err(error) = &outcome {
            eprintln!("terminal guardian: session {}: {error}", identity.pid);
        }
        connection.write_all(&[u8::from(outcome.is_err())])?;
    }
}

pub(crate) struct Master(Option<File>);

impl Master {
    pub(crate) fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
        let tty = self
            .0
            .as_ref()
            .ok_or_else(|| io::Error::other("PTY closed"))?;
        let size = winsize(rows, cols);
        nonnegative(unsafe { libc::ioctl(tty.as_raw_fd(), libc::TIOCSWINSZ, &size) }).map(|_| ())
    }

    pub(crate) fn close(&mut self) {
        self.0.take();
    }
}

pub(crate) struct ManagedChild {
    child: Child,
    session: Identity,
    owner: Owner,
    exit: Option<ExitEvidence>,
}

impl ManagedChild {
    pub(crate) fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn poll(&mut self) -> io::Result<Option<ExitEvidence>> {
        if let Some(exit) = self.exit {
            return Ok(Some(exit));
        }
        // WNOWAIT keeps the exited leader's PID reserved until the guardian
        // verifies every other member of the registered session is gone.
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        nonnegative(unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        })?;
        if unsafe { info.si_pid() } == 0 {
            return Ok(None);
        }
        let code = (info.si_code == libc::CLD_EXITED).then(|| unsafe { info.si_status() as u32 });
        Ok(Some(ExitEvidence { exit_code: code }))
    }

    pub(crate) fn stop(&mut self) -> io::Result<ExitEvidence> {
        if let Some(exit) = self.exit {
            return Ok(exit);
        }
        self.owner.reap(self.session)?;
        let deadline = Instant::now() + CLEANUP_WAIT;
        loop {
            if let Some(status) = self.child.try_wait()? {
                let exit = ExitEvidence {
                    exit_code: status.code().map(|code| code as u32),
                };
                self.exit = Some(exit);
                return Ok(exit);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "terminal leader has not exited",
                ));
            }
            std::thread::sleep(POLL);
        }
    }
}

pub(super) fn spawn(launch: Launch, owner: &Owner) -> io::Result<ContainedTerminal> {
    let (mut master_fd, mut slave_fd) = (-1, -1);
    let mut size = winsize(launch.rows, launch.cols);
    nonnegative(unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::addr_of_mut!(size),
        )
    })?;
    let master = unsafe { File::from_raw_fd(master_fd) };
    let slave = unsafe { File::from_raw_fd(slave_fd) };
    for fd in [master_fd, slave_fd] {
        nonnegative(unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) })?;
    }
    let flags = nonnegative(unsafe { libc::fcntl(master_fd, libc::F_GETFL) })?;
    nonnegative(unsafe { libc::fcntl(master_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) })?;
    let reader = master.try_clone()?;
    let writer = master.try_clone()?;

    let (mut ready, ready_to_parent) = io::pipe()?;
    let (gate_from_parent, mut gate) = io::pipe()?;
    let (parent_ready, parent_gate) = (ready.as_raw_fd(), gate.as_raw_fd());
    let mut command = Command::new(&launch.program);
    if launch.login {
        let name = launch
            .program
            .file_name()
            .unwrap_or(launch.program.as_os_str());
        let mut login_name = std::ffi::OsString::from("-");
        login_name.push(name);
        command.arg0(login_name);
    }
    command
        .args(launch.args)
        .env_clear()
        .envs(launch.env)
        .current_dir(launch.cwd)
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // Rust's spawn waits for exec. A scoped launch thread lets this thread
    // register the child while pre_exec waits at the private pipe gate. The
    // child only invokes async-signal-safe calls before the shell exec.
    unsafe {
        command.pre_exec(move || {
            libc::close(parent_ready);
            libc::close(parent_gate);
            nonnegative(libc::setsid())?;
            #[cfg(target_os = "linux")]
            let set_controlling_tty = libc::TIOCSCTTY;
            #[cfg(target_os = "macos")]
            let set_controlling_tty = libc::c_ulong::from(libc::TIOCSCTTY);
            nonnegative(libc::ioctl(libc::STDIN_FILENO, set_controlling_tty, 0))?;
            let pid = libc::getpid().to_ne_bytes();
            if libc::write(ready_to_parent.as_raw_fd(), pid.as_ptr().cast(), pid.len())
                != pid.len() as isize
            {
                return Err(io::Error::last_os_error());
            }
            let mut signal = 0u8;
            if libc::read(
                gate_from_parent.as_raw_fd(),
                (&mut signal as *mut u8).cast(),
                1,
            ) != 1
                || signal != 1
            {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            Ok(())
        });
    }
    let (child, session) = std::thread::scope(|scope| {
        let spawn = std::thread::Builder::new().spawn_scoped(scope, move || command.spawn())?;
        let mut pid = [0; 4];
        let mut registered = None;
        let launch_result = (|| {
            ready.read_exact(&mut pid)?;
            let session = identity(i32::from_ne_bytes(pid))?
                .ok_or_else(|| io::Error::other("PTY launch gate lost its process"))?
                .identity;
            owner.register(session)?;
            registered = Some(session);
            gate.write_all(&[1])?;
            Ok::<_, io::Error>(session)
        })();
        drop(gate);
        let child_result = spawn
            .join()
            .map_err(|_| io::Error::other("PTY launch thread panicked"))?;
        match (launch_result, child_result) {
            (Ok(session), Ok(child)) => Ok((child, session)),
            (gate_result, child_result) => {
                if let Some(session) = registered {
                    owner.reap(session)?;
                }
                Err(child_result.err().or_else(|| gate_result.err()).unwrap())
            }
        }
    })?;
    Ok(ContainedTerminal {
        master: Master(Some(master)),
        reader: Box::new(reader),
        writer: Box::new(writer),
        child: ManagedChild {
            child,
            session,
            owner: owner.clone(),
            exit: None,
        },
        label: launch.label,
    })
}

fn winsize(rows: u16, cols: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn nonnegative(value: i32) -> io::Result<i32> {
    if value < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Identity {
    pid: i32,
    birth: u64,
}

struct Process {
    identity: Identity,
    session: i32,
    zombie: bool,
}

fn check_leader(leader: Identity) -> io::Result<()> {
    if identity(leader.pid)?
        .is_some_and(|proc| proc.identity == leader && proc.session == leader.pid && !proc.zombie)
    {
        Ok(())
    } else {
        Err(io::Error::other("PTY launch session identity changed"))
    }
}

fn reap(leader: Identity) -> io::Result<()> {
    let deadline = Instant::now() + CLEANUP_WAIT;
    let mut empty = false;
    loop {
        if identity(leader.pid)?.is_some_and(|proc| proc.identity != leader) {
            return Err(io::Error::other("terminal session leader PID was reused"));
        }
        let mut live = false;
        for pid in process_ids()? {
            if session_id(pid)? != Some(leader.pid) {
                continue;
            }
            if let Some(process) = identity(pid)? {
                if process.session != leader.pid {
                    continue;
                }
                if !process.zombie {
                    live = true;
                    terminate(&process, leader)?;
                }
                #[cfg(target_os = "linux")]
                if process.zombie && process.identity != leader {
                    reap_adopted_job(process.identity.pid)?;
                }
            }
        }
        // Repeat an empty snapshot so exit and concurrent fork can't leave
        // a newly listed child behind a process missed during enumeration.
        if !live && empty {
            return Ok(());
        }
        empty = !live;
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "live processes remain in terminal session",
            ));
        }
        std::thread::sleep(POLL);
    }
}

fn matches_process(process: &Process, leader: Identity) -> io::Result<bool> {
    let same = identity(process.identity.pid)?.is_some_and(|current| {
        current.identity == process.identity && current.session == leader.pid && !current.zombie
    });
    let recycled = identity(leader.pid)?.is_some_and(|current| current.identity != leader);
    if recycled {
        return Err(io::Error::other("terminal session leader PID was reused"));
    }
    Ok(same)
}

#[cfg(target_os = "linux")]
fn terminate(process: &Process, leader: Identity) -> io::Result<()> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, process.identity.pid, 0) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ESRCH) => Ok(()),
            Some(libc::ENOSYS) => kill_checked(process, leader),
            _ => Err(error),
        };
    }
    let handle = unsafe { File::from_raw_fd(fd as i32) };
    if !matches_process(process, leader)? {
        return Ok(());
    }
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            handle.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    signal_result(result as i32)
}

#[cfg(target_os = "macos")]
fn terminate(process: &Process, leader: Identity) -> io::Result<()> {
    kill_checked(process, leader)
}

fn kill_checked(process: &Process, leader: Identity) -> io::Result<()> {
    if matches_process(process, leader)? {
        signal_result(unsafe { libc::kill(process.identity.pid, libc::SIGKILL) })?;
    }
    Ok(())
}

fn signal_result(result: i32) -> io::Result<()> {
    match nonnegative(result) {
        Ok(_) => Ok(()),
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn process_ids() -> io::Result<Vec<i32>> {
    std::fs::read_dir("/proc")?
        .filter_map(|entry| match entry {
            Ok(entry) => entry.file_name().to_str()?.parse().ok().map(Ok),
            Err(error) => Some(Err(error)),
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn identity(pid: i32) -> io::Result<Option<Process>> {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error),
    };
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(|| io::Error::other("malformed proc stat"))?;
    let tail = std::str::from_utf8(&stat[end + 1..]).map_err(io::Error::other)?;
    let mut fields = tail.split_ascii_whitespace();
    let state = fields.next();
    let session = fields
        .nth(2)
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| io::Error::other("missing proc session"))?;
    let birth = fields
        .nth(15)
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| io::Error::other("missing proc start time"))?;
    Ok(Some(Process {
        identity: Identity { pid, birth },
        session,
        zombie: matches!(state, Some("Z" | "X")),
    }))
}

#[cfg(target_os = "macos")]
fn process_ids() -> io::Result<Vec<i32>> {
    use std::mem::size_of;
    const PROC_ALL_PIDS: u32 = 1;
    let bytes =
        nonnegative(unsafe { libc::proc_listpids(PROC_ALL_PIDS, 0, std::ptr::null_mut(), 0) })?
            as usize;
    let mut pids = vec![0i32; bytes / size_of::<i32>() + 256];
    let found = nonnegative(unsafe {
        libc::proc_listpids(
            PROC_ALL_PIDS,
            0,
            pids.as_mut_ptr().cast(),
            (pids.len() * size_of::<i32>()) as i32,
        )
    })? as usize;
    if found >= pids.len() * size_of::<i32>() {
        return Err(io::Error::other(
            "terminal process snapshot exceeded capacity",
        ));
    }
    pids.truncate(found / size_of::<i32>());
    pids.retain(|pid| *pid > 0);
    Ok(pids)
}

fn session_id(pid: i32) -> io::Result<Option<i32>> {
    match nonnegative(unsafe { libc::getsid(pid) }) {
        Ok(session) => Ok(Some(session)),
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "macos")]
fn identity(pid: i32) -> io::Result<Option<Process>> {
    use std::mem::size_of;
    let Some(session) = session_id(pid)? else {
        return Ok(None);
    };
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let found = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size_of::<libc::proc_bsdinfo>() as i32,
        )
    };
    if found != size_of::<libc::proc_bsdinfo>() as i32 {
        let error = io::Error::last_os_error();
        return if matches!(error.raw_os_error(), Some(libc::ESRCH | libc::ENOENT)) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let info = unsafe { info.assume_init() };
    let birth = info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec;
    Ok(Some(Process {
        identity: Identity { pid, birth },
        session,
        zombie: info.pbi_status == 5,
    }))
}
