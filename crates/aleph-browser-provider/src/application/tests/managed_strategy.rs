use super::*;
use crate::browser::engine::chromium::{ChromiumChild, ChromiumLaunchSpec};
use crate::runtime::paths::AlephHomeEnvGuard;
use aleph_cdp::{CdpConnection, ConnectOptions, SessionId};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures::FutureExt;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::future::Future;
use std::io::Write;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::process::Child;
use std::time::{Duration, Instant};
use tokio::time::{sleep, timeout};

const STALL_MS: u64 = 3000;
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
        // An external process must supervise synchronous PendingChromium::drop during startup.
        self.record(
            "launch",
            json!({"test_pid":std::process::id(),"startup_budget_ms":startup.as_millis()}),
        );
        let launched = timeout(startup, ChromiumChild::spawn(&spec, "strategy-qa", startup)).await;
        let browser = match launched {
            Ok(Ok(browser)) => browser,
            failure => {
                let reason = if failure.is_err() {
                    "startup_timeout"
                } else {
                    "launch_failed"
                };
                self.record("force_stop", json!({"executed":false,"reason":reason}));
                self.record("requests", json!({"complete":false,"denied":null}));
                self.record(
                    "cleanup",
                    json!({"workspace_removed":workspace.close().is_ok(),"reaped":null}),
                );
                panic!("{reason}");
            }
        };
        let endpoint = browser.endpoint().ws_url.clone();
        let mut owner = Owner(Some(browser.into_child_handle()));
        self.record("browser", json!({"pid":owner.0.as_ref().unwrap().id()}));
        let mut denied = 0;
        let result = timeout(
            Duration::from_secs(15),
            AssertUnwindSafe(self.exercise(&endpoint, &mut denied)).catch_unwind(),
        )
        .await;
        let (progress, stalled, reason) = match &result {
            Ok(Ok((progress, true))) => (*progress, true, None),
            Ok(Ok((progress, false))) => (*progress, false, Some("response_before_deadline")),
            Ok(Err(_)) => (false, false, Some("scenario_panicked")),
            Err(_) => (false, false, Some("scenario_timeout")),
        };
        let stop_us = self.started.elapsed().as_micros();
        let forced = owner.stop();
        let repeat = owner.stop();
        let stopped = matches!(forced, Ok(true)) && matches!(repeat, Ok(false));
        self.record(
            "force_stop",
            json!({"executed":stalled,"reason":reason,"stop_us":stop_us,
            "reaped":forced.ok(),"repeat":repeat.ok()}),
        );
        self.record(
            "requests",
            json!({"complete":matches!(result,Ok(Ok(_))),"denied":denied}),
        );
        drop(owner);
        let removed = workspace.close();
        self.record(
            "cleanup",
            json!({"workspace_removed":removed.is_ok(),"stop_verified":stopped}),
        );
        if let Ok(Err(panic)) = result {
            std::panic::resume_unwind(panic);
        }
        removed.unwrap();
        assert!(stalled && stopped, "controlled stop failed: {reason:?}");
        assert_eq!(denied, 0);
        assert!(
            progress,
            "pause or resume did not meet the counter criteria"
        );
    }

    async fn exercise(&mut self, endpoint: &str, denied: &mut usize) -> (bool, bool) {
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
        let (signal, received) = tokio::sync::oneshot::channel();
        let monitor = async {
            let mut signal = Some(signal);
            loop {
                let event = events.next().await.expect("CDP closed during experiment");
                assert_eq!(events.lagged(), 0);
                if event.session.as_ref() != Some(&page.session) {
                    continue;
                }
                match event.method.as_str() {
                    "Fetch.requestPaused" => {
                        *denied += 1;
                        page.call("Fetch.failRequest",json!({"requestId":event.params["requestId"],"errorReason":"BlockedByClient"})).await;
                    }
                    "Runtime.consoleAPICalled" if event.params["args"][0]["value"] == "qa-busy" => {
                        signal
                            .take()
                            .unwrap()
                            .send(tokio::time::Instant::now())
                            .unwrap();
                    }
                    _ => {}
                }
            }
        };
        let scenario = async {
            let progress = self.interact(&page).await;
            let deadline_ms = RuntimeLimits::default().unresponsive_ms;
            let expression = format!(
                "console.log('qa-busy'); {{const end=performance.now()+{STALL_MS}; while(performance.now()<end){{}} }}"
            );
            self.record("stall_requested", json!({"max_ms":STALL_MS}));
            let reply = cdp
                .start_call(
                    Some(&page.session),
                    "Runtime.evaluate",
                    json!({"expression":expression}),
                )
                .unwrap();
            let signal = async {
                let at = received.await.unwrap();
                self.record(
                    "stall_signal",
                    json!({"received_us":at.into_std().duration_since(self.started).as_micros()}),
                );
                at
            };
            let missed = missed_response(Duration::from_millis(deadline_ms), signal, reply).await;
            self.record(
                "stall_deadline",
                json!({"missed":missed,"deadline_ms":deadline_ms}),
            );
            (progress, missed)
        };
        tokio::select! {
            biased;
            () = monitor => unreachable!(),
            outcome = scenario => outcome,
        }
    }

    async fn interact(&mut self, page: &Page<'_>) -> bool {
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
        page.lifecycle("active").await;
        let active = Instant::now();
        let budget = Duration::from_secs(3);
        let mut visibility = Value::Null;
        let mut last_ticks = None;
        let observed = timeout(budget, async {
            page.call("Page.bringToFront", json!({})).await;
            visibility = page.eval("document.visibilityState").await;
            poll_progress(paused, || page.ticks(), &mut last_ticks).await;
        })
        .await;
        let elapsed = active.elapsed();
        let progressed = observed.is_ok() && elapsed <= budget;
        self.record(
            "resume",
            json!({
                "ticks":last_ticks,"visibility":visibility,"timed_out":!progressed,
                "first_progress_us":progressed.then_some(elapsed.as_micros()),
                "elapsed_us":elapsed.as_micros(),"budget_ms":budget.as_millis()
            }),
        );
        frozen > 0 && frozen == paused && progressed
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

async fn poll_progress<F: Future<Output = u64>>(
    paused: u64,
    mut sample: impl FnMut() -> F,
    last: &mut Option<u64>,
) {
    loop {
        let ticks = sample().await;
        *last = Some(ticks);
        if ticks > paused {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
}

async fn missed_response<T, E: std::fmt::Debug>(
    budget: Duration,
    signal: impl Future<Output = tokio::time::Instant>,
    reply: impl Future<Output = Result<T, E>>,
) -> bool {
    let reply = async {
        reply.await.expect("lost CDP response during stall");
    };
    tokio::pin!(reply);
    let start = tokio::select! {
        biased;
        at = signal => at,
        () = &mut reply => return false,
    };
    tokio::select! {
        biased;
        () = reply => false,
        () = tokio::time::sleep_until(start + budget) => true,
    }
}

#[tokio::test]
async fn application_resume_requires_progress_and_retries_unchanged_ticks() {
    let mut samples = [10, 10, 11].into_iter();
    let mut last = None;
    timeout(
        Duration::from_secs(2),
        poll_progress(
            10,
            || std::future::ready(samples.next().unwrap()),
            &mut last,
        ),
    )
    .await
    .unwrap();
    assert_eq!(last, Some(11));
    let stalled = timeout(
        Duration::from_millis(20),
        poll_progress(10, || std::future::ready(10), &mut last),
    )
    .await;
    assert!(stalled.is_err());
    assert_eq!(last, Some(10));
}

#[tokio::test]
async fn application_stall_deadline_excludes_time_waiting_for_signal() {
    async fn replied_after(ms: u64) -> Result<(), ()> {
        sleep(Duration::from_millis(ms)).await;
        Ok(())
    }
    let budget = Duration::from_millis(RuntimeLimits::default().unresponsive_ms);
    assert_eq!(budget, Duration::from_secs(2));
    assert!(
        !missed_response(
            budget,
            async { tokio::time::Instant::now() },
            replied_after(150),
        )
        .await
    );
    let signal = async {
        sleep(Duration::from_millis(30)).await;
        tokio::time::Instant::now()
    };
    assert!(!missed_response(Duration::from_millis(20), signal, replied_after(40),).await);
    let start = tokio::time::Instant::now();
    let short = Duration::from_millis(5);
    assert!(
        missed_response(
            short,
            async { start },
            std::future::pending::<Result<(), ()>>()
        )
        .await
    );
    assert!(start.elapsed() >= short);
}

#[tokio::test]
async fn application_stall_reply_before_signal_or_ready_at_deadline_is_not_a_miss() {
    let budget = Duration::from_millis(10);
    assert!(!missed_response(budget, std::future::pending(), async { Ok::<_, ()>(()) }).await);
    let expired = tokio::time::Instant::now() - budget;
    assert!(!missed_response(budget, async { expired }, async { Ok::<_, ()>(()) }).await);
}

#[tokio::test]
#[should_panic(expected = "lost CDP response during stall")]
async fn application_stall_transport_error_is_not_a_miss() {
    let budget = Duration::from_millis(10);
    let expired = tokio::time::Instant::now() - budget;
    let (sender, reply) = tokio::sync::oneshot::channel::<()>();
    drop(sender);
    missed_response(budget, async { expired }, reply).await;
}
