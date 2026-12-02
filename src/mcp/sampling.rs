//! Callback contract for provider sampling requests.

use crate::error::Result;
use crate::mcp::jsonrpc::mcp::{SamplingRequest, SamplingResponse};

/// Callback for handling sampling requests
///
/// Takes a `SamplingRequest` and returns a Future that resolves to a `SamplingResponse`.
pub type SamplingCallback = Box<
    dyn Fn(
            SamplingRequest,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<SamplingResponse>> + Send>>
        + Send
        + Sync,
>;
