//! Fixed Git launch and workspace pinning on Windows.

use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf, Prefix},
};

use aleph_sandbox_provider_ipc::git_workspace::WorkspaceIdentity;
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    },
    System::SystemInformation::GetSystemWindowsDirectoryW,
};

use super::launcher::{launch_git_object_type, ManagedLaunchSpec};
use crate::sandbox::{git, managed::ManagedChild, shell_lifecycle::ShellLifecycle, SandboxError};

pub(super) fn trusted_program() -> io::Result<PathBuf> {
    use std::os::windows::fs::MetadataExt;

    let mut buffer = [0u16; 260];
    // SAFETY: buffer is writable for the supplied u16 capacity.
    let size =
        unsafe { GetSystemWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if size == 0 || size >= buffer.len() {
        return Err(io::Error::other("could not identify Windows system drive"));
    }
    let system = String::from_utf16(&buffer[..size]).map_err(io::Error::other)?;
    let drive = Path::new(&system)
        .ancestors()
        .find(|path| path.parent().is_none() && path.has_root())
        .ok_or_else(|| io::Error::other("could not identify Windows system drive"))?;
    let program = drive.join(r"Program Files\Git\mingw64\bin\git.exe");
    for entry in program.ancestors() {
        let metadata = entry.symlink_metadata()?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (entry == program && !metadata.is_file())
            || (entry != program && !metadata.is_dir())
        {
            return Err(io::Error::other(
                "machine Git installation contains a reparse point or invalid path",
            ));
        }
    }
    Ok(program)
}

fn local_app_data_known_folder() -> io::Result<String> {
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY},
    };

    let mut path = std::ptr::null_mut();
    // SAFETY: the out-pointer is writable and the ID has static lifetime.
    let result = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_LocalAppData,
            KF_FLAG_DONT_VERIFY as u32,
            std::ptr::null_mut(),
            &mut path,
        )
    };
    let value = if result < 0 || path.is_null() {
        Err(io::Error::other(format!(
            "LocalAppData known folder lookup failed: {result:#010x}"
        )))
    } else {
        // SAFETY: a successful call returns a NUL-terminated UTF-16 string.
        unsafe {
            let mut length = 0;
            while *path.add(length) != 0 {
                length += 1;
            }
            String::from_utf16(std::slice::from_raw_parts(path, length)).map_err(io::Error::other)
        }
    };
    // SAFETY: the API returns CoTaskMem-owned memory; a null pointer is accepted.
    unsafe { CoTaskMemFree(path.cast()) };
    value.and_then(|path| {
        if path.is_empty() {
            Err(io::Error::other("LocalAppData known folder is empty"))
        } else {
            Ok(path)
        }
    })
}

fn lock_directories(path: &Path) -> io::Result<Vec<File>> {
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        || !matches!(components.next(), Some(Component::RootDir))
        || !components.all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::other(
            "fixed Git requires a local absolute directory without redirections",
        ));
    }
    let ancestors = path
        .ancestors()
        .filter(|ancestor| ancestor.has_root())
        .collect::<Vec<_>>();
    ancestors
        .into_iter()
        .rev()
        .map(|path| WorkspaceIdentity::open(path).map(|(_, file)| file))
        .collect()
}

pub(super) fn spawn(
    root: &Path,
    workspace: &File,
    lifecycle: &ShellLifecycle,
) -> Result<ManagedChild, SandboxError> {
    let failure = |error: io::Error| SandboxError::CapabilityDenied {
        reason: format!("fixed Git path refused: {error}"),
    };
    let program = trusted_program().map_err(failure)?;
    let executable_dir = program.parent().expect("fixed machine installation path");
    let mut pins = lock_directories(executable_dir).map_err(failure)?;
    // Deny writes and renames while this executable can be selected by CreateProcessW.
    let executable = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&program)
        .map_err(failure)?;
    use std::os::windows::fs::MetadataExt;
    if executable.metadata().map_err(failure)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(failure(io::Error::other(
            "machine Git executable is a reparse point",
        )));
    }
    pins.push(executable);
    pins.extend(lock_directories(root).map_err(failure)?);
    WorkspaceIdentity::from_file(workspace)
        .and_then(|identity| identity.verify(workspace, root))
        .map_err(failure)?;
    let git_dir = root.join(".git");
    pins.push(WorkspaceIdentity::open(&git_dir).map_err(failure)?.1);
    let utf8 = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| failure(io::Error::other("fixed Git path is not UTF-8")))
    };
    let mut env = git::environment(utf8(&git_dir)?);
    env.insert(
        "LOCALAPPDATA".into(),
        local_app_data_known_folder().map_err(failure)?,
    );
    let spec = ManagedLaunchSpec {
        program: utf8(&program)?,
        args: git::ARGS.map(str::to_owned).into(),
        env,
        // Keep the Git DLL search cwd inside the machine installation.
        cwd: executable_dir.to_owned(),
        app_container_capabilities: Vec::new(),
        workspace: Some(utf8(root)?),
        deny_read_globs: Vec::new(),
        max_memory_mb: None,
    };
    let process = lifecycle.spawn(|| launch_git_object_type(spec))?;
    lifecycle.observe_native(
        aleph_sandbox_provider_ipc::NativeExecutionEvidence::WindowsLauncherJobAssigned,
    );
    Ok(ManagedChild {
        process: Box::new(process),
        keepalive: Some(Box::new(pins)),
    })
}
