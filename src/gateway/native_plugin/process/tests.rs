use super::*;

fn package() -> PreparedNativePackage {
    use crate::extension::native::NativeDeclaration;
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("main.mjs"), "export default () => {};\n").unwrap();
    PreparedNativePackage::prepare(
        source.path(),
        &NativeDeclaration::Pi {
            entry: "main.mjs".into(),
            commands: vec!["fixture".into()],
        },
    )
    .unwrap()
}

#[cfg(unix)]
async fn process_fixture() -> (NativeProcess, std::path::PathBuf, std::path::PathBuf) {
    use crate::extension::visibility::ScopeKey;
    let owner = PluginInstanceKey::new(ScopeKey::Global, "test-native-process".into());
    let launch = tempfile::tempdir().unwrap();
    let launch_path = launch.path().to_owned();
    let package = package();
    let package_path = package.state_dir().to_owned();
    let mut command = private_command(Path::new("/bin/sh"), &launch_path).unwrap();
    command.args(["-c", "/bin/sleep 60 & wait"]);
    let (process, _stdin, _stdout) = NativeProcess::start(
        &owner,
        launch,
        package,
        command,
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .unwrap();
    (process, launch_path, package_path)
}

#[cfg(unix)]
#[tokio::test]
async fn revocation_during_ready_prevents_publish() {
    let (process, launch, package) = process_fixture().await;
    process.cancel();
    assert!(process
        .publish_ready(|| panic!("revoked candidate was published"))
        .is_err());
    process.stop().await.unwrap();
    assert!(!launch.exists() && !package.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn disable_reclaims_process_and_rejects_late_result() {
    let (process, launch, package) = process_fixture().await;
    process.publish_ready(|| Ok(())).unwrap();
    process.require_ready().unwrap();
    process.cancel();
    assert!(process.require_ready().is_err());
    process.stop().await.unwrap();
    assert!(!launch.exists() && !package.exists());
}
