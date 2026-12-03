//! Versioned host/provider IPC for the A2A outbound provider.
//!
//! Payloads are encoded as JSON inside [`crate::framing`] length-prefixed
//! frames. Every request and event is scoped to one provider generation and
//! request ID; neither type carries registry or lifecycle authority.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

/// Wire version extracted by the release packaging checks.
pub const A2A_PROVIDER_PROTOCOL: u16 = 1;

/// A2A IPC payload limit, excluding the shared length header.
pub const MAX_FRAME_BYTES: u32 = 8_388_608;

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TransportContext {
    pub peer_id: String,
    pub auth_token: Option<String>,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    pub policy: TransportPolicy,
}
impl std::fmt::Debug for TransportContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransportContext")
            .field("peer_id", &self.peer_id)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("headers", &"[REDACTED]")
            .field("policy", &self.policy)
            .finish()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransportPolicy {
    pub enabled: bool,
    pub allow_private_network: bool,
    pub allowed_hosts: Vec<String>,
    pub blocked_hosts: Vec<String>,
    pub max_redirects: u8,
    pub strip_auth_on_cross_origin: bool,
    pub use_system_proxy: bool,
}
impl Default for TransportPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            allow_private_network: false,
            allowed_hosts: Vec::new(),
            blocked_hosts: Vec::new(),
            max_redirects: 5,
            strip_auth_on_cross_origin: true,
            use_system_proxy: false,
        }
    }
}
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Generation(pub u64);

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct RequestId(pub u64);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OutboundRequest {
    FetchCard {
        endpoint: String,
        context: TransportContext,
        fallback: Option<Value>,
        pinned_rpc_url: Option<String>,
    },
    HealthCheck {
        endpoint: String,
        context: TransportContext,
        profile: Option<EndpointProfile>,
        pinned_rpc_url: Option<String>,
    },
    Delegate {
        context: TransportContext,
        base_url: String,
        profile: EndpointProfile,
        task_id: String,
        message: Value,
        pinned_rpc_url: Option<String>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EndpointProfile {
    pub url: String,
    pub protocol: ProviderProtocol,
    pub streaming: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    Legacy,
    V03,
    V1,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum OutboundEvent {
    Response {
        result: Result<Value, ProviderError>,
    },
    StreamItem {
        result: Result<Value, ProviderError>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderError {
    pub delivery: ProviderDeliveryStatus,
    pub kind: ProviderErrorKind,
    pub message: String,
}

/// Typed transport and peer error categories, independent of Core authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderErrorKind {
    ParseError,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
    InternalError,
    CancellationPending,
    ContextBusy,
    TaskNotFound,
    TaskNotCancelable,
    PushNotSupported,
    UnsupportedContentType,
    UnsupportedOperation,
    Unauthorized,
    Forbidden,
    AgentUnreachable,
    NoMatchingAgent,
    Timeout,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderDeliveryStatus {
    NotSent,
    Unknown,
    ResponseReceived,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum HostFrame {
    Hello {
        protocol: u16,
        generation: Generation,
        nonce: [u8; 16],
    },
    Request {
        generation: Generation,
        request_id: RequestId,
        request: Box<OutboundRequest>,
    },
    Cancel {
        generation: Generation,
        request_id: RequestId,
    },
    Shutdown {
        generation: Generation,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ProviderFrame {
    Hello {
        protocol: u16,
        generation: Generation,
        nonce: [u8; 16],
        release_revision: String,
    },
    Event {
        generation: Generation,
        request_id: RequestId,
        event: OutboundEvent,
    },
}

pub fn encode_frame<T: Serialize>(frame: &T) -> Result<Vec<u8>, serde_json::Error> {
    let payload = serde_json::to_vec(frame)?;
    let header =
        crate::framing::encode_header(payload.len(), MAX_FRAME_BYTES).map_err(|error| {
            serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("invalid A2A frame: {error:?}"),
            ))
        })?;
    let mut encoded = Vec::with_capacity(crate::framing::HEADER_BYTES + payload.len());
    encoded.extend_from_slice(&header);
    encoded.extend_from_slice(&payload);
    Ok(encoded)
}

pub fn decode_frame<T: DeserializeOwned>(payload: &str) -> Result<T, serde_json::Error> {
    crate::framing::encode_header(payload.len(), MAX_FRAME_BYTES).map_err(|error| {
        serde_json::Error::io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("invalid A2A frame: {error:?}"),
        ))
    })?;
    serde_json::from_str(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::{split_frame, DEFAULT_MAX_PAYLOAD_BYTES};

    #[test]
    fn request_round_trips_through_shared_framing() {
        let frame = HostFrame::Request {
            generation: Generation(7),
            request_id: RequestId(11),
            request: Box::new(OutboundRequest::HealthCheck {
                endpoint: "https://peer.example".into(),
                context: TransportContext::default(),
                profile: None,
                pinned_rpc_url: None,
            }),
        };
        let encoded = encode_frame(&frame).unwrap();
        let (json, rest) = split_frame(&encoded, DEFAULT_MAX_PAYLOAD_BYTES)
            .unwrap()
            .unwrap();
        assert!(rest.is_empty());
        let decoded: HostFrame = decode_frame(json).unwrap();
        assert!(matches!(
            decoded,
            HostFrame::Request {
                generation: Generation(7),
                request_id: RequestId(11),
                request: _
            }
        ));
    }

    #[test]
    fn bounded_frames_and_secret_redaction() {
        assert!(encode_frame(&"x".repeat(MAX_FRAME_BYTES as usize)).is_err());
        assert!(
            decode_frame::<serde_json::Value>(&" ".repeat(MAX_FRAME_BYTES as usize + 1)).is_err()
        );
        let mut context = TransportContext::default();
        context.auth_token = Some("secret-token".into());
        context
            .headers
            .insert("x-api-key".into(), "secret-header".into());
        let frame = HostFrame::Request {
            generation: Generation(1),
            request_id: RequestId(1),
            request: Box::new(OutboundRequest::FetchCard {
                endpoint: "https://peer.example".into(),
                context,
                fallback: None,
                pinned_rpc_url: None,
            }),
        };
        let debug = format!("{frame:?}");
        assert!(!debug.contains("secret-token"));
        assert!(!debug.contains("secret-header"));
        let hello = ProviderFrame::Hello {
            protocol: A2A_PROVIDER_PROTOCOL,
            generation: Generation(4),
            nonce: [9; 16],
            release_revision: "revision".into(),
        };
        let encoded = encode_frame(&hello).unwrap();
        let (payload, _) = split_frame(&encoded, MAX_FRAME_BYTES).unwrap().unwrap();
        assert!(matches!(
            decode_frame::<ProviderFrame>(payload).unwrap(),
            ProviderFrame::Hello {
                generation: Generation(4),
                nonce: [9, ..],
                ..
            }
        ));
    }
    #[test]
    fn protocol_constant_is_single_line_for_packaging() {
        assert_eq!(A2A_PROVIDER_PROTOCOL, 1);
    }
}
