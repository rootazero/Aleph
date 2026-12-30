use super::*;
use aleph_slot_api::sandbox::Cleanup;
use std::fs;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    store: CommunityRegistry,
    workspace: PathBuf,
    package: PathBuf,
}

// rustc places object files beside the output. OnceLock only serializes callers
// inside one test process, so simultaneous test binaries need distinct paths.
fn fixture_build_dir() -> &'static Path {
    static BUILD: std::sync::OnceLock<TempDir> = std::sync::OnceLock::new();
    BUILD
        .get_or_init(|| {
            let qa = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/qa/native-sandbox");
            fs::create_dir_all(&qa).unwrap();
            tempfile::Builder::new()
                .prefix("community-build-")
                .tempdir_in(qa)
                .unwrap()
        })
        .path()
}

pub(crate) fn executable() -> &'static Path {
    static BINARY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BINARY.get_or_init(|| {
        let reference = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/debug/examples/sandbox_reference")
            .with_extension(std::env::consts::EXE_EXTENSION);
        if reference.is_file() && cfg!(target_os = "macos") {
            return reference;
        }
        let qa = fixture_build_dir();
        let source = qa.join("community_fixture.rs");
        let binary = qa
            .join("community_fixture")
            .with_extension(std::env::consts::EXE_EXTENSION);
        fs::write(
            &source,
            "fn main() { panic!(\"never launch during inspection\"); }",
        )
        .unwrap();
        compile_fixture(&source, &binary);
        binary
    })
}

fn compile_fixture(source: &Path, binary: &Path) {
    // Tests may swap HOME while a fixture is compiling. Bypass the rustup
    // proxies on PATH and use the same local toolchain that built this test.
    let cargo = Path::new(env!("CARGO")).canonicalize().unwrap();
    let tool = |name: &str| cargo.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let compiler = tool("rustc").canonicalize().unwrap();
    let proxy = tool("rustup");
    assert_ne!(compiler.file_stem(), Some(std::ffi::OsStr::new("rustup")));
    if proxy.try_exists().unwrap() {
        assert!(!same_file::is_same_file(&compiler, proxy).unwrap());
    }
    let mut rustc = std::process::Command::new(compiler);
    // Keep the fixture independent of external CRT DLLs outside the PE allowlist.
    if cfg!(any(target_os = "linux", all(windows, target_env = "msvc"))) {
        rustc.args(["-C", "target-feature=+crt-static"]);
    }
    if cfg!(target_os = "linux") {
        rustc.args(["-C", "relocation-model=static"]);
    }
    assert!(rustc
        .arg(source)
        .arg("-o")
        .arg(binary)
        .status()
        .unwrap()
        .success());
}

#[test]
fn fixture_compiles_without_installing_a_toolchain_in_temporary_home() {
    let qa = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/qa/native-sandbox");
    fs::create_dir_all(&qa).unwrap();
    let temp = tempfile::tempdir_in(qa).unwrap();
    let home = temp.path().join("home");
    fs::create_dir(&home).unwrap();
    let _home = crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(&home, &home);
    let source = temp.path().join("fixture.rs");
    let binary = temp
        .path()
        .join("fixture")
        .with_extension(std::env::consts::EXE_EXTENSION);
    fs::write(&source, "fn main() {}").unwrap();
    compile_fixture(&source, &binary);
    assert!(binary.is_file());
    assert!(!home.join(".rustup").exists());
}

impl Fixture {
    fn new() -> Self {
        let qa = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/qa/native-sandbox");
        fs::create_dir_all(&qa).unwrap();
        let temp = tempfile::tempdir_in(&qa).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let workspace = root.join("workspace");
        let package = root.join("demo");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&package).unwrap();
        fs::write(package.join("adapter.json"),r#"{"id":"demo","protocol":"aleph.sandbox.v1","entry":"program.exe","modes":["bash"],"policy_features":["filesystem"]}"#).unwrap();
        fs::copy(executable(), package.join("program.exe")).unwrap();
        let store = CommunityRegistry::at(root.join("data"));
        Self {
            _temp: temp,
            store,
            workspace,
            package,
        }
    }
    fn register(&self) {
        self.store
            .register(&self.package.join("adapter.json"))
            .unwrap();
    }
    fn select(&self) -> Selection {
        let review = self.store.inspect("demo", &self.workspace).unwrap();
        self.store
            .select("demo", &self.workspace, &review.digest, review.revision)
            .unwrap();
        self.store.resolve(&self.workspace).unwrap().unwrap()
    }
}

#[test]
fn registration_is_not_authorization_and_content_is_bound_in_sorted_order() {
    let f = Fixture::new();
    let dep = f.package.join("data");
    fs::write(&dep, "old").unwrap();
    f.register();
    assert!(f.store.resolve(&f.workspace).unwrap().is_none());
    let first = f.store.inspect("demo", &f.workspace).unwrap();
    fs::remove_file(&dep).unwrap();
    fs::write(&dep, "old").unwrap();
    assert_eq!(
        first.digest,
        f.store.inspect("demo", &f.workspace).unwrap().digest
    );
    let selected = f.select();
    fs::write(&dep, "new").unwrap();
    assert!(f.store.begin(&selected).is_err());
    assert!(f.store.resolve(&f.workspace).is_err());
    assert!(f
        .store
        .select(
            "demo",
            &f.workspace,
            &first.digest,
            f.store.status().unwrap().revision
        )
        .is_err());
    fs::write(&dep, "old").unwrap();
    let dispatch = f.store.begin(&selected).unwrap();
    assert!(!dispatch.entry().starts_with(&f.package));
    assert_eq!(
        fs::read(dispatch.entry()).unwrap(),
        fs::read(executable()).unwrap()
    );
    dispatch.finish(Cleanup::Confirmed).unwrap();
    let before = f.store.inspect("demo", &f.workspace).unwrap();
    f.register();
    assert!(f.store.resolve(&f.workspace).is_err());
    assert_ne!(
        before.digest,
        f.store.inspect("demo", &f.workspace).unwrap().digest
    );
    assert!(f
        .store
        .select("demo", &f.workspace, &before.digest, before.revision)
        .is_err());
}

#[test]
fn conflict_bad_entry_and_bad_registration_leave_previous_record() {
    let f = Fixture::new();
    f.register();
    let old = f.select();
    let other = f.package.with_file_name("other");
    fs::create_dir(&other).unwrap();
    for file in ["adapter.json", "program.exe"] {
        fs::copy(f.package.join(file), other.join(file)).unwrap();
    }
    assert!(f.store.register(&other.join("adapter.json")).is_err());
    fs::write(other.join("program.exe"), "#!/bin/sh\nexit 0").unwrap();
    let fresh = CommunityRegistry::at(other.with_file_name("another-store"));
    assert!(fresh.register(&other.join("adapter.json")).is_err());
    #[cfg(unix)]
    {
        fs::remove_file(other.join("program.exe")).unwrap();
        std::os::unix::fs::symlink(executable(), other.join("program.exe")).unwrap();
        assert!(fresh.register(&other.join("adapter.json")).is_err());
    }
    f.store
        .begin(&old)
        .unwrap()
        .finish(Cleanup::Confirmed)
        .unwrap();
}

#[test]
fn workspace_identity_overlap_stale_review_and_reset() {
    let f = Fixture::new();
    f.register();
    let old = f.store.inspect("demo", &f.workspace).unwrap();
    let moved = f.workspace.with_file_name("moved");
    fs::rename(&f.workspace, &moved).unwrap();
    fs::create_dir(&f.workspace).unwrap();
    assert!(f
        .store
        .select("demo", &f.workspace, &old.digest, old.revision)
        .is_err());
    let selected = f.select();
    let child = f.workspace.join("sub");
    fs::create_dir(&child).unwrap();
    assert!(f.store.inspect("demo", &child).is_err());
    assert!(f.store.resolve(&child).is_err());
    assert!(f.store.resolve(&moved).unwrap().is_none());
    assert!(f.store.reset(&f.workspace, old.revision).is_err());
    fs::rename(&f.workspace, f.workspace.with_file_name("gone")).unwrap();
    fs::create_dir(&f.workspace).unwrap();
    assert!(f.store.begin(&selected).is_err());
    assert!(f.store.resolve(&f.workspace).is_err());
}

#[tokio::test]
async fn independent_registry_withdrawal_and_unconfirmed_cleanup_survive_restart() {
    let f = Fixture::new();
    f.register();
    let selection = f.select();
    let active = f.store.begin(&selection).unwrap();
    let other = CommunityRegistry::at(f.package.with_file_name("data"));
    other.revoke("demo").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), active.revoked())
        .await
        .unwrap();
    assert!(other.resolve(&f.workspace).is_err());
    let rev = other.status().unwrap().revision;
    assert!(other.ack_cleanup("demo", rev).is_err());
    assert!(other.reset(&f.workspace, rev).is_err());
    active.finish(Cleanup::Unconfirmed).unwrap();
    let status = other.status().unwrap();
    assert!(status.cleanup_unconfirmed.contains("demo"));
    assert!(other.reset(&f.workspace, status.revision).is_err());
    other.ack_cleanup("demo", status.revision).unwrap();
    assert!(other.resolve(&f.workspace).is_err());
    assert!(other.reset(&f.workspace, status.revision).is_err());
    let status = other.status().unwrap();
    assert!(status
        .audit
        .iter()
        .any(|event| event.id == "demo" && event.action == "ack-cleanup"));
    other.reset(&f.workspace, status.revision).unwrap();
    assert!(f.store.resolve(&f.workspace).unwrap().is_none());
}

#[test]
fn dropped_dispatch_blocks_new_jobs_until_operator_acknowledges() {
    let f = Fixture::new();
    f.register();
    let selected = f.select();
    drop(f.store.begin(&selected).unwrap());
    assert!(f.store.begin(&selected).is_err());
    f.store
        .ack_cleanup("demo", f.store.status().unwrap().revision)
        .unwrap();
    f.store
        .begin(&selected)
        .unwrap()
        .finish(Cleanup::Confirmed)
        .unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn external_dynamic_library_and_non_executable_mode_are_rejected() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let entry = f.package.join("program.exe");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(f.store.register(&f.package.join("adapter.json")).is_err());
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o700)).unwrap();
    let mut bytes = fs::read(&entry).unwrap();
    let offset = bytes.windows(9).position(|w| w == b"/usr/lib/").unwrap();
    bytes[offset..offset + 9].copy_from_slice(b"/tmp/lib/");
    fs::write(entry, bytes).unwrap();
    assert!(f.store.register(&f.package.join("adapter.json")).is_err());
}

#[tokio::test]
async fn installed_plugin_updates_disable_and_uninstall_share_grants() {
    use crate::extension::{
        default_plugins_dir, marketplace::installer::*, plugin_state::PluginsConfig,
    };
    let f = Fixture::new();
    let home = f.workspace.with_file_name("home");
    fs::create_dir(&home).unwrap();
    let _home = crate::runtimes::post_install::HomeEnvGuards::acquire_and_set(&home, &home);
    let root = default_plugins_dir();
    let toml =
        "sandbox_adapter='adapter.json'\n[plugin]\nid='demo'\nname='demo'\nversion='1.0.0'\n";
    fs::write(f.package.join("aleph.plugin.toml"), toml).unwrap();
    install_plugin_from_git_or_local(f.package.to_str().unwrap(), &root).unwrap();
    let store = CommunityRegistry::open().unwrap();
    assert!(store.resolve(&f.workspace).unwrap().is_none());
    assert!(store.register(&f.package.join("adapter.json")).is_err());
    let f = Fixture { store, ..f };
    let selected = f.select();
    fs::write(f.package.join("adapter.json"), "{}").unwrap();
    assert!(update_plugin_from_cache(&f.package, &root, "demo").is_err());
    f.store
        .begin(&selected)
        .unwrap()
        .finish(Cleanup::Confirmed)
        .unwrap();
    fs::copy(
        root.join("demo/adapter.json"),
        f.package.join("adapter.json"),
    )
    .unwrap();
    update_plugin_from_cache(&f.package, &root, "demo").unwrap();
    assert!(f.store.resolve(&f.workspace).is_err());
    let selected = f.select();
    let mut config = PluginsConfig::default();
    let path = PluginsConfig::default_path().unwrap();
    config.set_enabled("demo", false);
    config.save(&path).await.unwrap();
    config.set_enabled("demo", true);
    config.save(&path).await.unwrap();
    assert!(f.store.begin(&selected).is_err());
    let active = f.store.begin(&f.select()).unwrap();
    fs::remove_dir_all(root.join("demo")).unwrap();
    crate::extension::plugin_state::forget_plugin_sidecars("demo").await;
    assert!(f.store.resolve(&f.workspace).is_err());
    assert!(f.store.inspect("demo", &f.workspace).is_err());
    let status = f.store.status().unwrap();
    assert!(status.sources.is_empty());
    assert!(status.binding_errors.contains_key(&f.workspace));
    assert!(active.check_current().is_err());
    assert!(f.store.register(&f.package.join("adapter.json")).is_err());
    active.finish(Cleanup::Confirmed).unwrap();
    f.register();
    assert!(f.store.resolve(&f.workspace).is_err());
}

#[test]
fn a_separate_core_can_revoke_a_running_dispatch() {
    const CHILD: &str = "ALEPH_TEST_COMMUNITY_CHILD_DATA";
    if let Some(root) = std::env::var_os(CHILD) {
        let path = PathBuf::from(root);
        assert!(path.starts_with(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target/qa/native-sandbox")
                .canonicalize()
                .unwrap()
        ));
        let store = CommunityRegistry::at(path);
        let status = store.status().unwrap();
        assert_eq!(status.running.len(), 1);
        store.revoke("demo").unwrap();
        return;
    }
    let f = Fixture::new();
    f.register();
    let selection = f.select();
    let active = f.store.begin(&selection).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sandbox::community::tests::a_separate_core_can_revoke_a_running_dispatch",
        ])
        .env(CHILD, f.package.with_file_name("data"))
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    assert!(active.check_current().is_err());
    active.finish(Cleanup::Confirmed).unwrap();
    assert!(f.store.resolve(&f.workspace).is_err());
}

#[test]
fn an_approval_ticket_cannot_be_reused_after_reselection() {
    let f = Fixture::new();
    f.register();
    let old = f.select();
    f.store.revoke("demo").unwrap();
    let new = f.select();
    assert!(f.store.begin(&old).is_err());
    f.store
        .begin(&new)
        .unwrap()
        .finish(Cleanup::Confirmed)
        .unwrap();
    fs::write(f.store.root.join("registry.json"), b"{broken").unwrap();
    assert!(f.store.resolve(&f.workspace).is_err());
    assert!(f.store.register(&f.package.join("adapter.json")).is_err());
    assert_eq!(
        fs::read(f.store.root.join("registry.json")).unwrap(),
        b"{broken"
    );
}

#[test]
fn ack_cannot_cover_a_job_lost_after_the_review_even_with_an_existing_residual() {
    let f = Fixture::new();
    f.register();
    let selected = f.select();
    let first = f.store.begin(&selected).unwrap();
    let second = f.store.begin(&selected).unwrap();
    let running = f.store.status().unwrap();
    assert_eq!(running.running.len(), 2);
    drop(first);
    assert!(f.store.ack_cleanup("demo", running.revision).is_err());
    let one_lost = f.store.status().unwrap();
    assert!(one_lost.revision > running.revision);
    assert!(one_lost.cleanup_unconfirmed.contains("demo"));
    assert_eq!(one_lost.running.len(), 1);
    assert!(f.store.ack_cleanup("demo", one_lost.revision).is_err());
    drop(second);
    assert!(f.store.ack_cleanup("demo", one_lost.revision).is_err());
    let all_lost = f.store.status().unwrap();
    assert!(all_lost.revision > one_lost.revision);
    assert_eq!(f.store.status().unwrap().revision, all_lost.revision);
    assert!(all_lost.cleanup_unconfirmed.contains("demo"));
    f.store.ack_cleanup("demo", all_lost.revision).unwrap();
}

#[test]
fn a_running_revision_cannot_acknowledge_a_dropped_dispatch() {
    let f = Fixture::new();
    f.register();
    let active = f.store.begin(&f.select()).unwrap();
    let revision = f.store.status().unwrap().revision;
    drop(active);
    assert!(f.store.ack_cleanup("demo", revision).is_err());
    let status = f.store.status().unwrap();
    assert!(status.cleanup_unconfirmed.contains("demo"));
    assert!(status.revision > revision);
    f.store.ack_cleanup("demo", status.revision).unwrap();
}

#[test]
fn reset_uses_the_recorded_root_after_removal_or_rename() {
    for rename in [false, true] {
        let f = Fixture::new();
        f.register();
        f.select();
        let revision = f.store.status().unwrap().revision;
        if rename {
            fs::rename(&f.workspace, f.workspace.with_file_name("moved")).unwrap();
        } else {
            fs::remove_dir(&f.workspace).unwrap();
        }
        f.store.reset(&f.workspace, revision).unwrap();
        assert!(f.store.status().unwrap().bindings.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn reset_does_not_follow_a_redirect_to_another_bound_workspace() {
    let f = Fixture::new();
    f.register();
    f.select();
    let other = f.workspace.with_file_name("other");
    fs::create_dir(&other).unwrap();
    let review = f.store.inspect("demo", &other).unwrap();
    f.store
        .select("demo", &other, &review.digest, review.revision)
        .unwrap();
    let revision = f.store.status().unwrap().revision;
    fs::remove_dir(&f.workspace).unwrap();
    std::os::unix::fs::symlink(&other, &f.workspace).unwrap();
    f.store.reset(&f.workspace, revision).unwrap();
    assert!(f.store.resolve(&other).unwrap().is_some());
    assert_eq!(f.store.status().unwrap().bindings.len(), 1);
}

#[tokio::test]
async fn committed_disable_still_withdraws_runtime_if_registry_write_fails() {
    use crate::extension::{
        default_plugins_dir,
        marketplace::installer::install_plugin_from_git_or_local,
        plugin_state::{PluginControlPhase, PluginsConfig},
        ExtensionConfig, ExtensionManager, PluginOrigin,
    };
    let f = Fixture::new();
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    fs::write(f.package.join("aleph.plugin.toml"),"sandbox_adapter='adapter.json'\n[plugin]\nid='demo'\nname='Demo'\nversion='1.0.0'\nkind='static'\n").unwrap();
    install_plugin_from_git_or_local(f.package.to_str().unwrap(), &default_plugins_dir()).unwrap();
    let f = Fixture {
        store: CommunityRegistry::open().unwrap(),
        ..f
    };
    let selected = f.select();
    let manager = ExtensionManager::new(ExtensionConfig::default())
        .await
        .unwrap();
    manager.load_all().await.unwrap();
    assert!(manager
        .get_plugin_record("demo")
        .await
        .unwrap()
        .status
        .is_active());
    let error = state::FAIL_REGISTRY_WRITE
        .scope(
            f.store.root.join("registry.json"),
            manager.set_plugin_enabled("demo", false),
        )
        .await
        .unwrap_err();
    assert!(error.outcome.persisted, "{error}");
    assert_eq!(
        error.outcome.error_phase,
        Some(PluginControlPhase::Reconcile)
    );
    assert!(error
        .to_string()
        .contains("injected registry write failure"));
    assert!(
        !PluginsConfig::load(&PluginsConfig::default_path().unwrap())
            .unwrap()
            .is_enabled_for("demo", PluginOrigin::Global)
    );
    assert!(!manager
        .get_plugin_record("demo")
        .await
        .unwrap()
        .status
        .is_active());
    assert!(f.store.begin(&selected).is_err());
    assert!(
        manager
            .set_plugin_enabled("demo", true)
            .await
            .unwrap()
            .preference_changed
    );
    assert!(f.store.begin(&selected).is_err());
}

pub(super) mod process;

mod audit;
