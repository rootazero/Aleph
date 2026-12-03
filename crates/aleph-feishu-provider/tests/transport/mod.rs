mod cards;

use super::*;
use aleph_feishu_provider_ipc::{
    config::{GroupPolicy, GroupSessionScope},
    Admission, CoreReply, FeishuSend, Health, ProviderRequest, Responder, StagedAttachment,
};
use aleph_slot_api::channel::OutboundMessage;
use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{any, get, post},
    Json, Router,
};
use futures_util::StreamExt;
use prost::Message as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        Arc,
    },
};
use tokio::{
    sync::{mpsc, Mutex, Notify},
    task::JoinHandle,
};

pub(super) struct Platform {
    pub(super) address: SocketAddr,
    state: Arc<PlatformState>,
    worker: JoinHandle<()>,
    sockets: mpsc::Receiver<Socket>,
}

struct Socket {
    to_provider: mpsc::Sender<Message>,
    from_provider: mpsc::Receiver<Message>,
}

struct PlatformState {
    address: SocketAddr,
    sockets: mpsc::Sender<Socket>,
    endpoint_calls: AtomicUsize,
    reject_connection: AtomicBool,
    hold_send: AtomicBool,
    effects: Mutex<Vec<(String, Vec<u8>)>>,
    visible: Mutex<Vec<String>>,
    retry_image_calls: AtomicUsize,
    changed: Notify,
    card_fixture: cards::CardFixture,
}

impl Drop for Platform {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl Platform {
    pub(super) async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, sockets) = mpsc::channel(8);
        let state = Arc::new(PlatformState {
            address,
            sockets: tx,
            endpoint_calls: AtomicUsize::new(0),
            reject_connection: AtomicBool::new(false),
            hold_send: AtomicBool::new(false),
            effects: Mutex::new(vec![]),
            visible: Mutex::new(vec![]),
            retry_image_calls: AtomicUsize::new(0),
            changed: Notify::new(),
            card_fixture: cards::CardFixture::default(),
        });
        let platform_api = Router::new()
            .route("/callback/ws/endpoint", post(endpoint))
            .route("/open-apis/auth/v3/app_access_token/internal", post(auth))
            .route("/open-apis/bot/v3/info", get(bot))
            .route("/open-apis/contact/v3/users/ou_sender", get(profile))
            .route("/open-apis/cardkit/v1/cards", any(cards::effect))
            .route("/open-apis/cardkit/v1/cards/{*path}", any(cards::effect))
            .route(
                "/open-apis/im/v1/messages/{message}/reactions",
                any(cards::effect),
            )
            .route(
                "/open-apis/im/v1/messages/{message}/reactions/{reaction}",
                any(cards::effect),
            )
            .route("/open-apis/im/v1/{*effect}", post(effect));
        let app = Router::new()
            .route("/socket", get(socket))
            .nest("/lark-proxy", platform_api)
            .with_state(state.clone());
        let worker = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            address,
            state,
            worker,
            sockets,
        }
    }
}

async fn endpoint(
    State(state): State<Arc<PlatformState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert!(headers.get("authorization").is_none());
    assert_eq!(
        body,
        json!({"AppID":"fixture-app","AppSecret":"fixture-secret"})
    );
    state.endpoint_calls.fetch_add(1, SeqCst);
    if state.reject_connection.load(SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    Json(json!({"code":0,"data":{"URL":format!("ws://{}/socket?device_id=fixture&service_id=47",state.address),"ClientConfig":{"PingInterval":1,"ReconnectCount":4,"ReconnectInterval":1,"ReconnectNonce":0}}})).into_response()
}

async fn socket(
    State(state): State<Arc<PlatformState>>,
    uri: Uri,
    ws: WebSocketUpgrade,
) -> Response {
    assert_eq!(uri.query(), Some("device_id=fixture&service_id=47"));
    ws.on_upgrade(move |socket| drive_socket(socket, state))
}

async fn drive_socket(mut socket: WebSocket, state: Arc<PlatformState>) {
    let (from_provider, rx) = mpsc::channel(128);
    let (tx, mut to_provider) = mpsc::channel(128);
    if state
        .sockets
        .send(Socket {
            to_provider: tx,
            from_provider: rx,
        })
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            message = socket.next() => {
                let Some(Ok(message)) = message else { return; };
                if from_provider.send(message).await.is_err() { return; }
            }
            message = to_provider.recv() => {
                let Some(message) = message else { return; };
                if socket.send(message).await.is_err() { return; }
            }
        }
    }
}

async fn auth(Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(
        body,
        json!({"app_id":"fixture-app","app_secret":"fixture-secret"})
    );
    Json(json!({"code":0,"app_access_token":"fixture-tenant","expire":3600}))
}

async fn bot(headers: HeaderMap) -> Json<Value> {
    assert_eq!(headers["authorization"], "Bearer fixture-tenant");
    Json(json!({"code":0,"bot":{"open_id":"ou_bot"}}))
}

async fn profile(headers: HeaderMap, uri: Uri) -> Json<Value> {
    assert_eq!(headers["authorization"], "Bearer fixture-tenant");
    assert_eq!(uri.query(), Some("user_id_type=open_id"));
    Json(json!({"code":0,"data":{"user":{"name":"Fixture Sender"}}}))
}

async fn effect(
    State(state): State<Arc<PlatformState>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    assert_eq!(headers["authorization"], "Bearer fixture-tenant");
    state
        .effects
        .lock()
        .await
        .push((uri.to_string(), body.to_vec()));
    state.changed.notify_one();
    while state.hold_send.load(SeqCst) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    if uri.path().ends_with("/images") {
        return Json(json!({"code":0,"data":{"image_key":"img_fixture"}})).into_response();
    }
    let message: Value = serde_json::from_slice(&body).unwrap();
    let content: Value = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
    let text = content["text"].as_str().unwrap_or_default();
    match text {
        "header throttle" => {
            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "17")]).into_response();
        }
        "default throttle" | "failed caption" => {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
        "forbidden message" => {
            return (StatusCode::FORBIDDEN, "<html>Forbidden</html>").into_response();
        }
        "body throttle" => {
            return (StatusCode::BAD_REQUEST, Json(json!({"code":99991400}))).into_response();
        }
        _ => {}
    }
    let kind = message["msg_type"].as_str().unwrap();
    if kind == "image"
        && message["receive_id"] == "oc_retry"
        && state.retry_image_calls.fetch_add(1, SeqCst) == 0
    {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "19")]).into_response();
    }
    state.visible.lock().await.push(if text.is_empty() {
        kind.into()
    } else {
        text.into()
    });
    if text == "lost response" {
        let interrupted = futures_util::stream::iter([
            Ok(Bytes::from_static(b"{\"code\":0,")),
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "fixture response lost",
            )),
        ]);
        return axum::body::Body::from_stream(interrupted).into_response();
    }
    Json(json!({"code":0,"data":{"message_id":"om_sent"}})).into_response()
}

pub(super) fn free_callback() -> SocketAddr {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
}

pub(super) fn webhook_shape(callback: SocketAddr) -> TransportShape {
    TransportShape::Webhook {
        host: callback.ip().to_string(),
        port: callback.port(),
        path: "/feishu/events".into(),
    }
}

async fn activate(
    mut writer: ChildStdin,
    mut reader: ChildStdout,
    transport: TransportShape,
    root: Option<std::path::PathBuf>,
) -> (Duplex, aleph_feishu_provider_ipc::Incoming) {
    let binding = BindingId::fresh();
    handshake(&mut writer, &mut reader, binding, transport).await;
    let mut frame = activation(binding, 17);
    let FrameBody::CoreRequest(CoreRequest::Activate(config)) = &mut frame.body else {
        unreachable!()
    };
    config.inbound.channel_id = "work-feishu".into();
    config.inbound.group_policy = GroupPolicy::Allowlist(vec!["oc_chat".into()]);
    config.inbound.group_session_scope = GroupSessionScope::Thread;
    config.staging_root = root;
    write_frame(&mut writer, &frame, HANDSHAKE_LIMIT)
        .await
        .unwrap();
    let reply = read_frame(&mut reader, HANDSHAKE_LIMIT).await.unwrap();
    assert!(matches!(
        reply.body,
        FrameBody::ProviderReply(ProviderReply::Activated)
    ));
    let (connection, incoming) = Duplex::start(reader, writer, Role::Core, binding, 17);
    wait_health(&connection, Health::Ready).await;
    (connection, incoming)
}

async fn wait_health(connection: &Duplex, expected: Health) {
    connection
        .health()
        .wait_for(|value| *value == Some(expected))
        .await
        .unwrap();
}

async fn stop(connection: &Duplex) {
    assert!(matches!(
        connection
            .call(
                FrameBody::CoreRequest(CoreRequest::Stop),
                Instant::now() + LIMIT
            )
            .await,
        Ok(FrameBody::ProviderReply(ProviderReply::Stopped))
    ));
    connection.closed().await;
}

fn event(id: &str, mentions_bot: bool) -> Value {
    let bot = if mentions_bot { "ou_bot" } else { "ou_else" };
    json!({"schema":"2.0","header":{"event_type":"im.message.receive_v1","token":"fixture-token"},"event":{
        "sender":{"sender_id":{"open_id":"ou_sender"},"sender_type":"user"},
        "message":{"message_id":id,"chat_id":"oc_chat","chat_type":"group","message_type":"text","content":"{\"text\":\"@_user_1 hello\"}","root_id":"om_root","parent_id":"om_parent",
        "mentions":[{"key":"@_user_1","id":{"open_id":bot},"name":"bot"}]}
    }})
}

async fn inbound(incoming: &mut aleph_feishu_provider_ipc::Incoming, id: &str) -> Responder {
    let (frame, responder) = incoming.recv().await.unwrap();
    let FrameBody::ProviderRequest(ProviderRequest::AdmitInbound(message)) = frame.body else {
        panic!("unexpected frame")
    };
    assert_eq!(message.id.as_str(), id);
    assert_eq!(message.channel_id.as_str(), "work-feishu");
    assert_eq!(message.conversation_id.as_str(), "oc_chat:om_root");
    assert_eq!(message.reply_to.unwrap().as_str(), "om_parent");
    assert_eq!(message.text, "hello");
    assert_eq!(message.sender_name.as_deref(), Some("Fixture Sender"));
    responder
}

fn admit(responder: Responder, admission: Admission) {
    responder
        .reply(FrameBody::CoreReply(CoreReply::Admission(admission)))
        .unwrap();
}

fn callback_request(
    address: SocketAddr,
    payload: Value,
    valid_signature: bool,
) -> reqwest::RequestBuilder {
    use base64::{prelude::BASE64_STANDARD, Engine};
    use cbc::cipher::{block_padding::Pkcs7, BlockModeEncrypt, KeyIvInit};
    let key = Sha256::digest(b"fixture-key");
    let iv = [0x42; 16];
    let bytes = cbc::Encryptor::<aes_cbc::Aes256>::new(&key, &iv.into())
        .encrypt_padded_vec::<Pkcs7>(payload.to_string().as_bytes());
    let encrypted = BASE64_STANDARD.encode([iv.as_slice(), bytes.as_slice()].concat());
    let body = json!({"encrypt":encrypted}).to_string();
    let timestamp = chrono::Utc::now().timestamp().to_string();
    let signature = if valid_signature {
        hex::encode(Sha256::digest(format!("{timestamp}noncefixture-key{body}")))
    } else {
        "invalid".into()
    };
    reqwest::Client::new()
        .post(format!("http://{address}/feishu/events"))
        .body(body)
        .header("x-lark-request-timestamp", timestamp)
        .header("x-lark-request-nonce", "nonce")
        .header("x-lark-signature", signature)
}

#[tokio::test]
async fn feishu_transport_webhook_receipt_follows_router_receipt() {
    let platform = Platform::start().await;
    let address = free_callback();
    fixture_at(Some(platform.address), move |writer, reader| async move {
        let (connection, mut incoming) = activate(writer, reader, webhook_shape(address), None).await;
        let challenge = callback_request(address, json!({"challenge":"fixture-challenge","token":"fixture-token"}), true).send().await.unwrap();
        assert_eq!(challenge.json::<Value>().await.unwrap(), json!({"challenge":"fixture-challenge"}));
        let mut invalid = event("om_wrong_token", true);
        invalid["header"]["token"] = json!("wrong");
        for (payload, sign) in [(invalid, true), (event("om_wrong_sig", true), false)] {
            assert_eq!(callback_request(address, payload, sign).send().await.unwrap().status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(callback_request(address, event("om_ignored", false), true).send().await.unwrap().status(), StatusCode::OK);
        assert_eq!(callback_request(address, json!({"schema":"2.0", "header":{"token":"fixture-token","event_type":"im.message.receive_v1"}}), true).send().await.unwrap().status(), StatusCode::BAD_REQUEST);
        for (id, admission, status) in [("om_busy", Admission::Retry, StatusCode::SERVICE_UNAVAILABLE), ("om_ok", Admission::Accepted, StatusCode::OK)] {
            let request = tokio::spawn(callback_request(address, event(id, true), true).send());
            let response = inbound(&mut incoming, id).await;
            assert!(!request.is_finished());
            admit(response, admission);
            assert_eq!(request.await.unwrap().unwrap().status(), status);
        }
        let menu = json!({"schema":"2.0", "header":{"token":"fixture-token", "event_type":"application.bot.menu_v6"},
            "event":{"event_key":"settings", "timestamp":"1700000000000", "operator":{
                "operator_id":{"open_id":"ou_sender"}, "operator_name":"Fixture Sender"}}});
        let request = tokio::spawn(callback_request(address, menu, true).send());
        let (frame, response) = incoming.recv().await.unwrap();
        let FrameBody::ProviderRequest(ProviderRequest::AdmitInbound(message)) = frame.body else {
            panic!("expected a bot menu observation");
        };
        assert_eq!(message.id.as_str(), "menu:ou_sender:1700000000000");
        assert_eq!(message.conversation_id.as_str(), "dm:ou_sender");
        assert_eq!(message.sender_name.as_deref(), Some("Fixture Sender"));
        assert_eq!(message.text, "[Menu] settings");
        assert!(!message.is_group);
        assert!(message.reply_to.is_none());
        admit(response, Admission::Accepted);
        assert_eq!(request.await.unwrap().unwrap().status(), StatusCode::OK);
        let mut file = event("om_file", true);
        file["event"]["message"]["message_type"] = json!("file");
        file["event"]["message"]["content"] = json!(r#"{"file_name":"report.pdf"}"#);
        let request = tokio::spawn(callback_request(address, file, true).send());
        let (frame, response) = incoming.recv().await.unwrap();
        let FrameBody::ProviderRequest(ProviderRequest::AdmitInbound(message)) = frame.body else {
            panic!("expected a file message observation");
        };
        assert_eq!(message.id.as_str(), "om_file");
        assert_eq!(message.text, "report.pdf");
        admit(response, Admission::Accepted);
        assert_eq!(request.await.unwrap().unwrap().status(), StatusCode::OK);

        let mut held = Vec::new();
        for index in 0..aleph_feishu_provider_ipc::APPLICATION_SLOTS {
            let id = format!("om_full_{index}");
            let request = tokio::spawn(callback_request(address, event(&id, true), true).send());
            held.push((request, inbound(&mut incoming, &id).await));
        }
        assert_eq!(callback_request(address, event("om_overflow", true), true).send().await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        for (request, response) in held {
            admit(response, Admission::Retry);
            assert_eq!(request.await.unwrap().unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        }
        connection.revoke_application();
        assert_eq!(callback_request(address, event("om_unavailable", true), true).send().await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        let mut stalled_http = tokio::net::TcpStream::connect(address).await.unwrap();
        stalled_http.write_all(b"POST /feishu/events HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4096\r\n\r\npartial").await.unwrap();
        stop(&connection).await;
        assert!(tokio::net::TcpStream::connect(address).await.is_err());
        use tokio::io::AsyncReadExt;
        assert!(!matches!(stalled_http.read(&mut [0]).await, Ok(1..)));
    }, true).await;
}

// Independently declare the SDK wire schema. The fixture uses no provider codec.
#[derive(Clone, PartialEq, prost::Message)]
struct WireHeader {
    #[prost(string, required, tag = "1")]
    name: String,
    #[prost(string, required, tag = "2")]
    value: String,
}
#[derive(Clone, PartialEq, prost::Message)]
struct Wire {
    #[prost(uint64, required, tag = "1")]
    seq: u64,
    #[prost(uint64, required, tag = "2")]
    log: u64,
    #[prost(int32, required, tag = "3")]
    service: i32,
    #[prost(int32, required, tag = "4")]
    method: i32,
    #[prost(message, repeated, tag = "5")]
    headers: Vec<WireHeader>,
    #[prost(string, optional, tag = "6")]
    encoding: Option<String>,
    #[prost(string, optional, tag = "7")]
    kind: Option<String>,
    #[prost(bytes, optional, tag = "8")]
    payload: Option<Vec<u8>>,
    #[prost(string, optional, tag = "9")]
    log_new: Option<String>,
}

impl Wire {
    fn new(sequence: u64, message_id: &str, sum: usize, seq: usize, payload: &[u8]) -> Self {
        let headers = [
            ("type", "event".into()),
            ("message_id", message_id.into()),
            ("trace_id", "trace-fixture".into()),
            ("sum", sum.to_string()),
            ("seq", seq.to_string()),
        ]
        .into_iter()
        .map(|(name, value)| WireHeader {
            name: name.into(),
            value,
        })
        .collect();
        Self {
            seq: sequence,
            log: 44,
            service: 47,
            method: 1,
            headers,
            encoding: Some("identity".into()),
            kind: Some("json".into()),
            payload: Some(payload.to_vec()),
            log_new: Some("log-fixture".into()),
        }
    }
    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name == key)
            .map(|header| header.value.as_str())
    }
}

impl Socket {
    async fn write(&self, frame: &Wire) {
        self.to_provider
            .send(Message::Binary(frame.encode_to_vec().into()))
            .await
            .unwrap();
    }
    async fn binary(&mut self) -> Wire {
        loop {
            if let Message::Binary(data) = self.from_provider.recv().await.unwrap() {
                return Wire::decode(data).unwrap();
            }
        }
    }
    async fn pong(&self) {
        self.write(&Wire { service: 47, headers: vec![WireHeader { name: "type".into(), value: "pong".into() }], payload: Some(br#"{"PingInterval":1,"ReconnectCount":4,"ReconnectInterval":1,"ReconnectNonce":0}"#.to_vec()), ..Wire::default() }).await;
    }
    async fn ack(&mut self, expected: &Wire, code: u16) {
        loop {
            let mut frame = self.binary().await;
            if frame.header("type") == Some("ping") {
                self.pong().await;
                continue;
            }
            assert!(frame.header("biz_rt").unwrap().parse::<u128>().is_ok());
            assert_eq!(
                serde_json::from_slice::<Value>(frame.payload.as_ref().unwrap()).unwrap()["code"],
                code
            );
            frame.headers.retain(|header| header.name != "biz_rt");
            frame.payload.clone_from(&expected.payload);
            assert_eq!(&frame, expected);
            return;
        }
    }
}

#[tokio::test]
async fn feishu_transport_binary_ack_and_heartbeat() {
    let mut platform = Platform::start().await;
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let (connection, mut incoming) =
                activate(writer, reader, TransportShape::WebSocket, None).await;
            let mut socket = platform.sockets.recv().await.unwrap();
            let first_ping = socket.binary().await;
            assert_eq!(
                (
                    first_ping.method,
                    first_ping.service,
                    first_ping.header("type")
                ),
                (0, 47, Some("ping"))
            );
            socket.pong().await;
            let ignored = Wire::new(
                8,
                "ignored-event",
                1,
                0,
                event("om_ignored", false).to_string().as_bytes(),
            );
            socket.write(&ignored).await;
            socket.ack(&ignored, 200).await;
            assert!(timeout(Duration::from_millis(100), incoming.recv())
                .await
                .is_err());
            let mut card = Wire::new(
                7,
                "card",
                1,
                0,
                event("om_card", true).to_string().as_bytes(),
            );
            card.headers
                .iter_mut()
                .find(|header| header.name == "type")
                .unwrap()
                .value = "card".into();
            socket.write(&card).await;
            assert!(timeout(Duration::from_millis(100), incoming.recv())
                .await
                .is_err());
            let frame = Wire::new(
                9,
                "event-a",
                1,
                0,
                event("om_slow", true).to_string().as_bytes(),
            );
            socket.write(&frame).await;
            let pending = inbound(&mut incoming, "om_slow").await;
            socket
                .to_provider
                .send(Message::Ping(Bytes::from_static(b"rfc")))
                .await
                .unwrap();
            let mut rfc_pong = false;
            loop {
                match socket.from_provider.recv().await.unwrap() {
                    Message::Pong(payload) => rfc_pong = payload == Bytes::from_static(b"rfc"),
                    Message::Binary(data) => {
                        let wire = Wire::decode(data).unwrap();
                        assert_eq!(wire.header("type"), Some("ping"));
                        socket.pong().await;
                        if rfc_pong {
                            break;
                        }
                    }
                    _ => panic!("unexpected heartbeat response"),
                }
            }
            let frame2 = Wire::new(
                10,
                "event-b",
                1,
                0,
                event("om_fast", true).to_string().as_bytes(),
            );
            socket.write(&frame2).await;
            admit(inbound(&mut incoming, "om_fast").await, Admission::Accepted);
            socket.ack(&frame2, 200).await;
            admit(pending, Admission::Retry);
            socket.ack(&frame, 500).await;
            assert_eq!(platform.state.endpoint_calls.load(SeqCst), 1);
            stop(&connection).await;
        },
        true,
    )
    .await;
}

#[tokio::test]
async fn feishu_transport_fragment_capacity_and_expiry() {
    let mut platform = Platform::start().await;
    fixture_at(Some(platform.address), move |writer, reader| async move {
        let (connection, mut incoming) = activate(writer, reader, TransportShape::WebSocket, None).await;
        let mut socket = platform.sockets.recv().await.unwrap();
        let raw = event("om_fragments", true).to_string();
        let (a, b) = raw.as_bytes().split_at(raw.len() / 2);
        for index in 0..16 {
            socket.write(&Wire::new(index, &format!("assembly-{index}"), 2, 1, b)).await;
        }
        let overflow = Wire::new(37, "overflow", 2, 1, b);
        socket.write(&overflow).await;
        socket.ack(&overflow, 500).await;
        let until = Instant::now() + Duration::from_millis(5200);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(until) => break,
                ping = socket.binary() => { assert_eq!(ping.header("type"), Some("ping")); socket.pong().await; }
            }
        }
        let orphan = Wire::new(38, "assembly-0", 2, 0, a);
        socket.write(&orphan).await;
        assert!(timeout(Duration::from_millis(100), incoming.recv()).await.is_err());
        let first = Wire::new(39, "after-window", 2, 0, a);
        let last = Wire::new(40, "after-window", 2, 1, b);
        socket.write(&last).await;
        socket.write(&last).await;
        assert!(timeout(Duration::from_millis(100), incoming.recv()).await.is_err());
        socket.write(&first).await;
        admit(inbound(&mut incoming, "om_fragments").await, Admission::Duplicate);
        socket.ack(&first, 200).await;
        let valid = Wire::new(41, "final", 1, 0, event("om_after_expiry", true).to_string().as_bytes());
        socket.write(&valid).await;
        admit(inbound(&mut incoming, "om_after_expiry").await, Admission::Accepted);
        socket.ack(&valid, 200).await;
        stop(&connection).await;
    }, true).await;
}

#[tokio::test]
async fn feishu_transport_reconnect_reports_health() {
    let mut platform = Platform::start().await;
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let (connection, _) = activate(writer, reader, TransportShape::WebSocket, None).await;
            let socket = platform.sockets.recv().await.unwrap();
            platform.state.reject_connection.store(true, SeqCst);
            socket.to_provider.send(Message::Close(None)).await.unwrap();
            wait_health(&connection, Health::Reconnecting).await;
            wait_health(&connection, Health::Degraded).await;
            platform.state.reject_connection.store(false, SeqCst);
            let mut socket = platform.sockets.recv().await.unwrap();
            wait_health(&connection, Health::Ready).await;
            assert_eq!(socket.binary().await.header("type"), Some("ping"));
            assert!(platform.state.endpoint_calls.load(SeqCst) >= 3);
            stop(&connection).await;
        },
        true,
    )
    .await;
}

#[tokio::test]
async fn actual_child_rejects_occupied_activation_and_releases_callback_on_eof() {
    let platform = Platform::start().await;
    let busy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = busy.local_addr().unwrap();
    fixture_at(
        Some(platform.address),
        move |mut writer, mut reader| async move {
            let binding = BindingId::fresh();
            handshake(&mut writer, &mut reader, binding, webhook_shape(address)).await;
            write_frame(&mut writer, &activation(binding, 18), HANDSHAKE_LIMIT)
                .await
                .unwrap();
            let reply = read_frame(&mut reader, HANDSHAKE_LIMIT).await.unwrap();
            assert_eq!(
                (reply.binding, reply.generation, reply.id),
                (binding, Some(18), RequestId(2))
            );
            assert!(matches!(
                reply.body,
                FrameBody::ProviderReply(ProviderReply::Rejected)
            ));
            drop(busy);
        },
        true,
    )
    .await;
    let address = free_callback();
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let (connection, _) = activate(writer, reader, webhook_shape(address), None).await;
            let stalled = tokio::net::TcpStream::connect(address).await.unwrap();
            connection.close_and_wait().await;
            let until = Instant::now() + Duration::from_secs(2);
            while tokio::net::TcpStream::connect(address).await.is_ok() {
                assert!(
                    Instant::now() < until,
                    "companion left the callback listener open after EOF"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            drop(stalled);
        },
        true,
    )
    .await;
}

async fn send(
    connection: &Duplex,
    message: OutboundMessage,
    attachment: Option<StagedAttachment>,
) -> Effect {
    match connection
        .call(
            FrameBody::CoreRequest(CoreRequest::Send(FeishuSend {
                message,
                attachment,
            })),
            Instant::now() + LIMIT,
        )
        .await
        .unwrap()
    {
        FrameBody::ProviderReply(ProviderReply::Sent(effect)) => effect,
        _ => panic!("unexpected send reply"),
    }
}

#[tokio::test]
async fn feishu_transport_ordinary_delivery_outcomes() {
    let platform = Platform::start().await;
    let root = tempfile::tempdir().unwrap();
    let callback = free_callback();
    fixture_at(
        Some(platform.address),
        move |writer, reader| async move {
            let (connection, _incoming) = activate(
                writer,
                reader,
                webhook_shape(callback),
                Some(root.path().to_owned()),
            )
            .await;
            let mut throttles = Vec::new();
            for text in ["header throttle", "default throttle", "body throttle"] {
                throttles
                    .push(send(&connection, OutboundMessage::text("oc_chat", text), None).await);
            }
            let image = b"fixture-retry-image";
            let stage = |bytes: &[u8]| {
                let id = uuid::Uuid::new_v4();
                std::fs::write(root.path().join(id.simple().to_string()), bytes).unwrap();
                StagedAttachment {
                    id,
                    size: bytes.len() as u64,
                    mime_type: "image/png".into(),
                    filename: "fixture.png".into(),
                }
            };
            let first = stage(image);
            let first_path = root.path().join(first.id.simple().to_string());
            throttles.push(
                send(
                    &connection,
                    OutboundMessage::text("oc_retry", ""),
                    Some(first),
                )
                .await,
            );
            std::fs::remove_file(first_path).unwrap();
            let retry = send(
                &connection,
                OutboundMessage::text("oc_retry", ""),
                Some(stage(image)),
            )
            .await;
            let lost = send(
                &connection,
                OutboundMessage::text("oc_chat", "lost response"),
                None,
            )
            .await;
            let partial = send(
                &connection,
                OutboundMessage::text("oc_chat", "failed caption"),
                Some(stage(b"different fixture image")),
            )
            .await;
            let forbidden = send(
                &connection,
                OutboundMessage::text("oc_chat", "forbidden message"),
                None,
            )
            .await;
            assert_eq!(forbidden, Effect::HttpForbidden);
            assert_eq!(lost, Effect::UnknownOutcome);
            assert_eq!(partial, Effect::UnknownOutcome);
            assert_eq!(
                retry,
                Effect::Confirmed {
                    message_id: Some("om_sent".into())
                }
            );
            assert_eq!(
                *platform.state.visible.lock().await,
                ["image", "lost response", "image"]
            );
            let effects = platform.state.effects.lock().await;
            let trace: Vec<String> = effects
                .iter()
                .map(|(uri, body)| {
                    if uri.ends_with("/images") {
                        return "upload".into();
                    }
                    let message: Value = serde_json::from_slice(body).unwrap();
                    let content: Value =
                        serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
                    if message["msg_type"] == "image" {
                        assert_eq!(content["image_key"], "img_fixture");
                        return format!("image {}", message["receive_id"].as_str().unwrap());
                    }
                    content["text"].as_str().unwrap().into()
                })
                .collect();
            drop(effects);
            stop(&connection).await;
            assert_eq!(
                throttles,
                [17, 5, 5, 19].map(|retry_after_secs| Effect::RateLimited { retry_after_secs })
            );
            assert_eq!(
                trace,
                [
                    "header throttle",
                    "default throttle",
                    "body throttle",
                    "upload",
                    "image oc_retry",
                    "image oc_retry",
                    "lost response",
                    "upload",
                    "image oc_chat",
                    "failed caption",
                    "forbidden message",
                ]
            );
        },
        true,
    )
    .await;
}

#[tokio::test]
async fn feishu_transport_ordinary_thread_and_media() {
    let platform = Platform::start().await;
    let root = tempfile::tempdir().unwrap();
    let callback = free_callback();
    fixture_at(Some(platform.address), move |writer, reader| async move {
        let (connection, mut incoming) = activate(writer, reader, webhook_shape(callback), Some(root.path().to_owned())).await;
        let delivered = Effect::Confirmed { message_id: Some("om_sent".into()) };
        assert_eq!(send(&connection, OutboundMessage::text("oc_chat:om_root", "thread").with_reply_to("om_parent"), None).await, delivered);
        assert_eq!(send(&connection, OutboundMessage::text("oc_chat:ou_sender", "group"), None).await, delivered);
        assert_eq!(send(&connection, OutboundMessage::text("dm:ou_sender", "direct"), None).await, delivered);
        let image_id = uuid::Uuid::new_v4();
        let image = b"fixture-image-content";
        std::fs::write(root.path().join(image_id.simple().to_string()), image).unwrap();
        let staged = |id| StagedAttachment { id, size: image.len() as u64, mime_type: "image/png".into(), filename: "fixture.png".into() };
        assert_eq!(send(&connection, OutboundMessage::text("oc_chat", ""), Some(staged(uuid::Uuid::new_v4()))).await, Effect::DefinitelyUnsent);
        #[cfg(unix)]
        {
            let destination = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(destination.path(), image).unwrap();
            let link = uuid::Uuid::new_v4();
            std::os::unix::fs::symlink(destination.path(), root.path().join(link.simple().to_string())).unwrap();
            assert_eq!(send(&connection, OutboundMessage::text("oc_chat", ""), Some(staged(link))).await, Effect::DefinitelyUnsent);
        }
        let mut traversal = staged(image_id);
        traversal.filename = "../../fixture.png".into();
        assert_eq!(send(&connection, OutboundMessage::text("oc_chat", ""), Some(traversal)).await, Effect::DefinitelyUnsent);
        let generic = aleph_slot_api::channel::Attachment {
            id: "untrusted-path".into(), mime_type: "image/png".into(), filename: None, size: None, url: None,
            path: Some(root.path().join(image_id.simple().to_string()).display().to_string()), data: None,
            is_voice_note: false, is_video_note: false,
        };
        assert_eq!(send(&connection, OutboundMessage::text("oc_chat", "").with_attachment(generic), None).await, Effect::DefinitelyUnsent);
        assert_eq!(send(&connection, OutboundMessage::text("oc_chat:om_root", "caption").with_reply_to("om_parent"), Some(staged(image_id))).await, delivered);
        let effects = platform.state.effects.lock().await;
        assert_eq!(effects.len(), 6);
        assert_eq!(effects[0].0, "/open-apis/im/v1/messages/om_parent/reply");
        let direct: Value = serde_json::from_slice(&effects[1].1).unwrap();
        assert_eq!(effects[1].0, "/open-apis/im/v1/messages?receive_id_type=chat_id");
        assert_eq!(direct["receive_id"], "oc_chat");
        let dm: Value = serde_json::from_slice(&effects[2].1).unwrap();
        assert_eq!(effects[2].0, "/open-apis/im/v1/messages?receive_id_type=open_id");
        assert_eq!(dm["receive_id"], "ou_sender");
        assert_eq!(effects[3].0, "/open-apis/im/v1/images");
        assert!(effects[3].1.windows(image.len()).any(|bytes| bytes == image));
        assert_eq!(effects[4].0, effects[0].0);
        assert_eq!(effects[5].0, effects[0].0);
        drop(effects);
        // Stop can drain a send whose platform response never arrives.
        platform.state.hold_send.store(true, SeqCst);
        platform.state.changed.notify_waiters();
        let mut slow = Box::pin(connection.call(
            FrameBody::CoreRequest(CoreRequest::Send(FeishuSend {
                message: OutboundMessage::text("oc_chat", "slow"),
                attachment: None,
            })),
            Instant::now() + LIMIT,
        ));
        loop {
            let changed = platform.state.changed.notified();
            if platform.state.effects.lock().await.len() == 7 { break; }
            tokio::select! { _ = changed => {}, _ = &mut slow => panic!("send finished while held") }
        }
        let callback_request = tokio::spawn(callback_request(callback, event("om_during_send", true), true).send());
        admit(inbound(&mut incoming, "om_during_send").await, Admission::Accepted);
        assert_eq!(callback_request.await.unwrap().unwrap().status(), StatusCode::OK);
        stop(&connection).await;
        assert!(matches!(slow.await, Ok(FrameBody::ProviderReply(ProviderReply::Sent(Effect::UnknownOutcome)))));
        assert!(tokio::net::TcpStream::connect(callback).await.is_err());
    }, true).await;
}
