//! Safe publication of an explicitly requested automation log.

use std::path::{Path, PathBuf};

use tokio::io::AsyncWriteExt;

pub struct AutomationLog {
    path: PathBuf,
    file: tokio::fs::File,
}

impl AutomationLog {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) async fn write(&mut self, stdout: &str, stderr: &str) -> std::io::Result<()> {
        self.file.write_all(stdout.as_bytes()).await?;
        if !stderr.is_empty() {
            self.file.write_all(b"\n--- stderr ---\n").await?;
            self.file.write_all(stderr.as_bytes()).await?;
        }
        self.file.flush().await
    }
}

pub(super) async fn open(root: PathBuf, input: PathBuf) -> std::io::Result<AutomationLog> {
    let (path, file) = tokio::task::spawn_blocking(move || open_sync(&root, &input)).await??;
    Ok(AutomationLog {
        path,
        file: tokio::fs::File::from_std(file),
    })
}

#[cfg(unix)]
fn open_sync(root: &Path, input: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::ffi::{CStr, CString};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;

    fn reject() -> io::Error {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe automation log path",
        )
    }

    fn open_at(parent: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
        // SAFETY: The directory descriptor is live and the name is NUL terminated.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                flags,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new descriptor and File takes ownership.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    let relative = if input.is_absolute() {
        input.strip_prefix(root).map_err(|_| reject())?
    } else {
        input
    };
    let path = root.join(relative);
    if !root.is_absolute()
        || !root
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || relative.components().any(|part| part.as_os_str() == ".git")
        || crate::builtin_tools::file_ops::path_is_denied(
            &path,
            &crate::builtin_tools::file_ops::get_denied_paths(),
        )
    {
        return Err(reject());
    }
    let name = relative.file_name().ok_or_else(reject)?;
    let parent = relative.parent().ok_or_else(reject)?;
    let name = CString::new(name.as_bytes()).map_err(|_| reject())?;
    let mut directory = File::open("/")?;
    for part in root.components().chain(parent.components()) {
        if let Component::Normal(name) = part {
            directory = open_at(
                &directory,
                &CString::new(name.as_bytes()).map_err(|_| reject())?,
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
            )?;
        }
    }
    let file = open_at(
        &directory,
        &name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
    )?;
    Ok((path, file))
}

#[cfg(not(unix))]
fn open_sync(_: &Path, _: &Path) -> std::io::Result<(PathBuf, std::fs::File)> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "secure automation log paths are unavailable on this platform",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn log_creates_a_new_file_and_rejects_existing_link_and_escape_targets() {
        let temp = tempfile::tempdir().unwrap();
        let temp = temp.path().canonicalize().unwrap();
        let root = temp.join("workspace");
        std::fs::create_dir(&root).unwrap();
        let outside = temp.join("outside");
        std::fs::write(&outside, "outside").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked.log")).unwrap();
        std::os::unix::fs::symlink(&temp, root.join("linked-dir")).unwrap();
        std::fs::hard_link(&outside, root.join("hard.log")).unwrap();
        for input in [
            "linked.log",
            "linked-dir/outside",
            "hard.log",
            "../outside",
            ".git/config",
        ] {
            assert!(open(root.clone(), input.into()).await.is_err(), "{input}");
        }
        assert!(open(root.clone(), outside.clone()).await.is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside");
        std::fs::write(root.join("existing.log"), "old").unwrap();
        assert!(open(root.clone(), "existing.log".into()).await.is_err());
        let mut output = open(root.clone(), "run.log".into()).await.unwrap();
        output.write("clean", "complete").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(output.path()).unwrap(),
            "clean\n--- stderr ---\ncomplete"
        );
    }
}
