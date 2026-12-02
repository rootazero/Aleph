use std::time::Duration;

use tokio::process::{Child, Command};

use crate::error::{EngineError, Result};

const CLEANUP_WAIT: Duration = Duration::from_secs(3);

#[cfg(unix)]
pub(super) struct ChildTree {
    root: Identity,
}

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    pid: sysinfo::Pid,
    started: u64,
}

#[cfg(unix)]
impl Identity {
    fn of(process: &sysinfo::Process) -> Option<Self> {
        let pid = process.pid();
        #[cfg(target_os = "linux")]
        let started = std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()?
            .rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(19)?
            .parse()
            .ok()?;
        #[cfg(not(target_os = "linux"))]
        let started = process.start_time();
        Some(Self { pid, started })
    }

    fn find(self, system: &sysinfo::System) -> Option<&sysinfo::Process> {
        let process = system.process(self.pid)?;
        (Self::of(process)? == self).then_some(process)
    }
}

#[cfg(unix)]
fn processes() -> sysinfo::System {
    use sysinfo::{ProcessRefreshKind, RefreshKind, System};
    System::new_with_specifics(RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing()))
}

#[cfg(unix)]
fn exited(process: &sysinfo::Process) -> bool {
    matches!(
        process.status(),
        sysinfo::ProcessStatus::Zombie | sysinfo::ProcessStatus::Dead
    )
}

#[cfg(unix)]
impl ChildTree {
    pub(super) fn configure(_command: &mut Command) {}

    pub(super) fn attach(child: &Child) -> Result<Self> {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
        let pid = Pid::from_u32(child.id().ok_or(EngineError::Cleanup)?);
        let mut system = System::new();
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let root = system
            .process(pid)
            .filter(|p| !exited(p))
            .and_then(Identity::of)
            .ok_or(EngineError::Cleanup)?;
        Ok(Self { root })
    }

    pub(super) async fn close(&self, child: &mut Child) -> Result<()> {
        let root = self.root;
        let stopped = tokio::task::spawn_blocking(move || stop_tree(root)).await;
        let _ = child.start_kill();
        let leader = tokio::time::timeout(CLEANUP_WAIT, child.wait()).await;
        if matches!(leader, Ok(Ok(_))) && matches!(stopped, Ok(Ok(()))) {
            Ok(())
        } else {
            Err(EngineError::Cleanup)
        }
    }
}

#[cfg(unix)]
fn stop_tree(root: Identity) -> Result<()> {
    use std::{collections::HashSet, thread, time::Instant};
    use sysinfo::{ProcessStatus, Signal};

    let deadline = Instant::now() + CLEANUP_WAIT;
    let initial = processes();
    if !root
        .find(&initial)
        .filter(|p| !exited(p))
        .is_some_and(|p| p.kill_with(Signal::Stop) == Some(true))
    {
        return Err(EngineError::Cleanup);
    }
    let mut saved = vec![root];
    let mut discovered = HashSet::from([root.pid]);
    let frozen = loop {
        let system = processes();
        for index in 0..saved.len() {
            let parent = saved[index];
            if parent.find(&system).is_none_or(exited) {
                continue;
            }
            for process in system
                .processes()
                .values()
                .filter(|p| p.parent() == Some(parent.pid) && !exited(p))
            {
                if discovered.insert(process.pid())
                    && let Some(identity) = Identity::of(process)
                {
                    saved.push(identity);
                }
            }
        }
        let mut stopped = true;
        for identity in &saved {
            if let Some(process) = identity.find(&system).filter(|p| !exited(p))
                && process.status() != ProcessStatus::Stop
            {
                stopped = false;
                process.kill_with(Signal::Stop);
            }
        }
        if root.find(&system).is_none_or(exited) || Instant::now() >= deadline {
            break false;
        }
        if stopped {
            // Probe once more after every known process has stopped for forks
            // that occurred while a previous census was running.
            let next = processes();
            if !next.processes().values().any(|p| {
                !exited(p)
                    && p.parent()
                        .is_some_and(|parent| discovered.contains(&parent))
                    && !discovered.contains(&p.pid())
            }) {
                break true;
            }
        }
        thread::sleep(Duration::from_millis(10));
    };
    let system = processes();
    for identity in saved.iter().rev() {
        if let Some(process) = identity.find(&system).filter(|p| !exited(p)) {
            process.kill_with(Signal::Kill);
        }
    }
    let deadline = Instant::now() + CLEANUP_WAIT;
    loop {
        let system = processes();
        if saved
            .iter()
            .all(|identity| identity.find(&system).is_none_or(exited))
        {
            return if frozen {
                Ok(())
            } else {
                Err(EngineError::Cleanup)
            };
        }
        if Instant::now() >= deadline {
            return Err(EngineError::Cleanup);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        mem::size_of_val,
        os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First,
                Thread32Next,
            },
            JobObjects::*,
            Threading::{
                CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
            },
        },
    };

    pub(in crate::transport) struct ChildTree(OwnedHandle);

    impl ChildTree {
        pub(in crate::transport) fn configure(command: &mut Command) {
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }

        pub(in crate::transport) fn attach(child: &Child) -> Result<Self> {
            let raw = unsafe { CreateJobObjectW(null(), null()) };
            if raw.is_null() {
                return Err(EngineError::Cleanup);
            }
            let job = unsafe { OwnedHandle::from_raw_handle(raw) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let process = child.raw_handle().ok_or(EngineError::Cleanup)?;
            if unsafe {
                SetInformationJobObject(
                    raw,
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of_val(&limits) as u32,
                ) == 0
                    || AssignProcessToJobObject(raw, process) == 0
            } {
                return Err(EngineError::Cleanup);
            }
            // A suspended leader cannot spawn a descendant before joining its job.
            resume_primary_thread(child.id().ok_or(EngineError::Cleanup)?)?;
            Ok(Self(job))
        }

        pub(in crate::transport) async fn close(&self, child: &mut Child) -> Result<()> {
            if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
                return Err(EngineError::Cleanup);
            }
            let clean = async {
                child.wait().await.map_err(|_| EngineError::Cleanup)?;
                loop {
                    let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                    if unsafe {
                        QueryInformationJobObject(
                            self.0.as_raw_handle(),
                            JobObjectBasicAccountingInformation,
                            (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                            size_of_val(&accounting) as u32,
                            null_mut(),
                        )
                    } == 0
                    {
                        return Err(EngineError::Cleanup);
                    }
                    if accounting.ActiveProcesses == 0 {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(CLEANUP_WAIT, clean)
                .await
                .map_err(|_| EngineError::Cleanup)?
        }
    }

    fn resume_primary_thread(pid: u32) -> Result<()> {
        // Tokio does not expose the primary thread handle from CreateProcess.
        // The suspended process has exactly one thread, so recover it by PID.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(EngineError::Cleanup);
        }
        let _snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut found = None;
        let mut available = unsafe { Thread32First(snapshot, &mut entry) };
        while available != 0 {
            if entry.th32OwnerProcessID == pid && found.replace(entry.th32ThreadID).is_some() {
                return Err(EngineError::Cleanup);
            }
            entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
            available = unsafe { Thread32Next(snapshot, &mut entry) };
        }
        let thread =
            unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, found.ok_or(EngineError::Cleanup)?) };
        if thread.is_null() {
            return Err(EngineError::Cleanup);
        }
        let _thread = unsafe { OwnedHandle::from_raw_handle(thread) };
        if unsafe { ResumeThread(thread) } != 1 {
            return Err(EngineError::Cleanup);
        }
        Ok(())
    }
}

#[cfg(windows)]
pub(super) use windows::ChildTree;
