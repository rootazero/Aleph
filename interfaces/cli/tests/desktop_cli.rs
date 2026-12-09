use std::{path::Path, process::Output, time::Duration};

use serde_json::Value;
use tokio::{io::AsyncWriteExt, net::TcpListener, process::Command, time::timeout};

async fn run(binary: &str, config: &Path, args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(binary)
        .arg("--config")
        .arg(config)
        .env("ALEPH_HOME", config.parent().unwrap())
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    timeout(Duration::from_secs(15), async {
        // An early argument error can close stdin before the test writes.
        if let Err(error) = stdin.write_all(input).await {
            assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
        }
        drop(stdin);
        child.wait_with_output().await.unwrap()
    })
    .await
    .expect("desktop process did not exit")
}

fn envelope(output: Output, exit: i32, command: &str, error: Option<&str>) -> Value {
    assert_eq!(
        output.status.code(),
        Some(exit),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|parse| {
        panic!(
            "{parse}; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(value["version"], 1);
    assert_eq!(value["command"], command);
    assert_eq!(value["ok"], error.is_none());
    assert_eq!(value["error"]["code"].as_str(), error, "{value}");
    value
}

#[tokio::test]
async fn desktop_invalid_input_never_connects() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("missing.toml");
    let oversized = vec![b'x'; aleph_protocol::desktop_capability::MAX_VALUE_BYTES + 1];
    let cases: &[(&[&str], &[u8], &str)] = &[
        (
            &[
                "desktop",
                "batch",
                "--session",
                "s",
                "--file",
                "-",
                "--json",
            ],
            b"{\"actions\":[]}",
            "batch",
        ),
        (
            &[
                "desktop",
                "batch",
                "--session",
                "s",
                "--file",
                "-",
                "--json",
            ],
            b"{",
            "batch",
        ),
        (&["--json", "desktop", "nonexistent"], &[], "desktop"),
        (
            &["--unknown-global", "desktop", "status", "--json"],
            &[],
            "status",
        ),
        (
            &["desktop", "status", "--unrecognized", "--json"],
            &[],
            "status",
        ),
        (
            &["desktop", "status", "--session", "s", "--json"],
            &[],
            "status",
        ),
        (
            &["desktop", "session", "close", "--json"],
            &[],
            "session.close",
        ),
        (
            &[
                "--json",
                "desktop",
                "snapshot",
                "--session",
                "s",
                "--pid",
                "-1",
            ],
            &[],
            "snapshot",
        ),
        (
            &[
                "desktop",
                "screenshot",
                "--session",
                "s",
                "--window-id",
                "2",
                "--json",
            ],
            &[],
            "screenshot",
        ),
        (
            &[
                "desktop",
                "verify",
                "--session",
                "s",
                "--pid",
                "42",
                "--expect",
                "{}",
                "--json",
            ],
            &[],
            "verify",
        ),
        (
            &[
                "desktop",
                "act",
                "--session",
                "s",
                "--element",
                "e",
                "--stdin",
                "--json",
            ],
            &oversized,
            "act",
        ),
        (
            &[
                "desktop",
                "act",
                "--session",
                "s",
                "--element",
                "e",
                "--stdin",
                "--json",
            ],
            &[0xff],
            "act",
        ),
    ];
    for (args, stdin, name) in cases {
        let mut full = vec!["--server", &url];
        full.extend_from_slice(args);
        envelope(
            run(env!("CARGO_BIN_EXE_al"), &config, &full, stdin).await,
            2,
            name,
            Some("invalid_input"),
        );
    }
    assert!(timeout(Duration::from_millis(50), listener.accept())
        .await
        .is_err());
}

#[tokio::test]
async fn desktop_preserves_human_and_json_help() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("missing.toml");
    for binary in [env!("CARGO_BIN_EXE_al"), env!("CARGO_BIN_EXE_aleph")] {
        let output = run(binary, &config, &["desktop", "--help"], &[]).await;
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("session"));
        for args in [
            &["desktop", "--help", "--json"][..],
            &["--json", "desktop", "snapshot", "--help"][..],
            &["--json", "help", "desktop"][..],
        ] {
            let value = envelope(run(binary, &config, args, &[]).await, 0, "desktop", None);
            assert!(value["data"]["help"].as_str().unwrap().contains("Usage:"));
        }
        let output = run(binary, &config, &["--json", "ask", "--bad"], &[]).await;
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected argument"));
        let output = run(
            binary,
            &config,
            &["--server", "desktop", "--json", "ask", "--bad"],
            &[],
        )
        .await;
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[cfg(any(target_os = "linux", windows))]
mod paired {
    use super::*;
    use std::future::Future;
    #[cfg(target_os = "linux")]
    use std::process::Stdio;

    use aleph_client::{DeviceCredential, DeviceCredentialStore};
    use aleph_protocol::desktop_bridge::methods::ax::AxMutation;
    use aleph_protocol::desktop_capability::{
        DesktopActRequest, DesktopCaptureTarget, DesktopCommandError, DesktopDelivery,
        DesktopErrorCode, DesktopReceipt, DesktopReceiptState, DesktopResponse,
        DesktopScreenshotRequest, DesktopSnapshotRequest, DesktopStatusRequest,
        DesktopVerifyRequest, ACT, BATCH, SCREENSHOT, SNAPSHOT, STATUS, VERIFY,
    };
    use futures_util::{SinkExt, StreamExt};
    use serde::Serialize;
    use serde_json::json;
    use tokio::net::TcpStream;
    use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

    const DEVICE: &str = "desktop-process-device";
    const TOKEN: &str = "desktop-process-fixture-token";
    const USER: &str = "desktop-process-user";

    // Re-exec only the paired test inside a private Secret Service session. The
    // actual CLI binaries load the real OS entry through DeviceCredentialStore.
    #[cfg(target_os = "linux")]
    fn with_keyring(name: &str, test: impl Future<Output = ()>) {
        const CHILD: &str = "ALEPH_DESKTOP_PROCESS_KEYRING_TEST";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            let mut daemon = std::process::Command::new("gnome-keyring-daemon")
                .args(["--unlock", "--components=secrets"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .expect("start private Secret Service");
            use std::io::Write;
            daemon
                .stdin
                .take()
                .unwrap()
                .write_all(b"disposable-keyring")
                .unwrap();
            assert!(daemon.wait().unwrap().success());
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(test);
            return;
        }

        for program in ["dbus-run-session", "gnome-keyring-daemon"] {
            if std::process::Command::new(program)
                .arg("--version")
                .output()
                .is_err()
            {
                eprintln!("Skipping paired desktop process fixture: {program} is unavailable");
                return;
            }
        }
        let isolated = tempfile::tempdir().unwrap();
        let runtime = isolated.path().join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
        let output = std::process::Command::new("dbus-run-session")
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, name)
            .env("HOME", isolated.path())
            .env("XDG_CONFIG_HOME", isolated.path().join("config"))
            .env("XDG_DATA_HOME", isolated.path().join("data"))
            .env("XDG_RUNTIME_DIR", runtime)
            .env_remove("GNOME_KEYRING_CONTROL")
            .output()
            .expect("run paired test with a private D-Bus session");
        assert!(
            output.status.success(),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(windows)]
    fn with_keyring(_name: &str, test: impl Future<Output = ()>) {
        // The subprocess fixtures share the current Windows Credential Manager.
        static FIXTURE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _fixture = FIXTURE.lock().unwrap_or_else(|error| error.into_inner());
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }

    struct FixtureCredential(DeviceCredentialStore);

    impl Drop for FixtureCredential {
        fn drop(&mut self) {
            let _ = self.0.delete();
        }
    }

    async fn gateway() -> (TcpListener, String, FixtureCredential) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let store = DeviceCredentialStore::for_gateway(&url).unwrap();
        store
            .save(&DeviceCredential::device_token(DEVICE, TOKEN).unwrap())
            .unwrap();
        (listener, url, FixtureCredential(store))
    }

    async fn request(socket: &mut WebSocketStream<TcpStream>, method: &str) -> Value {
        let request = socket.next().await.unwrap().unwrap();
        let value: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(value["method"], method);
        assert!(value["id"].is_string());
        value
    }

    async fn reply(
        socket: &mut WebSocketStream<TcpStream>,
        request: &Value,
        result: impl Serialize,
    ) {
        socket
            .send(Message::Text(
                json!({
                    "jsonrpc": "2.0", "id": request["id"], "result": result,
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
    }

    async fn connect(listener: &TcpListener) -> WebSocketStream<TcpStream> {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(socket).await.unwrap();
        let handshake = request(&mut socket, "connect").await;
        assert_eq!(handshake["params"]["device_id"], DEVICE);
        assert_eq!(handshake["params"]["device_token"], TOKEN);
        reply(
            &mut socket,
            &handshake,
            json!({
                "authorized": true, "role": "operator", "device_id": DEVICE, "user_id": USER,
            }),
        )
        .await;
        socket
    }

    fn receipt(id: String, state: DesktopReceiptState) -> DesktopResponse {
        DesktopResponse {
            data: Some(
                serde_json::to_value(DesktopReceipt {
                    session_id: "s".into(),
                    request_id: id,
                    state,
                    delivery: DesktopDelivery::Submitted,
                    effect: None,
                    error: None,
                })
                .unwrap(),
            ),
            error: None,
        }
    }

    #[test]
    fn desktop_batch_submits_once_and_recovers_by_request_id() {
        with_keyring(
            "paired::desktop_batch_submits_once_and_recovers_by_request_id",
            async {
                let (listener, url, _credential) = gateway().await;
                let home = tempfile::tempdir().unwrap();
                let config = home.path().join("cli.toml");
                let plan = json!({"actions":[
                    {"element":"first","mutation":{"kind":"set_value","value":"a\n "}},
                    {"element":"second","mutation":{"kind":"perform","action":"AXPress"}},
                ]});
                let plan_bytes = serde_json::to_vec(&plan).unwrap();
                let server = tokio::spawn(async move {
                    let mut socket = connect(&listener).await;
                    let sent = request(&mut socket, BATCH).await;
                    assert_eq!(
                        sent["params"],
                        json!({"session_id":"s","request_id":"batch-1","plan":plan})
                    );
                    drop(socket);
                    let mut socket = connect(&listener).await;
                    let query = request(&mut socket, STATUS).await;
                    assert_eq!(
                        query["params"],
                        json!({"session_id":"s","request_id":"batch-1"})
                    );
                    reply(&mut socket, &query, json!({"data":{
                    "session_id":"s", "request_id":"batch-1", "state":"succeeded", "delivered_count":2,
                    "results":[{"state":"completed"},{"state":"completed"}],
                }})).await;
                });
                let binary = env!("CARGO_BIN_EXE_aleph");
                let submitted = run(
                    binary,
                    &config,
                    &[
                        "--server",
                        &url,
                        "desktop",
                        "batch",
                        "--session",
                        "s",
                        "--request-id",
                        "batch-1",
                        "--file",
                        "-",
                        "--json",
                    ],
                    &plan_bytes,
                )
                .await;
                let output = envelope(submitted, 1, "batch", Some("delivery_unknown"));
                assert_eq!(output["data"]["request_id"], "batch-1");
                assert_eq!(output["error"]["recovery"], "lookup_receipt");
                let status = run(
                    binary,
                    &config,
                    &[
                        "--server",
                        &url,
                        "desktop",
                        "status",
                        "--session",
                        "s",
                        "--request-id",
                        "batch-1",
                        "--json",
                    ],
                    &[],
                )
                .await;
                let output = envelope(status, 0, "status", None);
                assert_eq!(output["data"]["delivered_count"], 2);
                server.await.unwrap();
            },
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "measures real CLI process and loopback transport latency"]
    fn desktop_batch_transport_measurement() {
        use std::time::Instant;

        const STEPS: usize = 16;
        with_keyring("paired::desktop_batch_transport_measurement", async {
            let (listener, url, _credential) = gateway().await;
            let home = tempfile::tempdir().unwrap();
            let config = home.path().join("cli.toml");
            let plan = json!({"actions": (0..STEPS).map(|step| json!({
                "element":"fixture-field",
                "mutation":{"kind":"set_value","value":step.to_string()},
            })).collect::<Vec<_>>()});
            let bytes = serde_json::to_vec(&plan).unwrap();
            let binary = env!("CARGO_BIN_EXE_aleph");
            for trial in 0..=12 {
                for batch in [trial % 2 == 0, trial % 2 != 0] {
                    let listener = &listener;
                    let plan = &plan;
                    let gateway = async move {
                        let mut writes = Vec::with_capacity(STEPS);
                        if batch {
                            let mut socket = connect(listener).await;
                            let sent = request(&mut socket, BATCH).await;
                            assert_eq!(sent["params"]["plan"], *plan);
                            writes.extend(
                                sent["params"]["plan"]["actions"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .cloned(),
                            );
                            reply(
                                &mut socket,
                                &sent,
                                json!({"data":{
                                    "session_id":"s", "request_id":sent["params"]["request_id"],
                                    "state":"succeeded", "delivered_count":writes.len(),
                                    "results":vec![json!({"state":"completed"}); STEPS],
                                }}),
                            )
                            .await;
                        } else {
                            for _ in 0..STEPS {
                                let mut socket = connect(listener).await;
                                let sent = request(&mut socket, ACT).await;
                                let action: DesktopActRequest =
                                    serde_json::from_value(sent["params"].clone()).unwrap();
                                writes.push(
                                    json!({"element":action.element,"mutation":action.mutation}),
                                );
                                reply(
                                    &mut socket,
                                    &sent,
                                    receipt(action.request_id, DesktopReceiptState::Succeeded),
                                )
                                .await;
                            }
                        }
                        assert_eq!(json!(writes), plan["actions"]);
                    };
                    let cli = async {
                        let start = Instant::now();
                        if batch {
                            let output = run(
                                binary,
                                &config,
                                &[
                                    "--server",
                                    &url,
                                    "desktop",
                                    "batch",
                                    "--session",
                                    "s",
                                    "--file",
                                    "-",
                                    "--json",
                                ],
                                &bytes,
                            )
                            .await;
                            assert_eq!(
                                envelope(output, 0, "batch", None)["data"]["delivered_count"],
                                STEPS
                            );
                        } else {
                            for step in 0..STEPS {
                                let output = run(
                                    binary,
                                    &config,
                                    &[
                                        "--server",
                                        &url,
                                        "desktop",
                                        "act",
                                        "--session",
                                        "s",
                                        "--element",
                                        "fixture-field",
                                        "--value",
                                        &step.to_string(),
                                        "--json",
                                    ],
                                    &[],
                                )
                                .await;
                                envelope(output, 0, "act", None);
                            }
                        }
                        start.elapsed()
                    };
                    let (elapsed, ()) = tokio::join!(cli, gateway);
                    let mode = if batch { "batch" } else { "single" };
                    println!(
                        "desktop_transport trial={trial} mode={mode} time_us={}",
                        elapsed.as_micros()
                    );
                }
            }
        });
    }

    #[test]
    fn desktop_cli_preserves_request_id_after_attempt() {
        with_keyring(
            "paired::desktop_cli_preserves_request_id_after_attempt",
            async {
                let (listener, url, _credential) = gateway().await;
                let unpaired = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let unpaired_url = format!("ws://{}/ws", unpaired.local_addr().unwrap());
                let home = tempfile::tempdir().unwrap();
                let config = home.path().join("cli.toml");
                std::fs::write(&config, format!("server = {url:?}\n")).unwrap();
                let act = [
                    "desktop",
                    "act",
                    "--session",
                    "s",
                    "--element",
                    "e",
                    "--stdin",
                    "--json",
                ];
                let server = tokio::spawn(async move {
                    let mut socket = connect(&listener).await;
                    let action: DesktopActRequest =
                        serde_json::from_value(request(&mut socket, ACT).await["params"].clone())
                            .unwrap();
                    assert_eq!(action.session_id, "s");
                    assert_eq!(action.element, "e");
                    assert_eq!(
                        action.mutation,
                        AxMutation::SetValue {
                            value: " \n raw value \n".into()
                        }
                    );
                    assert_eq!(
                        uuid::Uuid::parse_str(&action.request_id)
                            .unwrap()
                            .get_version_num(),
                        4
                    );
                    socket.close(None).await.unwrap();

                    let mut socket = connect(&listener).await;
                    let status = request(&mut socket, STATUS).await;
                    let lookup: DesktopStatusRequest =
                        serde_json::from_value(status["params"].clone()).unwrap();
                    assert_eq!(lookup.session_id.as_deref(), Some("s"));
                    assert_eq!(
                        lookup.request_id.as_deref(),
                        Some(action.request_id.as_str())
                    );
                    reply(
                        &mut socket,
                        &status,
                        receipt(action.request_id, DesktopReceiptState::Succeeded),
                    )
                    .await;
                });
                let failure = envelope(
                    run(env!("CARGO_BIN_EXE_al"), &config, &act, b" \n raw value \n").await,
                    1,
                    "act",
                    Some("delivery_unknown"),
                );
                assert_eq!(failure["data"]["session_id"], "s");
                assert_eq!(failure["data"]["delivery"], "unknown");
                assert_eq!(failure["error"]["recovery"], "lookup_receipt");
                let id = failure["data"]["request_id"].as_str().unwrap();
                let status = [
                    "desktop",
                    "status",
                    "--session",
                    "s",
                    "--request-id",
                    id,
                    "--json",
                ];
                let recovered = envelope(
                    run(env!("CARGO_BIN_EXE_aleph"), &config, &status, &[]).await,
                    0,
                    "status",
                    None,
                );
                assert_eq!(recovered["data"]["request_id"], id);
                assert_eq!(recovered["data"]["state"], "succeeded");
                server.await.unwrap();

                let offline = envelope(
                    run(env!("CARGO_BIN_EXE_al"), &config, &act, b"").await,
                    1,
                    "act",
                    Some("transport_failed"),
                );
                assert!(offline.get("data").is_none());

                let mut unpaired_act = vec!["--server", &unpaired_url];
                unpaired_act.extend(act);
                let missing = envelope(
                    run(env!("CARGO_BIN_EXE_al"), &config, &unpaired_act, b"").await,
                    1,
                    "act",
                    Some("pairing_required"),
                );
                assert!(missing.get("data").is_none());
                assert_eq!(missing["error"]["recovery"], "pair_device");
                assert!(timeout(Duration::from_millis(50), unpaired.accept())
                    .await
                    .is_err());
            },
        );
    }

    #[test]
    fn desktop_cli_projects_effect_status() {
        with_keyring("paired::desktop_cli_projects_effect_status", async {
            let (listener, url, _credential) = gateway().await;
            let home = tempfile::tempdir().unwrap();
            let config = home.path().join("cli.toml");
            std::fs::write(&config, "server = 'ws://127.0.0.1:1/ws'\n").unwrap();
            let server = tokio::spawn(async move {
                let mut socket = connect(&listener).await;
                let act = request(&mut socket, ACT).await;
                let action: DesktopActRequest =
                    serde_json::from_value(act["params"].clone()).unwrap();
                assert_eq!(action.request_id, "caller-1");
                assert_eq!(
                    action.mutation,
                    AxMutation::Perform {
                        action: "AXPress".into()
                    }
                );
                let pending = receipt(action.request_id, DesktopReceiptState::Pending);
                reply(&mut socket, &act, &pending).await;

                let mut socket = connect(&listener).await;
                let status = request(&mut socket, STATUS).await;
                assert_eq!(status["params"]["request_id"], "caller-1");
                reply(&mut socket, &status, &pending).await;

                for (verdict, code) in [
                    ("mismatch", DesktopErrorCode::VerifyMismatch),
                    ("unknown", DesktopErrorCode::VerifyUnknown),
                ] {
                    let mut socket = connect(&listener).await;
                    let verify = request(&mut socket, VERIFY).await;
                    let typed: DesktopVerifyRequest =
                        serde_json::from_value(verify["params"].clone()).unwrap();
                    assert_eq!(typed.window_id, Some(u64::MAX));
                    assert_eq!(typed.pid, 42);
                    assert_eq!(typed.expect[0].role.as_deref(), Some("AXButton"));
                    reply(
                        &mut socket,
                        &verify,
                        DesktopResponse {
                            data: Some(json!({"verdict": verdict})),
                            error: Some(DesktopCommandError {
                                code,
                                message: verdict.into(),
                                recovery: None,
                            }),
                        },
                    )
                    .await;
                }

                let mut socket = connect(&listener).await;
                let snapshot = request(&mut socket, SNAPSHOT).await;
                let typed: DesktopSnapshotRequest =
                    serde_json::from_value(snapshot["params"].clone()).unwrap();
                assert_eq!(typed.pid, 42);
                assert_eq!(typed.window_id, None);
                reply(
                    &mut socket,
                    &snapshot,
                    DesktopResponse {
                        data: Some(json!({})),
                        error: None,
                    },
                )
                .await;

                let mut socket = connect(&listener).await;
                let screenshot = request(&mut socket, SCREENSHOT).await;
                let typed: DesktopScreenshotRequest =
                    serde_json::from_value(screenshot["params"].clone()).unwrap();
                assert!(matches!(
                    typed.target,
                    DesktopCaptureTarget::Display { display_id: 3 }
                ));
                reply(
                    &mut socket,
                    &screenshot,
                    DesktopResponse {
                        data: Some(json!({
                            "image_base64": "AAEC/w==", "format": "png", "width": 1, "height": 1,
                        })),
                        error: None,
                    },
                )
                .await;
            });

            let invoke = |args: &[&str]| {
                let mut full = vec!["--server", url.as_str(), "--json", "desktop"];
                full.extend_from_slice(args);
                let full: Vec<String> = full.into_iter().map(str::to_owned).collect();
                let config = config.clone();
                async move {
                    let args: Vec<&str> = full.iter().map(String::as_str).collect();
                    run(env!("CARGO_BIN_EXE_al"), &config, &args, &[]).await
                }
            };
            let pending = envelope(
                invoke(&[
                    "act",
                    "--session",
                    "s",
                    "--element",
                    "e",
                    "--request-id",
                    "caller-1",
                    "--action",
                    "AXPress",
                ])
                .await,
                1,
                "act",
                Some("action_pending"),
            );
            assert_eq!(pending["data"]["delivery"], "submitted");
            let status = envelope(
                invoke(&["status", "--session", "s", "--request-id", "caller-1"]).await,
                0,
                "status",
                None,
            );
            assert_eq!(status["data"]["state"], "pending");
            for (verdict, code) in [
                ("mismatch", "verify_mismatch"),
                ("unknown", "verify_unknown"),
            ] {
                let verify = envelope(
                    invoke(&[
                        "verify",
                        "--session",
                        "s",
                        "--pid",
                        "42",
                        "--window-id",
                        "18446744073709551615",
                        "--expect",
                        r#"[{"assert":"exists","role":"AXButton"}]"#,
                    ])
                    .await,
                    1,
                    "verify",
                    Some(code),
                );
                assert_eq!(verify["data"]["verdict"], verdict);
            }
            envelope(
                invoke(&["snapshot", "--session", "s", "--pid", "42"]).await,
                0,
                "snapshot",
                None,
            );
            let screenshot = envelope(
                invoke(&["screenshot", "--session", "s", "--display-id", "3"]).await,
                0,
                "screenshot",
                None,
            );
            assert_eq!(screenshot["data"]["image_base64"], "AAEC/w==");
            assert_eq!(screenshot["data"]["format"], "png");
            server.await.unwrap();
        });
    }
}
