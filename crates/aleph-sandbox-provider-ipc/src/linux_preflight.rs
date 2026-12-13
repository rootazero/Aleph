//! Linux fixed execution prerequisites, also readable before provider startup.
use std::path::PathBuf;

/// Standard cgroup v2 unified hierarchy mount point. Mandatory on cgroup
/// v2 systems; absent on cgroup-v1-only systems.
pub const UNIFIED_HIERARCHY: &str = "/sys/fs/cgroup";

/// Parse the first cgroup-v2 line from `/proc/self/cgroup` content.
///
/// cgroup v2 lines look like: `0::/user.slice/.../my.scope\n`
/// cgroup v1 lines look like: `3:freezer:/foo\n` (non-zero hierarchy id,
/// controller name in the middle column)
///
/// Returns `Some(PathBuf)` only for the `0::<path>` v2 form. On a v2-only
/// system, the first (and usually only) line is the v2 line.
pub fn parse_proc_self_cgroup_path(contents: &str) -> Option<PathBuf> {
    for line in contents.lines() {
        let mut parts = line.splitn(3, ':');
        let id = parts.next()?;
        let ctrl = parts.next()?;
        let path = parts.next()?;
        if id == "0" && ctrl.is_empty() {
            let path = PathBuf::from(path);
            // Defense-in-depth: the unified-hierarchy path is later joined
            // under `/sys/fs/cgroup`, and `Path::join` does NOT normalize
            // `..`. A `ParentDir` component would let the join escape the
            // hierarchy root, so reject it (soft-degrade: SP-5 skipped).
            if path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return None;
            }
            return Some(path);
        }
    }
    None
}

#[cfg(target_os = "linux")]
use std::{fs, io, os::unix::fs::MetadataExt};

#[cfg(target_os = "linux")]
pub fn delegated_parent() -> std::io::Result<PathBuf> {
    use std::{fs, io, path::Path};

    let membership = fs::read_to_string("/proc/self/cgroup")?;
    let relative = parse_proc_self_cgroup_path(&membership)
        .ok_or_else(|| io::Error::other("no unified cgroup membership"))?;
    let unit = relative
        .parent()
        .filter(|parent| *parent != Path::new("/"))
        .filter(|_| {
            relative
                .file_name()
                .is_some_and(|name| name == "supervisor")
        })
        .and_then(|parent| parent.strip_prefix("/").ok())
        .ok_or_else(|| io::Error::other("strict shell requires a delegated supervisor subgroup"))?;
    let parent = Path::new(UNIFIED_HIERARCHY).join(unit);
    if !fs::read_to_string(parent.join("cgroup.procs"))?
        .trim()
        .is_empty()
    {
        return Err(io::Error::other("delegated cgroup root is not empty"));
    }
    Ok(parent)
}

#[cfg(target_os = "linux")]
pub fn can_delegate() -> bool {
    delegated_parent().is_ok_and(|parent| {
        let controllers = std::fs::read_to_string(parent.join("cgroup.controllers"));
        std::fs::OpenOptions::new()
            .write(true)
            .open(parent.join("cgroup.subtree_control"))
            .is_ok()
            && controllers.is_ok_and(|available| {
                ["cpu", "memory", "pids"]
                    .into_iter()
                    .all(|required| available.split_whitespace().any(|name| name == required))
            })
    })
}

pub const BWRAP: &str = "/usr/bin/bwrap";

/// Query the running kernel without installing a ruleset or modifying the caller.
#[cfg(target_os = "linux")]
pub fn landlock_available() -> bool {
    const VERSION: libc::c_uint = 1;
    // SAFETY: VERSION takes a null attribute pointer and size zero. The return
    // value is the ABI version, never a descriptor, for this flag.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0usize,
            VERSION,
        )
    };
    abi >= 1
}
pub const JSONL_PROGRAM: &str = "/usr/bin/jq";
pub const JSONL_RECORDS_PATH: &str = "/records";
pub const JSONL_ARGS: [&str; 5] = [
    "-M",
    "-c",
    "--unbuffered",
    r#"{kind:type, count:(if type == "array" or type == "object" then length else null end)}"#,
    JSONL_RECORDS_PATH,
];

#[cfg(target_os = "linux")]
pub fn check_immutable_system_executable(path: &str) -> io::Result<()> {
    let canonical = trusted_executable(std::path::Path::new(path))?;
    if !canonical.starts_with("/usr") {
        return Err(io::Error::other(
            "executable resolves outside the trusted runtime",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn trusted_executable(path: &std::path::Path) -> io::Result<PathBuf> {
    let canonical = fs::canonicalize(path)?;
    for entry in canonical.ancestors() {
        let meta = fs::metadata(entry)?;
        if meta.uid() != 0
            || meta.mode() & 0o022 != 0
            || (entry == canonical && (!meta.is_file() || meta.mode() & 0o111 == 0))
        {
            return Err(io::Error::other(
                "runtime executable or ancestor is not trusted",
            ));
        }
    }
    Ok(canonical)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn foreground_helper_trust_preserves_distribution_layouts() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;

    for executable in ["/bin/sh", "/usr/bin/env"] {
        let path = Path::new(executable);
        if path.exists() {
            assert_eq!(
                trusted_executable(path).unwrap(),
                path.canonicalize().unwrap()
            );
        }
    }
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("fixture");
    fs::write(&executable, []).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(trusted_executable(&executable).is_err());
}
