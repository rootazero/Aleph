use super::{AppRuntime, RuntimeError};
use aleph_browser_provider_ipc::{RuntimeInput, RuntimeLimits, RuntimeSupport};

#[test]
fn application_start_rejects_unverified_runtime() {
    let support = AppRuntime::support();
    assert_eq!(support, RuntimeSupport::default());
    assert!(!support.runnable());

    for snapshot in [
        b"{}".as_slice(),
        br#"{"isolated":true,"offline":true,"bounded":true,"terminable":true}"#,
    ] {
        let input = RuntimeInput {
            instance: "strategy".into(),
            assets: [("index.html".into(), b"<p>Strategy</p>".to_vec())].into(),
            snapshot: snapshot.to_vec(),
            limits: RuntimeLimits::default(),
        };
        assert!(
            matches!(AppRuntime::start(input), Err(RuntimeError::Unsupported(actual)) if actual == support)
        );
    }
}

mod managed_strategy;
