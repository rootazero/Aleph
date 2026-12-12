#[cfg(test)]
const PROVIDER_SOURCE_ROOT: &str = env!("CARGO_MANIFEST_DIR");
#[cfg(test)]
mod source_guards;

pub mod backend;
pub(crate) mod cdp_backend;
pub(crate) mod chrome_mcp;
pub(crate) mod chrome_mcp_backend;
pub(crate) mod chromium_resolve;
mod discovery;
pub mod engine;
pub mod error;
pub(crate) mod live;
pub mod manager;
pub mod network_policy;
pub mod page_state;
pub mod playwright_cli;
pub(crate) mod playwright_cli_backend;
pub mod playwright_launch;
pub(crate) mod post_nav;
pub mod profile;
mod secret_guard;
pub mod tab_registry;
#[cfg(test)]
pub(crate) mod testkit;
pub mod types;
pub(crate) mod wait_probe;

pub use discovery::find_chromium;
pub use error::BrowserError;

#[cfg(all(test, unix))]
fn screenshot_test_driver(
    native: impl FnOnce() -> playwright_cli::PlaywrightCliDriver,
) -> playwright_cli::PlaywrightCliDriver {
    #[cfg(target_os = "macos")]
    {
        drop(native);
        playwright_cli::PlaywrightCliDriver::with_output_fixture(|session, args, timeout| {
            assert_eq!(session, "aleph-unit-screenshot-staging");
            assert_eq!(timeout, std::time::Duration::from_secs(15));
            let ["screenshot", "--filename", path] = args else {
                panic!("unexpected screenshot arguments: {args:?}");
            };
            std::fs::write(path, b"PNGDATA").expect("write into the backend's staging directory");
            playwright_cli::test_cli_output(0, "", "", 0)
        })
    }
    #[cfg(not(target_os = "macos"))]
    native()
}
