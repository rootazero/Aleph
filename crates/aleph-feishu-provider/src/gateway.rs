// Share platform payload parsing and cryptography with the legacy channel through cutover.
#[path = "../../../src/gateway/interfaces/feishu/feishu_inbound/crypto.rs"]
pub mod crypto;
#[allow(dead_code)]
#[path = "../../../src/gateway/interfaces/feishu/envelope.rs"]
pub mod envelope;
#[allow(dead_code)]
#[path = "../../../src/gateway/interfaces/feishu/feishu_inbound/events.rs"]
pub mod events;
#[allow(dead_code)]
#[path = "../../../src/gateway/interfaces/feishu/types.rs"]
pub mod types;

pub fn platform_throttled(
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
    code: Option<i32>,
) -> bool {
    envelope::throttle_retry_after(status, headers, code).is_some()
}

pub mod interfaces {
    pub mod feishu {
        pub use super::super::{envelope, types};
    }
}
