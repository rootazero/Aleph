//! Framing and values for the Generic Webhook child connection.

use std::io;

use aleph_slot_api::channel::{InboundMessage, OutboundMessage, SendResult};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u16 = 1;
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_FRAME_BYTES: usize = 6 * MAX_BODY_BYTES;
const MAX_ID_BYTES: usize = 8 * 1024;

#[derive(Serialize, Deserialize)]
pub struct RequestEnvelope {
    pub version: u16,
    pub generation: u64,
    pub request_id: u64,
    pub request: WebhookRequest,
}

impl RequestEnvelope {
    pub fn validate(&self, generation: u64, request_id: u64) -> io::Result<()> {
        validate_identity(
            self.version,
            self.generation,
            self.request_id,
            generation,
            request_id,
        )?;
        match &self.request {
            WebhookRequest::Activate {
                callback_url,
                secret,
            } if callback_url.len() > MAX_ID_BYTES || secret.len() > MAX_ID_BYTES => Err(invalid(
                "Webhook activation settings exceed the protocol limit",
            )),
            WebhookRequest::ParseInbound {
                body,
                delivery_hint,
            } if body.len() > MAX_BODY_BYTES
                || delivery_hint
                    .as_ref()
                    .is_some_and(|hint| hint.len() > MAX_ID_BYTES) =>
            {
                Err(invalid("Webhook input exceeds the protocol limit"))
            }
            _ => Ok(()),
        }
    }
}

// The activation request contains credentials and must not implement Debug.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebhookRequest {
    Preflight,
    Activate {
        callback_url: String,
        secret: String,
    },
    ParseInbound {
        body: Vec<u8>,
        delivery_hint: Option<String>,
    },
    Send {
        message: Box<OutboundMessage>,
    },
    Shutdown,
}

#[derive(Serialize, Deserialize)]
pub struct ReplyEnvelope {
    pub version: u16,
    pub generation: u64,
    pub request_id: u64,
    pub reply: WebhookReply,
}

impl ReplyEnvelope {
    pub fn validate(&self, generation: u64, request_id: u64) -> io::Result<()> {
        validate_identity(
            self.version,
            self.generation,
            self.request_id,
            generation,
            request_id,
        )?;
        match &self.reply {
            WebhookReply::Parsed { messages }
                if messages.iter().any(|message| {
                    message.id.as_str().len() > MAX_ID_BYTES
                        || message.sender_id.as_str().len() > MAX_ID_BYTES
                        || message.conversation_id.as_str().len() > MAX_ID_BYTES
                        || message.text.len() > MAX_BODY_BYTES
                        || !message.attachments.is_empty()
                        || !message.metadata.is_empty()
                }) =>
            {
                Err(invalid(
                    "Webhook parsed message exceeds the protocol limits",
                ))
            }
            WebhookReply::Delivery { result }
                if result.message_id.as_str().len() > MAX_ID_BYTES =>
            {
                Err(invalid("Webhook delivery ID exceeds the protocol limit"))
            }
            WebhookReply::Error { message, .. } if message.len() > 1024 => {
                Err(invalid("Webhook failure exceeds the protocol limit"))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebhookReply {
    Prepared,
    Ready,
    Parsed {
        messages: Vec<InboundMessage>,
    },
    Delivery {
        result: SendResult,
    },
    Stopped,
    Error {
        failure: WebhookFailure,
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebhookFailure {
    InvalidPayload,
    DefinitelyNotSent,
    RateLimited { retry_after_ms: u64 },
    DeliveryIndeterminate,
    Protocol,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn validate_identity(
    version: u16,
    actual_generation: u64,
    actual_request: u64,
    generation: u64,
    request_id: u64,
) -> io::Result<()> {
    if version != PROTOCOL_VERSION
        || actual_generation != generation
        || actual_request != request_id
        || actual_generation == 0
        || actual_request == 0
    {
        return Err(invalid("Webhook protocol version or correlation mismatch"));
    }
    Ok(())
}

pub async fn read_frame<T: DeserializeOwned>(
    input: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
    let size = input.read_u32().await? as usize;
    if !(1..=MAX_FRAME_BYTES).contains(&size) {
        return Err(invalid("Invalid Webhook frame length"));
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes).await?;
    serde_json::from_slice(&bytes).map_err(|_| invalid("Malformed Webhook frame"))
}

pub fn encode_frame(value: &impl Serialize) -> io::Result<Vec<u8>> {
    struct Frame(Vec<u8>);

    impl io::Write for Frame {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.0.len() + buf.len() > MAX_FRAME_BYTES + 4 {
                return Err(invalid("Webhook frame exceeds the protocol limit"));
            }
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut frame = Frame(vec![0; 4]);
    serde_json::to_writer(&mut frame, value).map_err(|_| invalid("Cannot encode Webhook frame"))?;
    let length = (frame.0.len() - 4) as u32;
    frame.0[..4].copy_from_slice(&length.to_be_bytes());
    Ok(frame.0)
}

pub async fn write_frame(
    output: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
) -> io::Result<()> {
    output.write_all(&encode_frame(value)?).await?;
    output.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn webhook_child_protocol_round_trip_and_limits() {
        for request in [
            WebhookRequest::Preflight,
            WebhookRequest::Activate {
                callback_url: "https://example.invalid".into(),
                secret: "secret".into(),
            },
            WebhookRequest::ParseInbound {
                body: b"{}".to_vec(),
                delivery_hint: Some("delivery".into()),
            },
            WebhookRequest::Send {
                message: Box::new(OutboundMessage::text("room", "hello")),
            },
            WebhookRequest::Shutdown,
        ] {
            let request = RequestEnvelope {
                version: PROTOCOL_VERSION,
                generation: 7,
                request_id: 1,
                request,
            };
            let mut wire = Vec::new();
            write_frame(&mut wire, &request).await.unwrap();
            let decoded: RequestEnvelope = read_frame(&mut wire.as_slice()).await.unwrap();
            decoded.validate(7, 1).unwrap();
            assert_eq!(
                serde_json::to_value(decoded).unwrap(),
                serde_json::to_value(request).unwrap()
            );
        }
        for reply in [
            WebhookReply::Prepared,
            WebhookReply::Ready,
            WebhookReply::Parsed {
                messages: Vec::new(),
            },
            WebhookReply::Delivery {
                result: serde_json::from_value(serde_json::json!({
                    "message_id": "test", "timestamp": "2026-01-01T00:00:00Z"
                }))
                .unwrap(),
            },
            WebhookReply::Stopped,
            WebhookReply::Error {
                failure: WebhookFailure::DeliveryIndeterminate,
                message: "unknown".into(),
            },
        ] {
            let reply = ReplyEnvelope {
                version: PROTOCOL_VERSION,
                generation: 7,
                request_id: 1,
                reply,
            };
            let mut wire = Vec::new();
            write_frame(&mut wire, &reply).await.unwrap();
            let mut decoded: ReplyEnvelope = read_frame(&mut wire.as_slice()).await.unwrap();
            decoded.validate(7, 1).unwrap();
            assert!(decoded.validate(8, 1).is_err());
            assert!(decoded.validate(7, 2).is_err());
            assert_eq!(
                serde_json::to_value(&decoded).unwrap(),
                serde_json::to_value(reply).unwrap()
            );
            decoded.version += 1;
            assert!(decoded.validate(7, 1).is_err());
        }
        let header = ((MAX_FRAME_BYTES + 1) as u32).to_be_bytes();
        assert_eq!(
            read_frame::<ReplyEnvelope>(&mut header.as_slice())
                .await
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidData
        );
        let request = RequestEnvelope {
            version: PROTOCOL_VERSION,
            generation: 7,
            request_id: 1,
            request: WebhookRequest::ParseInbound {
                body: vec![0; MAX_BODY_BYTES + 1],
                delivery_hint: None,
            },
        };
        assert!(request.validate(7, 1).is_err());
    }
}
