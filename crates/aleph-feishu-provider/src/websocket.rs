use std::{collections::HashMap, sync::Arc, time::Duration};

use aleph_feishu_provider_ipc::config::FeishuActivation;
use aleph_feishu_provider_ipc::Health;
use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use serde::Deserialize;
use serde_json::json;
use tokio::{
    net::TcpStream,
    task::JoinSet,
    time::{self, Instant},
};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};
use tokio_util::sync::CancellationToken;

use crate::{rest::Rest, runtime::StateData};

const CONTROL: i32 = 0;
const DATA: i32 = 1;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_FRAGMENTS: usize = 64;
const MAX_ASSEMBLIES: usize = 16;
const MAX_ADMISSIONS: usize = 16;
const FRAGMENT_TTL: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, PartialEq, prost::Message)]
struct Header {
    #[prost(string, required, tag = "1")]
    key: String,
    #[prost(string, required, tag = "2")]
    value: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Frame {
    #[prost(uint64, required, tag = "1")]
    seq_id: u64,
    #[prost(uint64, required, tag = "2")]
    log_id: u64,
    #[prost(int32, required, tag = "3")]
    service: i32,
    #[prost(int32, required, tag = "4")]
    method: i32,
    #[prost(message, repeated, tag = "5")]
    headers: Vec<Header>,
    #[prost(string, optional, tag = "6")]
    payload_encoding: Option<String>,
    #[prost(string, optional, tag = "7")]
    payload_type: Option<String>,
    #[prost(bytes, optional, tag = "8")]
    payload: Option<Vec<u8>>,
    #[prost(string, optional, tag = "9")]
    log_id_new: Option<String>,
}

impl Frame {
    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.key == key)
            .map(|header| header.value.as_str())
    }

    fn set(&mut self, key: &str, value: impl Into<String>) {
        self.headers.retain(|header| header.key != key);
        self.headers.push(Header {
            key: key.into(),
            value: value.into(),
        });
    }

    fn ping(service: i32) -> Self {
        let mut frame = Self {
            service,
            method: CONTROL,
            ..Self::default()
        };
        frame.set("type", "ping");
        frame
    }

    fn response(mut self, code: u16, started: Instant) -> Self {
        self.set("biz_rt", started.elapsed().as_millis().to_string());
        self.payload = Some(json!({"code":code}).to_string().into_bytes());
        self
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct ClientConfig {
    ping_interval: u64,
    reconnect_count: i32,
    reconnect_interval: u64,
    reconnect_nonce: u64,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            ping_interval: 120,
            reconnect_count: -1,
            reconnect_interval: 120,
            reconnect_nonce: 30,
        }
    }
}

impl ClientConfig {
    fn valid(self) -> bool {
        (1..=600).contains(&self.ping_interval)
            && (-1..=100).contains(&self.reconnect_count)
            && (1..=600).contains(&self.reconnect_interval)
            && self.reconnect_nonce <= 600
    }
    fn heartbeat(self) -> Duration {
        Duration::from_secs(self.ping_interval)
    }
}

#[derive(Deserialize)]
struct Endpoint {
    code: i64,
    data: EndpointData,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EndpointData {
    #[serde(rename = "URL")]
    url: String,
    client_config: ClientConfig,
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct Session {
    socket: Socket,
    service: i32,
    config: ClientConfig,
}

impl Session {
    pub async fn connect(rest: &Rest, config: &FeishuActivation) -> Option<Self> {
        let response = rest
            .http
            .post(rest.base.join("/callback/ws/endpoint").ok()?)
            .json(&json!({"AppID":config.app_id,"AppSecret":config.app_secret}))
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        if response
            .content_length()
            .is_some_and(|length| length > 64 * 1024)
        {
            return None;
        }
        let mut response = response;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > 64 * 1024 {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        let Endpoint { code, data } = serde_json::from_slice(&body).ok()?;
        let EndpointData { url, client_config } = data;
        let url = reqwest::Url::parse(&url).ok()?;
        let local = rest.base.scheme() == "http";
        if code != 0
            || !client_config.valid()
            || !url.username().is_empty()
            || url.password().is_some()
            || (!local && url.scheme() != "wss")
            || (local && (url.scheme() != "ws" || url.host() != rest.base.host()))
        {
            return None;
        }
        let mut query = url.query_pairs();
        if !query.any(|(key, value)| key == "device_id" && !value.is_empty()) {
            return None;
        }
        let service = url
            .query_pairs()
            .find_map(|(key, value)| (key == "service_id").then_some(value))?
            .parse()
            .ok()?;
        let request = url.as_str().into_client_request().ok()?;
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_BYTES + 4096))
            .max_frame_size(Some(MAX_BYTES + 4096));
        let (socket, _) = time::timeout(
            Duration::from_secs(3),
            tokio_tungstenite::connect_async_with_config(request, Some(limits), true),
        )
        .await
        .ok()?
        .ok()?;
        Some(Self {
            socket,
            service,
            config: client_config,
        })
    }
}

struct Assembly {
    started: Instant,
    parts: Vec<Option<Vec<u8>>>,
    bytes: usize,
}

#[derive(Default)]
struct Fragments {
    pending: HashMap<(String, String), Assembly>,
    bytes: usize,
}

impl Fragments {
    fn expire(&mut self, now: Instant) {
        self.pending.retain(|_, assembly| {
            let live = now.duration_since(assembly.started) < FRAGMENT_TTL;
            if !live {
                self.bytes -= assembly.bytes;
            }
            live
        });
    }

    fn assemble(&mut self, frame: &mut Frame, now: Instant) -> Result<Option<Vec<u8>>, ()> {
        self.expire(now);
        let sum: usize = frame.header("sum").ok_or(())?.parse().map_err(|_| ())?;
        let seq: usize = frame.header("seq").ok_or(())?.parse().map_err(|_| ())?;
        if !(1..=MAX_FRAGMENTS).contains(&sum) || seq >= sum {
            return Err(());
        }
        let payload_size = frame.payload.as_ref().ok_or(())?.len();
        if payload_size > MAX_BYTES {
            return Err(());
        }
        if sum == 1 {
            return Ok(frame.payload.take());
        }
        let id = frame
            .header("message_id")
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .ok_or(())?;
        let trace = frame
            .header("trace_id")
            .filter(|trace| trace.len() <= 128)
            .ok_or(())?;
        let key = (id.to_owned(), trace.to_owned());
        if let Some(assembly) = self.pending.get(&key) {
            if assembly.parts.len() != sum {
                return Err(());
            }
            if let Some(previous) = &assembly.parts[seq] {
                return if Some(previous) == frame.payload.as_ref() {
                    Ok(None)
                } else {
                    Err(())
                };
            }
        } else if self.pending.len() >= MAX_ASSEMBLIES {
            return Err(());
        }
        if self.bytes + payload_size > MAX_BYTES {
            return Err(());
        }
        let assembly = self.pending.entry(key.clone()).or_insert_with(|| Assembly {
            started: now,
            parts: vec![None; sum],
            bytes: 0,
        });
        assembly.bytes += payload_size;
        self.bytes += payload_size;
        assembly.parts[seq] = frame.payload.take();
        if assembly.parts.iter().any(Option::is_none) {
            return Ok(None);
        }
        let assembly = self.pending.remove(&key).ok_or(())?;
        self.bytes -= assembly.bytes;
        Ok(Some(
            assembly.parts.into_iter().flatten().flatten().collect(),
        ))
    }
}

pub async fn run(mut session: Session, state: Arc<StateData>, cancel: CancellationToken) {
    loop {
        if session.serve(state.clone(), &cancel).await {
            return;
        }
        let policy = session.config;
        drop(session);
        state.health(Health::Reconnecting);
        let attempts = if policy.reconnect_count < 0 {
            8
        } else {
            policy.reconnect_count as u32
        };
        let mut attempt = 0;
        loop {
            if attempt >= attempts {
                state.health(Health::Degraded);
                return;
            }
            if attempt > 0 {
                state.health(Health::Degraded);
            }
            let delay = if attempt == 0 {
                let entropy = uuid::Uuid::new_v4().as_u128() as u64;
                entropy % (policy.reconnect_nonce + 1)
            } else {
                policy.reconnect_interval
            };
            attempt += 1;
            let connected = tokio::select! {
                _ = cancel.cancelled() => return,
                connected = async {
                    time::sleep(Duration::from_secs(delay)).await;
                    Session::connect(&state.rest, &state.config).await
                } => connected,
            };
            if let Some(connected) = connected {
                session = connected;
                state.health(Health::Ready);
                break;
            }
        }
    }
}

impl Session {
    async fn serve(&mut self, state: Arc<StateData>, cancel: &CancellationToken) -> bool {
        let mut fragments = Fragments::default();
        let mut pending = JoinSet::new();
        let mut next_ping = Instant::now();
        let mut awaiting_pong_since = None;
        let stopped = loop {
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => break true,
                _ = time::sleep_until(next_ping) => {
                    let now = Instant::now();
                    if awaiting_pong_since.is_some_and(|sent: Instant| sent.elapsed() >= self.config.heartbeat() * 2) { break false; }
                    awaiting_pong_since.get_or_insert(now);
                    fragments.expire(now);
                    next_ping = now + self.config.heartbeat();
                    self.write(Frame::ping(self.service)).await
                }
                completed = pending.join_next(), if !pending.is_empty() => {
                    match completed { Some(Ok(frame)) => self.write(frame).await, _ => true }
                }
                item = self.socket.next() => {
                    match item {
                        Some(Ok(Message::Binary(bytes))) => {
                            if let Ok(mut frame) = Frame::decode(bytes) {
                                match (frame.method, frame.header("type")) {
                                    (CONTROL, Some("pong")) => {
                                        awaiting_pong_since = None;
                                        if let Some(config) = frame.payload.as_deref().and_then(|payload| serde_json::from_slice::<ClientConfig>(payload).ok()).filter(|config| config.valid()) {
                                            self.config = config;
                                            next_ping = Instant::now() + config.heartbeat();
                                        }
                                        true
                                    }
                                    (DATA, Some("event")) => {
                                        let started = Instant::now();
                                        match fragments.assemble(&mut frame, started) {
                                            Ok(None) => true,
                                            Ok(Some(payload)) if pending.len() < MAX_ADMISSIONS => {
                                                let state = state.clone();
                                                pending.spawn(async move {
                                                    let accepted = match std::str::from_utf8(&payload) {
                                                        Ok(raw) => state.accept(raw).await.is_ok(),
                                                        Err(_) => false,
                                                    };
                                                    frame.response(if accepted { 200 } else { 500 }, started)
                                                });
                                                true
                                            }
                                            _ => self.write(frame.response(500, started)).await,
                                        }
                                    }
                                    _ => true,
                                }
                            } else { true }
                        }
                        Some(Ok(Message::Ping(_))) => time::timeout(WRITE_TIMEOUT, self.socket.flush()).await.is_ok_and(|result| result.is_ok()),
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => false,
                        _ => true,
                    }
                }
            };
            if !result {
                break false;
            }
        };
        pending.shutdown().await;
        let _ = time::timeout(WRITE_TIMEOUT, self.socket.close(None)).await;
        stopped
    }

    async fn write(&mut self, frame: Frame) -> bool {
        time::timeout(
            WRITE_TIMEOUT,
            self.socket
                .send(Message::Binary(frame.encode_to_vec().into())),
        )
        .await
        .is_ok_and(|result| result.is_ok())
    }
}
