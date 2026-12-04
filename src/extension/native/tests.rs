use super::{
    check_active_update, NativeApproval, NativeDeclaration, NativeHostConfig, PreparedNativeHost,
    PreparedNativePackage,
};
use crate::extension::plugin_state::PluginsConfig;
use crate::extension::visibility::{PluginInstanceKey, ScopeKey};
use sha2::{Digest, Sha256};

fn pi_package(source: &std::path::Path) -> NativeDeclaration {
    std::fs::write(source.join("extension.mjs"), "import './dependency.mjs';").unwrap();
    std::fs::write(source.join("dependency.mjs"), "export const value = 1;").unwrap();
    NativeDeclaration::Pi {
        entry: "extension.mjs".into(),
        commands: vec!["fixture".into()],
    }
}

#[test]
fn prepared_host_uses_bytes_copied_before_operator_replacement() {
    let original = tempfile::tempdir().unwrap();
    let private = tempfile::tempdir().unwrap();
    let executable = original.path().join("node");
    let entrypoint = original.path().join("entry.mjs");
    std::fs::write(&executable, b"reviewed executable").unwrap();
    std::fs::write(&entrypoint, b"reviewed entrypoint").unwrap();
    let host = PreparedNativeHost::copy(
        NativeHostConfig {
            executable: executable.clone(),
            entrypoint: entrypoint.clone(),
        },
        private.path(),
        &mut Sha256::new(),
    )
    .unwrap();
    std::fs::write(executable, b"changed executable").unwrap();
    std::fs::write(&entrypoint, b"changed entrypoint").unwrap();
    assert_eq!(host.entrypoint, entrypoint);
    assert_eq!(
        std::fs::read(host.executable).unwrap(),
        b"reviewed executable"
    );
    assert_eq!(
        std::fs::read(host.entry_snapshot).unwrap(),
        b"reviewed entrypoint"
    );
}

#[test]
fn static_enable_does_not_grant_native_start() {
    let mut config = PluginsConfig::default();
    let global = PluginInstanceKey::global("same-id");
    let root = tempfile::tempdir().unwrap();
    let project = PluginInstanceKey::new(ScopeKey::project(root.path()), global.plugin_id.clone());
    config.set_enabled_for(&project, true);
    assert!(config.native_approval(&project).is_none());
    let approval = NativeApproval {
        digest: "approved".into(),
    };
    config.set_native_approval(&project, approval.clone());
    let serialized = toml::to_string(&config).unwrap();
    let mut config: PluginsConfig = toml::from_str(&serialized).unwrap();
    assert_eq!(config.native_approval(&project), Some(&approval));
    assert!(config.native_approval(&global).is_none());
    config.set_enabled_for(&project, false);
    config.set_enabled_for(&project, true);
    assert!(config.native_approval(&project).is_none());
    config.set_native_approval(&project, approval);
    config.set_trusted_for(&project, false);
    config.set_trusted_for(&project, true);
    assert!(config.native_approval(&project).is_none());
}

#[test]
fn changed_native_update_rejected_before_disk_commit() {
    use crate::extension::marketplace::installer::update_checked;

    let root = tempfile::tempdir().unwrap();
    let installed = root.path().join("fixture");
    std::fs::create_dir(&installed).unwrap();
    let declaration = pi_package(&installed);
    let source = tempfile::tempdir().unwrap();
    let updated = pi_package(source.path());
    assert!(check_active_update(
        &installed,
        Some(&declaration),
        source.path(),
        Some(&updated)
    )
    .is_ok());
    std::fs::write(
        source.path().join("dependency.mjs"),
        "export const value = 2;",
    )
    .unwrap();
    let failure = update_checked(source.path(), root.path(), "fixture", |candidate| {
        check_active_update(&installed, Some(&declaration), candidate, Some(&updated))
    })
    .unwrap_err();
    assert!(failure.contains("Disable the native plugin"));
    assert_eq!(
        std::fs::read_to_string(installed.join("dependency.mjs")).unwrap(),
        "export const value = 1;"
    );
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

#[test]
fn native_snapshot_fingerprints_loaded_dependencies() {
    let source = tempfile::tempdir().unwrap();
    let declaration = pi_package(source.path());
    let prepared = PreparedNativePackage::prepare(source.path(), &declaration).unwrap();
    let repeated = PreparedNativePackage::prepare(source.path(), &declaration).unwrap();
    assert_eq!(prepared.digest(), repeated.digest());

    std::fs::write(
        source.path().join("dependency.mjs"),
        "export const value = 2;",
    )
    .unwrap();
    let modified = PreparedNativePackage::prepare(source.path(), &declaration).unwrap();
    assert_ne!(prepared.digest(), modified.digest());
    assert_eq!(
        std::fs::read_to_string(prepared.root().join("dependency.mjs")).unwrap(),
        "export const value = 1;"
    );
    assert_eq!(prepared.entry(), prepared.root().join("extension.mjs"));
    let snapshot = modified.root().to_path_buf();
    drop(modified);
    assert!(!snapshot.exists());
}

#[cfg(unix)]
#[test]
fn native_snapshot_rejects_external_resolution() {
    let source = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let declaration = pi_package(source.path());
    std::fs::write(
        outside.path().join("outside.mjs"),
        "export const value = 2;",
    )
    .unwrap();
    std::fs::remove_file(source.path().join("dependency.mjs")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("outside.mjs"),
        source.path().join("dependency.mjs"),
    )
    .unwrap();
    assert!(PreparedNativePackage::prepare(source.path(), &declaration).is_err());
}

#[test]
fn native_snapshot_rejects_uncontained_or_missing_entry() {
    let source = tempfile::tempdir().unwrap();
    let declaration = pi_package(source.path());
    for entry in ["../extension.mjs", "missing.mjs", "/extension.mjs"] {
        let declaration = NativeDeclaration::Pi {
            entry: entry.into(),
            commands: declaration.names().to_vec(),
        };
        assert!(PreparedNativePackage::prepare(source.path(), &declaration).is_err());
    }
}
