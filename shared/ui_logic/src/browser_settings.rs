//! Runtime requirements for each supported browser driver.

use aleph_protocol::browser::OBSCURA_RUNTIME_WIRE;

pub fn required_runtimes(driver: &str) -> Option<&'static [&'static str]> {
    match driver {
        "cdp" => Some(&[OBSCURA_RUNTIME_WIRE]),
        "managed" => Some(&["fnm", "node", "playwright-cli"]),
        "existing_session" => Some(&[]),
        _ => None,
    }
}
