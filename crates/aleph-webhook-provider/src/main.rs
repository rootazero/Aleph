mod message_ops;

use std::io;
use std::time::Duration;

use aleph_slot_api::channel::{ChannelError, ChannelId};
use aleph_webhook_provider_ipc::{
    encode_frame, read_frame, ReplyEnvelope, RequestEnvelope, WebhookFailure, WebhookReply,
    WebhookRequest, PROTOCOL_VERSION,
};
use message_ops::WebhookMessageOps;
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, watch};

fn main() -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(serve());
    // Tokio's stdin reader can be blocked until Core closes the pipe.
    runtime.shutdown_background();
    result
}

async fn serve() -> io::Result<()> {
    let (sender, mut requests) = mpsc::channel(1);
    let (closed, mut connection_closed) = watch::channel(false);
    tokio::spawn(async move {
        let mut input = tokio::io::stdin();
        while let Ok(request) = read_frame::<RequestEnvelope>(&mut input).await {
            if sender.send(request).await.is_err() {
                break;
            }
        }
        closed.send_replace(true);
    });

    let mut output = tokio::io::stdout();
    let mut next = 1u64;
    let mut worker = Worker::AwaitingPreflight;
    let mut generation = None;
    loop {
        let request = tokio::select! {
            biased;
            _ = connection_closed.changed() => return Ok(()),
            request = requests.recv() => match request {
                Some(request) => request,
                None => return Ok(()),
            },
        };
        let generation = *generation.get_or_insert(request.generation);
        request.validate(generation, next)?;
        let reply = tokio::select! {
            biased;
            _ = connection_closed.changed() => return Ok(()),
            reply = worker.handle(request.request) => reply,
        };
        let stop = matches!(reply, WebhookReply::Stopped);
        let mut reply = ReplyEnvelope {
            version: PROTOCOL_VERSION,
            generation,
            request_id: next,
            reply,
        };
        let bytes = match reply
            .validate(generation, next)
            .and_then(|()| encode_frame(&reply))
        {
            Ok(bytes) => bytes,
            Err(error) => {
                if !matches!(reply.reply, WebhookReply::Parsed { .. }) {
                    return Err(error);
                }
                reply.reply = failure(
                    WebhookFailure::InvalidPayload,
                    "Webhook decoded payload exceeds protocol limits",
                );
                encode_frame(&reply)?
            }
        };
        output.write_all(&bytes).await?;
        output.flush().await?;
        if stop {
            return Ok(());
        }
        next = next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Webhook request ID exhausted"))?;
    }
}

enum Worker {
    AwaitingPreflight,
    Prepared,
    Active {
        client: reqwest::Client,
        callback_url: String,
        secret: String,
    },
}

impl Worker {
    async fn handle(&mut self, request: WebhookRequest) -> WebhookReply {
        match (self, request) {
            (worker @ Self::AwaitingPreflight, WebhookRequest::Preflight) => {
                *worker = Self::Prepared;
                WebhookReply::Prepared
            }
            (
                worker @ Self::Prepared,
                WebhookRequest::Activate {
                    callback_url,
                    secret,
                },
            ) => {
                if secret.is_empty()
                    || !reqwest::Url::parse(&callback_url).is_ok_and(|url| {
                        matches!(url.scheme(), "http" | "https") && url.host().is_some()
                    })
                {
                    return failure(
                        WebhookFailure::InvalidPayload,
                        "Invalid Webhook callback settings",
                    );
                }
                let client = match reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .retry(reqwest::retry::never())
                    .timeout(Duration::from_secs(10))
                    .build()
                {
                    Ok(client) => client,
                    Err(_) => {
                        return failure(
                            WebhookFailure::DefinitelyNotSent,
                            "Could not initialize Webhook HTTP client",
                        )
                    }
                };
                *worker = Self::Active {
                    client,
                    callback_url,
                    secret,
                };
                WebhookReply::Ready
            }
            (
                Self::Active { .. },
                WebhookRequest::ParseInbound {
                    body,
                    delivery_hint,
                },
            ) => {
                match WebhookMessageOps::parse_inbound_payload_with_hint(
                    &body,
                    &ChannelId::new(""),
                    delivery_hint.as_deref(),
                ) {
                    Ok(messages) => WebhookReply::Parsed { messages },
                    Err(_) => failure(WebhookFailure::InvalidPayload, "Invalid Webhook JSON"),
                }
            }
            (
                Self::Active {
                    client,
                    callback_url,
                    secret,
                },
                WebhookRequest::Send { message },
            ) => {
                match WebhookMessageOps::send_outbound(client, callback_url, secret, &message).await
                {
                    Ok(result) => WebhookReply::Delivery { result },
                    Err(ChannelError::RateLimited { retry_after_secs }) => failure(
                        WebhookFailure::RateLimited {
                            retry_after_ms: retry_after_secs.saturating_mul(1000),
                        },
                        "Webhook callback rate limited delivery",
                    ),
                    Err(ChannelError::DeliveryIndeterminate) => failure(
                        WebhookFailure::DeliveryIndeterminate,
                        "Webhook callback did not confirm delivery",
                    ),
                    Err(error) => failure(WebhookFailure::DefinitelyNotSent, &error.to_string()),
                }
            }
            (worker, WebhookRequest::Shutdown) => {
                *worker = Self::AwaitingPreflight;
                WebhookReply::Stopped
            }
            _ => failure(
                WebhookFailure::Protocol,
                "Webhook provider is not ready for this request",
            ),
        }
    }
}

fn failure(failure: WebhookFailure, message: &str) -> WebhookReply {
    WebhookReply::Error {
        failure,
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_slot_api::channel::OutboundMessage;
    use wiremock::matchers::{body_json, header_exists, method};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn callback_requires_activation_and_preserves_payload() {
        let server = MockServer::start().await;
        let mut worker = Worker::AwaitingPreflight;
        let send = || WebhookRequest::Send {
            message: Box::new(OutboundMessage::text("conv-123", "Hello webhook")),
        };
        assert!(matches!(
            worker.handle(send()).await,
            WebhookReply::Error {
                failure: WebhookFailure::Protocol,
                ..
            }
        ));
        assert!(matches!(
            worker.handle(WebhookRequest::Preflight).await,
            WebhookReply::Prepared
        ));
        assert!(matches!(
            worker.handle(send()).await,
            WebhookReply::Error {
                failure: WebhookFailure::Protocol,
                ..
            }
        ));
        assert!(matches!(
            worker
                .handle(WebhookRequest::Activate {
                    callback_url: server.uri(),
                    secret: "secret".into()
                })
                .await,
            WebhookReply::Ready
        ));
        Mock::given(method("POST"))
            .and(header_exists("x-webhook-signature"))
            .and(body_json(WebhookMessageOps::build_outbound_payload(
                &OutboundMessage::text("conv-123", "Hello webhook"),
            )))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            worker.handle(send()).await,
            WebhookReply::Delivery { .. }
        ));
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&server)
            .await;
        assert!(matches!(
            worker.handle(send()).await,
            WebhookReply::Error {
                failure: WebhookFailure::DeliveryIndeterminate,
                ..
            }
        ));
    }
}
