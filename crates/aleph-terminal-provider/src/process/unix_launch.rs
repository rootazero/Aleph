//! Fork-to-exec handoff. The parent owns all allocation and outcome decoding.

use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aleph_protocol::terminal_provider::TerminalSpawn;

use super::{apply_environment, baseline, default_shell_candidates, program_is_path};

pub(super) const LAUNCH_WAIT: Duration = Duration::from_secs(8);
const PENDING: usize = 0;
const RELEASED: usize = 1;
const CANCELLED: usize = 2;
const READY: u8 = 1;
const SELECTED: u8 = 2;
const FAILED: u8 = 3;
const MISSING: u8 = 4;
const NO_PROGRAM: i32 = -1;
const ABSOLUTE_PATH_BYTES: usize = (libc::PATH_MAX as usize) * 2 + 2;

struct Candidate {
    program: CString,
    argv: Vec<*const libc::c_char>,
    script_argv: Vec<*const libc::c_char>,
    label: usize,
    relative_arg0: Option<CString>,
    _arg0: CString,
}

struct Directory {
    path: Option<CString>,
    candidates: Vec<Candidate>,
    relative_cwd: bool,
    home_fallback: bool,
}

pub(super) struct PreparedLaunch {
    directories: Vec<Directory>,
    envp: Vec<*const libc::c_char>,
    labels: Vec<String>,
    login: bool,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) pause: Option<LaunchPause>,
    _args: Vec<CString>,
    _env: Vec<CString>,
}

impl PreparedLaunch {
    pub(super) fn new(options: &TerminalSpawn, account: Option<&OsStr>) -> io::Result<Self> {
        let params = &options.params;
        let mut env = baseline();
        let login = params.command.is_none();
        let shell_names: Vec<_> = if let Some(name) = &params.command {
            vec![OsStr::new(name).to_owned()]
        } else {
            default_shell_candidates(&env, account)
                .flatten()
                .map(OsStr::to_owned)
                .collect()
        };
        let home = env.get(OsStr::new("HOME")).map(PathBuf::from);
        let baseline_path = env.get(OsStr::new("PATH")).cloned();
        apply_environment(&mut env, &params.env)?;
        let path = if login {
            baseline_path.as_ref()
        } else {
            env.get(OsStr::new("PATH"))
        };
        let path: Vec<_> = path.into_iter().flat_map(std::env::split_paths).collect();
        let args = if login {
            Ok(Vec::new())
        } else {
            params
                .args
                .iter()
                .map(|arg| cstring(OsStr::new(arg)))
                .collect()
        }?;
        let directories = match &params.cwd {
            Some(cwd) if cwd.is_empty() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "empty terminal directory",
                ));
            }
            Some(cwd) => vec![Some(PathBuf::from(cwd))],
            None => home.into_iter().map(Some).chain([None]).collect(),
        };
        let directories = directories
            .into_iter()
            .map(|directory| {
                let mut candidates = Vec::new();
                for (label, name) in shell_names.iter().enumerate() {
                    cstring(name)?;
                    let name = Path::new(name);
                    let paths = if program_is_path(name) {
                        vec![name.to_owned()]
                    } else {
                        path.iter().map(|entry| entry.join(name)).collect()
                    };
                    for program in paths {
                        let program = match &directory {
                            Some(directory) if directory.is_absolute() => directory.join(program),
                            // The child already entered its selected directory.
                            _ => program,
                        };
                        let relative_arg0 = (!login && program.is_relative()).then(|| {
                            directory.as_ref().map_or_else(
                                || program.clone(),
                                |dir| {
                                    dir.components()
                                        .filter(|part| *part != std::path::Component::CurDir)
                                        .collect::<PathBuf>()
                                        .join(&program)
                                },
                            )
                        });
                        candidates.push(Candidate::new(
                            &program,
                            &args,
                            label,
                            login,
                            relative_arg0.as_deref(),
                        )?);
                    }
                }
                Ok(Directory {
                    path: directory
                        .as_deref()
                        .map(|path| cstring(path.as_os_str()))
                        .transpose()?,
                    relative_cwd: directory.as_ref().is_some_and(|path| path.is_relative()),
                    home_fallback: params.cwd.is_none() && directory.is_some(),
                    candidates,
                })
            })
            .collect::<io::Result<_>>()?;
        let env = env
            .into_iter()
            .map(|(mut key, value)| {
                key.push("=");
                key.push(value);
                cstring(&key)
            })
            .collect::<io::Result<Vec<_>>>()?;
        let envp = env
            .iter()
            .map(|item| item.as_ptr())
            .chain([ptr::null()])
            .collect();
        Ok(Self {
            directories,
            envp,
            labels: shell_names
                .iter()
                .map(|name| name.to_string_lossy().into_owned())
                .collect(),
            login,
            #[cfg(all(test, target_os = "linux"))]
            pause: None,
            _args: args,
            _env: env,
        })
    }

    pub(super) fn label(&self, index: u32) -> io::Result<&str> {
        self.labels
            .get(index as usize)
            .map(String::as_str)
            .ok_or_else(bad_outcome)
    }

    pub(super) fn missing_program(&self) -> io::Error {
        let message = if self.login {
            "no executable default shell".to_owned()
        } else {
            format!("shell program {:?} was not found", self.labels[0])
        };
        io::Error::new(io::ErrorKind::NotFound, message)
    }
}

impl Candidate {
    fn new(
        program: &Path,
        args: &[CString],
        label: usize,
        login: bool,
        relative_arg0: Option<&Path>,
    ) -> io::Result<Self> {
        let mut arg0 = program.as_os_str().to_owned();
        if login {
            arg0 = "-".into();
            arg0.push(program.file_name().unwrap_or(program.as_os_str()));
        }
        let arg0 = cstring(&arg0)?;
        let program = cstring(program.as_os_str())?;
        let arg_ptrs = args.iter().map(|arg| arg.as_ptr());
        let argv = [arg0.as_ptr()]
            .into_iter()
            .chain(arg_ptrs.clone())
            .chain([ptr::null()])
            .collect();
        // execvp, used by the former launch path, retries executable text with sh.
        let script_argv = [c"/bin/sh".as_ptr(), program.as_ptr()]
            .into_iter()
            .chain(arg_ptrs)
            .chain([ptr::null()])
            .collect();
        Ok(Self {
            program,
            argv,
            script_argv,
            label,
            relative_arg0: relative_arg0
                .map(|path| cstring(path.as_os_str()))
                .transpose()?,
            _arg0: arg0,
        })
    }
}

fn cstring(value: &OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in terminal launch data"))
}

struct Gate(NonNull<AtomicUsize>);

impl Gate {
    fn new() -> io::Result<Self> {
        let address = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size_of::<AtomicUsize>(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let address = NonNull::new(address.cast::<AtomicUsize>()).expect("mmap returned null");
        // mmap is page-aligned and the native-width atomic is lock-free on supported targets.
        unsafe { address.as_ptr().write(AtomicUsize::new(PENDING)) };
        Ok(Self(address))
    }

    fn set(&self, state: usize) {
        unsafe { self.0.as_ref() }.store(state, Ordering::Release);
    }

    fn state(&self) -> usize {
        unsafe { self.0.as_ref() }.load(Ordering::Acquire)
    }

    unsafe fn wait(&self, parent: libc::pid_t) -> Result<(), i32> {
        let deadline = monotonic()? + LAUNCH_WAIT.as_nanos() as i128;
        let pause = libc::timespec {
            tv_sec: 0,
            tv_nsec: 2_000_000,
        };
        loop {
            let state = self.state();
            if libc::getppid() != parent || state == CANCELLED {
                return Err(libc::ECANCELED);
            }
            if monotonic()? >= deadline {
                return Err(libc::ETIMEDOUT);
            }
            if state == RELEASED {
                return Ok(());
            }
            libc::nanosleep(&pause, ptr::null_mut());
        }
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.0.as_ptr().cast(), size_of::<AtomicUsize>()) };
    }
}

#[cfg(all(test, target_os = "linux"))]
#[derive(Clone)]
pub(crate) struct LaunchPause(std::sync::Arc<Gate>);

// The shared mapping stays valid until the last parent reference drops, and
// its only mutable data is an atomic. Fork gives the child its own mapping.
#[cfg(all(test, target_os = "linux"))]
unsafe impl Send for Gate {}
#[cfg(all(test, target_os = "linux"))]
unsafe impl Sync for Gate {}

#[cfg(all(test, target_os = "linux"))]
impl LaunchPause {
    pub(crate) fn new() -> Self {
        Self(std::sync::Arc::new(Gate::new().unwrap()))
    }

    pub(crate) fn arrived(&self) -> Option<i32> {
        let state = self.0.state();
        (state > CANCELLED).then_some(state as i32)
    }

    pub(crate) fn release(&self) {
        self.0.set(RELEASED);
    }
}

pub(super) struct Handoff {
    pub(super) pid: libc::pid_t,
    gate: Gate,
    outcome: UnixStream,
}

impl Handoff {
    pub(super) fn fork(prepared: &mut PreparedLaunch, slave: &File) -> io::Result<Self> {
        let gate = Gate::new()?;
        let fd_limit = fd_limit()?;
        let signals = BlockedSignals::new()?;
        let parent = unsafe { libc::getpid() };
        let mut absolute_path = [0; ABSOLUTE_PATH_BYTES];
        // The only outcome writer in the parent is created and dropped under
        // this lock. A later terminal fork can inherit readers, never writers.
        static LAUNCH_LOCK: Mutex<()> = Mutex::new(());
        let launch_lock = LAUNCH_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (outcome, writer) = UnixStream::pair()?;
        outcome.set_nonblocking(true)?;
        let writer = move_above_stdio(writer)?;
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            unsafe {
                run_child(
                    (prepared, &mut absolute_path),
                    slave.as_raw_fd(),
                    writer.as_raw_fd(),
                    &gate,
                    parent,
                    fd_limit,
                    &signals,
                )
            };
        }
        let pid = if pid < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(pid)
        };
        drop(writer);
        drop(launch_lock);
        drop(signals);
        Ok(Self {
            pid: pid?,
            gate,
            outcome,
        })
    }

    pub(super) fn ready(&mut self, deadline: Instant) -> io::Result<()> {
        match self.next(deadline)? {
            Some((READY, pid)) if pid == self.pid as u32 => Ok(()),
            _ => Err(bad_outcome()),
        }
    }

    pub(super) fn release(&self) {
        self.gate.set(RELEASED);
    }

    pub(super) fn cancel(&self) {
        self.gate.set(CANCELLED);
    }

    pub(super) fn exec(&mut self, deadline: Instant) -> io::Result<Option<u32>> {
        let label = match self.next(deadline)? {
            Some((MISSING, 0)) => return Ok(None),
            Some((SELECTED, label)) => label,
            _ => return Err(bad_outcome()),
        };
        if self.next(deadline)?.is_some() {
            return Err(bad_outcome());
        }
        Ok(Some(label))
    }

    fn next(&mut self, deadline: Instant) -> io::Result<Option<(u8, u32)>> {
        let mut message = [0; 5];
        let mut consumed = 0;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(launch_timeout());
            }
            let mut fd = libc::pollfd {
                fd: self.outcome.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let timeout = remaining.as_millis().max(1) as libc::c_int;
            if unsafe { libc::poll(&mut fd, 1, timeout) } < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            match self.outcome.read(&mut message[consumed..]) {
                Ok(0) if consumed == 0 => return Ok(None),
                Ok(0) => return Err(bad_outcome()),
                Ok(n) => consumed += n,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue
                }
                Err(error) => return Err(error),
            }
            if consumed == message.len() {
                let value = u32::from_ne_bytes(message[1..].try_into().unwrap());
                return if message[0] == FAILED && value > 0 && value <= i32::MAX as u32 {
                    Err(io::Error::from_raw_os_error(value as i32))
                } else {
                    Ok(Some((message[0], value)))
                };
            }
        }
    }
}

pub(super) fn launch_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "terminal launch handoff deadline expired",
    )
}

fn bad_outcome() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "terminal launch handoff ended without a valid outcome",
    )
}

fn move_above_stdio(socket: UnixStream) -> io::Result<UnixStream> {
    if socket.as_raw_fd() > libc::STDERR_FILENO {
        return Ok(socket);
    }
    let fd = unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { UnixStream::from_raw_fd(fd) })
    }
}

fn fd_limit() -> io::Result<RawFd> {
    let mut limit = std::mem::MaybeUninit::<libc::rlimit>::uninit();
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, limit.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let limit = unsafe { limit.assume_init() };
    // Existing descriptors may be above the current soft limit.
    let ceiling = if limit.rlim_max == libc::RLIM_INFINITY {
        unsafe { libc::sysconf(libc::_SC_OPEN_MAX) }.max(0) as libc::rlim_t
    } else {
        limit.rlim_max
    };
    Ok(ceiling.min(RawFd::MAX as libc::rlim_t) as RawFd)
}

struct BlockedSignals {
    previous: libc::sigset_t,
    last_signal: i32,
}

impl BlockedSignals {
    fn new() -> io::Result<Self> {
        unsafe {
            let mut all = std::mem::zeroed();
            libc::sigfillset(&mut all);
            let mut previous = std::mem::zeroed();
            let status = libc::pthread_sigmask(libc::SIG_SETMASK, &all, &mut previous);
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status));
            }
            #[cfg(target_os = "linux")]
            let last_signal = libc::SIGRTMAX();
            #[cfg(target_os = "macos")]
            let last_signal = libc::SIGUSR2;
            Ok(Self {
                previous,
                last_signal,
            })
        }
    }

    unsafe fn reset_for_exec(&self) -> Result<(), i32> {
        let mut default = std::mem::zeroed::<libc::sigaction>();
        default.sa_sigaction = libc::SIG_DFL;
        for signal in 1..=self.last_signal {
            if signal == libc::SIGKILL || signal == libc::SIGSTOP {
                continue;
            }
            let mut previous = std::mem::zeroed::<libc::sigaction>();
            if libc::sigaction(signal, ptr::null(), &mut previous) != 0 {
                // Some signal numbers are reserved by the platform thread library.
                if errno() != libc::EINVAL {
                    return Err(errno());
                }
            } else if signal == libc::SIGPIPE
                || (previous.sa_sigaction != libc::SIG_DFL
                    && previous.sa_sigaction != libc::SIG_IGN)
            {
                checked(libc::sigaction(signal, &default, ptr::null_mut()))?;
            }
        }
        let status = libc::pthread_sigmask(libc::SIG_SETMASK, &self.previous, ptr::null_mut());
        if status == 0 {
            Ok(())
        } else {
            Err(status)
        }
    }
}

impl Drop for BlockedSignals {
    fn drop(&mut self) {
        unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &self.previous, ptr::null_mut()) };
    }
}

unsafe fn run_child(
    (prepared, absolute_path): (&mut PreparedLaunch, &mut [u8; ABSOLUTE_PATH_BYTES]),
    slave: RawFd,
    mut outcome: RawFd,
    gate: &Gate,
    parent: libc::pid_t,
    fd_limit: RawFd,
    signals: &BlockedSignals,
) -> ! {
    // The fork child runs only raw libc calls and reads parent-prepared memory.
    // All exits go through _exit, without unwinding or dropping Rust values.
    let error = (|| {
        for fd in 0..=libc::STDERR_FILENO {
            checked(libc::dup2(slave, fd))?;
            checked(libc::fcntl(fd, libc::F_SETFD, 0))?;
        }
        if outcome != 3 {
            checked(libc::dup2(outcome, 3))?;
            outcome = 3;
        }
        checked(libc::fcntl(outcome, libc::F_SETFD, libc::FD_CLOEXEC))?;
        close_inherited(fd_limit);
        checked(libc::setsid())?;
        #[cfg(target_os = "linux")]
        let controlling_tty = libc::TIOCSCTTY;
        #[cfg(target_os = "macos")]
        let controlling_tty = libc::c_ulong::from(libc::TIOCSCTTY);
        checked(libc::ioctl(libc::STDIN_FILENO, controlling_tty, 0))?;
        report(outcome, READY, libc::getpid() as u32)?;
        gate.wait(parent)?;
        #[cfg(all(test, target_os = "linux"))]
        if let Some(pause) = &prepared.pause {
            pause.0.set(libc::getpid() as usize);
            pause.0.wait(parent)?;
        }
        let candidate = select(&mut prepared.directories, prepared.login, absolute_path)?;
        signals.reset_for_exec()?;
        report(outcome, SELECTED, candidate.label as u32)?;
        libc::execve(
            candidate.program.as_ptr(),
            candidate.argv.as_ptr(),
            prepared.envp.as_ptr(),
        );
        if errno() == libc::ENOEXEC {
            libc::execve(
                c"/bin/sh".as_ptr(),
                candidate.script_argv.as_ptr(),
                prepared.envp.as_ptr(),
            );
        }
        Err::<(), _>(errno())
    })();
    if let Err(error) = error {
        let _ = if error == NO_PROGRAM {
            report(outcome, MISSING, 0)
        } else {
            report(outcome, FAILED, error as u32)
        };
    }
    libc::_exit(127);
}

unsafe fn close_inherited(limit: RawFd) {
    #[cfg(target_os = "linux")]
    if libc::syscall(libc::SYS_close_range, 4u32, u32::MAX, 0u32) == 0 {
        return;
    }
    for fd in 4..limit {
        libc::close(fd);
    }
}

unsafe fn select<'a>(
    directories: &'a mut [Directory],
    login: bool,
    absolute_path: &mut [u8; ABSOLUTE_PATH_BYTES],
) -> Result<&'a Candidate, i32> {
    for directory in directories {
        // Save the launch origin for lexical argv[0] if a relative cwd is
        // requested. Absolute candidates and login argv[0] need no prefix.
        let origin = (directory.relative_cwd
            && directory
                .candidates
                .iter()
                .any(|candidate| candidate.relative_arg0.is_some()))
        .then(|| current_directory(absolute_path));
        if let Some(path) = &directory.path {
            if directory.home_fallback && !has_file_type(path, libc::S_IFDIR) {
                continue;
            }
            checked(libc::chdir(path.as_ptr()))?;
        }
        let candidate = directory
            .candidates
            .iter_mut()
            .find(|candidate| {
                has_file_type(&candidate.program, libc::S_IFREG)
                    && (!login
                        || libc::faccessat(
                            libc::AT_FDCWD,
                            candidate.program.as_ptr(),
                            libc::X_OK,
                            libc::AT_EACCESS,
                        ) == 0)
            })
            .ok_or(NO_PROGRAM)?;
        if let Some(relative) = &candidate.relative_arg0 {
            let prefix = origin.unwrap_or_else(|| current_directory(absolute_path))?;
            let offset = if absolute_path[prefix - 1] == b'/' {
                prefix
            } else {
                absolute_path[prefix] = b'/';
                prefix + 1
            };
            let suffix = relative.as_bytes_with_nul();
            absolute_path
                .get_mut(offset..offset + suffix.len())
                .ok_or(libc::ENAMETOOLONG)?
                .copy_from_slice(suffix);
            let absolute = absolute_path.as_ptr().cast();
            candidate.argv[0] = absolute;
            candidate.script_argv[1] = absolute;
        }
        return Ok(candidate);
    }
    Err(libc::ENOENT)
}

unsafe fn has_file_type(path: &std::ffi::CStr, mode: libc::mode_t) -> bool {
    let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
    libc::stat(path.as_ptr(), info.as_mut_ptr()) == 0
        && info.assume_init().st_mode & libc::S_IFMT == mode
}

unsafe fn current_directory(path: &mut [u8; ABSOLUTE_PATH_BYTES]) -> Result<usize, i32> {
    // Linux getcwd's libc fallback allocates for deep paths. Use the kernel
    // operation directly. Darwin's search-only open and F_GETPATH use no heap.
    #[cfg(target_os = "linux")]
    if libc::syscall(libc::SYS_getcwd, path.as_mut_ptr(), libc::PATH_MAX as usize) < 0 {
        return Err(errno());
    }
    #[cfg(target_os = "macos")]
    {
        let fd = libc::open(c".".as_ptr(), libc::O_SEARCH | libc::O_CLOEXEC);
        checked(fd)?;
        let result = checked(libc::fcntl(fd, libc::F_GETPATH, path.as_mut_ptr()));
        libc::close(fd);
        result?;
    }
    if path[0] != b'/' {
        return Err(libc::ENOENT);
    }
    path[..libc::PATH_MAX as usize]
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(libc::ENAMETOOLONG)
}

unsafe fn monotonic() -> Result<i128, i32> {
    let mut now = std::mem::MaybeUninit::<libc::timespec>::uninit();
    checked(libc::clock_gettime(libc::CLOCK_MONOTONIC, now.as_mut_ptr()))?;
    let now = now.assume_init();
    Ok(i128::from(now.tv_sec) * 1_000_000_000 + i128::from(now.tv_nsec))
}

unsafe fn report(fd: RawFd, tag: u8, value: u32) -> Result<(), i32> {
    let [a, b, c, d] = value.to_ne_bytes();
    let message = [tag, a, b, c, d];
    let mut remaining = message.as_slice();
    while !remaining.is_empty() {
        match libc::write(fd, remaining.as_ptr().cast(), remaining.len()) {
            count if count > 0 => remaining = &remaining[count as usize..],
            -1 if errno() == libc::EINTR => continue,
            -1 => return Err(errno()),
            _ => return Err(libc::EIO),
        }
    }
    Ok(())
}

unsafe fn checked(value: i32) -> Result<(), i32> {
    if value < 0 {
        Err(errno())
    } else {
        Ok(())
    }
}

unsafe fn errno() -> i32 {
    #[cfg(target_os = "linux")]
    let location = libc::__errno_location();
    #[cfg(target_os = "macos")]
    let location = libc::__error();
    *location
}
