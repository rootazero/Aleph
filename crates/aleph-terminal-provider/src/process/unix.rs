use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{ContainedTerminal, ExitEvidence, Launch, CLEANUP_WAIT};

const POLL: Duration = Duration::from_millis(10);
const CHILD_EXIT_POLL_MS: libc::c_int = 100;
const LAUNCH_GATE_WAIT: Duration = Duration::from_secs(8);
const CHANNEL_FD: i32 = 3;
const REGISTER: u8 = 1;
const REAP: u8 = 2;

#[derive(Clone)]
pub(crate) enum Owner {
    Local,
    Remote(Arc<Guardian>),
    #[cfg(all(test, target_os = "linux"))]
    FailReapOnce(Arc<std::sync::atomic::AtomicI32>),
    #[cfg(all(test, target_os = "linux"))]
    RejectAtGate(Arc<std::sync::Barrier>, std::sync::mpsc::Sender<i32>),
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
            connection,
            available: Mutex::new(true),
        })))
    }

    fn register(&self, session: Identity) -> io::Result<()> {
        match self {
            Self::Local => register_leader(session),
            #[cfg(all(test, target_os = "linux"))]
            Self::FailReapOnce(_) => register_leader(session),
            Self::Remote(guardian) => guardian.send(REGISTER, session),
            #[cfg(all(test, target_os = "linux"))]
            Self::RejectAtGate(_, ready) => {
                ready.send(session.pid).unwrap();
                Err(io::Error::other("rejected at launch gate"))
            }
        }
    }

    fn reap(&self, session: Identity) -> io::Result<()> {
        match self {
            Self::Local => reap(session),
            #[cfg(all(test, target_os = "linux"))]
            Self::FailReapOnce(failed_pid) => {
                use std::sync::atomic::Ordering;
                reap(session)?;
                if failed_pid
                    .compare_exchange(session.pid, -1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return Err(io::Error::other("injected cleanup failure"));
                }
                Ok(())
            }
            Self::Remote(guardian) => guardian.send(REAP, session),
            #[cfg(all(test, target_os = "linux"))]
            Self::RejectAtGate(..) => unreachable!(),
        }
    }
}

pub(crate) struct Guardian {
    // Keep the descriptor reserved for the lifetime of the owner so a shell's
    // pre_exec can close its inherited copy even after an exchange fails.
    connection: UnixStream,
    available: Mutex<bool>,
}

impl Guardian {
    fn send(&self, command: u8, session: Identity) -> io::Result<()> {
        let mut available = self
            .available
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !*available {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "terminal guardian connection lost",
            ));
        }
        let mut connection = &self.connection;
        let mut message = [0; 13];
        message[0] = command;
        message[1..5].copy_from_slice(&session.pid.to_ne_bytes());
        message[5..].copy_from_slice(&session.birth.to_ne_bytes());
        let mut reply = [0];
        if let Err(error) = connection
            .write_all(&message)
            .and_then(|()| connection.read_exact(&mut reply))
        {
            // A timed-out or partial exchange destroys the framing.
            *available = false;
            let _ = connection.shutdown(std::net::Shutdown::Both);
            return Err(error);
        }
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
    connection.set_write_timeout(Some(CLEANUP_WAIT))?;
    let mut sessions = HashMap::new();
    let result = guardian_loop(
        &mut connection,
        io::stdin().as_fd(),
        &mut child,
        &mut sessions,
    );
    drop(connection);
    let cleanup = reap_registered(&mut sessions, &mut HashSet::new());
    // The execution child owns std::process::Child handles for its leaders.
    // Once it exits, the Linux subreaper can also wait its adopted jobs.
    let status = child.wait();
    #[cfg(target_os = "linux")]
    let adopted = reap_adopted();
    result.and(cleanup)?;
    let status = status?;
    #[cfg(target_os = "linux")]
    adopted?;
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
            if result.is_ok() {
                result = Err(error);
            }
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
    core: BorrowedFd<'_>,
    child: &mut Child,
    sessions: &mut HashMap<i32, Identity>,
) -> io::Result<()> {
    let mut core_open = true;
    let mut settled = HashSet::new();
    loop {
        // try_wait observes our own child through the OS and caches its status
        // for the final wait, independently of either transport descriptor.
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        let mut fds = [
            libc::pollfd {
                fd: connection.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if core_open { core.as_raw_fd() } else { -1 },
                events: 0,
                revents: 0,
            },
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, CHILD_EXIT_POLL_MS) } < 0 {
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
                register_leader(identity).map(|()| {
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
    let (master, slave) = open_pty(launch.rows, launch.cols)?;
    let reader = master.try_clone()?;
    let writer = master.try_clone()?;

    #[cfg(all(test, target_os = "linux"))]
    if let Owner::RejectAtGate(barrier, _) = owner {
        barrier.wait();
    }
    // Even CLOEXEC descriptors are inherited until exec. Serialize native
    // terminal launches until the gate endpoints and child handoff are settled.
    static LAUNCH_LOCK: Mutex<()> = Mutex::new(());
    let launch_lock = LAUNCH_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let (mut ready, ready_to_parent) = UnixStream::pair()?;
    ready.set_read_timeout(Some(CLEANUP_WAIT))?;
    ready_to_parent.set_write_timeout(Some(CLEANUP_WAIT))?;
    let (gate_from_parent, mut gate) = UnixStream::pair()?;
    // The child must also leave the gate if registration doesn't finish.
    gate_from_parent.set_read_timeout(Some(LAUNCH_GATE_WAIT))?;
    gate.set_write_timeout(Some(CLEANUP_WAIT))?;
    let (parent_ready, parent_gate) = (ready.as_raw_fd(), gate.as_raw_fd());
    let guardian_fd = match owner {
        Owner::Remote(guardian) => Some(guardian.connection.as_raw_fd()),
        _ => None,
    };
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
            if let Some(fd) = guardian_fd {
                libc::close(fd);
            }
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
        let received = ready.read_exact(&mut pid);
        let closed_before_ready =
            matches!(&received, Err(error) if error.kind() == io::ErrorKind::UnexpectedEof);
        let mut registered = None;
        let launch_result = received.and_then(|()| {
            let session = identity(i32::from_ne_bytes(pid))?
                .ok_or_else(|| io::Error::other("PTY launch gate lost its process"))?
                .identity;
            owner.register(session)?;
            registered = Some(session);
            gate.write_all(&[1])?;
            Ok(session)
        });
        // Wake the child while reserving both parent descriptor numbers until
        // pre_exec has closed its inherited copies, even if readiness timed out.
        let _ = gate.shutdown(std::net::Shutdown::Write);
        let child_result = spawn
            .join()
            .map_err(|_| io::Error::other("PTY launch thread panicked"))
            .and_then(|result| result);
        drop(gate);
        drop(ready);
        drop(launch_lock);
        match (launch_result, child_result) {
            (Ok(session), Ok(child)) => Ok((child, session)),
            (gate_result, child_result) => {
                if let Some(session) = registered {
                    if let Err(error) = owner.reap(session) {
                        eprintln!("terminal launch: session {} cleanup: {error}", session.pid);
                    }
                }
                let gate_error = gate_result.err();
                let child_error = child_result.err();
                // A pre-exec failure closes readiness without a message.
                // Otherwise the first gate error precedes child cancellation.
                let first_error = if closed_before_ready {
                    child_error.or(gate_error)
                } else {
                    gate_error.or(child_error)
                };
                Err(first_error.unwrap())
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

fn open_pty(rows: u16, cols: u16) -> io::Result<(File, File)> {
    // Set close-on-exec when each descriptor is installed. Another concurrent
    // fork may occur anywhere between opening and configuring these handles.
    let fd = unsafe {
        libc::open(
            c"/dev/ptmx".as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    let master = unsafe { File::from_raw_fd(nonnegative(fd)?) };
    nonnegative(unsafe { libc::grantpt(fd) })?;
    nonnegative(unsafe { libc::unlockpt(fd) })?;
    let slave = open_slave(fd)?;
    let size = winsize(rows, cols);
    nonnegative(unsafe { libc::ioctl(slave.as_raw_fd(), libc::TIOCSWINSZ, &size) })?;
    Ok((master, slave))
}

#[cfg(target_os = "linux")]
fn open_slave(master: i32) -> io::Result<File> {
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    let fd = nonnegative(unsafe { libc::ioctl(master, libc::TIOCGPTPEER, flags) })?;
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(target_os = "macos")]
fn open_slave(master: i32) -> io::Result<File> {
    let mut name = [0 as libc::c_char; 128];
    nonnegative(unsafe {
        libc::ioctl(
            master,
            libc::c_ulong::from(libc::TIOCPTYGNAME),
            name.as_mut_ptr(),
        )
    })?;
    let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
    let fd = nonnegative(unsafe { libc::open(name.as_ptr(), flags) })?;
    Ok(unsafe { File::from_raw_fd(fd) })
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
    #[cfg(target_os = "macos")]
    pid_version: i32,
}

fn register_leader(leader: Identity) -> io::Result<()> {
    verify_signal_support()?;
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
fn pidfd(pid: i32) -> io::Result<File> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    Ok(unsafe { File::from_raw_fd(nonnegative(fd as i32)?) })
}

#[cfg(target_os = "linux")]
fn pidfd_signal(handle: &File, signum: i32) -> io::Result<()> {
    let result = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            handle.as_raw_fd(),
            signum,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    nonnegative(result as i32).map(|_| ())
}

#[cfg(target_os = "linux")]
fn verify_signal_support() -> io::Result<()> {
    let result = pidfd(unsafe { libc::getpid() }).and_then(|handle| pidfd_signal(&handle, 0));
    result.map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("pidfd signaling unavailable: {error}"),
        )
    })
}

#[cfg(target_os = "linux")]
fn terminate(process: &Process, leader: Identity) -> io::Result<()> {
    ignore_missing((|| {
        let handle = pidfd(process.identity.pid)?;
        if matches_process(process, leader)? {
            pidfd_signal(&handle, libc::SIGKILL)?;
        }
        Ok(())
    })())
}

#[cfg(target_os = "macos")]
type AuditSignal = unsafe extern "C" fn(*mut [u32; 8], i32) -> i32;

#[cfg(target_os = "macos")]
fn audit_signal() -> io::Result<AuditSignal> {
    static SIGNAL: std::sync::OnceLock<Option<AuditSignal>> = std::sync::OnceLock::new();
    SIGNAL
        .get_or_init(|| {
            let symbol =
                unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"proc_signal_with_audittoken".as_ptr()) };
            if symbol.is_null() {
                None
            } else {
                Some(unsafe { std::mem::transmute::<*mut libc::c_void, AuditSignal>(symbol) })
            }
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "macOS identity-bound process signaling is unavailable",
            )
        })
}

#[cfg(target_os = "macos")]
fn verify_signal_support() -> io::Result<()> {
    let pid = unsafe { libc::getpid() };
    let own = bsd_identity(pid)?.ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH))?;
    let mut stale = [0; 8];
    stale[5] = pid as u32;
    stale[7] = (own.unique.pid_version as u32) ^ 1;
    // Unknown proc_info commands return EINVAL. A live PID with the wrong
    // version must return ESRCH without delivering a signal.
    let result = unsafe { audit_signal()?(&mut stale, libc::SIGCHLD) };
    if result == libc::ESRCH {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("macOS identity-bound process signaling probe returned {result}"),
        ))
    }
}

#[cfg(target_os = "macos")]
fn terminate(process: &Process, leader: Identity) -> io::Result<()> {
    if !matches_process(process, leader)? {
        return Ok(());
    }
    let mut token = [0; 8];
    token[5] = process.identity.pid as u32;
    token[7] = process.pid_version as u32;
    let result = unsafe { audit_signal()?(&mut token, libc::SIGKILL) };
    if result == 0 {
        Ok(())
    } else {
        ignore_missing(Err(io::Error::from_raw_os_error(result)))
    }
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
        result => result,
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
#[repr(C)]
struct ProcUniqueIdentifier {
    uuid: [u8; 16],
    unique_id: u64,
    parent_unique_id: u64,
    pid_version: i32,
    reserved: u32,
    reserved_tail: [u64; 2],
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct ProcBsdWithIdentity {
    bsd: libc::proc_bsdinfo,
    unique: ProcUniqueIdentifier,
}

#[cfg(target_os = "macos")]
fn bsd_identity(pid: i32) -> io::Result<Option<ProcBsdWithIdentity>> {
    const PROC_PIDT_BSDINFOWITHUNIQID: i32 = 18;
    let mut info = std::mem::MaybeUninit::<ProcBsdWithIdentity>::uninit();
    let size = std::mem::size_of::<ProcBsdWithIdentity>() as i32;
    let found = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDT_BSDINFOWITHUNIQID,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if found == size {
        Ok(Some(unsafe { info.assume_init() }))
    } else {
        let error = io::Error::last_os_error();
        if matches!(error.raw_os_error(), Some(libc::ESRCH | libc::ENOENT)) {
            Ok(None)
        } else {
            Err(error)
        }
    }
}

#[cfg(target_os = "macos")]
fn identity(pid: i32) -> io::Result<Option<Process>> {
    let Some(before) = bsd_identity(pid)? else {
        return Ok(None);
    };
    let Some(session) = session_id(pid)? else {
        return Ok(None);
    };
    let Some(after) = bsd_identity(pid)? else {
        return Ok(None);
    };
    // getsid is a separate lookup. Bind its result to one PID version before
    // using the kernel's audit-token signal to address that same incarnation.
    if before.unique.unique_id != after.unique.unique_id
        || before.unique.pid_version != after.unique.pid_version
    {
        return Ok(None);
    }
    Ok(Some(Process {
        identity: Identity {
            pid,
            birth: after.unique.unique_id,
        },
        session,
        zombie: after.bsd.pbi_status == 5,
        pid_version: after.unique.pid_version,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guardian_observes_its_child_exit_with_both_peers_open() {
        let (mut connection, peer) = UnixStream::pair().unwrap();
        let (core, core_peer) = UnixStream::pair().unwrap();
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exit 23"])
            .spawn()
            .unwrap();
        let (finished, receipt) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut sessions = HashMap::new();
                guardian_loop(&mut connection, core.as_fd(), &mut child, &mut sessions).unwrap();
                finished.send(child.wait().unwrap().code()).unwrap();
            });
            let status = receipt.recv_timeout(CLEANUP_WAIT);
            drop((peer, core_peer));
            assert_eq!(status, Ok(Some(23)));
        });
    }

    #[test]
    fn timed_out_reap_cannot_release_a_different_launch_gate() {
        let (connection, mut peer) = UnixStream::pair().unwrap();
        connection
            .set_read_timeout(Some(Duration::from_millis(40)))
            .unwrap();
        let guardian = Guardian {
            connection,
            available: Mutex::new(true),
        };
        let first = Identity { pid: 101, birth: 1 };
        let second = Identity { pid: 102, birth: 2 };
        assert!(matches!(
            guardian.send(REAP, first).unwrap_err().kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
        let mut request = [0; 13];
        peer.read_exact(&mut request).unwrap();
        assert_eq!(request[0], REAP);
        // Hold the first reply until the request has already timed out.
        let _ = peer.write_all(&[0]);
        assert!(
            guardian.send(REGISTER, second).is_err(),
            "the stale REAP receipt authorized REGISTER"
        );
        assert_eq!(
            peer.read(&mut request).unwrap(),
            0,
            "a second exchange reached the poisoned connection"
        );
    }

    #[test]
    fn delayed_launch_registration_retains_the_child_until_rejection_settles() {
        let (connection, mut peer) = UnixStream::pair().unwrap();
        connection.set_read_timeout(Some(CLEANUP_WAIT)).unwrap();
        peer.set_read_timeout(Some(CLEANUP_WAIT)).unwrap();
        let owner = Owner::Remote(Arc::new(Guardian {
            connection,
            available: Mutex::new(true),
        }));
        let cwd = tempfile::tempdir().unwrap();
        let launch = Launch {
            program: "/bin/sh".into(),
            args: ["-c", ": > started"].map(Into::into).into(),
            env: Default::default(),
            cwd: cwd.path().into(),
            login: false,
            rows: 24,
            cols: 80,
            label: "sh".into(),
        };
        let (done, result) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                done.send(spawn(launch, &owner).err()).unwrap();
            });
            let mut request = [0; 13];
            peer.read_exact(&mut request).unwrap();
            assert_eq!(request[0], REGISTER);
            let pid = i32::from_ne_bytes(request[1..5].try_into().unwrap());
            let birth = u64::from_ne_bytes(request[5..].try_into().unwrap());
            assert!(matches!(
                result.recv_timeout(Duration::from_millis(50)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            assert_eq!(identity(pid).unwrap().unwrap().identity.birth, birth);
            assert!(!cwd.path().join("started").exists());
            peer.write_all(&[1]).unwrap();
            let error = result.recv_timeout(CLEANUP_WAIT).unwrap().unwrap();
            assert_eq!(
                error.to_string(),
                "terminal guardian could not verify the session"
            );
            assert!(!identity(pid)
                .unwrap()
                .is_some_and(|process| process.identity.birth == birth));
            assert!(!cwd.path().join("started").exists());
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn concurrent_rejected_launches_close_both_child_gates() {
        let (ready, children) = std::sync::mpsc::channel();
        let owner = Owner::RejectAtGate(Arc::new(std::sync::Barrier::new(2)), ready);
        let (done, results) = std::sync::mpsc::channel();
        let dir = tempfile::tempdir().unwrap();
        let workers: Vec<_> = (0..2)
            .map(|id| {
                let owner = owner.clone();
                let done = done.clone();
                let cwd = dir.path().to_owned();
                std::thread::spawn(move || {
                    let launch = Launch {
                        program: "/bin/sh".into(),
                        args: vec!["-c".into(), format!("echo opened > started-{id}").into()],
                        env: Default::default(),
                        cwd,
                        login: false,
                        rows: 24,
                        cols: 80,
                        label: "sh".into(),
                    };
                    done.send(spawn(launch, &owner).is_err()).unwrap();
                })
            })
            .collect();
        let mut handles = Vec::new();
        for _ in 0..2 {
            let pid = children.recv_timeout(Duration::from_secs(3)).unwrap();
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
            if fd >= 0 {
                handles.push(unsafe { File::from_raw_fd(fd as i32) });
            }
        }
        let outcomes: Vec<_> = (0..2)
            .map(|_| results.recv_timeout(Duration::from_millis(500)))
            .collect();
        // Recover the pre-fix deadlock without leaving forked test children.
        for handle in handles {
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    handle.as_raw_fd(),
                    libc::SIGKILL,
                    0,
                    0,
                );
            }
        }
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(
            outcomes,
            vec![Ok(true), Ok(true)],
            "inherited write ends kept both launch gates open"
        );
        assert_eq!(
            dir.path().read_dir().unwrap().count(),
            0,
            "user code crossed the rejected launch gate"
        );
    }
}
