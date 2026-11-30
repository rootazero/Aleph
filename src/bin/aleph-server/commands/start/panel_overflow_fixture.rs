use alephcore::gateway::event_bus::GatewayEventBus;
use clap::Parser;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

static CONTROL: OnceLock<PathBuf> = OnceLock::new();

pub(super) fn watch(bus: &GatewayEventBus) {
    let Some(control) = CONTROL.get() else {
        return;
    };
    let bus = bus.clone();
    tokio::spawn(async move {
        let trigger = control.join("overflow.trigger");
        while !trigger.is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // This task runs on the same single-thread executor as the socket
        // forwarders. Publish the full burst in one poll to force receiver lag.
        const COUNT: usize = 2_048;
        const FRAME: &str = r#"{"topic":"qa.fixture.overflow","data":{}}"#;
        let mut receivers = 0;
        for _ in 0..COUNT {
            receivers = bus.publish(FRAME);
        }
        assert!(receivers > 0, "burst must run with a socket subscribed");
        eprintln!("panel overflow fixture published {COUNT} frames to {receivers} receivers");
    });
}

#[test]
#[ignore = "requires the isolated Windows Edge overflow QA runner"]
fn embedded_panel_ws_overflow_fixture() {
    let control = PathBuf::from(std::env::var_os("ALEPH_QA_OVERFLOW_CONTROL").unwrap());
    let root = control.parent().expect("dedicated fixture root");
    assert_eq!(std::env::current_dir().unwrap(), root);
    assert_eq!(
        PathBuf::from(std::env::var_os("ALEPH_HOME").unwrap()),
        root.join("aleph")
    );
    assert!(control.is_dir() && root.join("aleph/config.toml").is_file());
    assert!(!control.join("overflow.trigger").exists());
    CONTROL.set(control).unwrap();

    let port = std::env::var("ALEPH_QA_OVERFLOW_PORT").unwrap();
    assert!(matches!(port.parse::<u16>(), Ok(1024..=65535)) && port != "18790");
    let args = crate::cli::Args::parse_from([
        "aleph-server",
        "--bind",
        "127.0.0.1",
        "--port",
        &port,
        "--bundled-content-only",
        "--desktop-shutdown-stdin",
        "start",
    ]);
    let stack_size = crate::worker_stack_size();
    std::thread::Builder::new()
        .stack_size(stack_size)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .thread_stack_size(stack_size)
                .build()
                .unwrap()
                .block_on(super::start_server(&args))
                .unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}
