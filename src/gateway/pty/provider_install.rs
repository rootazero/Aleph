//! Resolve the private companion within the canonical server installation.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use aleph_protocol::terminal_provider::TERMINAL_PROVIDER_PROTOCOL;
use serde::Deserialize;
use sha2::{Digest, Sha256};

const METADATA_LIMIT: u64 = 4096;
const REVISION_LIMIT: usize = 128;
const EXECUTABLE: &str = if cfg!(windows) {
    "aleph-terminal-provider.exe"
} else {
    "aleph-terminal-provider"
};

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProviderInstallError {
    #[error("terminal provider installation at {path}: {source}")]
    Path { path: PathBuf, source: io::Error },
    #[error("invalid terminal provider revision")]
    InvalidRevision,
    #[error("invalid terminal provider manifest: {0}")]
    Manifest(#[from] serde_json::Error),
    #[error("terminal provider manifest revision, platform, protocol, or digest is invalid")]
    Metadata,
    #[error("terminal provider digest does not match its manifest")]
    Digest,
    #[error("{source}")]
    SelectedDefault {
        revision: String,
        #[source]
        source: Box<ProviderInstallError>,
    },
}

impl ProviderInstallError {
    pub(super) fn selected_default(&self) -> Option<&str> {
        match self {
            Self::SelectedDefault { revision, .. } => Some(revision),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    revision: String,
    platform: String,
    protocol: u16,
    sha256: String,
}

pub(crate) struct InstalledTerminalProvider {
    pub(crate) executable: PathBuf,
    pub(crate) revision: String,
    pub(crate) digest: [u8; 32],
    // Keep verified objects open through CreateProcess/exec. This also pins
    // the Windows files and directories against write/delete sharing.
    entries: Vec<VerifiedEntry>,
    trust: platform::Trust,
}

impl InstalledTerminalProvider {
    pub(crate) fn revalidate(&self) -> Result<(), ProviderInstallError> {
        for entry in &self.entries {
            entry.reopen_same(&self.trust)?;
        }
        Ok(())
    }

    /// Refresh Feishu content immediately before launch to detect an in-place
    /// update since resolution in addition to the shared identity checks.
    pub(crate) fn revalidate_feishu(&self) -> Result<(), ProviderInstallError> {
        self.revalidate()?;
        let [.., manifest, executable] = self.entries.as_slice() else {
            return Err(ProviderInstallError::Metadata);
        };
        let manifest = manifest.reopen_same(&self.trust)?;
        let executable = executable.reopen_same(&self.trust)?;
        let digest = manifest_digest(
            &manifest,
            &self.revision,
            aleph_feishu_provider_ipc::PROTOCOL_VERSION,
        )?;
        if digest != self.digest {
            return Err(ProviderInstallError::Digest);
        }
        verify_executable(&executable, digest)
    }
}

pub(crate) fn resolve_terminal_provider(
    server_exe: &Path,
    selected_revision: Option<&str>,
) -> Result<InstalledTerminalProvider, ProviderInstallError> {
    resolve_provider(
        server_exe,
        selected_revision,
        "terminal",
        EXECUTABLE,
        TERMINAL_PROVIDER_PROTOCOL,
    )
}

pub(crate) fn resolve_webhook_provider(
    server_exe: &Path,
    selected_revision: Option<&str>,
) -> Result<InstalledTerminalProvider, ProviderInstallError> {
    let executable = if cfg!(windows) {
        "aleph-webhook-provider.exe"
    } else {
        "aleph-webhook-provider"
    };
    resolve_provider(
        server_exe,
        selected_revision,
        "webhook",
        executable,
        aleph_webhook_provider_ipc::PROTOCOL_VERSION,
    )
}

pub(crate) fn resolve_feishu_provider(
    server_exe: &Path,
    selected_revision: Option<&str>,
) -> Result<InstalledTerminalProvider, ProviderInstallError> {
    let executable = if cfg!(windows) {
        "aleph-feishu-provider.exe"
    } else {
        "aleph-feishu-provider"
    };
    resolve_provider(
        server_exe,
        selected_revision,
        "feishu",
        executable,
        aleph_feishu_provider_ipc::PROTOCOL_VERSION,
    )
}
pub(crate) fn resolve_graph_provider(
    server_exe: &Path,
    selected_revision: Option<&str>,
) -> Result<InstalledTerminalProvider, ProviderInstallError> {
    let executable = if cfg!(windows) {
        "aleph-graph-provider.exe"
    } else {
        "aleph-graph-provider"
    };
    resolve_provider(
        server_exe,
        selected_revision,
        "graph",
        executable,
        aleph_graph_provider_ipc::PROTOCOL_VERSION,
    )
}

fn resolve_provider(
    server_exe: &Path,
    selected_revision: Option<&str>,
    provider: &str,
    executable: &str,
    protocol: u16,
) -> Result<InstalledTerminalProvider, ProviderInstallError> {
    // Invoking the server through a symlink is supported. Everything resolved
    // from the real server, including its ancestors, is then checked directly.
    let server = fs::canonicalize(server_exe).map_err(|error| path_error(server_exe, error))?;
    let anchor = server.parent().ok_or(ProviderInstallError::Metadata)?;
    let server_file = platform::open(&server, false).map_err(|error| path_error(&server, error))?;
    let trust =
        platform::Trust::for_server(&server_file).map_err(|error| path_error(&server, error))?;
    let mut entries = anchor
        .ancestors()
        .filter(|path| path.has_root())
        .map(|path| VerifiedEntry::open(path, true, path != anchor, &trust))
        .collect::<Result<Vec<_>, _>>()?;
    entries.reverse();
    entries.push(VerifiedEntry::open(&server, false, false, &trust)?);
    let resources = if cfg!(target_os = "macos") && anchor.ends_with("Contents/MacOS") {
        anchor
            .parent()
            .filter(|contents| {
                contents.parent().is_some_and(|bundle| {
                    bundle
                        .extension()
                        .is_some_and(|extension| extension == "app")
                })
            })
            .map(|contents| contents.join("Resources"))
    } else {
        None
    };
    let providers = if let Some(resources) =
        resources.filter(|path| path.join("aleph-providers").symlink_metadata().is_ok())
    {
        entries.push(VerifiedEntry::open(&resources, true, false, &trust)?);
        resources.join("aleph-providers")
    } else {
        anchor.join("aleph-providers")
    };
    let installation = providers.join(provider);
    for path in [&providers, &installation] {
        entries.push(VerifiedEntry::open(path, true, false, &trust)?);
    }
    let revision = match selected_revision {
        Some(revision) => revision.to_owned(),
        None => {
            let entry =
                VerifiedEntry::open(&installation.join("default-revision"), false, false, &trust)?;
            let contents = entry.read_metadata()?;
            // The selector is atomically replaceable. Pin its containing
            // directory and the selected revision, not the selector itself.
            std::str::from_utf8(&contents)
                .map_err(|_| ProviderInstallError::InvalidRevision)?
                .trim_end_matches(['\r', '\n'])
                .to_owned()
        }
    };
    if !valid_revision(&revision) {
        return Err(ProviderInstallError::InvalidRevision);
    }

    let installed = verify_revision(
        &installation,
        &revision,
        entries,
        trust,
        executable,
        protocol,
    );
    if selected_revision.is_none() {
        return installed.map_err(|source| ProviderInstallError::SelectedDefault {
            revision,
            source: Box::new(source),
        });
    }
    installed
}

fn verify_revision(
    installation: &Path,
    revision: &str,
    mut entries: Vec<VerifiedEntry>,
    trust: platform::Trust,
    executable: &str,
    protocol: u16,
) -> Result<InstalledTerminalProvider, ProviderInstallError> {
    let directory = installation.join(revision);
    entries.push(VerifiedEntry::open(&directory, true, false, &trust)?);
    let manifest = VerifiedEntry::open(&directory.join("manifest.json"), false, false, &trust)?;
    let digest = manifest_digest(&manifest, revision, protocol)?;
    entries.push(manifest);
    let executable = directory.join(executable);
    let entry = VerifiedEntry::open(&executable, false, false, &trust)?;
    verify_executable(&entry, digest)?;
    entries.push(entry);
    let installed = InstalledTerminalProvider {
        executable,
        revision: revision.to_owned(),
        digest,
        entries,
        trust,
    };
    installed.revalidate()?;
    Ok(installed)
}

fn manifest_digest(
    entry: &VerifiedEntry,
    revision: &str,
    protocol: u16,
) -> Result<[u8; 32], ProviderInstallError> {
    let metadata: Manifest = serde_json::from_slice(&entry.read_metadata()?)?;
    if metadata.revision != revision
        || metadata.platform != platform_id()
        || metadata.protocol != protocol
    {
        return Err(ProviderInstallError::Metadata);
    }
    let mut digest = [0; 32];
    hex::decode_to_slice(&metadata.sha256, &mut digest)
        .map_err(|_| ProviderInstallError::Metadata)?;
    Ok(digest)
}

fn verify_executable(entry: &VerifiedEntry, digest: [u8; 32]) -> Result<(), ProviderInstallError> {
    platform::validate_executable(&entry.file).map_err(|error| path_error(&entry.path, error))?;
    let mut hasher = Sha256::new();
    let mut bytes = BufReader::new(&entry.file);
    loop {
        let chunk = bytes
            .fill_buf()
            .map_err(|error| path_error(&entry.path, error))?;
        if chunk.is_empty() {
            break;
        }
        hasher.update(chunk);
        let length = chunk.len();
        bytes.consume(length);
    }
    if hasher.finalize().as_slice() != digest {
        return Err(ProviderInstallError::Digest);
    }
    Ok(())
}

pub(super) fn platform_id() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn valid_revision(revision: &str) -> bool {
    !revision.is_empty()
        && revision.len() <= REVISION_LIMIT
        && !revision.ends_with('.')
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && !is_reserved_name(revision)
}

fn is_reserved_name(revision: &str) -> bool {
    let name = revision
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            name.as_bytes(),
            [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
        )
}

fn path_error(path: &Path, source: io::Error) -> ProviderInstallError {
    ProviderInstallError::Path {
        path: path.to_owned(),
        source,
    }
}

fn untrusted(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

struct VerifiedEntry {
    path: PathBuf,
    directory: bool,
    ancestor: bool,
    identity: platform::Identity,
    file: File,
}

impl VerifiedEntry {
    fn open(
        path: &Path,
        directory: bool,
        ancestor: bool,
        trust: &platform::Trust,
    ) -> Result<Self, ProviderInstallError> {
        let read = || {
            let file = platform::open(path, directory)?;
            let metadata = file.metadata()?;
            if !(if directory {
                metadata.is_dir()
            } else {
                metadata.is_file()
            }) {
                return Err(untrusted("unexpected installation entry kind"));
            }
            platform::validate(&file, &metadata, ancestor, trust)?;
            let identity = platform::identity(&file, &metadata)?;
            Ok(Self {
                path: path.to_owned(),
                directory,
                ancestor,
                identity,
                file,
            })
        };
        read().map_err(|error| path_error(path, error))
    }

    fn reopen_same(&self, trust: &platform::Trust) -> Result<Self, ProviderInstallError> {
        let current = Self::open(&self.path, self.directory, self.ancestor, trust)?;
        if current.identity != self.identity {
            return Err(path_error(
                &self.path,
                untrusted("installation entry changed"),
            ));
        }
        Ok(current)
    }

    fn read_metadata(&self) -> Result<Vec<u8>, ProviderInstallError> {
        let mut contents = Vec::new();
        (&self.file)
            .take(METADATA_LIMIT + 1)
            .read_to_end(&mut contents)
            .map_err(|error| path_error(&self.path, error))?;
        if contents.len() as u64 > METADATA_LIMIT {
            return Err(path_error(
                &self.path,
                untrusted("installation metadata exceeds its size limit"),
            ));
        }
        Ok(contents)
    }
}

#[cfg(unix)]
mod platform {
    use std::fs::{File, Metadata, OpenOptions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;

    use super::untrusted;

    pub(super) struct Trust(u32);

    impl Trust {
        pub(super) fn for_server(file: &File) -> io::Result<Self> {
            let uid = file.metadata()?.uid();
            if uid != 0 && uid != unsafe { libc::geteuid() } {
                return Err(untrusted("server is not owned by the operator or root"));
            }
            Ok(Self(uid))
        }
    }

    pub(super) fn open(path: &Path, directory: bool) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(
                libc::O_NOFOLLOW | libc::O_NONBLOCK | if directory { libc::O_DIRECTORY } else { 0 },
            )
            .open(path)
    }

    pub(super) fn validate(
        file: &File,
        metadata: &Metadata,
        ancestor: bool,
        trust: &Trust,
    ) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        check_acl(file)?;
        #[cfg(not(target_os = "macos"))]
        let _ = file;
        let sticky_ancestor = ancestor && metadata.mode() & libc::S_ISVTX as u32 != 0;
        if (metadata.uid() != 0 && metadata.uid() != trust.0)
            || (metadata.mode() & 0o022 != 0 && !sticky_ancestor)
            || metadata.mode() & 0o6000 != 0 && metadata.is_file()
        {
            return Err(untrusted(
                "installation entry is writable or owned outside the operator trust boundary",
            ));
        }
        Ok(())
    }

    pub(super) type Identity = (u64, u64, Option<(u64, i64, i64, i64, i64)>);

    pub(super) fn identity(_: &File, metadata: &Metadata) -> io::Result<Identity> {
        Ok((
            metadata.dev(),
            metadata.ino(),
            metadata.is_file().then(|| {
                (
                    metadata.len(),
                    metadata.mtime(),
                    metadata.mtime_nsec(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                )
            }),
        ))
    }

    pub(super) fn validate_executable(file: &File) -> io::Result<()> {
        if file.metadata()?.mode() & 0o111 == 0 {
            return Err(untrusted("companion is not executable"));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn check_acl(file: &File) -> io::Result<()> {
        use std::ffi::c_void;
        use std::os::fd::AsRawFd;
        use std::ptr;

        type Acl = *mut c_void;
        unsafe extern "C" {
            fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_uint) -> Acl;
            fn acl_get_entry(acl: Acl, index: libc::c_int, entry: *mut Acl) -> libc::c_int;
            fn acl_get_tag_type(entry: Acl, tag: *mut libc::c_uint) -> libc::c_int;
            fn acl_free(acl: Acl) -> libc::c_int;
        }
        const ACL_TYPE_EXTENDED: libc::c_uint = 0x100;
        const ACL_FIRST_ENTRY: libc::c_int = 0;
        const ACL_NEXT_ENTRY: libc::c_int = -1;
        const ACL_EXTENDED_DENY: libc::c_uint = 2;

        // Darwin extended ACL grants can override mode bits. Deny-only ACLs
        // preserve the POSIX decision. Reject ACL grants we cannot establish.
        let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
        if acl.is_null() {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::ENOENT) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let result = (|| {
            let mut index = ACL_FIRST_ENTRY;
            loop {
                let mut entry = ptr::null_mut();
                if unsafe { acl_get_entry(acl, index, &mut entry) } != 0 {
                    let error = io::Error::last_os_error();
                    return if error.raw_os_error() == Some(libc::EINVAL) {
                        Ok(())
                    } else {
                        Err(error)
                    };
                }
                let mut tag = 0;
                if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                if tag != ACL_EXTENDED_DENY {
                    return Err(untrusted(
                        "installation ACL grants rights outside the verified POSIX mode",
                    ));
                }
                index = ACL_NEXT_ENTRY;
            }
        })();
        unsafe { acl_free(acl) };
        result
    }
}

#[cfg(windows)]
#[path = "provider_install_windows.rs"]
mod platform;

#[cfg(test)]
pub(crate) mod tests;
