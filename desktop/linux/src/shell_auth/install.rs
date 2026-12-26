//! The release-selected system installer never takes a caller-supplied executable.
use aleph_desktop::shell_auth::install::fixed::{
    Authentication, Connection, InstallHost, Package, Platform,
};
use std::{sync::Arc, time::Instant};
struct SystemInstaller;
pub fn signed_host() -> Option<Arc<InstallHost>> {
    InstallHost::discover(
        Arc::new(SystemInstaller),
        super::service(&super::EnrollmentPurpose::Install),
    )
}
use std::{
    os::unix::fs::MetadataExt,
    process::{Command, Stdio},
};
const PKEXEC: &str = "/usr/bin/pkexec";
impl Platform for SystemInstaller {
    fn available(&self) -> bool {
        ["/usr", "/usr/bin", PKEXEC].iter().all(|p| {
            std::fs::symlink_metadata(p).is_ok_and(|m| {
                m.uid() == 0
                    && m.mode() & 0o022 == 0
                    && if *p == PKEXEC {
                        m.is_file() && m.mode() & 0o4001 == 0o4001
                    } else {
                        m.is_dir()
                    }
            })
        }) && aleph_desktop::shell_auth::identity::polkit_available()
    }
    fn launch(
        &self,
        package: &Package,
        nonce: &str,
        deadline: Instant,
    ) -> Result<Connection, Authentication> {
        let mut child = None;
        let result = Connection::authorize(package, nonce, deadline, || {
            if !self.available() {
                return Err(Authentication::Lost);
            }
            let process = Command::new(PKEXEC)
                .env_clear()
                .current_dir("/")
                .arg("--disable-internal-agent")
                .arg(package.helper())
                .arg(nonce)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| Authentication::Lost)?;
            let pid = process.id();
            child = Some(process);
            Ok(Some(pid))
        });
        if let Some(mut child) = child {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        result
    }
}
