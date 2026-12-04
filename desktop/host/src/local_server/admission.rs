//! Compatibility admission only; HTTP documents do not authenticate the peer.

use aleph_protocol::gateway_probe::{
    Health, Readiness, ReadinessPhase, PANEL_SHELL_HEADER, PANEL_SHELL_NSH_V1,
};
use reqwest::{Client, StatusCode};
use serde::de::DeserializeOwned;

use super::{port_open, DAEMON_HOST, POLL_INTERVAL, PROBE_TIMEOUT, READY_TIMEOUT};

const MAX_DOCUMENT_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Admission {
    Free,
    Ready,
    Booting,
    UnsupportedPanel,
    Incompatible,
}

fn loopback_client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(PROBE_TIMEOUT)
        .build()
}

async fn probe(client: &Client, port: u16) -> Admission {
    match port_open(port).await {
        Some(false) => Admission::Free,
        Some(true) => read_admission(client, port)
            .await
            .unwrap_or(Admission::Incompatible),
        None => Admission::Incompatible,
    }
}

const INCOMPATIBLE: &str = "cannot establish compatible local Gateway readiness";
const UNSUPPORTED_PANEL: &str = "The local Gateway does not advertise an NSH-compatible Panel. \
If an older Aleph app is running this Gateway, choose ‘Quit & Stop Aleph’ there, \
then retry here. Your existing Aleph data directory is reused.";

pub(super) async fn ensure(
    port: u16,
    start: impl AsyncFnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let client = loopback_client().map_err(|_| "could not initialize local Gateway probe")?;
    match probe(&client, port).await {
        Admission::Ready => return Ok(()),
        Admission::UnsupportedPanel => return Err(UNSUPPORTED_PANEL.to_owned()),
        Admission::Incompatible => return Err(INCOMPATIBLE.to_owned()),
        Admission::Free => start().await?,
        Admission::Booting => {}
    }
    tokio::time::timeout(READY_TIMEOUT, async {
        loop {
            match probe(&client, port).await {
                Admission::Ready => return Ok(()),
                Admission::UnsupportedPanel => return Err(UNSUPPORTED_PANEL.to_owned()),
                Admission::Incompatible => return Err(INCOMPATIBLE.to_owned()),
                Admission::Free | Admission::Booting => tokio::time::sleep(POLL_INTERVAL).await,
            }
        }
    })
    .await
    .map_err(|_| "compatible local Gateway did not become ready in time".to_owned())?
}

async fn read_admission(client: &Client, port: u16) -> Option<Admission> {
    let health = read_health(client, port).await?;
    let (status, supports_panel, readiness) = document::<Readiness>(client, port, "/ready").await?;
    if readiness.version != health.version {
        return None;
    }
    match (status, readiness.ready, readiness.phase) {
        (StatusCode::OK, true, ReadinessPhase::Complete) => Some(if supports_panel {
            Admission::Ready
        } else {
            Admission::UnsupportedPanel
        }),
        (StatusCode::SERVICE_UNAVAILABLE, false, ReadinessPhase::Booting) => {
            Some(Admission::Booting)
        }
        _ => None,
    }
}

#[cfg(any(unix, windows))]
pub(super) async fn current_instance() -> Result<String, String> {
    let client = loopback_client().map_err(|_| "could not initialize local Gateway probe")?;
    read_health(&client, super::DAEMON_PORT)
        .await
        .map(|health| health.instance_id)
        .ok_or_else(|| INCOMPATIBLE.to_owned())
}

async fn read_health(client: &Client, port: u16) -> Option<Health> {
    let (status, _, health) = document::<Health>(client, port, "/health").await?;
    (status == StatusCode::OK
        && !health.version.trim().is_empty()
        && !health.instance_id.trim().is_empty()
        && health.uptime_secs >= 0)
        .then_some(health)
}

async fn document<T: DeserializeOwned>(
    client: &Client,
    port: u16,
    path: &str,
) -> Option<(StatusCode, bool, T)> {
    let mut response = client
        .get(format!("http://{DAEMON_HOST}:{port}{path}"))
        .send()
        .await
        .ok()?;
    let status = response.status();
    let supports_panel = response
        .headers()
        .get(PANEL_SHELL_HEADER)
        .is_some_and(|version| version == PANEL_SHELL_NSH_V1);
    if !matches!(status, StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE)
        || response
            .content_length()
            .is_some_and(|length| length > MAX_DOCUMENT_BYTES as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_DOCUMENT_BYTES - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some((status, supports_panel, serde_json::from_slice(&body).ok()?))
}

#[cfg(test)]
mod tests {
    use super::{
        ensure, loopback_client, probe, Admission, PANEL_SHELL_HEADER, PANEL_SHELL_NSH_V1,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    const HEALTH: &str = r#"{"status":"ok","version":"1.2.3","instance_id":"test-id","started_at_unix":123,"uptime_secs":3}"#;
    const READY: &str = r#"{"ready":true,"phase":"complete","version":"1.2.3"}"#;
    const BOOTING: &str = r#"{"ready":false,"phase":"booting","version":"1.2.3"}"#;

    async fn observe(health: String, readiness: String) -> Admission {
        with_listener(health, [readiness], async |port| {
            probe(&loopback_client().unwrap(), port).await
        })
        .await
    }

    async fn with_listener<T, const N: usize>(
        health: String,
        readiness: [String; N],
        use_listener: impl AsyncFnOnce(u16) -> T,
    ) -> T {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut ready_reads = 0;
            loop {
                let (peer, _) = listener.accept().await.unwrap();
                let mut peer = BufReader::new(peer);
                let mut request = String::new();
                if peer.read_line(&mut request).await.unwrap() == 0 {
                    continue;
                }
                let response = match request.split_whitespace().nth(1) {
                    Some("/health") => &health,
                    Some("/ready") => {
                        let response = &readiness[ready_reads.min(N - 1)];
                        ready_reads += 1;
                        response
                    }
                    _ => panic!("unexpected probe request: {request:?}"),
                };
                loop {
                    let mut header = String::new();
                    let n = peer.read_line(&mut header).await.unwrap();
                    assert!(n > 0);
                    if header == "\r\n" {
                        break;
                    }
                }
                let _ = peer.get_mut().write_all(response.as_bytes()).await;
            }
        });
        let result = use_listener(port).await;
        server.abort();
        let _ = server.await;
        result
    }

    fn reply(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{PANEL_SHELL_HEADER}: {PANEL_SHELL_NSH_V1}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[tokio::test]
    async fn compatible_documents_distinguish_ready_from_booting() {
        for (status, body, expected) in [
            ("200 OK", READY, Admission::Ready),
            ("503 Service Unavailable", BOOTING, Admission::Booting),
        ] {
            assert_eq!(
                observe(reply("200 OK", HEALTH), reply(status, body)).await,
                expected
            );
        }
    }

    #[tokio::test]
    async fn a_legacy_panel_is_refused_without_replacing_the_listener() {
        let legacy = reply("200 OK", READY).replace(
            &format!("{PANEL_SHELL_HEADER}: {PANEL_SHELL_NSH_V1}\r\n"),
            "",
        );
        with_listener(reply("200 OK", HEALTH), [legacy], async |port| {
            let error = ensure(port, async || panic!("legacy listener was replaced"))
                .await
                .expect_err("the old Panel cannot use the NSH bridge");
            assert!(error.contains("Quit & Stop Aleph"), "{error}");
        })
        .await;
    }

    #[tokio::test]
    async fn booting_listener_becomes_ready_without_launch() {
        with_listener(
            reply("200 OK", HEALTH),
            [
                reply("503 Service Unavailable", BOOTING),
                reply("200 OK", READY),
            ],
            async |port| {
                ensure(port, async || panic!("existing listener was replaced"))
                    .await
                    .unwrap();
            },
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "requires an already running QA-owned production Gateway on a non-default loopback port"]
    async fn accepts_owned_production_gateway_without_launch() {
        let port = std::env::var("ALEPH_GATEWAY_ADMISSION_QA_PORT")
            .unwrap()
            .parse::<u16>()
            .unwrap();
        assert!(port != 0 && port != super::super::DAEMON_PORT);
        ensure(port, async || panic!("the QA Gateway was replaced"))
            .await
            .unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires the locally assembled macOS aleph-server sibling; starts only a private foreground process"]
    async fn cold_start_admits_and_reaps_owned_bundled_gateway() {
        owned_foreground_cold_start(false).await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires a newly assembled macOS server with the startup policy"]
    async fn bundled_only_cold_start_without_network_denial() {
        owned_foreground_cold_start(true).await;
    }

    #[cfg(target_os = "macos")]
    async fn owned_foreground_cold_start(bundled_only: bool) {
        use std::process::Stdio;
        use std::time::Duration;
        use tokio::process::Command;

        let server = std::path::PathBuf::from(
            std::env::var_os("ALEPH_GATEWAY_COLD_QA_BINARY").expect("provide the bundled server"),
        );
        let server = server.canonicalize().unwrap();
        assert!(server.ends_with("Contents/MacOS/aleph-server"));
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config.toml");
        let listener = TcpListener::bind((super::DAEMON_HOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_ne!(port, super::super::DAEMON_PORT);
        std::fs::write(
            &config,
            format!(
                "[gateway]\nhost = \"127.0.0.1\"\nport = {port}\n\
                 [agents]\n[[agents.list]]\nid = \"main\"\ndefault = true\nname = \"Cold-start QA\"\n\
                 [memory]\nenabled = false\n[memory.dreaming]\nenabled = false\n\
                 [cron]\nenabled = false\n[heartbeat]\nenabled = false\n\
                 [mcp]\nenabled = false\n[acp]\nenabled = false\n"
            ),
        )
        .unwrap();
        let log_path = std::path::PathBuf::from(
            std::env::var_os("ALEPH_GATEWAY_COLD_QA_LOG").expect("provide a new Gateway log path"),
        );
        let log = std::fs::File::create_new(&log_path).unwrap();
        let mut child = None;
        drop(listener);
        let admission = ensure(port, async || {
            let mut command = if bundled_only {
                let mut command = Command::new(&server);
                command.arg("--bundled-content-only");
                command
            } else {
                // Disable external content fetches; exercise the real embedded fallback.
                let mut command = Command::new("/usr/bin/sandbox-exec");
                command
                    .args(["-p", "(version 1) (allow default) (deny network-outbound)"])
                    .arg(&server);
                command
            };
            child = Some(
                command
                    .arg("--config")
                    .arg(&config)
                    .args(["--bind", "127.0.0.1", "--port", &port.to_string(), "start"])
                    .env_clear()
                    .env("HOME", root.path())
                    .env("ALEPH_HOME", root.path())
                    .env("TMPDIR", root.path())
                    .current_dir(root.path())
                    .stdin(Stdio::null())
                    .stdout(log.try_clone().unwrap())
                    .stderr(log)
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| format!("could not start owned Gateway: {e}"))?,
            );
            Ok(())
        })
        .await;

        let mut child = child.expect("cold admission must start a Gateway");
        let pid = child.id().unwrap().to_string();
        let selector = format!("-iTCP@127.0.0.1:{port}");
        let owns_listener = Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-p", &pid, &selector, "-sTCP:LISTEN", "-t"])
            .output()
            .await
            .is_ok_and(|r| r.status.success() && r.stdout == format!("{pid}\n").as_bytes());
        // Only the original, still-unreaped Child PID can receive this signal.
        let before_shutdown = child.try_wait().unwrap();
        let signaled = before_shutdown.is_none()
            && Command::new("/bin/kill")
                .args(["-TERM", &pid])
                .status()
                .await
                .is_ok_and(|status| status.success());
        let exit = tokio::time::timeout(Duration::from_secs(30), child.wait()).await;
        let natural = matches!(&exit, Ok(Ok(status)) if status.success());
        if !matches!(&exit, Ok(Ok(_))) {
            child.kill().await.unwrap();
        }
        let port_closed = super::port_open(port).await == Some(false);
        if admission.is_err() || !natural || !signaled {
            eprintln!(
                "owned Child before shutdown: {before_shutdown:?}; owns listener: {owns_listener}; \
                 TERM sent: {signaled}; exit: {exit:?}; port closed: {port_closed}"
            );
            let logs = root.path().join("logs");
            if let Ok(entries) = std::fs::read_dir(logs) {
                use std::io::{self, Read};
                let mut diagnostic =
                    std::fs::File::create_new(log_path.with_extension("trace")).unwrap();
                for entry in entries.flatten().filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("aleph-server.log.")
                }) {
                    if let Ok(file) = std::fs::File::open(entry.path()) {
                        io::copy(&mut file.take(256 * 1024), &mut diagnostic).unwrap();
                    }
                }
            }
        }
        let path = root.path().to_owned();
        let embedded_skill_manifest = path.join("skills/manifest.json").is_file();
        let embedded_plugin_cache = path.join("plugins/cache/aleph-official").is_dir();
        let official_checkout_created = ["aleph-skills-checkout", "aleph-plugins-checkout"]
            .iter()
            .any(|name| path.join("cache").join(name).exists());
        root.close().unwrap();
        assert!(!path.exists());
        admission.unwrap();
        assert!(
            owns_listener,
            "started process did not own the admitted listener"
        );
        assert!(signaled && natural, "owned process did not exit cleanly");
        assert!(port_closed, "owned listener did not close");
        if bundled_only {
            assert!(embedded_skill_manifest && embedded_plugin_cache);
            assert!(!official_checkout_created);
        }
    }

    #[tokio::test]
    async fn unknown_listener_is_refused_without_launch() {
        with_listener(
            reply("200 OK", "{}"),
            [reply("200 OK", READY)],
            async |port| {
                assert!(
                    ensure(port, async || panic!("unknown listener was replaced"))
                        .await
                        .is_err()
                );
            },
        )
        .await;
    }

    #[tokio::test]
    async fn same_status_is_not_enough_and_errors_fail_closed() {
        for (health, ready) in [
            (reply("200 OK", "{}"), reply("200 OK", READY)),
            (reply("200 OK", HEALTH), reply("200 OK", "{}")),
            (reply("200 OK", HEALTH), reply("200 OK", BOOTING)),
            (
                reply("200 OK", HEALTH),
                reply("503 Service Unavailable", READY),
            ),
            (
                reply("200 OK", HEALTH),
                reply("200 OK", &READY.replace("complete", "booting")),
            ),
            (
                reply("200 OK", HEALTH),
                reply("200 OK", &READY.replace("1.2.3", "2.3.4")),
            ),
            (
                reply("200 OK", &HEALTH.replace("test-id", " ")),
                reply("200 OK", READY),
            ),
            (
                reply("200 OK", HEALTH),
                reply("200 OK", &format!("{READY}{}", " ".repeat(4096))),
            ),
            (
                reply("200 OK", HEALTH),
                "HTTP/1.1 200 OK\r\nContent-Length: 300\r\nConnection: close\r\n\r\n{}".to_owned(),
            ),
        ] {
            assert_eq!(observe(health, ready).await, Admission::Incompatible);
        }
    }

    #[tokio::test]
    async fn chunked_body_is_bounded_without_a_content_length() {
        let head = format!(
            "HTTP/1.1 200 OK\r\n{PANEL_SHELL_HEADER}: {PANEL_SHELL_NSH_V1}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        let valid = format!("{head}{:x}\r\n{READY}\r\n0\r\n\r\n", READY.len());
        assert_eq!(
            observe(reply("200 OK", HEALTH), valid).await,
            Admission::Ready
        );
        let oversized = format!(
            "{head}2000\r\n{READY}{}\r\n0\r\n\r\n",
            " ".repeat(8192 - READY.len())
        );
        assert_eq!(
            observe(reply("200 OK", HEALTH), oversized).await,
            Admission::Incompatible
        );
    }
}
