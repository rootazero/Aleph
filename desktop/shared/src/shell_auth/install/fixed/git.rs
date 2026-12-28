//! The signed release pins the upstream installer and its installed command separately.
use super::*;
use crate::shell_auth::identity::release::{git_directory, git_image};
use std::{os::windows::process::CommandExt, path::Path, process::Command};

pub(super) fn version() -> Option<&'static str> {
    let version = option_env!("ALEPH_GIT_VERSION");
    #[cfg(test)]
    let version = version.or(Some("2.47.1.windows.1"));
    let version = version?;
    let parts: Vec<_> = version.split('.').collect();
    (parts.len() == 5
        && parts[3] == "windows"
        && [0, 1, 2, 4]
            .iter()
            .all(|&i| !parts[i].is_empty() && parts[i].bytes().all(|c| c.is_ascii_digit())))
    .then_some(version)
}

fn pinned(digest: [u8; 32], expected: Option<&str>) -> bool {
    digest != [0; 32]
        && expected.is_some_and(|pin| {
            pin == digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        })
}

pub(super) fn destination(digest: [u8; 32]) -> Result<PathBuf, IdentityError> {
    if version().is_none()
        || !pinned(digest, option_env!("ALEPH_GIT_INSTALLER_SHA256"))
        || option_env!("ALEPH_GIT_EXE_SHA256").is_none()
    {
        return Err(INVALID);
    }
    git_directory()
}

fn command(path: &Path) -> Result<Command, IdentityError> {
    let mut command = Command::new(path);
    command
        .current_dir(path.parent().ok_or(INVALID)?)
        .creation_flags(0x08000000)
        .env_clear()
        .env("SystemRoot", r"C:\Windows")
        .env("PATH", r"C:\Windows\System32");
    Ok(command)
}

pub(super) fn install(
    payload: &Path,
    digest: [u8; 32],
    directory: &Path,
) -> Result<(), IdentityError> {
    let image = protected_binary(payload)?;
    if destination(digest)? != directory
        || hash_reader(&image)? != digest
        || !matches!(directory.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(INVALID);
    }
    let status = command(payload)?
        .args([
            "/ALLUSERS",
            "/SP-",
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/NoAutoUpgrade=1",
            "/o:PathOption=Cmd",
        ])
        .arg(format!("/DIR={}", directory.to_str().ok_or(INVALID)?))
        .status()
        .map_err(|_| INVALID)?;
    status.success().then_some(()).ok_or(INVALID)
}

fn exact_version(stdout: &[u8], expected: &str) -> bool {
    let line = format!("git version {expected}");
    stdout
        .strip_suffix(b"\r\n")
        .or_else(|| stdout.strip_suffix(b"\n"))
        == Some(line.as_bytes())
}

pub(super) fn inventory(
    plan: &InstallPlan,
    directory: &Path,
) -> Result<InstalledInventory, IdentityError> {
    let image = git_image()?;
    if !pinned(hash_reader(&image)?, option_env!("ALEPH_GIT_EXE_SHA256")) {
        return Err(INVALID);
    }
    let output = command(&directory.join(r"cmd\git.exe"))?
        .arg("--version")
        .output()
        .map_err(|_| INVALID)?;
    if !output.status.success() || !exact_version(&output.stdout, plan.package.version.as_str()) {
        return Err(INVALID);
    }
    Ok(super::inventory(plan, plan.package.digest))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn git_inventory_requires_pinned_image_and_exact_version_line() {
        assert!(pinned([1; 32], Some(&"01".repeat(32))));
        assert!(!pinned([2; 32], Some(&"01".repeat(32))));
        assert!(!pinned([1; 32], None));
        let version = "2.47.1.windows.1";
        assert!(exact_version(b"git version 2.47.1.windows.1\r\n", version));
        for wrong in [
            "git version 2.47.1.windows.2\n",
            "2.47.1.windows.1\n",
            "git version 2.47.1.windows.1\nextra\n",
        ] {
            assert!(!exact_version(wrong.as_bytes(), version));
        }
    }
}
