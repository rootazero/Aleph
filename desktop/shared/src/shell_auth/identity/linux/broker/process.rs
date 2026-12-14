use std::fs::{self, File};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::Path;

use zbus::fdo::ConnectionCredentials;

use super::{unix, IdentityError, MISSING};

pub(super) struct Process {
    pid: u32,
    pidfd: OwnedFd,
}

impl Process {
    pub(super) fn from_credentials(
        credentials: &ConnectionCredentials,
    ) -> Result<Self, IdentityError> {
        if credentials.unix_user_id() != Some(0) {
            return Err(MISSING);
        }
        let pid = credentials
            .process_id()
            .filter(|pid| *pid != 0)
            .ok_or(MISSING)?;
        let pidfd = credentials
            .process_fd()
            .ok_or(MISSING)?
            .as_fd()
            .try_clone_to_owned()
            .map_err(|_| MISSING)?;
        let process = Self { pid, pidfd };
        process.check_live()?;
        Ok(process)
    }

    pub(super) fn pid(&self) -> u32 {
        self.pid
    }

    pub(super) fn check_live(&self) -> Result<(), IdentityError> {
        let fd = self.pidfd.as_raw_fd();
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).map_err(|_| MISSING)?;
        let pid = info.lines().find_map(|line| line.strip_prefix("Pid:"));
        if pid.and_then(|value| value.trim().parse().ok()) != Some(self.pid) {
            return Err(MISSING);
        }
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut poll, 1, 0) } != 0 {
            return Err(MISSING);
        }
        Ok(())
    }

    pub(super) fn check_image(&self, path: &Path, installed: &File) -> Result<(), IdentityError> {
        self.check_live()?;
        let proc_exe = format!("/proc/{}/exe", self.pid);
        let mapped = File::open(&proc_exe).map_err(|_| MISSING)?;
        if unix::image_id(&mapped).map_err(|_| MISSING)?
            != unix::image_id(installed).map_err(|_| MISSING)?
            || fs::read_link(&proc_exe).map_err(|_| MISSING)? != path
        {
            return Err(MISSING);
        }
        // Check the same pidfd again after looking up the executable by numeric PID.
        self.check_live()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_auth::identity::linux::broker::BrokerIdentity;
    use std::os::fd::FromRawFd;
    use std::process::{Child, Command};
    use std::sync::Arc;

    struct RunningChild(Child);

    impl Drop for RunningChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn pidfd(pid: u32) -> OwnedFd {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        assert!(fd >= 0, "pidfd_open: {}", std::io::Error::last_os_error());
        unsafe { OwnedFd::from_raw_fd(fd as _) }
    }

    #[test]
    fn shell_auth_identity_linux_broker_requires_the_installed_running_image() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().canonicalize().unwrap().join("broker");
        let other = image.with_extension("other");
        fs::copy("/usr/bin/sleep", &image).unwrap();
        fs::copy(&image, &other).unwrap();
        let installed = File::open(&image).unwrap();
        let mut child = RunningChild(Command::new(&image).arg("60").spawn().unwrap());
        let pid = child.0.id();
        let identity = BrokerIdentity {
            owner: ":1.5".try_into().unwrap(),
            invocation: [1; 16],
            process: Process {
                pid,
                pidfd: pidfd(pid),
            },
            image: unix::image_id(&installed).unwrap(),
            installed: Arc::new(installed),
        };
        let process = &identity.process;
        let pinned = &identity.installed;
        assert_eq!(identity.check_current(&identity), Ok(()));
        assert_eq!(process.check_image(&image, pinned), Ok(()));
        assert_eq!(
            process.check_image(&image, &File::open(&other).unwrap()),
            Err(MISSING)
        );
        assert_eq!(
            Process {
                pid,
                pidfd: pidfd(std::process::id())
            }
            .check_image(&image, pinned),
            Err(MISSING)
        );

        fs::rename(&other, &image).unwrap();
        let replacement = File::open(&image).unwrap();
        assert_eq!(process.check_image(&image, &replacement), Err(MISSING));
        assert_eq!(process.check_image(&image, pinned), Err(MISSING));

        child.0.kill().unwrap();
        child.0.wait().unwrap();
        assert_eq!(process.check_live(), Err(MISSING));
        assert_eq!(
            identity.check_current(&identity),
            Err(IdentityError::Retired)
        );
    }

    #[test]
    fn shell_auth_identity_linux_broker_requires_root_credentials_with_the_owner_pidfd() {
        let pid = std::process::id();
        let credentials = ConnectionCredentials::default().set_process_id(pid);
        assert!(Process::from_credentials(&credentials).is_err());
        let credentials = credentials.set_unix_user_id(0);
        assert!(Process::from_credentials(&credentials).is_err());
        let credentials = credentials.set_process_fd(pidfd(pid).into());
        assert!(Process::from_credentials(&credentials).is_ok());
        assert!(Process::from_credentials(&credentials.set_process_id(pid + 1)).is_err());
    }
}
