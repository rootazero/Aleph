use super::*;
use crate::browser::engine::chromium::{ChromiumChild, ChromiumLaunchSpec};
use crate::runtime::paths::AlephHomeEnvGuard;
use aleph_cdp::{CdpConnection, ConnectOptions, SessionId};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};
use tokio::time::{sleep, timeout};

const HTML: &str = include_str!("../../../../../qa/workbench/fixtures/strategy/index.html");
const SNAPSHOT: &str =
    r#"{"bars":[{"close":"1.00"},{"close":"2.00"},{"close":"3.00"},{"close":"6.00"}]}"#;

fn strategy_input() -> RuntimeInput {
    RuntimeInput {
        instance: "strategy".into(),
        assets: [("index.html".into(), HTML.as_bytes().to_vec())].into(),
        snapshot: SNAPSHOT.as_bytes().to_vec(),
        limits: RuntimeLimits::default(),
    }
}

#[tokio::test]
#[ignore = "requires a dedicated output directory and local managed Chromium"]
async fn application_managed_strategy_probe() {
    let mut probe = Probe::new();
    let support = AppRuntime::support();
    probe.record(
        "support",
        json!({"runnable":support.runnable(), "isolated":support.isolated,
        "offline":support.offline,"bounded":support.bounded,"terminable":support.terminable}),
    );
    assert!(!support.runnable());
    let rejected = matches!(AppRuntime::start(strategy_input()), Err(RuntimeError::Unsupported(actual)) if actual == support);
    probe.record("start", json!({"unsupported":rejected}));
    assert!(rejected);
    probe.record("experiment", json!({"qualified":false,"gaps":["isolation","network_guarantee","resource_limits","descendant_reaping"]}));
    probe.run().await;
}

struct Probe {
    out: PathBuf,
    events: File,
    started: Instant,
}

impl Probe {
    fn new() -> Self {
        let out = PathBuf::from(std::env::var_os("ALEPH_APP_QA_OUT").unwrap());
        fs::create_dir(&out).expect("ALEPH_APP_QA_OUT must be a new directory");
        let out = out.canonicalize().unwrap();
        let events = File::create_new(out.join("events.jsonl")).unwrap();
        Self {
            out,
            events,
            started: Instant::now(),
        }
    }

    fn record(&mut self, event: &str, data: Value) {
        let row =
            json!({"elapsed_us":self.started.elapsed().as_micros(),"event":event,"data":data});
        writeln!(self.events, "{row}").unwrap();
        self.events.sync_data().unwrap();
    }

    async fn run(&mut self) {
        let binary = PathBuf::from(std::env::var_os("ALEPH_BROWSER_LIVE_CHROME_PATH").unwrap());
        assert!(binary.is_absolute() && binary.is_file());
        let workspace = tempfile::tempdir_in(&self.out).unwrap();
        let _home = AlephHomeEnvGuard::acquire_and_set(workspace.path());
        let proxy = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let spec = ChromiumLaunchSpec {
            binary,
            user_data_dir: workspace.path().join("profile"),
            headless: true,
            proxy: Some(format!("http://{}", proxy.local_addr().unwrap())),
            extra_args: [
                "--proxy-bypass-list=<-loopback>",
                "--disable-quic",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-extensions",
                "--disable-sync",
                "--host-resolver-rules=MAP * ~NOTFOUND",
            ]
            .map(str::to_owned)
            .to_vec(),
        };
        let startup = Duration::from_millis(RuntimeLimits::default().startup_ms);
        let browser = timeout(startup, ChromiumChild::spawn(&spec, "strategy-qa", startup))
            .await
            .unwrap()
            .unwrap();
        let endpoint = browser.endpoint().ws_url.clone();
        let mut owner = Owner(Some(browser.into_child_handle()));
        self.record("browser", json!({"pid":owner.0.as_ref().unwrap().id()}));
        let result = timeout(
            Duration::from_secs(15),
            self.exercise(&endpoint, &mut owner),
        )
        .await;
        let forced = owner.stop().unwrap();
        workspace.close().unwrap();
        self.record(
            "cleanup",
            json!({"forced_on_timeout":forced,"workspace_removed":true}),
        );
        result.expect("managed strategy probe timed out");
    }

    async fn exercise(&mut self, endpoint: &str, owner: &mut Owner) {
        let cdp = CdpConnection::connect(endpoint, ConnectOptions::default())
            .await
            .unwrap();
        let version = cdp
            .call(None, "Browser.getVersion", json!({}))
            .await
            .unwrap();
        self.record(
            "version",
            json!({"product":version["product"],"protocol":version["protocolVersion"]}),
        );
        let target = cdp
            .call(None, "Target.createTarget", json!({"url":"about:blank"}))
            .await
            .unwrap();
        let attached = cdp
            .call(
                None,
                "Target.attachToTarget",
                json!({"targetId":target["targetId"],"flatten":true}),
            )
            .await
            .unwrap();
        let page = Page {
            cdp: &cdp,
            session: SessionId(attached["sessionId"].as_str().unwrap().into()),
        };
        let mut events = cdp.events();
        page.call("Page.enable", json!({})).await;
        page.call("Runtime.enable", json!({})).await;
        page.call(
            "Network.emulateNetworkConditions",
            json!({"offline":true,"latency":0,"downloadThroughput":0,"uploadThroughput":0}),
        )
        .await;
        page.call("Fetch.enable", json!({"patterns":[{"urlPattern":"*"}]}))
            .await;
        let mut denied = 0;
        let monitor = async {
            loop {
                let event = events.next().await.expect("CDP closed before stall signal");
                assert_eq!(events.lagged(), 0);
                if event.session.as_ref() != Some(&page.session) {
                    continue;
                }
                match event.method.as_str() {
                    "Fetch.requestPaused" => {
                        denied += 1;
                        page.call("Fetch.failRequest",json!({"requestId":event.params["requestId"],"errorReason":"BlockedByClient"})).await;
                    }
                    "Runtime.consoleAPICalled" if event.params["args"][0]["value"] == "qa-busy" => {
                        break
                    }
                    _ => {}
                }
            }
        };
        let scenario = async {
            self.interact(&page).await;
            self.record("stall_requested", json!({"max_ms":500}));
            let busy = page.eval(
                "console.log('qa-busy'); {const end=performance.now()+500; while(performance.now()<end){} }",
            );
            assert!(timeout(Duration::from_millis(100), busy).await.is_err());
        };
        // Require both the renderer's start signal and a missed response deadline.
        tokio::join!(monitor, scenario);
        let forced = owner.stop().unwrap();
        let repeat = owner.stop().unwrap();
        self.record(
            "force_stop",
            json!({"stall_signal":true,"missed_deadline_ms":100,"reaped":forced,"repeat":repeat}),
        );
        self.record("requests", json!({"denied":denied}));
        assert!(forced && !repeat);
        assert_eq!(denied, 0);
    }

    async fn interact(&mut self, page: &Page<'_>) {
        let tree = page.call("Page.getFrameTree", json!({})).await;
        let head = format!(
            r#"<head>
            <meta http-equiv="Content-Security-Policy"
                  content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'">
            <script>globalThis.snapshot={SNAPSHOT}</script>"#
        );
        let html = HTML.replacen("<head>", &head, 1);
        page.call(
            "Page.setDocumentContent",
            json!({"frameId":tree["frameTree"]["frame"]["id"],"html":html}),
        )
        .await;
        page.call("Page.bringToFront", json!({})).await;
        page.eval("document.getElementById('period').focus()").await;
        let before = self.capture(page, "before.png", 3, "3.66666667").await;
        for kind in ["rawKeyDown", "keyUp"] {
            page.call("Input.dispatchKeyEvent",json!({"type":kind,"key":"ArrowRight","code":"ArrowRight","windowsVirtualKeyCode":39})).await;
        }
        let after = self.capture(page, "after.png", 4, "3").await;
        assert_ne!(before, after, "unchanged screenshot");
        page.eval("document.getElementById('period').blur(); globalThis.ticks=0; setInterval(()=>++globalThis.ticks, 25)").await;
        sleep(Duration::from_millis(250)).await;
        page.lifecycle("frozen").await;
        let frozen = page.ticks().await;
        sleep(Duration::from_millis(400)).await;
        let paused = page.ticks().await;
        self.record("pause", json!({"begin":frozen,"end":paused}));
        assert!(frozen > 0 && frozen == paused);
        page.lifecycle("active").await;
        sleep(Duration::from_millis(400)).await;
        let resumed = page.ticks().await;
        self.record("resume", json!({"ticks":resumed}));
        assert!(resumed > paused);
    }

    async fn capture(&mut self, page: &Page<'_>, name: &str, period: u64, mean: &str) -> Vec<u8> {
        let state = page.eval("({period: Number(document.querySelector('#period').value),mean:document.querySelector('#mean').textContent})").await;
        let shot = page
            .call("Page.captureScreenshot", json!({"format":"png"}))
            .await;
        let png = STANDARD.decode(shot["data"].as_str().unwrap()).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        File::create_new(self.out.join(name))
            .unwrap()
            .write_all(&png)
            .unwrap();
        self.record("frame", json!({"png":name,"state":state}));
        assert_eq!(state, json!({"period":period,"mean":mean}));
        png
    }
}

struct Page<'a> {
    cdp: &'a CdpConnection,
    session: SessionId,
}

impl Page<'_> {
    async fn call(&self, method: &str, params: Value) -> Value {
        self.cdp
            .call(Some(&self.session), method, params)
            .await
            .unwrap()
    }

    async fn eval(&self, expression: &'static str) -> Value {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({"expression":expression,"returnByValue":true}),
            )
            .await;
        assert!(result.get("exceptionDetails").is_none(), "{result}");
        result["result"]["value"].clone()
    }

    async fn lifecycle(&self, state: &str) {
        self.call("Page.setWebLifecycleState", json!({"state":state}))
            .await;
    }

    async fn ticks(&self) -> u64 {
        self.eval("globalThis.ticks").await.as_u64().unwrap()
    }
}

// Keep the actual child handle so a successful wait, not a closed CDP socket, proves exit.
struct Owner(Option<Child>);

impl Owner {
    fn stop(&mut self) -> std::io::Result<bool> {
        let Some(child) = self.0.as_mut() else {
            return Ok(false);
        };
        let running = child.try_wait()?.is_none();
        if running {
            child.kill()?;
            let deadline = Instant::now() + Duration::from_secs(2);
            while child.try_wait()?.is_none() {
                if Instant::now() >= deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "browser was not reaped",
                    ));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.0 = None;
        Ok(running)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Err(error) = self.stop() {
            eprintln!("managed probe cleanup failed: {error}");
        }
    }
}
