//! Fixed invocation shared by native Git launchers.

use std::{
    collections::HashMap,
    fs::File,
    io,
    os::fd::{AsRawFd, OwnedFd},
    process::Stdio,
};

pub const ARGS: [&str; 3] = [
    "--no-replace-objects",
    "cat-file",
    "--batch-check=%(objecttype)",
];

pub fn environment(git_dir: String) -> HashMap<String, String> {
    [
        ("GIT_DIR", git_dir.clone()),
        ("GIT_COMMON_DIR", git_dir),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_CONFIG_COUNT", "1".into()),
        ("GIT_CONFIG_KEY_0", "core.fsmonitor".into()),
        ("GIT_CONFIG_VALUE_0", "false".into()),
        ("GIT_NO_LAZY_FETCH", "1".into()),
        ("GIT_ALLOW_PROTOCOL", String::new()),
        ("GIT_PROTOCOL_FROM_USER", "0".into()),
        ("GIT_TERMINAL_PROMPT", "0".into()),
        ("GIT_OPTIONAL_LOCKS", "0".into()),
        ("LC_ALL", "C".into()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}

pub fn stdin_pipe() -> io::Result<(Stdio, File)> {
    let (reader, writer) = io::pipe()?;
    // SAFETY: the newly opened pipe writer is exclusively owned here.
    if unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok((Stdio::from(reader), File::from(OwnedFd::from(writer))))
}

pub fn open_git_directory(workspace: &File) -> io::Result<File> {
    use std::os::fd::FromRawFd;

    // SAFETY: the workspace FD is borrowed and the constant path is NUL-terminated.
    let fd = unsafe {
        libc::openat(
            workspace.as_raw_fd(),
            c".git".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned an owned, close-on-exec descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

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
