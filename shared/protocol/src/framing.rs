pub use aleph_framing::*;

/// Web v1 frame limit, also the ceiling for resources shared across both transports.
pub const WEB_MAX_PAYLOAD_BYTES: u32 = 1_048_576;
