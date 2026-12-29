use super::*;
use crate::extension::manifest::{toml_types::AlephPluginToml, ALEPH_PLUGIN_TOML};
use cap_std::{ambient_authority, fs::Dir};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct Directory {
    pub path: PathBuf,
    device: u64,
    inode: u64,
    created: Option<std::time::SystemTime>,
}

impl Directory {
    pub(in crate::sandbox) fn read(path: &Path) -> Result<Self> {
        ensure!(
            fs::symlink_metadata(path)?.is_dir(),
            "expected real directory"
        );
        let path = path.canonicalize()?;
        let metadata = fs::metadata(&path)?;
        ensure!(metadata.is_dir(), "expected a directory");
        #[cfg(unix)]
        let (device, inode) = {
            use std::os::unix::fs::MetadataExt;
            (metadata.dev(), metadata.ino())
        };
        #[cfg(windows)]
        let (device, inode) = {
            use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
            use windows_sys::Win32::Storage::FileSystem::{
                GetFileInformationByHandle, FILE_FLAG_BACKUP_SEMANTICS,
            };
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(&path)?;
            // SAFETY: the directory handle stays open and the output is initialized on success.
            let mut info = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            (
                u64::from(info.dwVolumeSerialNumber),
                (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
            )
        };
        Ok(Self {
            path,
            device,
            inode,
            created: metadata.created().ok(),
        })
    }

    pub(super) fn overlaps(&self, other: &Self) -> bool {
        self.path.starts_with(&other.path)
            || other.path.starts_with(&self.path)
            || (self.device, self.inode) == (other.device, other.inode)
    }
}

pub(super) fn declaration(root: &Path) -> Result<Option<(String, PathBuf)>> {
    let path = root.join(ALEPH_PLUGIN_TOML);
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(
        fs::symlink_metadata(&path)?.is_file(),
        "invalid plugin manifest"
    );
    let content = fs::read_to_string(path)?;
    let plugin: AlephPluginToml = toml::from_str(&content)?;
    let Some(relative) = plugin.sandbox_adapter else {
        return Ok(None);
    };
    ensure!(
        relative.split('/').all(|part| !part.is_empty()
            && !part.ends_with(['.', ' '])
            && !part.contains([':', '\\'])
            && !part.chars().any(char::is_control)),
        "invalid sandbox_adapter path"
    );
    // Use the same normalized ID as plugin activation and preferences.
    let manifest = crate::extension::manifest::parse_aleph_plugin_toml_content(&content, root)?;
    Ok(Some((manifest.id, PathBuf::from(relative))))
}

pub(super) struct Snapshot {
    _root: TempDir,
    pub entry: PathBuf,
    pub manifest: Manifest,
    package_digest: String,
}

impl Snapshot {
    pub(super) fn read(state: &Path, source: &Source) -> Result<Self> {
        ensure!(
            !state.canonicalize()?.starts_with(&source.root.path),
            "package contains trusted state"
        );
        ensure!(
            Directory::read(&source.root.path)? == source.root,
            "package root changed"
        );
        let dir = Dir::open_ambient_dir(&source.root.path, ambient_authority())?;
        #[cfg(unix)]
        {
            use cap_std::fs::MetadataExt;
            let opened = dir.dir_metadata()?;
            ensure!(
                (opened.dev(), opened.ino()) == (source.root.device, source.root.inode),
                "package changed during open"
            );
        }
        let root = tempfile::Builder::new()
            .prefix("snapshot-")
            .tempdir_in(state)?;
        let mut digest = Sha256::new();
        digest.update(b"Aleph community sandbox package v1\0");
        crate::extension::native::copy_package(&dir, root.path(), &mut digest, true)?;
        if let Some(id) = &source.plugin {
            ensure!(
                declaration(root.path())? == Some((id.clone(), source.descriptor.clone())),
                "plugin declaration changed"
            );
        }
        let manifest: Manifest =
            serde_json::from_slice(&fs::read(root.path().join(&source.descriptor))?)?;
        let entry = root.path().join(&manifest.entry);
        ensure!(entry.is_file(), "missing executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                entry.metadata()?.permissions().mode() & 0o100 != 0,
                "entry is not executable"
            );
        }
        #[cfg(windows)]
        ensure!(
            entry
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
            "expected .exe entry"
        );
        executable::validate(&fs::read(&entry)?)?;
        ensure!(
            Directory::read(&source.root.path)? == source.root,
            "package root changed"
        );
        Ok(Self {
            _root: root,
            entry,
            manifest,
            package_digest: hex::encode(digest.finalize()),
        })
    }

    pub(super) fn digest(&self, source: &Source, workspace: &Directory) -> Result<String> {
        let input = serde_json::to_vec(&(source, workspace, &self.package_digest, &self.manifest))?;
        Ok(hex::encode(Sha256::digest(input)))
    }
}
