pub const LINUX_PLATFORM_DEFAULT_READ_ROOTS: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr",
    "/etc",
    "/lib",
    "/lib64",
    "/nix/store",
    "/run/current-system/sw",
];

pub const MACOS_EXEC_READ_ROOTS: &[&str] =
    &["/bin", "/sbin", "/usr/bin", "/usr/sbin", "/usr/libexec"];

#[cfg(not(windows))]
pub fn exec_read_roots() -> &'static [&'static str] {
    match std::env::consts::OS {
        "linux" => LINUX_PLATFORM_DEFAULT_READ_ROOTS,
        "macos" => MACOS_EXEC_READ_ROOTS,
        _ => &[],
    }
}

pub fn sandbox_platform() -> &'static str {
    match std::env::consts::OS {
        "linux" => "linux/bwrap",
        "macos" => "macos/seatbelt",
        "windows" => "windows/token",
        _ => "unknown/unsupported",
    }
}

pub fn native_available() -> bool {
    match std::env::consts::OS {
        #[cfg(target_os = "linux")]
        "linux" => find_bwrap().is_some(),
        "macos" => std::path::Path::new("/usr/bin/sandbox-exec").is_file(),
        "windows" => true,
        _ => false,
    }
}

#[cfg(target_os = "linux")]
pub fn find_bwrap() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    ["/usr/bin/bwrap", "/usr/local/bin/bwrap"]
        .map(PathBuf::from)
        .into_iter()
        .chain(
            std::env::var_os("PATH")
                .iter()
                .flat_map(std::env::split_paths)
                .map(|path| path.join("bwrap")),
        )
        .find_map(|path| super::linux_preflight::trusted_executable(&path).ok())
}

pub fn denial_signatures() -> &'static [&'static str] {
    match std::env::consts::OS {
        "linux" => &["permission denied", "read-only file system"],
        "macos" => &["operation not permitted"],
        "windows" => &["access is denied"],
        _ => &[],
    }
}
