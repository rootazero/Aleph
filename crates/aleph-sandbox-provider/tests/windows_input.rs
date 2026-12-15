#![cfg(windows)]

use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

#[tokio::test]
async fn app_container_filter_receives_lines_and_eof() {
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().join("private cwd");
    let local = home.path().join("AppData/Local");
    let roaming = home.path().join("AppData/Roaming");
    for path in [&cwd, &local, &roaming] {
        std::fs::create_dir_all(path).unwrap();
    }
    let policy = serde_json::json!({
        "require_restricted_token": true,
        "use_app_container": true,
        "require_app_container": true,
        "app_container_capabilities": [],
        "workspace_path": cwd,
        "deny_read_globs": [],
    });
    let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    for (lines, expected, exit) in [
        (
            "red\r\nblue\r\nblue in red\r\nblue\r\n",
            "blue\r\nblue\r\n",
            0,
        ),
        ("blue in red\r\n", "", 1),
        ("", "", 1),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_aleph-sandbox-provider"))
            .current_dir(&cwd)
            .env_clear()
            .env("SYSTEMROOT", &root)
            .env("WINDIR", &root)
            .env("USERPROFILE", home.path())
            .env("LOCALAPPDATA", &local)
            .env("APPDATA", &roaming)
            .env("TEMP", home.path())
            .env("TMP", home.path())
            .args([
                "sandbox-init-windows",
                "--policy",
                &policy.to_string(),
                "--",
            ])
            .arg(root.join("System32/findstr.exe"))
            .args(["/L", "/X", "blue"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let output = timeout(Duration::from_secs(10), async move {
            let mut input = child.stdin.take().unwrap();
            for line in lines.split_inclusive('\n') {
                input.write_all(line.as_bytes()).await.unwrap();
                input.flush().await.unwrap();
            }
            drop(input);
            child.wait_with_output().await.unwrap()
        })
        .await
        .expect("filter failed to finish after EOF");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert_eq!(output.status.code(), Some(exit));
        assert_eq!(output.stdout, expected.as_bytes());
    }
}
