use super::*;
use sha2::{Digest, Sha256};

pub(crate) fn install_companion() -> (tempfile::TempDir, std::path::PathBuf) {
    let companion = std::env::var_os("ALEPH_TASK4A_COMPANION")
        .map(std::path::PathBuf::from)
        .expect("ALEPH_TASK4A_COMPANION must point to a built companion");
    let root = tempfile::tempdir().unwrap();
    let (server, _) = stage(root.path(), env!("CARGO_PKG_VERSION"), &companion);
    (root, server)
}

pub(crate) fn stage(root: &Path, revision: &str, executable: &Path) -> (PathBuf, PathBuf) {
    let server = root.join(format!("aleph-server{}", std::env::consts::EXE_SUFFIX));
    fs::write(&server, b"server fixture").unwrap();
    let directory = stage_revision(root, revision, executable);
    select_default(root, revision);
    (server, directory)
}

pub(crate) fn select_default(root: &Path, revision: &str) {
    let terminal = root.join("aleph-providers/terminal");
    let staging = terminal.join("default-revision.staged");
    fs::write(&staging, format!("{revision}\n")).unwrap();
    fs::rename(staging, terminal.join("default-revision")).unwrap();
}

pub(crate) fn stage_revision(root: &Path, revision: &str, executable: &Path) -> PathBuf {
    stage_artifact(
        root,
        "terminal",
        revision,
        executable,
        EXECUTABLE,
        TERMINAL_PROVIDER_PROTOCOL,
    )
}

fn stage_artifact(
    root: &Path,
    provider: &str,
    revision: &str,
    executable: &Path,
    name: &str,
    protocol: u16,
) -> PathBuf {
    let directory = root.join("aleph-providers").join(provider).join(revision);
    fs::create_dir_all(&directory).unwrap();
    let candidate = directory.join(name);
    fs::copy(executable, &candidate).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let digest = Sha256::digest(fs::read(&candidate).unwrap());
    write_manifest(
        &directory,
        revision,
        &platform_id(),
        protocol,
        &hex::encode(digest),
    );
    directory
}

#[test]
fn skills_provider_install_binds_the_skills_path_protocol_and_digest() {
    let (root, server, _) = install_metadata();
    let source = root.path().join("source");
    let name = format!(
        "{}{}",
        aleph_skills_provider_ipc::PROVIDER_ID,
        std::env::consts::EXE_SUFFIX,
    );
    let revision = "27.1.1";
    let protocol = aleph_skills_provider_ipc::PROTOCOL_VERSION;
    let directory = stage_artifact(root.path(), "skills", revision, &source, &name, protocol);
    fs::write(
        directory.parent().unwrap().join("default-revision"),
        revision,
    )
    .unwrap();
    {
        let selected = resolve_skills_provider(&server, None).unwrap();
        assert_eq!(selected.revision, revision);
        assert_eq!(
            selected.executable,
            directory.join(&name).canonicalize().unwrap()
        );
        selected.revalidate().unwrap();
    }

    fs::write(directory.join(&name), b"replaced").unwrap();
    assert!(matches!(
        resolve_skills_provider(&server, Some(revision)),
        Err(ProviderInstallError::Digest)
    ));
    stage_artifact(
        root.path(),
        "skills",
        revision,
        &source,
        &name,
        protocol + 1,
    );
    assert!(matches!(
        resolve_skills_provider(&server, Some(revision)),
        Err(ProviderInstallError::Metadata)
    ));
}

fn write_manifest(directory: &Path, revision: &str, platform: &str, protocol: u16, digest: &str) {
    fs::write(
        directory.join("manifest.json"),
        serde_json::to_vec(&serde_json::json!({
            "revision": revision, "platform": platform, "protocol": protocol, "sha256": digest,
        }))
        .unwrap(),
    )
    .unwrap();
}

pub(crate) fn install_metadata() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let bytes = root.path().join("source");
    fs::write(&bytes, b"candidate fixture").unwrap();
    let (server, directory) = stage(root.path(), "26.9.1", &bytes);
    (root, server, directory)
}

#[test]
fn sandbox_provider_install_resolves_default_and_explicit_revision() {
    let root = tempfile::tempdir().unwrap();
    let server = root
        .path()
        .join(format!("aleph-server{}", std::env::consts::EXE_SUFFIX));
    fs::write(&server, b"server fixture").unwrap();
    let sandbox = root.path().join("aleph-providers/sandbox");
    let executable = format!("aleph-sandbox-provider{}", std::env::consts::EXE_SUFFIX);
    for revision in ["26.9.1", "26.9.2"] {
        let directory = sandbox.join(revision);
        fs::create_dir_all(&directory).unwrap();
        let candidate = directory.join(&executable);
        fs::write(&candidate, revision.as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).unwrap();
        }
        write_manifest(
            &directory,
            revision,
            &platform_id(),
            aleph_sandbox_provider_ipc::PROTOCOL_VERSION,
            &hex::encode(Sha256::digest(revision.as_bytes())),
        );
    }
    fs::write(sandbox.join("default-revision"), b"26.9.1\n").unwrap();
    for (selector, expected) in [
        (None, "26.9.1"),
        (Some("bundled"), "26.9.1"),
        (Some("26.9.2"), "26.9.2"),
    ] {
        let installed = resolve_sandbox_provider(&server, selector).unwrap();
        assert_eq!(installed.revision, expected);
        assert_eq!(
            installed.executable,
            sandbox
                .join(expected)
                .join(&executable)
                .canonicalize()
                .unwrap()
        );
    }
    fs::remove_file(sandbox.join("default-revision")).unwrap();
    assert_eq!(
        resolve_sandbox_provider(&server, Some("26.9.2"))
            .unwrap()
            .revision,
        "26.9.2"
    );
}

#[test]
fn terminal_provider_install_resolves_default_and_explicit_revision() {
    let (_root, server, directory) = install_metadata();
    let selected = resolve_terminal_provider(&server, None).unwrap();
    assert_eq!(selected.revision, "26.9.1");
    assert_eq!(
        selected.executable,
        directory.join(EXECUTABLE).canonicalize().unwrap()
    );
    assert_eq!(
        selected.digest.as_slice(),
        Sha256::digest(b"candidate fixture").as_slice()
    );
    fs::write(
        directory.parent().unwrap().join("default-revision"),
        b"missing",
    )
    .unwrap();
    let Err(error) = resolve_terminal_provider(&server, None) else {
        panic!("missing selected revision resolved");
    };
    assert_eq!(error.selected_default(), Some("missing"));
    fs::write(
        directory.parent().unwrap().join("default-revision"),
        b"../26.9.1",
    )
    .unwrap();
    assert!(matches!(
        resolve_terminal_provider(&server, None),
        Err(ProviderInstallError::InvalidRevision)
    ));
    assert!(resolve_terminal_provider(&server, Some("26.9.1")).is_ok());
    selected.revalidate().unwrap();
}

#[test]
fn terminal_provider_install_rejects_invalid_revision_and_metadata() {
    let (_root, server, directory) = install_metadata();
    for revision in [
        "",
        ".",
        "..",
        "../26.9.1",
        "under_score",
        "foo\\bar",
        "C:drive",
        "COM1.exe",
    ] {
        assert!(
            matches!(
                resolve_terminal_provider(&server, Some(revision)),
                Err(ProviderInstallError::InvalidRevision)
            ),
            "{revision:?}"
        );
    }
    let platform = platform_id();
    let digest = hex::encode(Sha256::digest(b"candidate fixture"));
    write_manifest(
        &directory,
        "unexpected",
        &platform,
        TERMINAL_PROVIDER_PROTOCOL,
        &digest,
    );
    assert!(matches!(
        resolve_terminal_provider(&server, None),
        Err(ProviderInstallError::SelectedDefault { revision, source })
            if revision == "26.9.1" && matches!(*source, ProviderInstallError::Metadata)
    ));
    write_manifest(
        &directory,
        "26.9.1",
        "another-platform",
        TERMINAL_PROVIDER_PROTOCOL,
        &digest,
    );
    assert!(matches!(
        resolve_terminal_provider(&server, None),
        Err(ProviderInstallError::SelectedDefault { revision, source })
            if revision == "26.9.1" && matches!(*source, ProviderInstallError::Metadata)
    ));
    write_manifest(
        &directory,
        "26.9.1",
        &platform,
        TERMINAL_PROVIDER_PROTOCOL + 1,
        &digest,
    );
    assert!(matches!(
        resolve_terminal_provider(&server, None),
        Err(ProviderInstallError::SelectedDefault { revision, source })
            if revision == "26.9.1" && matches!(*source, ProviderInstallError::Metadata)
    ));
    write_manifest(
        &directory,
        "26.9.1",
        &platform,
        TERMINAL_PROVIDER_PROTOCOL,
        &"00".repeat(32),
    );
    assert!(matches!(
        resolve_terminal_provider(&server, None),
        Err(ProviderInstallError::SelectedDefault { revision, source })
            if revision == "26.9.1" && matches!(*source, ProviderInstallError::Digest)
    ));
    fs::write(directory.join("manifest.json"), b"invalid json").unwrap();
    assert!(matches!(
        resolve_terminal_provider(&server, None),
        Err(ProviderInstallError::SelectedDefault { revision, source })
            if revision == "26.9.1" && matches!(*source, ProviderInstallError::Manifest(_))
    ));
}

#[cfg(unix)]
#[test]
fn terminal_provider_install_rejects_substitution_and_untrusted_unix_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let (_root, server, directory) = install_metadata();
    let installed = resolve_terminal_provider(&server, None).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(matches!(
        installed.revalidate(),
        Err(ProviderInstallError::Path { .. })
    ));
    assert!(resolve_terminal_provider(&server, None).is_err());
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
    let candidate = directory.join(EXECUTABLE);
    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o775)).unwrap();
    assert!(resolve_terminal_provider(&server, None).is_err());
    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).unwrap();
    let moved = directory.with_file_name("moved");
    fs::rename(&directory, &moved).unwrap();
    symlink(&moved, &directory).unwrap();
    assert!(resolve_terminal_provider(&server, None).is_err());
    assert!(installed.revalidate().is_err());
}

#[cfg(windows)]
#[test]
fn terminal_provider_install_rejects_untrusted_windows_permissions() {
    use std::process::Command;

    let (_root, server, directory) = install_metadata();
    let installed = resolve_terminal_provider(&server, None).unwrap();
    let candidate = directory.join(EXECUTABLE);
    assert!(fs::rename(&candidate, directory.join("new.exe")).is_err());
    assert!(fs::OpenOptions::new().write(true).open(&candidate).is_err());
    drop(installed);
    let status = Command::new("icacls.exe")
        .arg(&candidate)
        .args(["/grant", "*S-1-1-0:(M)"])
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(resolve_terminal_provider(&server, None).is_err());
}

#[cfg(windows)]
#[test]
fn terminal_provider_install_rejects_windows_junction_to_trusted_revision() {
    use std::process::Command;

    let (_root, server, directory) = install_metadata();
    assert!(resolve_terminal_provider(&server, None).is_ok());
    let moved = directory.with_file_name("moved");
    fs::rename(&directory, &moved).unwrap();
    let status = Command::new("cmd.exe")
        .current_dir(directory.parent().unwrap())
        .args(["/d", "/c", "mklink", "/j"])
        .arg(directory.file_name().unwrap())
        .arg(moved.file_name().unwrap())
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    assert!(resolve_terminal_provider(&server, None).is_err());
}

#[test]
fn terminal_provider_install_interrupted_staging_keeps_the_selected_revision() {
    let (root, server, directory) = install_metadata();
    let staged = stage_revision(root.path(), "26.9.1-candidate", &directory.join(EXECUTABLE));
    fs::write(staged.join("manifest.json"), "unfinished manifest").unwrap();
    assert!(resolve_terminal_provider(&server, Some("26.9.1-candidate")).is_err());
    let selected = resolve_terminal_provider(&server, None).unwrap();
    assert_eq!(selected.revision, "26.9.1");
    assert_eq!(
        selected.executable,
        directory.join(EXECUTABLE).canonicalize().unwrap()
    );
}
