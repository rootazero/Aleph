use std::path::Path;
use std::time::Duration;

use aleph_browser_provider_ipc::config::{BrowserSystemConfig, BrowserType};
use aleph_browser_provider_ipc::MAX_TRANSFER_BYTES;
use aleph_cdp::{CdpConnection, ConnectOptions, SessionId};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::browser::chromium_resolve;
use crate::browser::engine::chromium::{ChromiumChild, ChromiumLaunchSpec};
use crate::browser::network_policy::BrowserSsrfGuard;
use crate::browser::BrowserError;

const DOCUMENT: &str = "https://aleph-render.invalid/document";
const MAX_HTML_BYTES: u64 = 8 * 1024 * 1024;
const MAX_RESOURCE_BYTES: usize = 8 * 1024 * 1024;
const CSP: &str = "default-src 'none'; style-src 'unsafe-inline' http: https:; img-src data: http: https:; font-src data: http: https:; base-uri 'none'; form-action 'none'";

pub(crate) async fn render(
    settings: &BrowserSystemConfig,
    html: &Path,
    output: &Path,
    timeout_ms: u64,
) -> Result<(), BrowserError> {
    let budget = Duration::from_millis(timeout_ms);
    tokio::time::timeout(budget, render_inner(settings, html, output, budget))
        .await
        .map_err(|_| BrowserError::Timeout(timeout_ms))?
}

async fn render_inner(
    settings: &BrowserSystemConfig,
    html: &Path,
    output: &Path,
    budget: Duration,
) -> Result<(), BrowserError> {
    let mut source = Vec::new();
    tokio::fs::File::open(html)
        .await?
        .take(MAX_HTML_BYTES + 1)
        .read_to_end(&mut source)
        .await?;
    if source.len() as u64 > MAX_HTML_BYTES {
        return Err(failed("HTML exceeds the render input limit"));
    }
    let binary =
        chromium_resolve::resolve_binary(&settings.runtime, &BrowserType::Chromium, None).await?;
    let workspace = tempfile::tempdir()?;
    // Reserve a local endpoint with no proxy implementation. The only remote
    // requests in the session go through the policy-checked Fetch handler.
    let closed_proxy = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let spec = ChromiumLaunchSpec {
        binary: binary.path,
        user_data_dir: workspace.path().join("chromium"),
        headless: true,
        proxy: Some(format!("http://{}", closed_proxy.local_addr()?)),
        extra_args: [
            "--proxy-bypass-list=<-loopback>",
            "--disable-quic",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-extensions",
            "--disable-sync",
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
        ]
        .map(str::to_owned)
        .to_vec(),
    };
    let session = format!("render-{}", uuid::Uuid::new_v4());
    let child = RenderChild(Some(ChromiumChild::spawn(&spec, &session, budget).await?));
    let browser = child.0.as_ref().expect("active render browser");
    let cdp = CdpConnection::connect(&browser.endpoint().ws_url, ConnectOptions::default())
        .await
        .map_err(failed)?;
    let target = cdp
        .call(None, "Target.createTarget", json!({"url": "about:blank"}))
        .await
        .map_err(failed)?;
    let target_id = field(&target, "targetId")?;
    let target = cdp
        .call(
            None,
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
        )
        .await
        .map_err(failed)?;
    let session = SessionId(field(&target, "sessionId")?.to_owned());
    let guard = BrowserSsrfGuard::new(settings.policy.clone());
    cdp.call(Some(&session), "Page.enable", json!({}))
        .await
        .map_err(failed)?;
    cdp.call(
        Some(&session),
        "Emulation.setScriptExecutionDisabled",
        json!({"value": true}),
    )
    .await
    .map_err(failed)?;
    cdp.call(
        Some(&session),
        "Fetch.enable",
        json!({"patterns": [{"urlPattern": "*"}]}),
    )
    .await
    .map_err(failed)?;
    let mut events = cdp.events();
    let (loaded, ready) = tokio::sync::oneshot::channel();
    let intercept = async {
        let mut source = Some(source);
        let mut loaded = Some(loaded);
        while let Some(event) = events.next().await {
            if events.lagged() != 0 {
                return Err(failed("render event stream overflowed"));
            }
            if event.session.as_ref() != Some(&session) {
                continue;
            }
            match event.method.as_str() {
                "Fetch.requestPaused" => {
                    handle_request(&cdp, &session, &guard, &event.params, &mut source).await?
                }
                "Page.loadEventFired" if source.is_none() => {
                    if let Some(loaded) = loaded.take() {
                        let _ = loaded.send(());
                    }
                }
                _ => {}
            }
        }
        Err(failed("render event stream closed"))
    };
    let print = async {
        let navigation = cdp
            .call(Some(&session), "Page.navigate", json!({"url": DOCUMENT}))
            .await
            .map_err(failed)?;
        if let Some(error) = navigation.get("errorText").and_then(Value::as_str) {
            return Err(failed(error));
        }
        ready.await.map_err(failed)?;
        write_pdf(&cdp, &session, output).await
    };
    let result = tokio::select! {
        result = intercept => result,
        result = print => result,
    };
    if result.is_ok() {
        // Give Chromium a chance to shut down its renderer children cleanly.
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            cdp.call(None, "Browser.close", json!({})),
        )
        .await;
    }
    result
}

async fn handle_request(
    cdp: &CdpConnection,
    session: &SessionId,
    guard: &BrowserSsrfGuard,
    params: &Value,
    source: &mut Option<Vec<u8>>,
) -> Result<(), BrowserError> {
    let id = field(params, "requestId")?;
    let request = &params["request"];
    let url = field(request, "url")?;
    let resource_type = field(params, "resourceType")?;
    let reply = if url == DOCUMENT && resource_type == "Document" && source.is_some() {
        Some(json!({
            "responseCode": 200,
            "responseHeaders": [
                {"name": "Content-Type", "value": "text/html; charset=utf-8"},
                {"name": "Content-Security-Policy", "value": CSP},
                {"name": "Referrer-Policy", "value": "no-referrer"}
            ],
            "body": STANDARD.encode(source.take().expect("initial HTML"))
        }))
    } else if matches!(resource_type, "Image" | "Stylesheet" | "Font")
        && request["method"].as_str() == Some("GET")
    {
        fetch_resource(guard, url).await
    } else {
        None
    };
    if let Some(mut reply) = reply {
        reply["requestId"] = json!(id);
        cdp.call(Some(session), "Fetch.fulfillRequest", reply)
            .await
            .map_err(failed)?;
    } else {
        cdp.call(
            Some(session),
            "Fetch.failRequest",
            json!({"requestId": id, "errorReason": "BlockedByClient"}),
        )
        .await
        .map_err(failed)?;
    }
    Ok(())
}

async fn fetch_resource(guard: &BrowserSsrfGuard, raw: &str) -> Option<Value> {
    let (url, pinned) = guard.checked_url(raw).await.ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let mut client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(5));
    if let Some(address) = pinned {
        client = client.resolve(url.host_str()?, address);
    }
    let mut response = client.build().ok()?.get(url.clone()).send().await.ok()?;
    let code = response.status();
    if matches!(code.as_u16(), 301 | 302 | 303 | 307 | 308) {
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)?
            .to_str()
            .ok()?;
        // Chromium emits a new paused request at the redirect URL. It receives
        // the same policy and DNS checks before any subsequent network I/O.
        let location = url.join(location).ok()?;
        return Some(json!({ "responseCode": code.as_u16(), "responseHeaders": [
            {"name": "Location", "value": location.as_str()}
        ], "body": "" }));
    }
    if !code.is_success() {
        return None;
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_RESOURCE_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(json!({"responseCode": code.as_u16(), "responseHeaders": [
        {"name": "Content-Type", "value": content_type},
        {"name": "Access-Control-Allow-Origin", "value": "https://aleph-render.invalid"},
        {"name": "X-Content-Type-Options", "value": "nosniff"}
    ], "body": STANDARD.encode(bytes) }))
}

async fn write_pdf(
    cdp: &CdpConnection,
    session: &SessionId,
    output: &Path,
) -> Result<(), BrowserError> {
    let pdf = cdp
        .call(
            Some(session),
            "Page.printToPDF",
            json!({
                "printBackground": true, "preferCSSPageSize": true, "transferMode": "ReturnAsStream"
            }),
        )
        .await
        .map_err(failed)?;
    let handle = field(&pdf, "stream")?;
    let mut file = tokio::fs::File::create(output).await?;
    let mut written = 0u64;
    loop {
        let chunk = cdp
            .call(
                Some(session),
                "IO.read",
                json!({"handle": handle, "size": 64 * 1024}),
            )
            .await
            .map_err(failed)?;
        let data = field(&chunk, "data")?;
        let bytes = if chunk["base64Encoded"].as_bool() == Some(true) {
            STANDARD.decode(data).map_err(failed)?
        } else if data.is_empty() {
            Vec::new()
        } else {
            return Err(failed("unexpected PDF stream encoding"));
        };
        if written == 0 && !bytes.starts_with(b"%PDF-") {
            return Err(failed("invalid PDF stream"));
        }
        written += bytes.len() as u64;
        if written > MAX_TRANSFER_BYTES {
            return Err(failed("PDF exceeds the artifact limit"));
        }
        file.write_all(&bytes).await?;
        if chunk["eof"].as_bool() == Some(true) {
            break;
        }
        if bytes.is_empty() {
            return Err(failed("PDF stream made no progress"));
        }
    }
    cdp.call(Some(session), "IO.close", json!({"handle": handle}))
        .await
        .map_err(failed)?;
    file.flush().await?;
    Ok(())
}

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a str, BrowserError> {
    value
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| failed(format!("render response missing {name}")))
}

fn failed(error: impl std::fmt::Display) -> BrowserError {
    BrowserError::ActionFailed(format!("PDF render: {error}"))
}

struct RenderChild(Option<ChromiumChild>);

impl Drop for RenderChild {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            child.shutdown();
        }
    }
}
