use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::{Console::*, JobObjects::*, Pipes::CreatePipe, Threading::*};

use super::{ContainedTerminal, ExitEvidence, Launch, CLEANUP_WAIT};

#[derive(Clone)]
pub(crate) struct Owner;

impl Owner {
    pub(crate) fn local() -> Self {
        Self
    }
}

pub(crate) struct Master(Option<HPCON>);

impl Master {
    pub(crate) fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
        let con = self
            .0
            .ok_or_else(|| io::Error::other("pseudoconsole closed"))?;
        let result = unsafe { ResizePseudoConsole(con, coord(rows, cols)) };
        hresult(result)
    }

    pub(crate) fn close(&mut self) {
        if let Some(con) = self.0.take() {
            // The session reader is still draining the console when it closes.
            unsafe { ClosePseudoConsole(con) };
        }
    }
}

impl Drop for Master {
    fn drop(&mut self) {
        self.close();
    }
}

pub(crate) struct ManagedChild {
    handles: Option<(OwnedHandle, OwnedHandle)>,
    pid: u32,
    exit: Option<ExitEvidence>,
}

impl ManagedChild {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn poll(&mut self) -> io::Result<Option<ExitEvidence>> {
        let Some((process, _)) = &self.handles else {
            return Ok(self.exit);
        };
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                checked(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })?;
                Ok(Some(ExitEvidence {
                    exit_code: Some(code),
                }))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(crate) fn stop(&mut self) -> io::Result<ExitEvidence> {
        if let Some(exit) = self.exit {
            return Ok(exit);
        }
        let deadline = Instant::now() + CLEANUP_WAIT;
        let job = self.handles.as_ref().unwrap().1.as_raw_handle();
        if active(job)? != 0 {
            checked(unsafe { TerminateJobObject(job, 1) })?;
        }
        loop {
            if let Some(evidence) = self.poll()? {
                if active(job)? == 0 {
                    self.handles.take();
                    self.exit = Some(evidence);
                    return Ok(evidence);
                }
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Job Object still has active terminal processes",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn active(job: HANDLE) -> io::Result<u32> {
    let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    checked(unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of_val(&accounting) as u32,
            null_mut(),
        )
    })?;
    Ok(accounting.ActiveProcesses)
}

pub(super) fn spawn(launch: Launch, _owner: &Owner) -> io::Result<ContainedTerminal> {
    let program = wide(launch.program.as_os_str())?;
    let cwd = wide(launch.cwd.as_os_str())?;
    let mut command_line = command_line(launch.program.as_os_str(), &launch.args)?;
    let mut env = launch.env.into_iter().collect::<Vec<_>>();
    env.sort_by_cached_key(|(key, _)| key.to_string_lossy().to_uppercase());
    let mut environment = Vec::new();
    for (mut key, value) in env {
        key.push("=");
        key.push(value);
        environment.extend(wide(&key)?);
    }
    environment.push(0);

    let job = new_job()?;
    let (input, writer) = pipe()?;
    let (reader, output) = pipe()?;
    let mut con = 0;
    hresult(unsafe {
        CreatePseudoConsole(
            coord(launch.rows, launch.cols),
            input.as_raw_handle(),
            output.as_raw_handle(),
            0,
            &mut con,
        )
    })?;
    drop((input, output));
    let master = Master(Some(con));
    let job_handle = job.as_raw_handle();
    let attributes = Attributes::new(con, &job_handle)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // Clear the redirected provider pipes from child stdio so the console
    // connection supplies all three handles.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
    startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
    startup.lpAttributeList = attributes.pointer();
    let mut process = PROCESS_INFORMATION::default();
    // CreateProcessW assigns the job atomically, including when this provider
    // already belongs to a compatible job. The user thread stays suspended
    // until the assignment is independently verified.
    checked(unsafe {
        CreateProcessW(
            program.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            environment.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut process,
        )
    })?;
    let thread = owned(process.hThread);
    let process_handle = owned(process.hProcess);
    let assigned = (|| {
        let mut contained = 0;
        checked(unsafe {
            IsProcessInJob(
                process_handle.as_raw_handle(),
                job.as_raw_handle(),
                &mut contained,
            )
        })?;
        if contained == 0 {
            return Err(io::Error::other("PTY process did not enter its Job Object"));
        }
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            return Err(io::Error::other(
                "PTY process did not resume from its launch gate",
            ));
        }
        Ok(())
    })();
    if let Err(error) = assigned {
        unsafe {
            TerminateProcess(process_handle.as_raw_handle(), 1);
            if WaitForSingleObject(
                process_handle.as_raw_handle(),
                CLEANUP_WAIT.as_millis() as u32,
            ) != WAIT_OBJECT_0
            {
                return Err(io::Error::other(format!(
                    "PTY launch gate failed ({error}); suspended process did not settle"
                )));
            }
        }
        return Err(error);
    }
    Ok(ContainedTerminal {
        master,
        reader: Box::new(File::from(reader)),
        writer: Box::new(File::from(writer)),
        child: ManagedChild {
            handles: Some((process_handle, job)),
            pid: process.dwProcessId,
            exit: None,
        },
        label: launch.label,
    })
}

fn new_job() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = owned(raw);
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    checked(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )
    })?;
    Ok(job)
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(con: HPCON, job: &HANDLE) -> io::Result<Self> {
        let mut bytes = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
        if bytes == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
        checked(unsafe {
            InitializeProcThreadAttributeList(storage.as_mut_ptr().cast(), 2, 0, &mut bytes)
        })?;
        let list = Self(storage);
        checked(unsafe {
            UpdateProcThreadAttribute(
                list.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                con as _,
                size_of::<HPCON>(),
                null_mut(),
                null_mut(),
            )
        })?;
        checked(unsafe {
            UpdateProcThreadAttribute(
                list.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                std::ptr::from_ref(job).cast(),
                size_of::<HANDLE>(),
                null_mut(),
                null_mut(),
            )
        })?;
        Ok(list)
    }

    fn pointer(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_ptr().cast_mut().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.pointer()) };
    }
}

fn owned(handle: HANDLE) -> OwnedHandle {
    // Called only with a newly created, successful Win32 result.
    unsafe { OwnedHandle::from_raw_handle(handle) }
}

fn pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (null_mut(), null_mut());
    checked(unsafe { CreatePipe(&mut read, &mut write, null(), 0) })?;
    Ok((owned(read), owned(write)))
}

fn coord(rows: u16, cols: u16) -> COORD {
    COORD {
        X: cols as i16,
        Y: rows as i16,
    }
}

fn checked(value: i32) -> io::Result<()> {
    if value == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn hresult(value: i32) -> io::Result<()> {
    if value < 0 {
        Err(io::Error::from_raw_os_error(value))
    } else {
        Ok(())
    }
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let value: Vec<_> = value.encode_wide().collect();
    if value.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NUL in Windows terminal launch",
        ));
    }
    Ok(value.into_iter().chain([0]).collect())
}

fn command_line(program: &OsStr, args: &[OsString]) -> io::Result<Vec<u16>> {
    // Windows CRT quoting, including the run of backslashes before a quote.
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    const SPACE: u16 = b' ' as u16;
    let mut line = Vec::new();
    for arg in std::iter::once(program).chain(args.iter().map(OsString::as_os_str)) {
        if !line.is_empty() {
            line.push(SPACE);
        }
        line.push(QUOTE);
        let mut slashes = 0;
        for unit in arg.encode_wide() {
            match unit {
                0 => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "NUL in Windows terminal argument",
                    ))
                }
                SLASH => slashes += 1,
                unit => {
                    if unit == QUOTE {
                        slashes = slashes * 2 + 1;
                    }
                    line.extend(std::iter::repeat_n(SLASH, slashes));
                    line.push(unit);
                    slashes = 0;
                }
            }
        }
        line.extend(std::iter::repeat_n(SLASH, slashes * 2));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}

#[derive(Default)]
pub(crate) struct WriteCancellation(std::sync::Mutex<Option<OwnedHandle>>);

impl WriteCancellation {
    pub(crate) fn register(&self) -> io::Result<ActiveWriter<'_>> {
        let handle = unsafe { OpenThread(THREAD_TERMINATE, 0, GetCurrentThreadId()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        *self.0.lock().unwrap() = Some(owned(handle));
        Ok(ActiveWriter(self))
    }

    pub(crate) fn cancel(&self) -> io::Result<()> {
        use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
        use windows_sys::Win32::System::IO::CancelSynchronousIo;
        loop {
            {
                let current = self.0.lock().unwrap();
                let Some(thread) = current.as_ref() else {
                    return Ok(());
                };
                if unsafe { CancelSynchronousIo(thread.as_raw_handle()) } == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_NOT_FOUND as i32) {
                        return Err(error);
                    }
                }
            }
            // Cancellation can race the writer's final native call. Its
            // registration stays live until all synchronous I/O has returned.
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

pub(crate) struct ActiveWriter<'a>(&'a WriteCancellation);

impl Drop for ActiveWriter<'_> {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap().take();
    }
}
