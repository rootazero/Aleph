use std::path::Path;
use std::process::Command;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

const DISABLED: &str =
    "sandbox disabled: set [sandbox] enabled = true in config to execute commands";

fn cli_with_disabled_sandbox(temp: &Path) -> Command {
    let config = temp.join("sandbox-disabled.toml");
    std::fs::write(
        &config,
        format!(
            "[sandbox]\nenabled = false\nworkspace_root = {}\n",
            serde_json::to_string(&temp.join("workspace")).unwrap()
        ),
    )
    .unwrap();

    let mut cli = Command::new(env!("CARGO_BIN_EXE_aleph-server"));
    cli.env("ALEPH_HOME", temp).arg("--config").arg(config);
    cli
}

#[test]
fn sandbox_debug_uses_pinned_config_for_summary_and_execution() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let summary = cli_with_disabled_sandbox(temp.path())
        .args(["sandbox-debug", "--show-summary"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&summary.stdout);
    let stderr = String::from_utf8_lossy(&summary.stderr);
    assert!(summary.status.success(), "{stderr}");
    assert!(stdout.contains("Sandbox: disabled"), "{stdout}");
    assert!(!workspace.exists());

    let execution = cli_with_disabled_sandbox(temp.path())
        .args(["sandbox-debug", "--", "echo", "sandbox-cli-test"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&execution.stderr);
    assert_eq!(execution.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains(DISABLED), "{stderr}");
    assert!(!workspace.exists());
}

#[tokio::test]
async fn node_uses_pinned_config_for_bash_execution() {
    let temp = tempfile::tempdir().unwrap();
    let center = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("ws://{}", center.local_addr().unwrap());
    let mut node = tokio::process::Command::from(cli_with_disabled_sandbox(temp.path()))
        .args(["node", "--center", &endpoint, "--name", "sandbox-cli-test"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let response = tokio::time::timeout(Duration::from_secs(15), async {
        let (socket, _) = center.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
        let connect = ws.next().await.unwrap().unwrap().into_text().unwrap();
        let connect: Value = serde_json::from_str(&connect).unwrap();
        assert_eq!(connect["method"], "connect");
        ws.send(Message::Text(
            json!({
                "jsonrpc": "2.0", "id": connect["id"],
                "result": {"node": {"node_id": "sandbox-cli-test"}}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.send(Message::Text(
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tool.call",
                "params": {"tool": "bash", "args": {"cmd": "echo sandbox-cli-test"}}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws.next().await.unwrap().unwrap().into_text().unwrap()
    })
    .await;
    node.kill().await.unwrap();
    let response: Value = serde_json::from_str(&response.expect("node bash response")).unwrap();
    assert_eq!(response["id"], 2, "{response}");
    assert_eq!(response["result"]["success"], false, "{response}");
    assert_eq!(
        response["result"]["stderr"],
        format!("Sandbox error: {DISABLED}"),
        "{response}"
    );
    assert!(temp.path().join("workspace").is_dir());
}
