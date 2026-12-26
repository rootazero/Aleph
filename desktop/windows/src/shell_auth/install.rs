//! The release-selected system installer never takes a caller-supplied executable.
use aleph_desktop::shell_auth::install::fixed::{
    Authentication, Connection, InstallHost, Package, Platform,
};
use std::{sync::Arc, time::Instant};
struct SystemInstaller;
pub fn signed_host(
    keys: Vec<Arc<dyn aleph_desktop::shell_auth::FixedKeyConsumer>>,
) -> Option<Arc<InstallHost>> {
    InstallHost::discover_with_keys(
        Arc::new(SystemInstaller),
        super::service(&super::EnrollmentPurpose::Install),
        keys,
    )
}
use std::os::windows::ffi::OsStrExt;
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED},
        System::Threading::GetProcessId,
        UI::{
            Shell::{
                ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                SHELLEXECUTEINFOW,
            },
            WindowsAndMessaging::SW_HIDE,
        },
    },
};
impl Platform for SystemInstaller {
    fn available(&self) -> bool {
        use aleph_desktop::win_registry::{read_u32, Hive::LocalMachine};
        let policy = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";
        read_u32(LocalMachine, policy, "EnableLUA") == Some(1)
            && read_u32(LocalMachine, policy, "PromptOnSecureDesktop") == Some(1)
            && matches!(
                read_u32(LocalMachine, policy, "ConsentPromptBehaviorAdmin"),
                Some(1..=5)
            )
            && matches!(
                read_u32(
                    LocalMachine,
                    r"SYSTEM\CurrentControlSet\Services\Appinfo",
                    "Start"
                ),
                Some(2 | 3)
            )
    }
    fn launch(
        &self,
        package: &Package,
        nonce: &str,
        deadline: Instant,
    ) -> Result<Connection, Authentication> {
        let mut process = None;
        let result = Connection::authorize(package, nonce, deadline, || {
            let file: Vec<_> = package
                .helper()
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect();
            let args: Vec<_> = nonce.encode_utf16().chain([0]).collect();
            let mut info = SHELLEXECUTEINFOW {
                cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpVerb: w!("runas"),
                lpFile: PCWSTR(file.as_ptr()),
                lpParameters: PCWSTR(args.as_ptr()),
                nShow: SW_HIDE.0,
                ..Default::default()
            };
            unsafe { ShellExecuteExW(&mut info) }.map_err(|e| {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    Authentication::Refused
                } else {
                    Authentication::Lost
                }
            })?;
            let pid = unsafe { GetProcessId(info.hProcess) };
            if !info.hProcess.is_invalid() {
                process = Some(info.hProcess)
            }
            if pid == 0 {
                return Err(Authentication::Lost);
            }
            Ok(Some(pid))
        });
        // Pin the process object until the pipe's kernel PID has been checked.
        if let Some(handle) = process {
            let _ = unsafe { CloseHandle(handle) };
        }
        result
    }
}
