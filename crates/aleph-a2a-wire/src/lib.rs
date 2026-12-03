//! Peer-facing A2A data types and protocol codecs.
//!
//! This crate deliberately contains no registry, lifecycle, credential, or
//! transport policy. Both inbound and outbound adapters use these types so a
//! peer cannot acquire control-plane authority through a protocol payload.

pub mod domain;
pub mod protocol;
pub mod wire;
pub type A2AResult<T> = Result<T, A2AError>;

pub use domain::*;
pub use wire::WireVersion;

use url::Url;

/// The selected JSON-RPC protocol profile for a peer endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RpcProtocol {
    Legacy,
    V03,
    V1,
}

/// A discovered peer URL and its selected transport capabilities.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedEndpoint {
    url: Url,
    protocol: RpcProtocol,
    streaming: bool,
}

impl ResolvedEndpoint {
    pub fn new(url: Url, protocol: RpcProtocol, streaming: bool) -> Self {
        Self {
            url,
            protocol,
            streaming,
        }
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn protocol(&self) -> RpcProtocol {
        self.protocol
    }

    pub fn streaming(&self) -> bool {
        self.streaming
    }
}

pub fn legacy_endpoint(base: &str, streaming: bool) -> A2AResult<ResolvedEndpoint> {
    let base = http_url(base)?;
    let suffix = if streaming { "a2a/stream" } else { "a2a" };
    Ok(ResolvedEndpoint::new(
        append_path(&base, suffix),
        RpcProtocol::Legacy,
        streaming,
    ))
}

pub fn http_url(raw: &str) -> A2AResult<Url> {
    let url = Url::parse(raw).map_err(|e| A2AError::InvalidParams(e.to_string()))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(A2AError::InvalidParams(
            "A2A URLs require HTTP(S) and a host, with no credentials or fragment".into(),
        ));
    }
    Ok(url)
}

pub fn append_path(base: &Url, suffix: &str) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("{}/{}", base.path().trim_end_matches('/'), suffix));
    url.set_query(None);
    url
}

mod delivery;
mod stream_fold;
pub use delivery::DeliveryStatus;
pub use stream_fold::{artifact_text, fold_stream, FoldedOutcome};
