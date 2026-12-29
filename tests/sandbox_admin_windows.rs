#![cfg(windows)]

use std::{fs, path::Path, process::Command};

fn fixture_dir() -> tempfile::TempDir {
    let qa = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/qa");
    fs::create_dir_all(&qa).unwrap();
    tempfile::tempdir_in(qa).unwrap()
}

fn admin(home: &Path, request: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_aleph-server"))
        .env("ALEPH_HOME", home)
        .args(["sandbox-admin", request])
        .output()
        .unwrap()
}

#[test]
fn sandbox_admin_checks_windows_user_state_before_prompting() {
    let base = fixture_dir();
    let home = base.path().join(".aleph");
    let status = r#"{"action":"status"}"#;
    let fresh = admin(&home, status);
    assert!(
        fresh.status.success(),
        "{}",
        String::from_utf8_lossy(&fresh.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fresh.stdout).unwrap()["revision"],
        0
    );
    let data = home.join("data");
    assert!(Command::new("icacls.exe")
        .arg(&data)
        .args(["/grant", "*S-1-1-0:(M)"])
        .output()
        .unwrap()
        .status
        .success());
    for request in [status, r#"{"action":"revoke","id":"demo"}"#] {
        let denied = admin(&home, request);
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains("unsafe sandbox user state"));
    }
    assert!(!data.join("community-sandbox/registry.json").exists());
}

#[test]
fn sandbox_admin_refuses_windows_junction_above_missing_registry() {
    let base = fixture_dir();
    fs::create_dir(base.path().join("private")).unwrap();
    assert!(Command::new("cmd.exe")
        .current_dir(base.path())
        .args(["/d", "/c", "mklink", "/j", "redirect", "private"])
        .output()
        .unwrap()
        .status
        .success());
    let denied = admin(
        &base.path().join("redirect/.aleph"),
        r#"{"action":"status"}"#,
    );
    assert!(!denied.status.success());
    assert!(!base.path().join("private/.aleph").exists());
}
