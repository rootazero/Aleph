use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
#[cfg(target_os = "macos")]
use std::os::fd::OwnedFd;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, TryLockError};
use std::time::{Duration, Instant};

use aleph_protocol::terminal_provider::TerminalSpawn;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use super::unix_launch::LaunchPause;
use super::unix_launch::{launch_timeout, Handoff, PreparedLaunch, LAUNCH_WAIT};
use super::{
    account_shell, dimensions, ContainedTerminal, ExitEvidence, NativeError, CLEANUP_WAIT,
};

const POLL: Duration = Duration::from_millis(10);
const CHILD_EXIT_POLL_MS: libc::c_int = 100;
const STARTUP_WAIT: Duration = Duration::from_secs(3);
// One in-progress guardian scan can precede this scan. Leave time for its
// acknowledgement and a direct-child wait while bounding the whole attempt.
const REMOTE_SETTLEMENT_WAIT: Duration = CLEANUP_WAIT
    .saturating_mul(2)
    .saturating_add(Duration::from_secs(1));
const PENDING_CHILD_CAPACITY: usize = 256;
const CHANNEL_FD: i32 = 3;
const REGISTER: u8 = 1;
const REAP: u8 = 2;
const INITIALIZED: u8 = 3;

#[derive(Clone)]
pub(crate) struct Owner(Arc<OwnerState>);

struct OwnerState {
    reaper: Reaper,
    account_shell: Option<OsString>,
    children: Mutex<Children>,
    #[cfg(all(test, target_os = "linux"))]
    pause: Option<(String, LaunchPause)>,
}

#[derive(Default)]
struct Children {
    pending: usize,
    unsettled: usize,
    residuals: Vec<PendingChild>,
}

enum Reaper {
    Local,
    Remote(Guardian),
    #[cfg(all(test, target_os = "linux"))]
    FailReapOnce(Arc<std::sync::atomic::AtomicI32>),
}

impl Owner {
    fn new(reaper: Reaper) -> Self {
        Self(Arc::new(OwnerState {
            reaper,
            account_shell: account_shell(),
            children: Mutex::new(Children::default()),
            #[cfg(all(test, target_os = "linux"))]
            pause: None,
        }))
    }

    pub(crate) fn local() -> Self {
        static OWNER: OnceLock<Owner> = OnceLock::new();
        if let Some(owner) = OWNER.get() {
            return owner.clone();
        }
        // Account services can block. Publish only the completed snapshot so
        // the lookup holds neither the owner registry nor the launch lock.
        let snapshot = Self::new(Reaper::Local);
        OWNER.get_or_init(|| snapshot).clone()
    }

    pub(super) fn account_shell(&self) -> Option<&OsStr> {
        self.0.account_shell.as_deref()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn fail_reap_once(pid: Arc<std::sync::atomic::AtomicI32>) -> Self {
        Self::new(Reaper::FailReapOnce(pid))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn pausing(
        id: &str,
        pause: LaunchPause,
        fail_pid: Option<Arc<std::sync::atomic::AtomicI32>>,
    ) -> Self {
        let mut owner = if let Some(pid) = fail_pid {
            Self::fail_reap_once(pid)
        } else {
            Self::new(Reaper::Local)
        };
        Arc::get_mut(&mut owner.0).unwrap().pause = Some((id.to_owned(), pause));
        owner
    }

    pub(crate) fn standalone() -> io::Result<Self> {
        if unsafe { libc::fcntl(CHANNEL_FD, libc::F_GETFD) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let connection = unsafe { UnixStream::from_raw_fd(CHANNEL_FD) };
        nonnegative(unsafe { libc::fcntl(CHANNEL_FD, libc::F_SETFD, libc::FD_CLOEXEC) })?;
        let owner = Self::new(Reaper::Remote(Guardian {
            connection,
            available: Mutex::new(true),
        }));
        owner.guardian().unwrap().send(
            INITIALIZED,
            Identity { pid: 0, birth: 0 },
            Instant::now() + STARTUP_WAIT,
        )?;
        Ok(owner)
    }

    fn guardian(&self) -> Option<&Guardian> {
        match &self.0.reaper {
            Reaper::Remote(guardian) => Some(guardian),
            _ => None,
        }
    }

    fn register(&self, session: Identity, deadline: Instant) -> io::Result<()> {
        if let Some(guardian) = self.guardian() {
            guardian.send(REGISTER, session, deadline)
        } else {
            register_leader(session)
        }
    }

    fn reap(&self, session: Identity, deadline: Instant) -> io::Result<()> {
        match &self.0.reaper {
            Reaper::Local => reap_until(session, deadline),
            #[cfg(all(test, target_os = "linux"))]
            Reaper::FailReapOnce(failed_pid) => {
                use std::sync::atomic::Ordering;
                reap_until(session, deadline)?;
                if failed_pid
                    .compare_exchange(session.pid, -1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return Err(io::Error::other("injected cleanup failure"));
                }
                Ok(())
            }
            Reaper::Remote(guardian) => guardian.send(REAP, session, deadline),
        }
    }

    fn settlement_deadline(&self) -> Instant {
        let wait = if self.guardian().is_some() {
            REMOTE_SETTLEMENT_WAIT
        } else {
            CLEANUP_WAIT
        };
        Instant::now() + wait
    }

    fn children(&self) -> std::sync::MutexGuard<'_, Children> {
        self.0
            .children
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn reserve(&self) -> io::Result<ChildSlot> {
        let mut children = self.children();
        if children.unsettled != 0 {
            return Err(io::Error::other(
                "terminal child settlement remains unconfirmed",
            ));
        }
        if children.pending == PENDING_CHILD_CAPACITY {
            return Err(io::Error::other("terminal launch capacity reached"));
        }
        children.pending += 1;
        Ok(ChildSlot {
            owner: self.clone(),
            launching: true,
            pending: None,
        })
    }

    // Move the wait owners out so native cleanup never holds the registry lock.
    pub(crate) fn retry_residuals(&self) -> io::Result<()> {
        let mut residuals = std::mem::take(&mut self.children().residuals);
        let deadline = self.settlement_deadline();
        let mut first_error = None;
        let mut settled = 0;
        residuals.retain_mut(|child| match child.settle(self, deadline) {
            Ok(_) => {
                settled += 1;
                false
            }
            Err(error) => {
                first_error.get_or_insert_with(|| child.cleanup_receipt(error));
                true
            }
        });
        let mut children = self.children();
        children.unsettled -= settled;
        children.residuals.extend(residuals);
        first_error.map_or(Ok(()), Err)
    }
}

pub(crate) struct Guardian {
    connection: UnixStream,
    available: Mutex<bool>,
}

impl Guardian {
    fn send(&self, command: u8, session: Identity, deadline: Instant) -> io::Result<()> {
        let timeout = || {
            let operation = match command {
                INITIALIZED => "initialization",
                REGISTER => "registration",
                REAP => "cleanup",
                _ => "request",
            };
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("terminal guardian {operation} deadline expired"),
            )
        };
        let mut available = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timeout());
            }
            match self.available.try_lock() {
                Ok(lock) => break lock,
                Err(TryLockError::Poisoned(error)) => break error.into_inner(),
                Err(TryLockError::WouldBlock) => std::thread::sleep(POLL.min(remaining)),
            }
        };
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
        let remaining = || {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                Err(timeout())
            } else {
                Ok(remaining)
            }
        };
        connection.set_write_timeout(Some(remaining()?))?;
        if let Err(error) = connection.write_all(&message).and_then(|()| {
            connection.set_read_timeout(Some(remaining()?))?;
            connection.read_exact(&mut reply)
        }) {
            // A timed-out or partial exchange destroys the framing.
            *available = false;
            let _ = connection.shutdown(std::net::Shutdown::Both);
            if error.kind() == io::ErrorKind::WouldBlock {
                return Err(timeout());
            }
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

pub enum GuardianOutcome {
    Stopped,
    ReclaimedExecutorCrash,
}

/// Supervise the executable's private execution child. Only that child can
/// write protocol frames. It must register a shell before releasing the gate.
pub fn supervise_stdio() -> io::Result<GuardianOutcome> {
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
    let startup_deadline = Instant::now() + STARTUP_WAIT;
    let mut child = command.spawn()?;
    drop(inherited);
    // Release the guardian's copy of the response pipe. It still observes
    // the Core input pipe for EOF without consuming any protocol bytes.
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
        startup_deadline,
    );
    drop(connection);
    let cleanup = reap_registered(&mut sessions, &mut HashSet::new());
    // Once the execution child exits, the Linux subreaper can wait its adopted leaders.
    let status = wait_execution(&mut child);
    let retry = reap_registered(&mut sessions, &mut HashSet::new());
    #[cfg(target_os = "linux")]
    let adopted = if status.is_ok() {
        reap_adopted()
    } else {
        Ok(())
    };
    for error in [
        cleanup.as_ref().err(),
        status.as_ref().err(),
        retry.as_ref().err(),
    ]
    .into_iter()
    .flatten()
    {
        eprintln!("terminal guardian: {error}");
    }
    let initialized = result?;
    cleanup?;
    let status = status?;
    retry?;
    #[cfg(target_os = "linux")]
    adopted?;
    if status.success() {
        Ok(GuardianOutcome::Stopped)
    } else if initialized && std::os::unix::process::ExitStatusExt::signal(&status).is_some() {
        eprintln!("terminal guardian: reclaimed managed jobs after execution child {status}");
        Ok(GuardianOutcome::ReclaimedExecutorCrash)
    } else {
        Err(io::Error::other(format!(
            "terminal execution child: {status}"
        )))
    }
}

fn wait_execution(child: &mut Child) -> io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + CLEANUP_WAIT;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("execution child PID {} settlement unconfirmed", child.id(),),
            ));
        }
        std::thread::sleep(POLL.min(remaining));
    }
}

fn startup_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "terminal execution startup deadline expired",
    )
}

fn stop_uninitialized<T>(child: &mut Child, failure: io::Error) -> io::Result<T> {
    if let Err(error) = child.kill() {
        eprintln!(
            "terminal guardian: execution child PID {} termination: {error}",
            child.id()
        );
    }
    Err(failure)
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

#[cfg(target_os = "macos")]
fn watch_core_eof(core: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    // Darwin poll with events=0 misses peer closure. An EV_CLEAR read filter
    // reports EOF even with buffered input, without repeatedly waking on it.
    let queue = nonnegative(unsafe { libc::kqueue() })?;
    let queue = unsafe { OwnedFd::from_raw_fd(queue) };
    let change = libc::kevent {
        ident: core.as_raw_fd() as libc::uintptr_t,
        filter: libc::EVFILT_READ,
        flags: libc::EV_ADD | libc::EV_CLEAR,
        fflags: 0,
        data: 0,
        udata: std::ptr::null_mut(),
    };
    nonnegative(unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            &change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        )
    })?;
    Ok(queue)
}

#[cfg(target_os = "macos")]
fn core_eof(queue: &OwnedFd) -> io::Result<bool> {
    let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
    let immediate = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let count = unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            std::ptr::null(),
            0,
            event.as_mut_ptr(),
            1,
            &immediate,
        )
    };
    match nonnegative(count) {
        Ok(0) => Ok(false),
        Ok(_) => Ok(unsafe { event.assume_init() }.flags & (libc::EV_EOF | libc::EV_ERROR) != 0),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(false),
        Err(error) => Err(error),
    }
}

fn guardian_loop(
    connection: &mut UnixStream,
    core: BorrowedFd<'_>,
    child: &mut Child,
    sessions: &mut HashMap<i32, Identity>,
    startup_deadline: Instant,
) -> io::Result<bool> {
    #[cfg(target_os = "macos")]
    let core_events = match watch_core_eof(core) {
        Ok(events) => events,
        Err(error) => return stop_uninitialized(child, error),
    };
    #[cfg(target_os = "macos")]
    let (core_fd, core_poll) = (core_events.as_raw_fd(), libc::POLLIN);
    #[cfg(not(target_os = "macos"))]
    let (core_fd, core_poll) = (core.as_raw_fd(), 0);

    let mut core_open = true;
    let mut initialized = false;
    let mut settled = HashSet::new();
    loop {
        // try_wait observes our own child through the OS and caches its status
        // for the final wait, independently of either transport descriptor.
        if child.try_wait()?.is_some() {
            return Ok(initialized);
        }
        let poll_ms = if initialized {
            CHILD_EXIT_POLL_MS
        } else {
            let remaining = startup_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return stop_uninitialized(child, startup_timeout());
            }
            CHILD_EXIT_POLL_MS.min(remaining.as_millis().max(1) as i32)
        };
        let mut fds = [
            libc::pollfd {
                fd: connection.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if core_open { core_fd } else { -1 },
                events: core_poll,
                revents: 0,
            },
        ];
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, poll_ms) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        // EOF on either liveness pipe closes the launch gate and takes over
        // every registered session. Process their identities before exiting.
        let lost = libc::POLLHUP | libc::POLLERR | libc::POLLNVAL;
        let core_lost = fds[1].revents & lost != 0;
        #[cfg(target_os = "macos")]
        let core_lost = core_lost || fds[1].revents & libc::POLLIN != 0 && core_eof(&core_events)?;
        if !initialized && (fds[0].revents & lost != 0 || core_lost) {
            return stop_uninitialized(
                child,
                io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "terminal startup connection closed",
                ),
            );
        }
        if fds[0].revents & lost != 0 {
            return Ok(initialized);
        }
        if core_lost {
            core_open = false;
            // Keep the control channel alive so the worker can consume the
            // reaping receipts and settle its readers after Core's pipe closes.
            let _ = reap_registered(sessions, &mut settled);
        }
        if fds[0].revents & libc::POLLIN == 0 {
            continue;
        }
        let mut message = [0; 13];
        if !initialized {
            let remaining = startup_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return stop_uninitialized(child, startup_timeout());
            }
            connection.set_read_timeout(Some(remaining))?;
        }
        match connection.read_exact(&mut message) {
            Ok(()) => {}
            Err(error) if !initialized => {
                let error = if error.kind() == io::ErrorKind::WouldBlock {
                    startup_timeout()
                } else {
                    error
                };
                return stop_uninitialized(child, error);
            }
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(initialized),
            Err(error) => return Err(error),
        }
        let identity = Identity {
            pid: i32::from_ne_bytes(message[1..5].try_into().unwrap()),
            birth: u64::from_ne_bytes(message[5..].try_into().unwrap()),
        };
        let outcome = match message[0] {
            INITIALIZED if !initialized && identity.pid == 0 && identity.birth == 0 => {
                if Instant::now() >= startup_deadline {
                    return stop_uninitialized(child, startup_timeout());
                }
                connection.set_read_timeout(Some(CLEANUP_WAIT))?;
                initialized = true;
                Ok(())
            }
            REGISTER
                if initialized
                    && core_open
                    && identity.pid > 0
                    && !sessions.contains_key(&identity.pid) =>
            {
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

struct ChildSlot {
    owner: Owner,
    launching: bool,
    pending: Option<PendingChild>,
}

impl ChildSlot {
    fn activate(&mut self) {
        // Live ownership moves with the terminal session and uses its quota.
        self.owner.children().pending -= 1;
        self.launching = false;
    }
}

impl Drop for ChildSlot {
    fn drop(&mut self) {
        if self.launching || self.pending.is_some() {
            let mut children = self.owner.children();
            children.pending -= usize::from(self.launching);
            if let Some(pending) = self.pending.take() {
                children.unsettled += 1;
                children.residuals.push(pending);
            }
        }
    }
}

struct PendingChild {
    pid: libc::pid_t,
    registration: Registration,
    first_failure: Option<String>,
}

#[derive(Clone, Copy)]
enum Registration {
    Pending,
    Observed(Identity),
    Registered(Identity),
    Reaped(Identity),
}

impl PendingChild {
    fn poll(&self) -> io::Result<Option<ExitEvidence>> {
        // Keep the leader PID reserved until the session cleanup is verified.
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        nonnegative(unsafe {
            libc::waitid(
                libc::P_PID,
                self.pid as libc::id_t,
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

    fn kill(&self) -> io::Result<()> {
        if self.poll()?.is_none() {
            // The only waiter holds this unreaped direct child, reserving its PID.
            ignore_missing(
                nonnegative(unsafe { libc::kill(self.pid, libc::SIGKILL) }).map(|_| ()),
            )?;
        }
        Ok(())
    }

    fn settle(&mut self, owner: &Owner, deadline: Instant) -> io::Result<ExitEvidence> {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "terminal cleanup deadline expired",
            ));
        }
        match self.registration {
            Registration::Registered(session) => {
                if let Err(error) = owner.reap(session, deadline) {
                    let _ = self.kill();
                    return Err(error);
                }
                self.registration = Registration::Reaped(session);
            }
            Registration::Pending | Registration::Observed(_) => self.kill()?,
            Registration::Reaped(_) => {}
        }
        loop {
            let mut status = 0;
            let waited = unsafe { libc::waitpid(self.pid, &mut status, libc::WNOHANG) };
            if waited == self.pid {
                let exit_code = libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status) as u32);
                return Ok(ExitEvidence { exit_code });
            }
            if waited < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "terminal leader has not exited",
                ));
            }
            std::thread::sleep(POLL.min(remaining));
        }
    }

    fn cleanup_receipt(&self, error: io::Error) -> io::Error {
        let identity = match self.registration {
            Registration::Pending => format!("PID {}", self.pid),
            Registration::Observed(session)
            | Registration::Registered(session)
            | Registration::Reaped(session) => {
                format!("PID {} birth {}", session.pid, session.birth)
            }
        };
        let first = self
            .first_failure
            .as_deref()
            .map_or_else(String::new, |failure| format!("first failure: {failure}; "));
        io::Error::new(
            error.kind(),
            format!("{identity} settlement unconfirmed: {first}{error}"),
        )
    }
}

pub(crate) struct ManagedChild {
    slot: Option<ChildSlot>,
    pid: u32,
    exit: Option<ExitEvidence>,
    stop_error: Option<String>,
}

impl ManagedChild {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn poll(&mut self) -> io::Result<Option<ExitEvidence>> {
        if let Some(error) = &self.stop_error {
            return Err(io::Error::other(error.clone()));
        }
        if let Some(exit) = self.exit {
            return Ok(Some(exit));
        }
        self.slot.as_ref().unwrap().pending.as_ref().unwrap().poll()
    }

    pub(crate) fn stop(&mut self) -> io::Result<ExitEvidence> {
        if let Some(exit) = self.exit {
            return Ok(exit);
        }
        if let Some(error) = &self.stop_error {
            return Err(io::Error::other(error.clone()));
        }
        let mut slot = self.slot.take().unwrap();
        let child = slot.pending.as_mut().unwrap();
        match child.settle(&slot.owner, slot.owner.settlement_deadline()) {
            Ok(exit) => {
                slot.pending = None;
                self.exit = Some(exit);
                Ok(exit)
            }
            Err(error) => {
                let first_failure = error.to_string();
                let receipt = child.cleanup_receipt(error);
                child.first_failure = Some(first_failure);
                self.stop_error = Some(receipt.to_string());
                Err(receipt)
            }
        }
    }
}

pub(super) fn spawn(
    options: &TerminalSpawn,
    owner: &Owner,
) -> Result<ContainedTerminal, NativeError> {
    if matches!(owner.0.reaper, Reaper::Local) {
        let _ = owner.retry_residuals();
    }
    let slot = owner.reserve().map_err(NativeError::Launch)?;
    let prepared =
        PreparedLaunch::new(options, owner.account_shell()).map_err(NativeError::Launch)?;
    #[cfg(all(test, target_os = "linux"))]
    let prepared = {
        let mut prepared = prepared;
        if let Some((id, pause)) = &owner.0.pause {
            if id == &options.session_id {
                prepared.pause = Some(pause.clone());
            }
        }
        prepared
    };
    let (rows, cols) = dimensions(options.params.rows, options.params.cols);
    launch(prepared, rows, cols, slot)
}

fn launch(
    mut prepared: PreparedLaunch<'_>,
    rows: u16,
    cols: u16,
    mut slot: ChildSlot,
) -> Result<ContainedTerminal, NativeError> {
    let owner = slot.owner.clone();
    let (master, slave) = open_pty(rows, cols).map_err(NativeError::Launch)?;
    let reader = master.try_clone().map_err(NativeError::Launch)?;
    let writer = master.try_clone().map_err(NativeError::Launch)?;
    let deadline = Instant::now() + LAUNCH_WAIT;
    let mut handoff = Handoff::fork(&mut prepared, &slave).map_err(NativeError::Launch)?;
    let pid = handoff.pid;
    slot.pending = Some(PendingChild {
        pid,
        registration: Registration::Pending,
        first_failure: None,
    });
    drop(slave);
    let child = slot.pending.as_mut().unwrap();
    let outcome = (|| {
        handoff.ready(deadline)?;
        let session = identity(pid)?
            .ok_or_else(|| io::Error::other("PTY launch gate lost its process"))?
            .identity;
        child.registration = Registration::Observed(session);
        owner.register(session, deadline)?;
        child.registration = Registration::Registered(session);
        if Instant::now() >= deadline {
            return Err(launch_timeout());
        }
        handoff.release();
        let label = handoff
            .exec(deadline)?
            .ok_or_else(|| prepared.missing_program())?;
        if child.poll()?.is_some_and(|exit| exit.exit_code.is_none()) {
            return Err(io::Error::other(
                "terminal child was signaled during the exec handoff",
            ));
        }
        prepared.label(label).map(std::borrow::Cow::into_owned)
    })();
    let label = match outcome {
        Ok(label) => label,
        Err(first) => {
            handoff.cancel();
            child.first_failure = Some(first.to_string());
            return match child.settle(&owner, owner.settlement_deadline()) {
                Ok(_) => {
                    slot.pending = None;
                    Err(NativeError::Launch(first))
                }
                Err(error) => Err(NativeError::Cleanup(child.cleanup_receipt(error))),
            };
        }
    };
    slot.activate();
    Ok(ContainedTerminal {
        master: Master(Some(master)),
        reader: Box::new(reader),
        writer: Box::new(writer),
        child: ManagedChild {
            slot: Some(slot),
            pid: pid as u32,
            exit: None,
            stop_error: None,
        },
        label,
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
    reap_until(leader, Instant::now() + CLEANUP_WAIT)
}

#[derive(Default)]
struct ReapScan {
    live: bool,
    denial: Option<io::Error>,
    previous_denial: Option<io::Error>,
}

impl ReapScan {
    fn observe<T>(
        &mut self,
        result: io::Result<T>,
        operation: &str,
        pid: i32,
    ) -> io::Result<Option<T>> {
        match result {
            Err(error)
                if cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EPERM) =>
            {
                self.denial.get_or_insert_with(|| {
                    io::Error::new(
                        error.kind(),
                        format!("terminal session settlement unconfirmed after cleanup deadline: {operation} PID {pid}: {error}"),
                    )
                });
                Ok(None)
            }
            result => result.map(Some),
        }
    }

    fn check_deadline(&mut self, deadline: Instant) -> io::Result<()> {
        if cfg!(target_os = "macos") && Instant::now() >= deadline {
            return Err(self.deadline_error());
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn signal_before_deadline<T>(
        &mut self,
        deadline: Instant,
        signal: impl FnOnce() -> T,
    ) -> io::Result<T> {
        self.check_deadline(deadline)?;
        Ok(signal())
    }

    fn is_empty(&self) -> bool {
        !self.live && self.denial.is_none()
    }

    fn deadline_error(&mut self) -> io::Error {
        self.denial
            .take()
            .or_else(|| self.previous_denial.take())
            .unwrap_or_else(|| {
                let message = if cfg!(target_os = "macos") {
                    "terminal session settlement unconfirmed after cleanup deadline"
                } else {
                    "live processes remain in terminal session"
                };
                io::Error::new(io::ErrorKind::TimedOut, message)
            })
    }
}

fn reap_until(leader: Identity, deadline: Instant) -> io::Result<()> {
    reap_until_with(deadline, |scan| {
        scan.check_deadline(deadline)?;
        // A denied leader lookup blocks all signals in this scan. Each later
        // signal also revalidates the leader through terminate().
        let Some(leader_process) =
            scan.observe(identity(leader.pid), "inspect leader", leader.pid)?
        else {
            return Ok(());
        };
        if leader_process.is_some_and(|proc| proc.identity != leader) {
            return Err(io::Error::other("terminal session leader PID was reused"));
        }
        scan.check_deadline(deadline)?;
        for pid in process_ids()? {
            scan.check_deadline(deadline)?;
            if session_id(pid)? != Some(leader.pid) {
                continue;
            }
            scan.check_deadline(deadline)?;
            if let Some(Some(process)) = scan.observe(identity(pid), "inspect member", pid)? {
                if process.session != leader.pid {
                    continue;
                }
                if !process.zombie {
                    scan.live = true;
                    let result = terminate(&process, leader, scan, deadline);
                    scan.observe(result, "settle member", pid)?;
                }
                #[cfg(target_os = "linux")]
                if process.zombie && process.identity != leader {
                    reap_adopted_job(process.identity.pid)?;
                }
            }
        }
        Ok(())
    })
}

fn reap_until_with(
    deadline: Instant,
    mut observe: impl FnMut(&mut ReapScan) -> io::Result<()>,
) -> io::Result<()> {
    let mut empty = false;
    let mut previous_denial = None;
    loop {
        let mut scan = ReapScan {
            previous_denial,
            ..ReapScan::default()
        };
        observe(&mut scan)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        // Repeat an empty snapshot so exit and concurrent fork can't leave
        // a newly listed child behind a process missed during enumeration.
        if scan.is_empty() && empty && (!cfg!(target_os = "macos") || !remaining.is_zero()) {
            return Ok(());
        }
        empty = scan.is_empty();
        if remaining.is_zero() {
            return Err(scan.deadline_error());
        }
        // This scan finished on time and replaces the previous observations.
        scan.previous_denial = None;
        std::thread::sleep(POLL.min(remaining));
        scan.check_deadline(deadline)?;
        previous_denial = scan.denial;
    }
}

fn matches_process(
    process: &Process,
    leader: Identity,
    scan: &mut ReapScan,
    deadline: Instant,
) -> io::Result<bool> {
    scan.check_deadline(deadline)?;
    let same = identity(process.identity.pid)?.is_some_and(|current| {
        current.identity == process.identity && current.session == leader.pid && !current.zombie
    });
    scan.check_deadline(deadline)?;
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
fn terminate(
    process: &Process,
    leader: Identity,
    scan: &mut ReapScan,
    deadline: Instant,
) -> io::Result<()> {
    ignore_missing((|| {
        let handle = pidfd(process.identity.pid)?;
        if matches_process(process, leader, scan, deadline)? {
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
fn terminate(
    process: &Process,
    leader: Identity,
    scan: &mut ReapScan,
    deadline: Instant,
) -> io::Result<()> {
    if !matches_process(process, leader, scan, deadline)? {
        return Ok(());
    }
    let mut token = [0; 8];
    token[5] = process.identity.pid as u32;
    token[7] = process.pid_version as u32;
    let signal = audit_signal()?;
    let result =
        scan.signal_before_deadline(deadline, || unsafe { signal(&mut token, libc::SIGKILL) })?;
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

    #[cfg(target_os = "macos")]
    #[test]
    fn reap_retries_member_denial_until_two_verified_empty_scans() {
        let mut scans = 0;
        let mut known_members = 0;
        reap_until_with(Instant::now() + CLEANUP_WAIT, |scan| {
            scans += 1;
            if scans == 2 {
                assert_eq!(
                    scan.observe::<()>(
                        Err(io::Error::from_raw_os_error(libc::EPERM)),
                        "inspect member",
                        21
                    )?,
                    None
                );
                scan.observe(Ok(()), "settle member", 22)?;
                known_members += 1;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(scans, 4);
        assert_eq!(known_members, 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reap_skips_signal_after_member_observation_crosses_deadline() {
        for previous_denial in [false, true] {
            let mut scan = ReapScan::default();
            scan.observe::<()>(
                Err(io::Error::from_raw_os_error(libc::EPERM)),
                "inspect member",
                21,
            )
            .unwrap();
            if previous_denial {
                scan.previous_denial = scan.denial.take();
            }
            let deadline = Instant::now();
            // Model an in-flight identity observation returning a live member after expiry.
            assert_eq!(
                scan.observe(Ok(22), "inspect member", 22).unwrap(),
                Some(22)
            );
            let mut signaled = false;
            let result = scan.signal_before_deadline(deadline, || signaled = true);
            assert!(!signaled);
            let error = result.unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert!(error.to_string().contains("inspect member PID 21"));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reap_reports_sustained_member_denial_at_deadline() {
        let error = reap_until_with(Instant::now() + POLL, |scan| {
            scan.observe::<()>(
                Err(io::Error::from_raw_os_error(libc::EPERM)),
                "settle member",
                21,
            )?;
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        let message = error.to_string();
        assert!(message.contains("settle member PID 21"), "{message}");
        assert!(message.contains("settlement unconfirmed"), "{message}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn healthy_children_use_session_quota_and_residuals_suspend_launches() {
        use std::sync::atomic::{AtomicI32, Ordering};

        let failed = Arc::new(AtomicI32::new(0));
        let owner = Owner::fail_reap_once(failed.clone());
        let healthy: Vec<_> = (0..300)
            .map(|_| {
                let mut slot = owner.reserve().unwrap();
                slot.activate();
                slot
            })
            .collect();
        let launching: Vec<_> = (0..PENDING_CHILD_CAPACITY)
            .map(|_| owner.reserve().unwrap())
            .collect();
        assert!(owner
            .reserve()
            .err()
            .unwrap()
            .to_string()
            .contains("launch capacity"));
        drop(launching);

        let mut terminal = spawn(
            &TerminalSpawn {
                session_id: "capacity-retry".into(),
                params: aleph_protocol::capability::PtySpawnParams {
                    command: Some("/bin/sh".into()),
                    args: vec!["-c".into(), "read -r line".into()],
                    ..Default::default()
                },
                scrollback_lines: 10,
            },
            &owner,
        )
        .unwrap_or_else(|error| panic!("capacity fixture launch: {error}"));
        let pid = terminal.child.pid() as i32;
        let process = identity(pid).unwrap().unwrap();
        failed.store(pid, Ordering::Release);
        let error = terminal.stop().unwrap_err().to_string();
        assert!(error.contains("injected cleanup failure"), "{error}");
        assert_eq!(owner.children().unsettled, 1);
        assert_eq!(owner.children().residuals[0].pid, pid);
        assert_eq!(identity(pid).unwrap().unwrap().identity, process.identity);
        assert!(owner
            .reserve()
            .err()
            .unwrap()
            .to_string()
            .contains("settlement remains unconfirmed"));

        owner.retry_residuals().unwrap();
        assert!(identity(pid).unwrap().is_none());
        assert_eq!(owner.children().unsettled, 0);
        assert!(owner.reserve().is_ok());
        let size = healthy.len();
        eprintln!("capacity receipt healthy_logical={size} pending_cap={PENDING_CHILD_CAPACITY} residual_pid={pid} admission_suspended=true admission_after_retry=true");
    }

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
                guardian_loop(
                    &mut connection,
                    core.as_fd(),
                    &mut child,
                    &mut sessions,
                    Instant::now() + STARTUP_WAIT,
                )
                .unwrap();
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
            guardian
                .send(REAP, first, Instant::now() + Duration::from_millis(40))
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
        let mut request = [0; 13];
        peer.read_exact(&mut request).unwrap();
        assert_eq!(request[0], REAP);
        // Hold the first reply until the request has already timed out.
        let _ = peer.write_all(&[0]);
        assert!(
            guardian
                .send(REGISTER, second, Instant::now() + CLEANUP_WAIT)
                .is_err(),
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
        let owner = Owner::new(Reaper::Remote(Guardian {
            connection,
            available: Mutex::new(true),
        }));
        let cwd = tempfile::tempdir().unwrap();
        let options = TerminalSpawn {
            session_id: "rejected".to_owned(),
            params: aleph_protocol::capability::PtySpawnParams {
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), ": > started".to_owned()],
                cwd: Some(cwd.path().to_str().unwrap().to_owned()),
                ..Default::default()
            },
            scrollback_lines: 0,
        };
        let (done, result) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                done.send(spawn(&options, &owner).err()).unwrap();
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

    #[cfg(target_os = "macos")]
    #[test]
    fn guardian_observes_core_pipe_eof_without_consuming_input() {
        use std::os::unix::process::ExitStatusExt;

        let (mut connection, _peer) = UnixStream::pair().unwrap();
        let (mut core_input, mut core_writer) = io::pipe().unwrap();
        core_writer.write_all(b"pending").unwrap();
        let mut child = Command::new("/bin/sleep").arg("20").spawn().unwrap();
        let start = Instant::now();
        let close = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(75));
            drop(core_writer);
        });
        let error = guardian_loop(
            &mut connection,
            core_input.as_fd(),
            &mut child,
            &mut HashMap::new(),
            start + STARTUP_WAIT,
        )
        .unwrap_err();
        close.join().unwrap();
        assert_eq!(
            wait_execution(&mut child).unwrap().signal(),
            Some(libc::SIGKILL)
        );
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert!(start.elapsed() < STARTUP_WAIT);
        let mut pending = Vec::new();
        core_input.read_to_end(&mut pending).unwrap();
        assert_eq!(pending, b"pending");
    }

    #[test]
    fn guardian_terminates_an_uninitialized_execution_child_on_deadline_or_core_eof() {
        use std::os::unix::process::ExitStatusExt;
        for early_eof in [false, true] {
            let (mut connection, _peer) = UnixStream::pair().unwrap();
            let (core, core_peer) = UnixStream::pair().unwrap();
            let mut child = Command::new("/bin/sleep").arg("20").spawn().unwrap();
            let pid = child.id();
            let now = Instant::now();
            let deadline = if early_eof {
                STARTUP_WAIT
            } else {
                Duration::from_millis(75)
            };
            let _core_peer = (!early_eof).then_some(core_peer);
            let error = guardian_loop(
                &mut connection,
                core.as_fd(),
                &mut child,
                &mut HashMap::new(),
                now + deadline,
            )
            .unwrap_err();
            let status = wait_execution(&mut child).unwrap();
            assert_eq!(status.signal(), Some(libc::SIGKILL));
            assert!(now.elapsed() < STARTUP_WAIT);
            assert_eq!(
                error.kind(),
                if early_eof {
                    io::ErrorKind::BrokenPipe
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            eprintln!(
                "startup receipt eof={early_eof} pid={pid} elapsed_ms={} status={status}",
                now.elapsed().as_millis()
            );
        }
    }
}
