use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use aleph_client::AlephClient;
use aleph_protocol::{gateway_probe::DesktopIpcEndpoint, system_hello::HelloParams, StreamEvent};
use tokio::{
    sync::mpsc,
    time::{self, Instant},
};

use super::{bundled_daemon_binary, BundledMode, BundledServer, POLL_INTERVAL, READY_TIMEOUT};

const SINGLETON_CONTENTION: i32 = 64;
const NO_IPC: &str = "The running Aleph Core has no Desktop IPC endpoint. Stop it with aleph-server stop and retry, or start it with Desktop IPC enabled.";

pub struct BundledDesktop {
    pid: u32,
    path: PathBuf,
    network_url: Option<String>,
}

impl BundledDesktop {
    pub fn network_url(&self) -> Option<&str> {
        self.network_url.as_deref()
    }

    pub async fn connect(
        &self,
        hello: &HelloParams,
    ) -> Result<(AlephClient, mpsc::Receiver<StreamEvent>), String> {
        AlephClient::connect_local_for_pid(&self.path, self.pid, hello)
            .await
            .map_err(|error| format!("could not connect to bundled Desktop IPC: {error}"))
    }
}

#[derive(serde::Deserialize)]
struct Status {
    pid: Option<u32>,
    #[serde(default)]
    endpoint_verified: bool,
    url: Option<String>,
    desktop_ipc: Option<DesktopIpcEndpoint>,
}

impl Status {
    fn desktop(self) -> Result<Option<BundledDesktop>, String> {
        match self.desktop_ipc {
            Some(endpoint) => {
                // Older status versions emit desktop_ipc only after checking the writer.
                let pid = self
                    .pid
                    .filter(|pid| *pid != 0)
                    .ok_or("Desktop IPC status has no verified PID")?;
                Ok(Some(BundledDesktop {
                    pid,
                    path: endpoint.path,
                    network_url: self.url,
                }))
            }
            None if self.endpoint_verified => Err(NO_IPC.into()),
            None => Ok(None),
        }
    }
}

async fn discover(binary: &Path) -> Result<Option<BundledDesktop>, String> {
    let mut command = tokio::process::Command::new(binary);
    command.args(["status", "--json"]).kill_on_drop(true);
    // Cold process startup can exceed the HTTP probe timeout. The caller
    // bounds this command and the following handshake by its readiness deadline.
    let output = command
        .output()
        .await
        .map_err(|error| format!("could not read bundled Aleph status: {error}"))?;
    if !output.status.success() {
        return Err(format!("bundled Aleph status failed ({})", output.status));
    }
    let status: Status = serde_json::from_slice(&output.stdout)
        .map_err(|_| "bundled Aleph status returned invalid JSON")?;
    status.desktop()
}

pub async fn bundled_desktop() -> Result<BundledDesktop, String> {
    let binary =
        bundled_daemon_binary().ok_or("could not locate the bundled aleph-server binary")?;
    time::timeout(READY_TIMEOUT, discover(&binary))
        .await
        .map_err(|_| "bundled Aleph status timed out")??
        .ok_or_else(|| "no published local Desktop IPC endpoint".into())
}

pub async fn ensure_desktop_ready(
    owned: &mut Option<BundledServer>,
    hello: &HelloParams,
) -> Result<u32, String> {
    ensure_desktop_ready_with_enrollment(owned, hello, || None).await
}

/// Prepare a private enrollment listener only when this host starts Core.
/// Adoption and ordinary readiness cannot supply an enrollment endpoint.
pub async fn ensure_desktop_ready_with_enrollment(
    owned: &mut Option<BundledServer>,
    hello: &HelloParams,
    enrollment: impl FnMut() -> Option<PathBuf>,
) -> Result<u32, String> {
    let binary =
        bundled_daemon_binary().ok_or("could not locate the bundled aleph-server binary")?;
    ensure(&binary, owned, hello, enrollment).await
}

async fn ensure(
    binary: &Path,
    owned: &mut Option<BundledServer>,
    hello: &HelloParams,
    mut enrollment: impl FnMut() -> Option<PathBuf>,
) -> Result<u32, String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut attempted = match owned.as_mut() {
        Some(previous) => previous.running_pid()?.is_some(),
        None => false,
    };
    loop {
        let discovered = time::timeout_at(deadline, discover(binary)).await;
        match discovered {
            Ok(Ok(Some(endpoint))) => {
                let (client, _) = time::timeout_at(deadline, endpoint.connect(hello))
                    .await
                    .map_err(|_| "bundled Aleph IPC handshake timed out")??;
                client.close().await.map_err(|error| {
                    format!("could not close Desktop IPC readiness probe: {error}")
                })?;
                return Ok(endpoint.pid);
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(startup_timeout(owned)),
        }

        if attempted {
            if let Some(child) = owned.as_mut() {
                if let Some(status) = child
                    .child
                    .try_wait()
                    .map_err(|error| format!("could not check bundled Aleph: {error}"))?
                {
                    if status.code() != Some(SINGLETON_CONTENTION) {
                        return Err(startup_exit(child, status));
                    }
                }
            }
        } else {
            *owned = Some(BundledServer::spawn(
                binary,
                BundledMode::DesktopIpc,
                enrollment().as_deref(),
            )?);
            attempted = true;
        }
        if time::timeout_at(deadline, time::sleep(POLL_INTERVAL))
            .await
            .is_err()
        {
            return Err(startup_timeout(owned));
        }
    }
}

fn startup_timeout(owned: &mut Option<BundledServer>) -> String {
    let message = "timed out waiting for bundled Aleph Desktop IPC startup";
    match owned.as_mut() {
        Some(child) => diagnostic(child, message.into()),
        None => message.into(),
    }
}

fn startup_exit(child: &mut BundledServer, status: ExitStatus) -> String {
    diagnostic(
        child,
        format!("bundled Aleph exited before Desktop IPC was ready ({status})"),
    )
}

fn diagnostic(child: &mut BundledServer, message: String) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let Some(file) = child.stderr.as_mut() else {
        return message;
    };
    // The handle is shared with stderr. Read only after exit.
    if !child.child.try_wait().is_ok_and(|status| status.is_some()) {
        return message;
    }
    let mut bytes = Vec::new();
    let Ok(size) = file.seek(SeekFrom::End(0)) else {
        return message;
    };
    if file
        .seek(SeekFrom::Start(size.saturating_sub(2048)))
        .is_err()
        || file.take(2048).read_to_end(&mut bytes).is_err()
    {
        return message;
    }
    let diagnostics = String::from_utf8_lossy(&bytes);
    if diagnostics.trim().is_empty() {
        message
    } else {
        format!("{message}\n{}", diagnostics.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_distinguishes_verified_network_and_an_unproven_pid() {
        for (verified, expected_error) in [(true, Some(NO_IPC)), (false, None)] {
            let status: Status = serde_json::from_value(serde_json::json!({
                "pid": 123,
                "url": "http://127.0.0.1:18790",
                "endpoint_verified": verified,
            }))
            .unwrap();
            match (status.desktop(), expected_error) {
                (Err(error), Some(expected)) => assert_eq!(error, expected),
                (Ok(None), None) => {}
                _ => panic!("unexpected discovery result"),
            }
        }
    }

    #[test]
    fn discovery_adopts_a_compatible_legacy_desktop_record() {
        let status: Status = serde_json::from_value(serde_json::json!({
            "pid": 123,
            "url": "http://127.0.0.1:19042",
            "desktop_ipc": { "instance_id": "running", "path": "/opt/aleph/desktop.sock" },
        }))
        .unwrap();
        let endpoint = status.desktop().unwrap().unwrap();
        assert_eq!(endpoint.pid, 123);
        assert_eq!(endpoint.path, Path::new("/opt/aleph/desktop.sock"));
        assert_eq!(endpoint.network_url(), Some("http://127.0.0.1:19042"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cold_status_can_outlast_the_http_probe_without_spawning_a_second_core() {
        use aleph_protocol::system_hello::{ClientHello, ProtocolVersion};
        use std::{fs, os::unix::fs::PermissionsExt};

        let profile = tempfile::tempdir().unwrap();
        let binary = profile.path().join("core");
        fs::write(
            &binary,
            r#"#!/bin/sh
[ "$1" = status ] || exit 1
sleep 3
echo '{"pid":123,"endpoint_verified":true}'
"#,
        )
        .unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let hello = HelloParams {
            protocol: ProtocolVersion { major: 1, minor: 0 },
            client: ClientHello {
                name: "aleph-desktop-host-qa".into(),
                version: "1".into(),
                platform: std::env::consts::OS.into(),
                ui_runtime: "nsh".into(),
            },
            features: vec![],
        };
        let mut owned = None;
        assert_eq!(
            ensure(&binary, &mut owned, &hello, || panic!(
                "Core already exists"
            ))
            .await
            .unwrap_err(),
            NO_IPC
        );
        assert!(owned.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "set ALEPH_QA_SERVER to a built aleph-server"]
    async fn bundled_hosts_share_one_ipc_only_child_and_reclaim_no_stop_pipe() {
        use aleph_protocol::system_hello::{ClientHello, ProtocolVersion};
        use std::{fs, net::TcpListener, os::unix::fs::PermissionsExt, process::Command};

        fn quote(path: &Path) -> String {
            format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
        }

        struct StopFixture<'a>(&'a Path);
        impl Drop for StopFixture<'_> {
            fn drop(&mut self) {
                let _ = Command::new(self.0).arg("stop").output();
            }
        }

        struct StopOwned(Option<BundledServer>);
        impl Drop for StopOwned {
            fn drop(&mut self) {
                if let Some(server) = self.0.as_mut() {
                    let _ = server.stop();
                }
            }
        }

        let server = fs::canonicalize(std::env::var_os("ALEPH_QA_SERVER").unwrap()).unwrap();
        let fixture = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let home = fixture.path();
        let port = TcpListener::bind("127.0.0.1:0").unwrap();
        fs::write(
            home.join("config.toml"),
            format!(
                r#"[gateway]
host = "127.0.0.1"
port = {}
[agents]
[[agents.list]]
id = "main"
default = true
name = "Main Agent"
[memory]
enabled = false
[cron]
enabled = false
[heartbeat]
enabled = false
[mcp]
enabled = false
[skills]
enabled = false
"#,
                port.local_addr().unwrap().port()
            ),
        )
        .unwrap();
        let wrapper = home.join("core");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexport HOME={0} ALEPH_HOME={0} TMPDIR={0}\nexec {1} \"$@\"\n",
                quote(home),
                quote(&server)
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let _stop_fixture = StopFixture(&wrapper);
        let hello = HelloParams {
            protocol: ProtocolVersion { major: 1, minor: 0 },
            client: ClientHello {
                name: "aleph-desktop-host-qa".into(),
                version: "1".into(),
                platform: std::env::consts::OS.into(),
                ui_runtime: "nsh".into(),
            },
            features: vec![],
        };
        let (mut first, mut second) = (StopOwned(None), StopOwned(None));
        let (a, b) = tokio::join!(
            ensure(&wrapper, &mut first.0, &hello, || None),
            ensure(&wrapper, &mut second.0, &hello, || None)
        );
        let pid = a.expect("first desktop can connect");
        assert_eq!(b.expect("second desktop can connect"), pid);
        let owners = [&mut first.0, &mut second.0]
            .into_iter()
            .filter_map(|owned| {
                owned
                    .as_mut()
                    .and_then(|child| child.running_pid().unwrap())
            })
            .filter(|child_pid| *child_pid == pid)
            .count();
        assert_eq!(owners, 1);
        assert!(discover(&wrapper)
            .await
            .unwrap()
            .unwrap()
            .network_url()
            .is_none());
        drop((first.0.take(), second.0.take()));

        let mut adopted = None;
        assert_eq!(
            ensure(&wrapper, &mut adopted, &hello, || panic!(
                "Core already exists"
            ))
            .await
            .unwrap(),
            pid
        );
        assert!(adopted.is_none());
        let output = Command::new(&wrapper).arg("stop").output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(discover(&wrapper).await.unwrap().is_none());
    }
}
