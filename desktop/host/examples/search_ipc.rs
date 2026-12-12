//! Private, single-run adapter for qa/web_search. Use the same launcher and
//! PID-bound client as the local Panel, without opening a graphical window.
use aleph_client::CliError;
use aleph_desktop_host::local_server::{bundled_desktop, ensure_desktop_ready, BundledServer};
use aleph_protocol::system_hello::{ClientHello, Feature, HelloParams, ProtocolVersion};
use serde_json::{json, Value};
use std::io::{self, BufRead};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<()> {
    let config = std::env::args_os().nth(1).ok_or("expected a QA config")?;
    let home = tempfile::Builder::new().prefix("al-qa-").tempdir()?;
    std::fs::copy(config, home.path().join("config.toml"))?;
    // Set the isolated profile before creating any runtime threads.
    for key in ["HOME", "ALEPH_HOME", "USERPROFILE"] {
        std::env::set_var(key, home.path());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut child = None;
    let result = runtime.block_on(serve(&mut child));
    if let Some(mut server) = child {
        server.stop()?;
    }
    result
}

async fn serve(child: &mut Option<BundledServer>) -> Result<()> {
    let hello = HelloParams {
        protocol: ProtocolVersion { major: 1, minor: 0 },
        client: ClientHello {
            name: "qa-search-ipc".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            platform: std::env::consts::OS.into(),
            ui_runtime: "nsh".into(),
        },
        features: vec![
            Feature::LiveEvents,
            Feature::ChatTranscript,
            Feature::WorkspaceTray,
        ],
    };
    let pid = ensure_desktop_ready(child, &hello).await?;
    let owned = child.as_mut().ok_or("expected a freshly launched Core")?;
    if owned.running_pid()? != Some(pid) || ensure_desktop_ready(child, &hello).await? != pid {
        return Err("Desktop did not reuse the owned Core".into());
    }
    let endpoint = bundled_desktop().await?;
    if endpoint.network_url().is_some() {
        return Err("unexpected network ingress in native Local mode".into());
    }
    let (client, _events) = endpoint.connect(&hello).await?;
    eprintln!("PASS Desktop launched and reused Core pid={pid} without a Gateway URL");
    for line in io::stdin().lock().lines() {
        let (method, params): (String, Value) = serde_json::from_str(&line?)?;
        let reply = match client.call::<_, Value>(&method, Some(params)).await {
            Ok(value) => json!({"result": value}),
            Err(CliError::Rpc { code, message, .. }) => {
                json!({"error": {"code": code, "message": message}})
            }
            Err(error) => return Err(error.into()),
        };
        println!("{reply}");
    }
    client.close().await?;
    Ok(())
}
