//! One directory identity for fixed-input admission, mount and revocation.

use same_file::Handle;
use std::fs::{File, OpenOptions};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Keep the launch directory open to prevent its inode from being reused.
pub struct ShellWorkspace {
    path: PathBuf,
    directory: Handle,
}

impl ShellWorkspace {
    pub(crate) fn pin(path: &Path) -> io::Result<Self> {
        let directory = Self::open(path)?;
        let path = path.canonicalize()?;
        if directory != Self::open(&path)? {
            return Err(io::Error::other("directory changed during admission"));
        }
        Ok(Self { path, directory })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn directory(&self) -> &File {
        self.directory.as_file()
    }

    pub(crate) fn is_current(&self, live_path: &Path) -> io::Result<bool> {
        Ok(live_path.canonicalize()? == self.path && self.directory == Self::open(live_path)?)
    }

    pub(crate) fn open(path: &Path) -> io::Result<Handle> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        #[cfg(windows)]
        {
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            };
            options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        #[cfg(windows)]
        if metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(io::Error::other("directory reparse point"));
        }
        if !metadata.is_dir() {
            return Err(io::Error::other("expected a directory"));
        }
        Handle::from_file(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_authority_rejects_recreated_directory_and_final_symlink() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("live");
        let moved = root.path().join("previous");
        std::fs::create_dir(&path).unwrap();
        let original = ShellWorkspace::pin(&path).unwrap();
        assert!(original.is_current(&path).unwrap());
        std::fs::rename(&path, &moved).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(!original.is_current(&path).unwrap());
        #[cfg(unix)]
        {
            let link = root.path().join("redirect");
            std::os::unix::fs::symlink(&moved, &link).unwrap();
            assert!(ShellWorkspace::pin(&link).is_err());
        }
    }
}
