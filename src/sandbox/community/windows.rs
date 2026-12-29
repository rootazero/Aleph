//! Local community peer only. The native provider owns its own isolation policy.
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::Path,
    process::ExitStatus,
    ptr::{null, null_mut},
    time::Duration,
};
use tokio::{net::windows::named_pipe::NamedPipeServer, time::sleep};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{
        SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_INBOUND,
        PIPE_ACCESS_OUTBOUND,
    },
    System::{
        JobObjects::{
            CreateJobObjectW, JobObjectBasicAccountingInformation,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Pipes::{CreateNamedPipeW, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
            InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

#[cfg(test)]
pub(super) mod tests;

fn check(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn inherit(file: &File) -> io::Result<()> {
    check(unsafe {
        SetHandleInformation(
            file.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    })
}

// Only the synchronous client ends go to the child. Connect before registering
// stdout with Tokio, so its initial overlapped read sees a connected pipe.
fn pipe(child_reads: bool) -> io::Result<(OwnedHandle, File)> {
    let name = format!(r"\\.\pipe\aleph-sandbox-{}", Uuid::new_v4());
    let (access, mode) = if child_reads {
        (PIPE_ACCESS_OUTBOUND, PIPE_NOWAIT)
    } else {
        (PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED, 0)
    };
    let raw = unsafe {
        CreateNamedPipeW(
            wide(name.as_ref()).as_ptr(),
            access | FILE_FLAG_FIRST_PIPE_INSTANCE,
            mode | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let server = unsafe { OwnedHandle::from_raw_handle(raw) };
    let client = File::options()
        .read(child_reads)
        .write(!child_reads)
        .open(name)?;
    Ok((server, client))
}

pub(super) struct ChildStdin(File);
pub(super) type ChildStdout = NamedPipeServer;

fn stdin_pipe() -> io::Result<(ChildStdin, File)> {
    let (server, client) = pipe(true)?;
    Ok((ChildStdin(server.into()), client))
}

// Byte mode + PIPE_NOWAIT writes only available bytes, with no overlapped
// operation left behind the authorization lock. Never flush a pipe to disk:
// FlushFileBuffers waits for the peer to consume all buffered bytes.
pub(super) fn try_write(input: &mut ChildStdin, bytes: &[u8]) -> io::Result<usize> {
    match input.0.write(bytes)? {
        0 if !bytes.is_empty() => Err(io::ErrorKind::WouldBlock.into()),
        n => Ok(n),
    }
}

pub(super) async fn write_remaining(input: &mut ChildStdin, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        match try_write(input, bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                sleep(Duration::from_millis(5)).await
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn new_job() -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    check(unsafe {
        SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )
    })?;
    Ok(job)
}

fn active_processes(job: &OwnedHandle) -> io::Result<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    check(unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        )
    })?;
    Ok(info.ActiveProcesses)
}

pub(super) struct Child {
    pub(super) stdin: Option<ChildStdin>,
    pub(super) stdout: Option<ChildStdout>,
    process: OwnedHandle,
    job: OwnedHandle,
    pid: Option<u32>,
}

impl Child {
    pub(super) fn id(&self) -> Option<u32> {
        self.pid
    }

    pub(super) fn start_kill(&self) -> io::Result<()> {
        check(unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) })
    }

    pub(super) async fn wait_for_exit(&mut self) -> io::Result<ExitStatus> {
        loop {
            match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
                WAIT_OBJECT_0 => break,
                WAIT_TIMEOUT => sleep(Duration::from_millis(5)).await,
                _ => return Err(io::Error::last_os_error()),
            }
        }
        let mut code = 0;
        check(unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) })?;
        Ok(ExitStatus::from_raw(code))
    }

    pub(super) async fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.wait_for_exit().await?;
        if active_processes(&self.job)? != 0 {
            self.start_kill()?;
            while active_processes(&self.job)? != 0 {
                sleep(Duration::from_millis(5)).await;
            }
        }
        self.pid = None;
        Ok(status)
    }
}

pub(super) fn launch(entry: &Path) -> io::Result<Child> {
    let job = new_job()?;
    let (process, pid, stdin, stdout) = spawn(entry, &job)?;
    Ok(Child {
        stdin: Some(stdin),
        stdout: Some(stdout),
        process,
        job,
        pid: Some(pid),
    })
}

fn spawn(
    entry: &Path,
    job: &OwnedHandle,
) -> io::Result<(OwnedHandle, u32, ChildStdin, ChildStdout)> {
    let app = wide(entry.as_os_str());
    // Supply exactly one argv element even if the snapshot path contains spaces.
    let mut command = [b'"' as u16]
        .into_iter()
        .chain(entry.as_os_str().encode_wide())
        .chain([b'"' as u16, 0])
        .collect::<Vec<_>>();
    let cwd = wide(
        entry
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?
            .as_os_str(),
    );
    let (input, stdin) = stdin_pipe()?;
    let (server, stdout) = pipe(false)?;
    // SAFETY: the server is a connected, uniquely owned overlapped pipe.
    let output = unsafe { NamedPipeServer::from_raw_handle(server.into_raw_handle())? };
    let stderr = File::options().write(true).open(r"\\.\NUL")?;
    let handles = [
        stdin.as_raw_handle(),
        stdout.as_raw_handle(),
        stderr.as_raw_handle(),
    ];
    let jobs = [job.as_raw_handle()];
    let mut bytes = 0;
    unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes) };
    if bytes == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let list = storage.as_mut_ptr().cast();
    check(unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut bytes) })?;
    // The handle arrays and aligned list storage outlive CreateProcessW and
    // DeleteProcThreadAttributeList, including errors during attribute setup.
    let mut create = || -> io::Result<PROCESS_INFORMATION> {
        for file in [&stdin, &stdout, &stderr] {
            inherit(file)?;
        }
        for (key, values) in [
            (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles.as_slice()),
            (PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs.as_slice()),
        ] {
            check(unsafe {
                UpdateProcThreadAttribute(
                    list,
                    0,
                    key as usize,
                    values.as_ptr().cast(),
                    size_of_val(values),
                    null_mut(),
                    null(),
                )
            })?;
        }
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of_val(&startup) as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = handles[0];
        startup.StartupInfo.hStdOutput = handles[1];
        startup.StartupInfo.hStdError = handles[2];
        startup.lpAttributeList = list;
        let mut info = PROCESS_INFORMATION::default();
        // Atomically assign the job at creation. No uncontained process or
        // fallible post-creation setup, even when nesting a job is refused.
        check(unsafe {
            CreateProcessW(
                app.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                [0u16; 2].as_ptr().cast(),
                cwd.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        })?;
        Ok(info)
    };
    let result = create();
    unsafe { DeleteProcThreadAttributeList(list) };
    let info = result?;
    // SAFETY: a successful CreateProcessW transferred both handles to us.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    drop(unsafe { OwnedHandle::from_raw_handle(info.hThread) });
    Ok((process, info.dwProcessId, input, output))
}
