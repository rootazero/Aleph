use std::time::Duration;

use aleph_a2a_outbound::{A2AClient, DelegationResponse, DeliveryStatus, SseStream};
use aleph_a2a_wire::{
    A2AError, A2ATask, ResolvedEndpoint, RpcProtocol, TaskState, UpdateEvent, http_url,
};
use aleph_protocol::a2a_provider::{
    EndpointProfile, OutboundEvent, OutboundRequest, ProviderDeliveryStatus as Delivery,
    ProviderError, ProviderErrorKind, ProviderProtocol, TransportContext,
};
use aleph_ssrf_connect::SsrfPolicy;
use futures::StreamExt;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::Emitter;

const TASK_ID_GRACE: Duration = Duration::from_secs(1);
const REMOTE_CANCEL_GRACE: Duration = Duration::from_secs(1);
const POLL_INTERVAL: Duration = Duration::from_millis(350);
const POLL_LIMIT: Duration = Duration::from_secs(120);

type Outcome = Result<Value, ProviderError>;

pub(crate) async fn execute(
    request: OutboundRequest,
    emitter: &Emitter,
    cancel: &CancellationToken,
) -> Outcome {
    if cancel.is_cancelled() {
        return Err(cancel_before_send());
    }
    match request {
        OutboundRequest::FetchCard {
            endpoint,
            context,
            fallback,
            pinned_rpc_url,
        } => {
            let client = client(endpoint, context, None, pinned_rpc_url)?;
            let fallback = fallback
                .map(serde_json::from_value)
                .transpose()
                .map_err(invalid_payload)?;
            tokio::select! {
                _ = cancel.cancelled() => Err(cancel_before_send()),
                result = client.discover(fallback.as_ref()) => {
                    let (card, profile) = result.map_err(|error| translate(error, Delivery::ResponseReceived))?;
                    Ok(json!({"card": card, "profile": profile_of(&profile)}))
                }
            }
        }
        OutboundRequest::HealthCheck {
            endpoint,
            context,
            profile,
            pinned_rpc_url,
        } => {
            let resolved = profile.map(resolve).transpose()?;
            let client = client(endpoint, context, resolved, pinned_rpc_url)?;
            tokio::select! {
                _ = cancel.cancelled() => Err(cancel_before_send()),
                result = client.probe(None) => {
                    result.map_err(|error| translate(error, Delivery::ResponseReceived))?;
                    Ok(Value::Null)
                }
            }
        }
        OutboundRequest::Delegate {
            context,
            base_url,
            profile,
            task_id,
            message,
            pinned_rpc_url,
        } => {
            let client = client(base_url, context, Some(resolve(profile)?), pinned_rpc_url)?;
            let message = serde_json::from_value(message).map_err(invalid_payload)?;
            let prepared = tokio::select! {
                _ = cancel.cancelled() => return Err(cancel_before_send()),
                result = client.prepare_delegation(&task_id, &message) =>
                    result.map_err(|error| translate(error, Delivery::NotSent))?,
            };
            if cancel.is_cancelled() {
                return Err(cancel_before_send());
            }
            let mut send = std::pin::pin!(prepared.send());
            let (response, cancel_deadline) = tokio::select! {
                biased;
                result = &mut send => (result, None),
                _ = cancel.cancelled() => {
                    let deadline = Instant::now() + TASK_ID_GRACE;
                    let result = tokio::time::timeout_at(deadline, &mut send).await
                        .map_err(|_| unknown("cancelled before the peer identified its task"))?;
                    (result, Some(deadline))
                }
            };
            match response.map_err(dispatch_error)? {
                DelegationResponse::Unary(task) => await_task(&client, *task, cancel).await,
                DelegationResponse::Streaming(stream) => {
                    drive_stream(&client, stream, emitter, cancel, cancel_deadline).await
                }
            }
        }
    }
}

fn is_result_state(state: TaskState) -> bool {
    state.is_terminal() || matches!(state, TaskState::InputRequired | TaskState::AuthRequired)
}

async fn await_task(client: &A2AClient, mut task: A2ATask, cancel: &CancellationToken) -> Outcome {
    let deadline = Instant::now() + POLL_LIMIT;
    while !is_result_state(task.status.state) {
        tokio::select! {
            _ = cancel.cancelled() => return confirm_cancel(client, &task.id).await,
            _ = sleep(POLL_INTERVAL) => {}
        }
        tokio::select! {
            biased;
            next = tokio::time::timeout_at(deadline, client.get_task(&task.id)) => {
                task = next.map_err(|_| unknown("the A2A task did not finish before its deadline"))?
                    .map_err(|error| translate(error, Delivery::Unknown))?;
            }
            _ = cancel.cancelled() => return confirm_cancel(client, &task.id).await,
        }
    }
    encode(&task)
}

async fn drive_stream(
    client: &A2AClient,
    mut stream: SseStream,
    emitter: &Emitter,
    cancel: &CancellationToken,
    mut cancel_deadline: Option<Instant>,
) -> Outcome {
    let mut task_id: Option<String> = None;
    loop {
        let item = match cancel_deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, stream.next())
                .await
                .map_err(|_| unknown("cancelled before the peer identified its task"))?,
            None => tokio::select! {
                biased;
                item = stream.next() => item,
                _ = cancel.cancelled() => {
                    if let Some(id) = &task_id {
                        return confirm_cancel(client, id).await;
                    }
                    cancel_deadline = Some(Instant::now() + TASK_ID_GRACE);
                    continue;
                }
            },
        };
        let event = item
            .ok_or_else(|| unknown("the peer closed the stream before a terminal task state"))?
            .map_err(|error| translate(error, Delivery::Unknown))?;
        let (id, terminal) = match &event {
            UpdateEvent::StatusUpdate(update) => (
                &update.task_id,
                update.is_final || is_result_state(update.status.state),
            ),
            UpdateEvent::ArtifactUpdate(update) => (&update.task_id, false),
        };
        if task_id.as_ref().is_some_and(|current| current != id) {
            return Err(unknown("the peer changed task IDs during the stream"));
        }
        task_id.get_or_insert_with(|| id.clone());
        if terminal {
            emitter
                .send(OutboundEvent::StreamItem {
                    result: Ok(encode(&event)?),
                })
                .await
                .map_err(|_| unknown("the A2A pipe closed before delivering the task state"))?;
            return Ok(Value::Null);
        }
        if cancel_deadline.is_some() || cancel.is_cancelled() {
            return confirm_cancel(client, id).await;
        }
        tokio::select! {
            result = emitter.send(OutboundEvent::StreamItem { result: Ok(encode(&event)?) }) => {
                result.map_err(|_| unknown("the A2A pipe closed while delivering an event"))?;
            }
            _ = cancel.cancelled() => return confirm_cancel(client, id).await,
        }
    }
}

async fn confirm_cancel(client: &A2AClient, task_id: &str) -> Outcome {
    match timeout(REMOTE_CANCEL_GRACE, client.cancel_task(task_id)).await {
        Ok(Ok(task)) if task.status.state.is_terminal() => encode(&task),
        _ => Err(unknown(
            "the remote A2A task did not confirm a terminal state after cancellation",
        )),
    }
}

fn client(
    base_url: String,
    context: TransportContext,
    endpoint: Option<ResolvedEndpoint>,
    pinned_rpc_url: Option<String>,
) -> Result<A2AClient, ProviderError> {
    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in context.headers {
        let name =
            reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad_header())?;
        let mut value = reqwest::header::HeaderValue::from_str(&value).map_err(|_| bad_header())?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    let policy = context.policy;
    Ok(A2AClient::for_endpoint(
        base_url,
        context.peer_id,
        endpoint,
        context.auth_token,
        pinned_rpc_url,
        SsrfPolicy {
            enabled: policy.enabled,
            allow_private_network: policy.allow_private_network,
            allowed_hosts: policy.allowed_hosts,
            blocked_hosts: policy.blocked_hosts,
            max_redirects: policy.max_redirects,
            strip_auth_on_cross_origin: policy.strip_auth_on_cross_origin,
            use_system_proxy: policy.use_system_proxy,
        },
    )
    .with_headers(headers))
}

fn resolve(profile: EndpointProfile) -> Result<ResolvedEndpoint, ProviderError> {
    let protocol = match profile.protocol {
        ProviderProtocol::Legacy => RpcProtocol::Legacy,
        ProviderProtocol::V03 => RpcProtocol::V03,
        ProviderProtocol::V1 => RpcProtocol::V1,
    };
    let url = http_url(&profile.url).map_err(|error| translate(error, Delivery::NotSent))?;
    Ok(ResolvedEndpoint::new(url, protocol, profile.streaming))
}

fn profile_of(endpoint: &ResolvedEndpoint) -> EndpointProfile {
    EndpointProfile {
        url: endpoint.url().to_string(),
        protocol: match endpoint.protocol() {
            RpcProtocol::Legacy => ProviderProtocol::Legacy,
            RpcProtocol::V03 => ProviderProtocol::V03,
            RpcProtocol::V1 => ProviderProtocol::V1,
        },
        streaming: endpoint.streaming(),
    }
}

fn encode(value: &impl Serialize) -> Outcome {
    serde_json::to_value(value).map_err(|_| unknown("invalid A2A response payload"))
}

fn invalid_payload(_: serde_json::Error) -> ProviderError {
    translate(
        A2AError::InvalidParams("invalid A2A request payload".into()),
        Delivery::NotSent,
    )
}

fn bad_header() -> ProviderError {
    translate(
        A2AError::InvalidParams("invalid scoped A2A header".into()),
        Delivery::NotSent,
    )
}

fn cancel_before_send() -> ProviderError {
    translate(A2AError::CancellationPending, Delivery::NotSent)
}

fn unknown(message: &str) -> ProviderError {
    translate(
        A2AError::AgentUnreachable(message.into()),
        Delivery::Unknown,
    )
}

fn dispatch_error(error: aleph_a2a_outbound::DispatchError) -> ProviderError {
    let delivery = match error.delivery {
        DeliveryStatus::NotSent => Delivery::NotSent,
        DeliveryStatus::Unknown => Delivery::Unknown,
        DeliveryStatus::ResponseReceived => Delivery::ResponseReceived,
    };
    translate(error.error, delivery)
}

fn translate(error: A2AError, delivery: Delivery) -> ProviderError {
    use A2AError as Error;
    use ProviderErrorKind as Kind;
    let kind = match error {
        Error::ParseError(_) => Kind::ParseError,
        Error::InvalidRequest(_) => Kind::InvalidRequest,
        Error::MethodNotFound(_) => Kind::MethodNotFound,
        Error::InvalidParams(_) => Kind::InvalidParams,
        Error::InternalError(_) => Kind::InternalError,
        Error::CancellationPending => Kind::CancellationPending,
        Error::ContextBusy => Kind::ContextBusy,
        Error::TaskNotFound(_) => Kind::TaskNotFound,
        Error::TaskNotCancelable(_) => Kind::TaskNotCancelable,
        Error::PushNotSupported => Kind::PushNotSupported,
        Error::UnsupportedContentType => Kind::UnsupportedContentType,
        Error::UnsupportedOperation(_) => Kind::UnsupportedOperation,
        Error::Unauthorized => Kind::Unauthorized,
        Error::Forbidden => Kind::Forbidden,
        Error::AgentUnreachable(_) => Kind::AgentUnreachable,
        Error::NoMatchingAgent => Kind::NoMatchingAgent,
        Error::Timeout(_) => Kind::Timeout,
    };
    ProviderError {
        delivery,
        kind,
        message: error.to_string(),
    }
}
