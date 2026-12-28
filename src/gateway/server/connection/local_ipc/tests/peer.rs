use super::{json, read_frame, timeout, write_frame, Duration, Path, PathBuf, TestStream, Value};

pub(super) fn fixture() -> (tempfile::TempDir, PathBuf) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint = root.path().join("gateway.sock");
        (root, endpoint)
    }
    #[cfg(windows)]
    {
        let endpoint = PathBuf::from(format!(r"\\.\pipe\aleph-s1b-{}", uuid::Uuid::new_v4()));
        (tempfile::tempdir().unwrap(), endpoint)
    }
}

pub(super) async fn try_connect(endpoint: &Path) -> std::io::Result<TestStream> {
    #[cfg(unix)]
    return TestStream::connect(endpoint).await;
    #[cfg(windows)]
    aleph_client::local_ipc::windows::connect_for_pid(endpoint, Some(std::process::id())).await
}

pub(super) async fn connect(endpoint: &Path) -> TestStream {
    timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(stream) = try_connect(endpoint).await {
                return stream;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Gateway should mount the explicit local endpoint")
}

pub(super) async fn send(stream: &mut TestStream, value: Value) {
    write_frame(stream, &value.to_string()).await.unwrap();
}

pub(super) async fn receive(stream: &mut TestStream) -> Value {
    serde_json::from_str(&read_frame(stream).await.unwrap().expect("response frame")).unwrap()
}

pub(super) fn hello(id: u32, major: u32) -> Value {
    json!({"jsonrpc":"2.0","method":"system.hello","id":id,"params":{
        "protocol":{"major":major,"minor":9},
        "client":{"name":"fixture","version":"1","platform":std::env::consts::OS,"ui_runtime":"test"},
        "features":["event_replay"],
    }})
}
