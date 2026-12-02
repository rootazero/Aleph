use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use aleph_mcp_provider_ipc::{Diagnosis, MAX_FRAME_BYTES};
use aleph_ssrf_connect::{
    SsrfError, SsrfPolicy,
    fetch::{SafeFetchRequest, safe_open},
};
use async_trait::async_trait;
use reqwest::{
    Method, Response, StatusCode,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use serde_json::Value;
use tokio::{sync::Mutex as AsyncMutex, task::JoinSet};
use url::Url;

use super::{Events, McpTransport, PendingRequests, malformed, result_message};
use crate::{
    error::{EngineError, Result, mark_dispatched, transport_lost},
    jsonrpc::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse},
    modern::{MCP_MODERN_PROTOCOL_VERSION, McpDialect, headers as modern_headers},
};

const SESSION: HeaderName = HeaderName::from_static("mcp-session-id");
const VERSION: HeaderName = HeaderName::from_static(modern_headers::HEADER_PROTOCOL_VERSION);
const HTTP_ACCEPT: &str = "application/json, text/event-stream";
const SSE: &str = "text/event-stream";

type ReverseJobs = Arc<Mutex<JoinSet<()>>>;

pub(crate) struct RemoteTransport {
    peer: Arc<Peer>,
    jobs: AsyncMutex<JoinSet<()>>,
    reverse_jobs: ReverseJobs,
    listener_started: AtomicBool,
}

struct Peer {
    events: Events,
    policy: Arc<SsrfPolicy>,
    url: Url,
    endpoint: Mutex<Url>,
    headers: HeaderMap,
    session: Mutex<Option<HeaderValue>>,
    dialect: Mutex<Option<McpDialect>>,
    pending: PendingRequests<Value>,
    legacy: bool,
}

impl RemoteTransport {
    pub(crate) async fn open(
        url: &str,
        headers: HeaderMap,
        legacy: bool,
        events: Events,
        policy: Arc<SsrfPolicy>,
    ) -> Result<Self> {
        let url = endpoint_url(url)?;
        let peer = Arc::new(Peer {
            events,
            policy,
            endpoint: Mutex::new(url.clone()),
            url,
            headers,
            legacy,
            session: Mutex::new(None),
            dialect: Mutex::new(None),
            pending: PendingRequests::default(),
        });
        let remote = Self {
            peer,
            jobs: AsyncMutex::new(JoinSet::new()),
            reverse_jobs: ReverseJobs::default(),
            listener_started: AtomicBool::new(false),
        };
        if legacy {
            let response = remote
                .peer
                .open(Method::GET, &remote.peer.url, None, &[], false)
                .await?;
            check_status(&response)?;
            if !is_sse(&response) {
                return Err(malformed());
            }
            let mut stream = SseReader::new(response);
            loop {
                let event = stream.next().await?.ok_or_else(transport_lost)?;
                if event.name == "endpoint" {
                    let endpoint = stream
                        .response
                        .url()
                        .join(event.data.trim())
                        .map_err(|_| malformed())?;
                    if endpoint.origin() != remote.peer.url.origin()
                        || !endpoint.username().is_empty()
                        || endpoint.password().is_some()
                    {
                        return Err(EngineError::Local(Diagnosis::Unauthorized));
                    }
                    *remote.peer.endpoint.lock().unwrap() = endpoint;
                    remote.spawn_listener(Some(stream)).await;
                    break;
                }
            }
        }
        Ok(remote)
    }

    async fn spawn_listener(&self, stream: Option<SseReader>) {
        let peer = self.peer.clone();
        let reverse_jobs = self.reverse_jobs.clone();
        self.jobs.lock().await.spawn(async move {
            let listen = async {
                let mut stream = match stream {
                    Some(stream) => stream,
                    None => {
                        let Ok(response) =
                            peer.open(Method::GET, &peer.url, None, &[], false).await
                        else {
                            return;
                        };
                        if !response.status().is_success() || !is_sse(&response) {
                            return;
                        }
                        SseReader::new(response)
                    }
                };
                while let Ok(Some(event)) = stream.next().await {
                    if let Ok(message) = serde_json::from_str(&event.data)
                        && peer.handle_message(message, None, &reverse_jobs).is_err()
                    {
                        break;
                    }
                }
                peer.events.lost.cancel();
            };
            tokio::select! { _ = peer.events.lost.cancelled() => {}, _ = listen => {} }
        });
    }
}

impl Peer {
    async fn open(
        &self,
        method: Method,
        url: &Url,
        body: Option<Vec<u8>>,
        extra: &[(String, String)],
        dispatch: bool,
    ) -> Result<Response> {
        let timeout = self.events.timeout;
        let mut request = SafeFetchRequest::get(timeout);
        request.method = method.clone();
        request.body = body;
        request.headers = self.headers.clone();
        request
            .headers
            .extend(super::header_map(extra.iter().cloned())?);
        request.headers.insert(
            header::ACCEPT,
            HeaderValue::from_static(if method == Method::GET {
                SSE
            } else {
                HTTP_ACCEPT
            }),
        );
        if request.body.is_some() {
            request.headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        if let Some(session) = self.session.lock().unwrap().clone() {
            request.headers.insert(SESSION, session);
        }
        if !self.legacy {
            let dialect = self.dialect.lock().unwrap();
            let version = dialect
                .as_ref()
                .map_or(MCP_MODERN_PROTOCOL_VERSION, McpDialect::version);
            request.headers.insert(
                VERSION,
                HeaderValue::from_str(version).map_err(|_| malformed())?,
            );
        }
        let private: Vec<_> = request
            .headers
            .keys()
            .filter(|name| **name != header::ACCEPT && **name != header::CONTENT_TYPE)
            .cloned()
            .collect();
        tokio::time::timeout(
            timeout,
            safe_open(
                url.as_str(),
                &self.policy,
                request,
                || {
                    if dispatch {
                        mark_dispatched();
                    }
                },
                &private,
            ),
        )
        .await
        .map_err(|_| EngineError::Local(Diagnosis::TimedOut))?
        .map_err(fetch_error)
    }

    async fn post(
        &self,
        body: Vec<u8>,
        headers: &[(String, String)],
        rpc: Option<&JsonRpcRequest>,
    ) -> Result<Response> {
        let endpoint = self.endpoint.lock().unwrap().clone();
        let modern = !self.legacy
            && self
                .dialect
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(McpDialect::is_modern);
        let mut headers = headers.to_vec();
        if modern && let Some(rpc) = rpc {
            headers.push((modern_headers::HEADER_METHOD.into(), rpc.method.clone()));
            if let Some(name) = modern_headers::name_header_value(&rpc.method, rpc.params.as_ref())
            {
                headers.push((modern_headers::HEADER_NAME.into(), name));
            }
        }
        self.open(Method::POST, &endpoint, Some(body), &headers, rpc.is_some())
            .await
    }

    fn handle_message(
        self: &Arc<Self>,
        message: Value,
        waiting: Option<u64>,
        reverse_jobs: &ReverseJobs,
    ) -> Result<Option<JsonRpcResponse>> {
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(malformed());
        }
        if let Some(method) = message.get("method").and_then(Value::as_str) {
            if message.get("id").is_none() {
                self.events.notification(method);
            } else {
                let mut jobs = reverse_jobs.lock().unwrap();
                self.pending.spawn_reverse(&mut jobs, waiting, || {
                    let peer = self.clone();
                    async move {
                        let result = async {
                            let response = peer.events.reply(message).await;
                            let response =
                                serde_json::to_vec(&response).map_err(|_| malformed())?;
                            check_status(&peer.post(response, &[], None).await?)
                        };
                        if result.await.is_err() {
                            peer.events.lost.cancel();
                        }
                    }
                });
            }
        } else if let Some(id) = message.get("id").and_then(Value::as_u64) {
            if waiting == Some(id) {
                return result_message(message, id).map(Some);
            }
            if let Some(sender) = self.pending.take(id) {
                let _ = sender.send(message);
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl McpTransport for RemoteTransport {
    async fn send_request_with_headers(
        &self,
        request: &JsonRpcRequest,
        headers: &[(String, String)],
    ) -> Result<JsonRpcResponse> {
        let peer = &self.peer;
        let id = request.id;
        let body = serde_json::to_vec(request).map_err(|_| malformed())?;
        let (_pending, mut rx) = peer.pending.insert(id);
        let operation = async {
            let mut response = peer.post(body, headers, Some(request)).await?;
            let modern_error = response.status() == StatusCode::BAD_REQUEST
                && !peer.legacy
                && peer
                    .dialect
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_none_or(McpDialect::is_modern);
            if !modern_error {
                check_status(&response)?;
            }
            if request.method == "initialize"
                && response.url().origin() == peer.url.origin()
                && let Some(session) = response.headers().get(&SESSION)
            {
                *peer.session.lock().unwrap() = Some(session.clone());
            }
            if is_sse(&response) {
                if modern_error {
                    return Err(EngineError::Transport(Diagnosis::RemoteError));
                }
                let mut stream = SseReader::new(response);
                while let Some(event) = stream.next().await? {
                    let message = serde_json::from_str(&event.data).map_err(|_| malformed())?;
                    if let Some(result) =
                        peer.handle_message(message, Some(id), &self.reverse_jobs)?
                    {
                        peer.pending.take(id);
                        return Ok(result);
                    }
                }
                return Err(transport_lost());
            }
            if response.status() == StatusCode::ACCEPTED
                || response.status() == StatusCode::NO_CONTENT
            {
                return std::future::pending().await;
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| transport_lost())? {
                if bytes.len().saturating_add(chunk.len()) > MAX_FRAME_BYTES {
                    return Err(malformed());
                }
                bytes.extend_from_slice(&chunk);
            }
            let parsed = serde_json::from_slice(&bytes)
                .map_err(|_| malformed())
                .and_then(|body| result_message(body, id));
            if modern_error && !parsed.as_ref().is_ok_and(|message| message.error.is_some()) {
                return Err(EngineError::Transport(Diagnosis::RemoteError));
            }
            if parsed.is_ok() {
                peer.pending.take(id);
            }
            parsed
        };
        tokio::select! {
            _ = peer.events.lost.cancelled() => Err(transport_lost()),
            result = tokio::time::timeout(peer.events.timeout, operation) => result.map_err(|_| EngineError::Local(Diagnosis::TimedOut))?,
            result = &mut rx => result_message(result.map_err(|_| transport_lost())?, id),
        }
    }

    async fn send_notification(&self, notification: &JsonRpcNotification) -> Result<()> {
        let body = serde_json::to_vec(notification).map_err(|_| malformed())?;
        check_status(&self.peer.post(body, &[], None).await?)?;
        if !self.peer.legacy
            && notification.method == "notifications/initialized"
            && !self.listener_started.swap(true, Ordering::AcqRel)
        {
            self.spawn_listener(None).await;
        }
        Ok(())
    }

    async fn close(&self) -> Result<()> {
        self.peer.events.lost.cancel();
        self.jobs.lock().await.shutdown().await;
        let mut reverse_jobs = std::mem::take(&mut *self.reverse_jobs.lock().unwrap());
        reverse_jobs.shutdown().await;
        let session = self.peer.session.lock().unwrap().is_some();
        if session && !self.peer.legacy {
            let _ = self
                .peer
                .open(Method::DELETE, &self.peer.url, None, &[], false)
                .await;
        }
        Ok(())
    }

    fn diagnostic_secrets(&self) -> Option<Vec<String>> {
        let session = self.peer.session.lock().unwrap();
        Some(
            self.peer
                .headers
                .values()
                .chain(session.iter())
                .filter_map(|value| value.to_str().ok())
                .flat_map(|value| {
                    let token = value.split_once(' ').and_then(|(scheme, token)| {
                        (scheme.eq_ignore_ascii_case("bearer")
                            || scheme.eq_ignore_ascii_case("basic"))
                        .then_some(token)
                    });
                    std::iter::once(value).chain(token)
                })
                .map(str::to_owned)
                .chain(
                    self.peer
                        .url
                        .query_pairs()
                        .map(|(_, value)| value.into_owned()),
                )
                .collect(),
        )
    }

    fn mirrors_param_headers(&self) -> bool {
        !self.peer.legacy
    }

    fn set_dialect(&self, dialect: &McpDialect) {
        *self.peer.dialect.lock().unwrap() = Some(dialect.clone());
    }
}

fn fetch_error(error: SsrfError) -> EngineError {
    match error {
        SsrfError::BlockedAddress(_) => EngineError::Local(Diagnosis::Unauthorized),
        SsrfError::InvalidUrl(_) | SsrfError::NoHost => {
            EngineError::Local(Diagnosis::InvalidRequest)
        }
        _ => transport_lost(),
    }
}

fn check_status(response: &Response) -> Result<()> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let diagnosis = match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Diagnosis::AuthExpired,
        StatusCode::NOT_FOUND | StatusCode::GONE => Diagnosis::SessionExpired,
        StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => Diagnosis::Transient,
        _ => Diagnosis::RemoteError,
    };
    Err(EngineError::Transport(diagnosis))
}

fn endpoint_url(url: &str) -> Result<Url> {
    let url = Url::parse(url).map_err(|_| EngineError::Local(Diagnosis::InvalidRequest))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(EngineError::Local(Diagnosis::InvalidRequest));
    }
    Ok(url)
}

fn is_sse(response: &Response) -> bool {
    media_type(response) == SSE
}

fn media_type(response: &Response) -> &str {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
}

pub(crate) async fn preflight(
    url: &str,
    headers: HeaderMap,
    policy: &SsrfPolicy,
    timeout: Duration,
) -> Result<()> {
    let url = endpoint_url(url)?;
    let mut request = SafeFetchRequest::get(timeout);
    request.headers = headers;
    let private: Vec<_> = request.headers.keys().cloned().collect();
    let response = safe_open(url.as_str(), policy, request, || {}, &private).await;
    match response {
        Ok(response)
            if response.status().is_success()
                && matches!(
                    media_type(&response).to_ascii_lowercase().as_str(),
                    "text/html" | "application/xhtml+xml"
                ) =>
        {
            Err(EngineError::Rejected(Diagnosis::PreflightFailed))
        }
        Err(
            SsrfError::BlockedAddress(_)
            | SsrfError::InvalidUrl(_)
            | SsrfError::NoHost
            | SsrfError::DnsResolutionFailed { .. },
        ) => Err(EngineError::Local(Diagnosis::PreflightFailed)),
        _ => Ok(()),
    }
}

struct SseEvent {
    name: String,
    data: String,
}

struct SseReader {
    response: Response,
    chunk: bytes::Bytes,
    skip_lf: bool,
    line: Vec<u8>,
}

impl SseReader {
    fn new(response: Response) -> Self {
        Self {
            response,
            chunk: bytes::Bytes::new(),
            line: Vec::new(),
            skip_lf: false,
        }
    }

    async fn next(&mut self) -> Result<Option<SseEvent>> {
        let mut event = SseEvent {
            name: String::new(),
            data: String::new(),
        };
        while let Some(line) = self.line().await? {
            if line.is_empty() {
                if event.data.is_empty() {
                    event.name.clear();
                    continue;
                }
                event.data.pop();
                return Ok(Some(event));
            }
            let (field, value) = line.split_once(':').unwrap_or((&line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => event.name = value.to_owned(),
                "data" => {
                    if event
                        .data
                        .len()
                        .saturating_add(value.len())
                        .saturating_add(1)
                        > MAX_FRAME_BYTES
                    {
                        return Err(malformed());
                    }
                    event.data.push_str(value);
                    event.data.push('\n');
                }
                _ => {}
            }
        }
        Ok(None)
    }

    async fn line(&mut self) -> Result<Option<String>> {
        use bytes::Buf;
        loop {
            if self.chunk.is_empty() {
                let Some(chunk) = self.response.chunk().await.map_err(|_| transport_lost())? else {
                    return Ok(None);
                };
                if chunk.is_empty() {
                    continue;
                }
                self.chunk = chunk;
            }
            if std::mem::take(&mut self.skip_lf) && self.chunk.first() == Some(&b'\n') {
                self.chunk.advance(1);
            }
            let newline = self
                .chunk
                .iter()
                .position(|&byte| matches!(byte, b'\r' | b'\n'));
            let length = newline.unwrap_or(self.chunk.len());
            if self.line.len().saturating_add(length) > MAX_FRAME_BYTES {
                return Err(malformed());
            }
            self.line.extend_from_slice(&self.chunk[..length]);
            self.chunk.advance(length);
            if newline.is_some() {
                self.skip_lf = self.chunk[0] == b'\r';
                self.chunk.advance(1);
                return String::from_utf8(std::mem::take(&mut self.line))
                    .map(Some)
                    .map_err(|_| malformed());
            }
        }
    }
}
