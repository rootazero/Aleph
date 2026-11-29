#[cfg(windows)]
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aleph_protocol::capability::PtySpawnParams;

pub const FIXTURE_READY: &str = "ALEPH_TASK3_READY";
pub const FIXTURE_RELEASE: &str = "ALEPH_TASK3_RELEASE";

pub struct Jobs {
    _dir: tempfile::TempDir,
    ready: PathBuf,
    release: PathBuf,
}

impl Jobs {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            ready: dir.path().join("ready"),
            release: dir.path().join("release"),
            _dir: dir,
        }
    }

    pub fn params(&self, natural: bool) -> PtySpawnParams {
        let mut params = PtySpawnParams::default();
        params.env.insert(
            FIXTURE_READY.into(),
            self.ready.to_string_lossy().into_owned(),
        );
        params.env.insert(
            FIXTURE_RELEASE.into(),
            self.release.to_string_lossy().into_owned(),
        );
        if natural {
            params
                .env
                .insert("ALEPH_TASK3_NATURAL".into(), "yes".into());
        }
        configure(&mut params, self._dir.path());
        params
    }

    pub async fn identities(&self, natural: bool) -> Vec<Identity> {
        let deadline = Instant::now() + Duration::from_secs(8);
        let expected = if natural { 2 } else { 3 };
        loop {
            if let Ok(value) = std::fs::read_to_string(&self.ready) {
                let pids: Vec<u32> = value
                    .split_whitespace()
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .unwrap();
                if pids.len() == expected {
                    let identities: Vec<_> = pids.into_iter().map(Identity::capture).collect();
                    #[cfg(unix)]
                    unsafe {
                        let leader = identities[0].pid as i32;
                        for job in &identities[1..] {
                            assert_eq!(libc::getsid(job.pid as i32), leader);
                            assert_ne!(
                                libc::getpgid(job.pid as i32),
                                libc::getpgid(leader),
                                "job must own a separate process group"
                            );
                        }
                    }
                    return identities;
                }
            }
            assert!(
                Instant::now() < deadline,
                "terminal jobs did not announce readiness"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    pub fn release_shell(&self) {
        std::fs::write(&self.release, "exit").unwrap();
    }

    pub fn assert_cold(&self) {
        assert!(!self.ready.exists(), "user program ran before valid Spawn");
    }
}

#[cfg(windows)]
fn configure(params: &mut PtySpawnParams, directory: &Path) {
    let script = directory.join("terminal-jobs.ps1");
    std::fs::write(
        &script,
        r#"
$ErrorActionPreference = 'Stop'
$exe = $env:ALEPH_TASK3_FIXTURE_EXE
$arguments = '--exact terminal_fixture_entry --nocapture'
$bg = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru -NoNewWindow
if ($env:ALEPH_TASK3_NATURAL) {
    [IO.File]::WriteAllText($env:ALEPH_TASK3_READY, "$PID $($bg.Id)")
    while (!(Test-Path -LiteralPath $env:ALEPH_TASK3_RELEASE)) { Start-Sleep -Milliseconds 20 }
    exit 23
}
$fg = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru -NoNewWindow
[IO.File]::WriteAllText($env:ALEPH_TASK3_READY, "$PID $($bg.Id) $($fg.Id)")
$fg.WaitForExit()
"#,
    )
    .unwrap();
    params.command = Some(powershell());
    params.args = vec![
        "-NoProfile".into(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-File".into(),
        script.to_string_lossy().into_owned(),
    ];
    params.env.insert(
        "ALEPH_TASK3_FIXTURE_EXE".into(),
        std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    );
}

#[cfg(windows)]
pub fn powershell() -> String {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
        .to_string_lossy()
        .into_owned()
}

#[cfg(unix)]
fn configure(params: &mut PtySpawnParams, _directory: &Path) {
    params.command = Some("/bin/bash".into());
    params.args = vec!["--noprofile".into(), "--norc".into(), "-c".into(), r#"
set -m
/bin/sleep 180 &
bg=$!
if [ "$ALEPH_TASK3_NATURAL" = yes ]; then
    printf '%s %s\n' "$$" "$bg" > "$ALEPH_TASK3_READY"
    while [ ! -e "$ALEPH_TASK3_RELEASE" ]; do /bin/sleep 0.02; done
    exit 23
fi
# Keep Bash from replacing the session leader with its final command.
/bin/sh -c 'printf "%s %s %s\n" "$1" "$2" "$$" > "$ALEPH_TASK3_READY"; exec /bin/sleep 180' foreground "$$" "$bg"
:
"#.into()];
}

#[cfg(windows)]
pub struct Identity {
    pub pid: u32,
    process: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
impl Identity {
    pub fn capture(pid: u32) -> Self {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        };
        let process = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        assert!(
            !process.is_null(),
            "pid {pid}: {}",
            io::Error::last_os_error()
        );
        Self {
            pid,
            process: unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(process) },
        }
    }

    pub fn assert_reaped(&self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        assert_eq!(
            unsafe { WaitForSingleObject(self.process.as_raw_handle(), 5_000) },
            WAIT_OBJECT_0,
            "pid {} still active",
            self.pid
        );
        eprintln!(
            "terminal fixture pid {} exited (retained process handle signalled)",
            self.pid
        );
    }

    pub fn assert_exited_now(&self) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        assert_eq!(
            unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) },
            WAIT_OBJECT_0,
            "Stopped arrived while pid {} was running",
            self.pid
        );
        eprintln!(
            "Stopped includes exited pid {} (retained process handle)",
            self.pid
        );
    }

    pub fn in_job(&self, job: windows_sys::Win32::Foundation::HANDLE) -> bool {
        use std::os::windows::io::AsRawHandle;
        let mut result = 0;
        let status = unsafe {
            windows_sys::Win32::System::JobObjects::IsProcessInJob(
                self.process.as_raw_handle(),
                job,
                &mut result,
            )
        };
        assert_ne!(
            status,
            0,
            "pid {}: {}",
            self.pid,
            io::Error::last_os_error()
        );
        result != 0
    }
}

#[cfg(unix)]
pub struct Identity {
    pub pid: u32,
    birth: String,
}

#[cfg(unix)]
impl Identity {
    pub fn capture(pid: u32) -> Self {
        let birth = Self::birth(pid).expect("observable fixture process identity");
        Self { pid, birth }
    }

    fn birth(pid: u32) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            stat.rsplit_once(')')?
                .1
                .split_ascii_whitespace()
                .nth(19)
                .map(str::to_owned)
        }
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/bin/ps")
                .args(["-p", &pid.to_string(), "-o", "lstart="])
                .output()
                .expect("query fixture process identity");
            output
                .status
                .success()
                .then(|| String::from_utf8(output.stdout).unwrap())
        }
    }

    pub fn assert_exited_now(&self) {
        assert_ne!(
            Self::birth(self.pid).as_ref(),
            Some(&self.birth),
            "Stopped arrived while pid {} with identity {} was still present",
            self.pid,
            self.birth
        );
        eprintln!(
            "Stopped includes exited pid {} (identity {} gone)",
            self.pid, self.birth
        );
    }

    pub fn assert_reaped(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Self::birth(self.pid).as_ref() == Some(&self.birth) {
            assert!(
                Instant::now() < deadline,
                "fixture pid {} with birth {} still exists",
                self.pid,
                self.birth
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        eprintln!(
            "terminal fixture pid {} exited (identity {} gone)",
            self.pid,
            self.birth.trim()
        );
    }
}

#[cfg(windows)]
pub struct CallerJob(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl CallerJob {
    pub fn assign(process: std::os::windows::io::RawHandle, limit: Option<u32>) -> Self {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use std::ptr::null;
        use windows_sys::Win32::System::JobObjects::*;
        let raw = unsafe { CreateJobObjectW(null(), null()) };
        assert!(!raw.is_null(), "{}", io::Error::last_os_error());
        let job = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(raw) };
        let mut caps = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        caps.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Some(limit) = limit {
            caps.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            caps.BasicLimitInformation.ActiveProcessLimit = limit;
        }
        let result = unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&caps).cast(),
                std::mem::size_of_val(&caps) as u32,
            )
        };
        assert_ne!(result, 0, "{}", io::Error::last_os_error());
        assert_ne!(
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) },
            0,
            "{}",
            io::Error::last_os_error()
        );
        Self(job)
    }

    pub fn contains(&self, process: &Identity) -> bool {
        use std::os::windows::io::AsRawHandle;
        process.in_job(self.0.as_raw_handle())
    }

    pub fn active_processes(&self) -> u32 {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let result = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut accounting).cast(),
                std::mem::size_of_val(&accounting) as u32,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(result, 0, "{}", io::Error::last_os_error());
        accounting.ActiveProcesses
    }
}

#[cfg(target_os = "macos")]
pub fn execution_pid(guardian: u32) -> i32 {
    let listing = std::process::Command::new("/bin/ps")
        .args(["-e", "-o", "pid=,ppid=,args="])
        .output()
        .unwrap();
    assert!(listing.status.success());
    let text = std::str::from_utf8(&listing.stdout).unwrap();
    text.lines()
        .find_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let pid: i32 = fields.next()?.parse().ok()?;
            let parent: u32 = fields.next()?.parse().ok()?;
            (parent == guardian && fields.any(|value| value == "--terminal-execution"))
                .then_some(pid)
        })
        .expect("private execution child of this provider")
}

#[cfg(target_os = "linux")]
fn child_pids(parent: u32) -> Vec<u32> {
    std::fs::read_dir(format!("/proc/{parent}/task"))
        .unwrap()
        .flat_map(|task| {
            let children = task.unwrap().path().join("children");
            match std::fs::read_to_string(children) {
                Ok(pids) => pids
                    .split_ascii_whitespace()
                    .map(|pid| pid.parse().unwrap())
                    .collect(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(error) => panic!("could not inspect fixture children: {error}"),
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub fn execution_pid(guardian: u32) -> i32 {
    child_pids(guardian)
        .into_iter()
        .find(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .unwrap_or_default()
                .split(|byte| *byte == 0)
                .any(|arg| arg == b"--terminal-execution")
        })
        .expect("private execution child of this provider") as i32
}

#[cfg(target_os = "macos")]
fn child_pids(parent: u32) -> Vec<u32> {
    let listing = std::process::Command::new("/bin/ps")
        .args(["-e", "-o", "pid=,ppid="])
        .output()
        .unwrap();
    assert!(listing.status.success());
    String::from_utf8(listing.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid: u32 = fields.next()?.parse().ok()?;
            (ppid == parent).then_some(pid)
        })
        .collect()
}

#[cfg(windows)]
fn child_pids(parent: u32) -> Vec<u32> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    assert_ne!(
        snapshot,
        INVALID_HANDLE_VALUE,
        "{}",
        io::Error::last_os_error()
    );
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    assert_ne!(
        unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) },
        0
    );
    let mut children = Vec::new();
    loop {
        if entry.th32ParentProcessID == parent {
            children.push(entry.th32ProcessID);
        }
        if unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) } == 0 {
            return children;
        }
    }
}

pub fn assert_no_terminal_child(provider: u32) {
    #[cfg(unix)]
    let provider = execution_pid(provider) as u32;
    assert_eq!(
        child_pids(provider),
        Vec::<u32>::new(),
        "provider started a terminal process before accepting Spawn"
    );
}
