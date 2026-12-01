use std::{
    fs, io,
    io::Read,
    path::{Path, PathBuf},
};

use aleph_skills_provider_ipc::{RootLayout, RootSpec, WireError};
use cap_std::{
    ambient_authority,
    fs::{Dir, Metadata, MetadataExt, OpenOptions},
};

// Per operation, shared by all roots and all companion scans in that operation.
const MAX_DIRECTORY_ENTRIES: usize = 65_536;
const MAX_READ_BYTES: usize = 128 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 4096;
const MAX_PATH_DEPTH: usize = 128;

pub(crate) fn check_path_bound(path: &Path) -> Result<(), WireError> {
    if path.as_os_str().as_encoded_bytes().len() > MAX_PATH_BYTES
        || path.components().count() > MAX_PATH_DEPTH
    {
        return Err(WireError::Capacity);
    }
    Ok(())
}

pub(crate) struct Budget {
    entries: usize,
    bytes: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            entries: MAX_DIRECTORY_ENTRIES,
            bytes: MAX_READ_BYTES,
        }
    }
}

impl Budget {
    pub(crate) fn visit(&mut self) -> Result<(), WireError> {
        self.entries = self.entries.checked_sub(1).ok_or(WireError::Capacity)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    creation_time: u64,
}

impl FileIdentity {
    fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(windows)]
            creation_time: metadata.creation_time(),
        }
    }
}

pub(crate) struct ResolvedRoot {
    pub(crate) directory: Dir,
    pub(crate) canonical: PathBuf,
    pub(crate) identity: FileIdentity,
}

impl ResolvedRoot {
    pub(crate) fn open(spec: &RootSpec) -> Result<Option<Self>, WireError> {
        let requested = spec.path.as_path();
        check_path_bound(requested)?;
        let canonical = match fs::canonicalize(requested) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound && spec.optional => {
                // An absent optional root is empty. An existing dangling link is a broken root.
                return match fs::symlink_metadata(requested) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                    Ok(_) => Err(unreadable_root(error)),
                    Err(error) => Err(unreadable_root(error)),
                };
            }
            Err(error) => return Err(unreadable_root(error)),
        };
        check_path_bound(&canonical)?;
        let base = match spec.layout {
            RootLayout::Directory | RootLayout::MarkdownTools => canonical.as_path(),
            RootLayout::Manifest => canonical.parent().ok_or(WireError::InvalidPath)?,
        };
        // Only the explicit root may resolve outside its lexical location. All
        // traversal and file opens thereafter are confined by this directory handle.
        let directory =
            Dir::open_ambient_dir(base, ambient_authority()).map_err(unreadable_root)?;
        let identity =
            FileIdentity::from_metadata(&directory.dir_metadata().map_err(unreadable_root)?);
        let current = fs::canonicalize(requested).map_err(unreadable_root)?;
        if current != canonical {
            return Err(WireError::UnreadableRoot(
                "root changed while opening".into(),
            ));
        }
        let current_dir =
            Dir::open_ambient_dir(base, ambient_authority()).map_err(unreadable_root)?;
        if FileIdentity::from_metadata(&current_dir.dir_metadata().map_err(unreadable_root)?)
            != identity
        {
            return Err(WireError::UnreadableRoot(
                "root changed while opening".into(),
            ));
        }
        Ok(Some(Self {
            directory,
            canonical,
            identity,
        }))
    }
}

fn unreadable_root(error: io::Error) -> WireError {
    WireError::UnreadableRoot(error.to_string())
}

pub(crate) fn map_file_error(error: io::Error) -> WireError {
    match error.kind() {
        io::ErrorKind::NotFound => WireError::NotFound,
        io::ErrorKind::PermissionDenied => WireError::InvalidPath,
        _ => WireError::Io(error.to_string()),
    }
}

pub(crate) fn read_file(
    directory: &Dir,
    path: &Path,
    max_bytes: usize,
    budget: &mut Budget,
) -> Result<(Vec<u8>, FileIdentity), WireError> {
    check_path_bound(path)?;
    if directory.canonicalize(path).map_err(map_file_error)? != path {
        return Err(WireError::InvalidPath);
    }
    let entry = directory.symlink_metadata(path).map_err(map_file_error)?;
    if !entry.is_file() {
        return Err(WireError::InvalidPath);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        // A regular file replaced by a FIFO between metadata and open must not block stdio.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = directory
        .open_with(path, &options)
        .map_err(map_file_error)?;
    let opened = file.metadata().map_err(map_file_error)?;
    let identity = FileIdentity::from_metadata(&opened);
    if !opened.is_file() || identity != FileIdentity::from_metadata(&entry) {
        return Err(WireError::InvalidPath);
    }
    let limit = budget.bytes.min(max_bytes);
    let overflow = if limit < max_bytes {
        WireError::Capacity
    } else {
        WireError::DocumentTooLarge
    };
    if opened.len() > limit as u64 {
        return Err(overflow);
    }
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(map_file_error)?;
    if bytes.len() > limit {
        return Err(overflow);
    }
    budget.bytes -= bytes.len();
    Ok((bytes, identity))
}

pub(crate) fn hidden(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().starts_with(b".")
}
