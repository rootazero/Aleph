//! Directory identity used by fixed Git runs on native hosts.

use std::{fs::File, io, path::Path};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
pub fn trusted_macos_git() -> std::io::Result<std::path::PathBuf> {
    use std::{io, os::unix::fs::MetadataExt, path::Path};

    // /usr/bin/git is an xcrun shim and cannot run under a no-fork profile.
    const CANDIDATES: [&str; 2] = [
        "/Library/Developer/CommandLineTools/usr/bin/git",
        "/Applications/Xcode.app/Contents/Developer/usr/bin/git",
    ];
    for candidate in CANDIDATES.map(Path::new) {
        if !candidate.ancestors().all(|entry| {
            entry.symlink_metadata().is_ok_and(|metadata| {
                metadata.uid() == 0
                    && metadata.mode() & 0o022 == 0
                    && if entry == candidate {
                        metadata.is_file() && metadata.mode() & 0o111 != 0
                    } else {
                        metadata.is_dir()
                    }
            })
        }) {
            continue;
        }
        return Ok(candidate.to_owned());
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "root-owned Apple Git installation unavailable",
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceIdentity {
    device: u64,
    inode: u64,
}

impl WorkspaceIdentity {
    /// Open a directory without following its final symlink or reparse point.
    pub fn open(path: &Path) -> io::Result<(Self, File)> {
        let file = open_directory(path)?;
        Ok((Self::from_file(&file)?, file))
    }

    pub fn from_file(file: &File) -> io::Result<Self> {
        let (device, inode) = directory_identity(file)?;
        Ok(Self { device, inode })
    }

    pub fn verify(self, file: &File, approved_path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        let current = directory_metadata_identity(approved_path.symlink_metadata()?)?;
        #[cfg(windows)]
        let current = Self::open(approved_path)?.0;
        if Self::from_file(file)? != self || current != self {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "fixed workspace no longer matches the approved directory",
            ));
        }
        Ok(())
    }
}

#[cfg(unix)]
fn open_directory(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
}

#[cfg(unix)]
fn directory_identity(file: &File) -> io::Result<(u64, u64)> {
    let identity = directory_metadata_identity(file.metadata()?)?;
    Ok((identity.device, identity.inode))
}

#[cfg(unix)]
fn directory_metadata_identity(metadata: std::fs::Metadata) -> io::Result<WorkspaceIdentity> {
    use std::os::unix::fs::MetadataExt;

    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "fixed workspace is not a directory",
        ));
    }
    Ok(WorkspaceIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

#[cfg(windows)]
fn open_directory(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    // Hold an open directory against replacement while it serves as a launch root.
    std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(windows)]
fn directory_identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is borrowed from `file`, and the API initializes `info`.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
        != FILE_ATTRIBUTE_DIRECTORY
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "workspace is not a directory or is a reparse point",
        ));
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_different_directory_at_the_approved_name() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("original");
        let replacement = tmp.path().join("replacement");
        std::fs::create_dir(&original).unwrap();
        std::fs::create_dir(&replacement).unwrap();
        let (identity, original_file) = WorkspaceIdentity::open(&original).unwrap();
        let (_, replacement_file) = WorkspaceIdentity::open(&replacement).unwrap();
        assert!(identity.verify(&original_file, &original).is_ok());
        assert!(identity.verify(&replacement_file, &original).is_err());
        assert!(identity.verify(&original_file, &replacement).is_err());
        #[cfg(unix)]
        {
            std::fs::rename(&original, tmp.path().join("old")).unwrap();
            std::fs::rename(&replacement, &original).unwrap();
            assert!(identity.verify(&original_file, &original).is_err());
        }
    }
}
