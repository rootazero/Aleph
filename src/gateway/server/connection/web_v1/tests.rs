use std::{net::SocketAddr, sync::Arc};

use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{header, Request, StatusCode},
    Router,
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use crate::gateway::{
    security::{
        store::{SecurityStore, UserRole, UserStatus},
        DeviceTokenManager,
    },
    server::{GatewayConfig, GatewayServer},
};

fn fixture(tls_enabled: bool) -> (GatewayServer, Arc<SecurityStore>, Arc<DeviceTokenManager>) {
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    store
        .create_user("member-fixture", "Member fixture", UserRole::Member)
        .unwrap();
    let manager = Arc::new(DeviceTokenManager::new(store.clone()));
    let mut gateway = GatewayServer::with_config(
        "127.0.0.1:0".parse().unwrap(),
        GatewayConfig {
            tls_enabled,
            ..Default::default()
        },
    );
    gateway.set_security_store(store.clone());
    gateway.set_device_token_manager(manager.clone());
    (gateway, store, manager)
}

async fn exchange(
    app: Router,
    origin: Option<&str>,
    body: serde_json::Value,
) -> axum::response::Response {
    exchange_with_cookie(app, origin, body, None).await
}

async fn exchange_with_cookie(
    app: Router,
    origin: Option<&str>,
    body: serde_json::Value,
    cookie: Option<&str>,
) -> axum::response::Response {
    let mut request = Request::post("/v1/session")
        .header(header::HOST, "localhost:8443")
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(
            "127.0.0.1:45000".parse::<SocketAddr>().unwrap(),
        ));
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    app.oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn exchange_requires_an_https_listener() {
    let (gateway, _, manager) = fixture(true);
    let app = gateway.network_router(
        gateway.build_shared_state(),
        CancellationToken::new(),
        true,
        gateway.addr.unwrap(),
    );
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let origin = Some("https://localhost:8443");
    let body = serde_json::json!({"bootstrap_ticket": ticket});
    // `build_router` can be served by a wrapper without TLS, even when the
    // config intends native TLS. Network listeners mount these routes.
    assert_ne!(
        exchange(gateway.build_router(), origin, body.clone())
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let response = exchange(app.clone(), origin, body.clone()).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("__Host-aleph-v1="));
    for attribute in [
        "Secure",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=300",
    ] {
        assert!(cookie
            .split(';')
            .skip(1)
            .any(|field| field.trim() == attribute));
    }
    assert!(!cookie.contains("Domain="));
    assert_eq!(
        exchange(app.clone(), origin, body.clone()).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        exchange(app.clone(), None, body.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        exchange(app.clone(), Some("https://localhost:8444"), body.clone())
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        exchange(
            app.clone(),
            origin,
            serde_json::json!({"bootstrap_ticket":"a", "device_token":"b"})
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        exchange(
            app,
            origin,
            serde_json::json!({"bootstrap_ticket":ticket, "device_token":null})
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    let (plaintext, _, _) = fixture(false);
    assert_ne!(
        exchange(plaintext.build_router(), origin, body)
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
}

#[tokio::test]
async fn web_pairing_requires_an_explicit_active_user_without_changing_legacy_pairing() {
    let (gateway, store, manager) = fixture(true);
    let app = gateway.network_router(
        gateway.build_shared_state(),
        CancellationToken::new(),
        true,
        gateway.addr.unwrap(),
    );
    let origin = Some("https://localhost:8443");
    let unbound = manager.create_bootstrap_ticket(None, None).unwrap();
    let inactive = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    store
        .update_user("member-fixture", None, None, Some(UserStatus::Deactivated))
        .unwrap();
    for ticket in [&unbound, &inactive] {
        let response = exchange(
            app.clone(),
            origin,
            serde_json::json!({"bootstrap_ticket": ticket}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert!(!response.headers().contains_key(header::SET_COOKIE));
    }
    // Rejecting the unbound ticket did not consume it or alter old pairing.
    let device = manager
        .exchange_bootstrap_ticket(&unbound, None, None, None)
        .unwrap();
    let row = store.get_device(&device.device_id).unwrap().unwrap();
    assert_eq!(
        row.user_id.as_deref(),
        Some(crate::gateway::security::store::OWNER_USER_ID)
    );
}

#[tokio::test]
async fn legacy_handoff_cannot_rebind_a_live_cookie() {
    let (gateway, store, manager) = fixture(true);
    store
        .create_user("old-device-user", "Legacy browser", UserRole::Member)
        .unwrap();
    let app = gateway.network_router(
        gateway.build_shared_state(),
        CancellationToken::new(),
        true,
        gateway.addr.unwrap(),
    );
    let legacy_ticket = manager
        .create_bootstrap_ticket(None, Some("old-device-user"))
        .unwrap();
    let legacy_device = manager
        .exchange_bootstrap_ticket(&legacy_ticket, None, None, None)
        .unwrap();
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let origin = Some("https://localhost:8443");
    let current = exchange(
        app.clone(),
        origin,
        serde_json::json!({"bootstrap_ticket": ticket}),
    )
    .await;
    assert_eq!(current.status(), StatusCode::NO_CONTENT);
    let cookie = current.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let handoff = serde_json::json!({"legacy_device_token": legacy_device.device_token});

    let conflict = exchange_with_cookie(app.clone(), origin, handoff.clone(), Some(cookie)).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert!(!conflict.headers().contains_key(header::SET_COOKIE));
    let exchanged = exchange(app.clone(), origin, handoff.clone()).await;
    assert_eq!(exchanged.status(), StatusCode::NO_CONTENT);
    assert!(exchanged.headers().contains_key(header::SET_COOKIE));

    let query_ticket = manager
        .create_bootstrap_ticket(None, Some("old-device-user"))
        .unwrap();
    let query_handoff = serde_json::json!({"legacy_bootstrap_ticket": query_ticket});
    let conflict =
        exchange_with_cookie(app.clone(), origin, query_handoff.clone(), Some(cookie)).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert!(!conflict.headers().contains_key(header::SET_COOKIE));
    let exchanged = exchange(app.clone(), origin, query_handoff.clone()).await;
    assert_eq!(exchanged.status(), StatusCode::NO_CONTENT);
    let reused = exchange(app.clone(), origin, query_handoff).await;
    assert_eq!(reused.status(), StatusCode::UNAUTHORIZED);

    store
        .update_user("old-device-user", None, None, Some(UserStatus::Deactivated))
        .unwrap();
    let revoked = exchange(app, origin, handoff).await;
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);
    assert!(!revoked.headers().contains_key(header::SET_COOKIE));
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn browser_viewer_requires_paired_device_for_the_same_published_resource() {
    use crate::browser::live::issuer::tests::{fixture as resource_fixture, ORIGIN};
    use crate::gateway::protocol::{JsonRpcRequest, PERMISSION_DENIED};
    use crate::gateway::security::store::OWNER_USER_ID;
    use crate::gateway::server::browser_viewer_issuer_tests::{consume, NeverPrepared};
    use crate::gateway::server::connection::{dispatch, v1_request_mounted};
    use aleph_protocol::browser_live::{
        IssueViewerGrantResponse, IssuerIdentity, ListResourcesResponse,
    };
    use serde_json::{json, Value};
    let (mut gateway, store, manager) = fixture(true);
    let f = resource_fixture(std::time::Duration::from_secs(600));
    let mut draft = f.draft.clone();
    draft.binding.principal = IssuerIdentity::User {
        user_id: OWNER_USER_ID.into(),
    };
    let published = f.resources.publish(draft).unwrap();
    gateway.config.allowed_origins = vec![ORIGIN.into()];
    gateway.set_browser_viewer_backend(Arc::new(NeverPrepared), f.state.clone());
    gateway.register_browser_viewer_handlers();
    let app = gateway.build_router();
    let state = gateway.build_shared_state();
    let paired = |user: &str| {
        let ticket = manager.create_bootstrap_ticket(None, Some(user)).unwrap();
        let device = manager
            .exchange_bootstrap_ticket(&ticket, None, None, None)
            .unwrap();
        let token = manager
            .validate_device_token(&device.device_token)
            .unwrap()
            .unwrap();
        super::WebAuthority::Device(super::WebBinding {
            store: store.clone(),
            origin: ORIGIN.into(),
            token_id: token.token_id,
            device_id: token.device_id,
            user: user.into(),
            expires: tokio::time::Instant::now()
                + crate::gateway::security::authorization::BROWSER_SESSION_TTL,
        })
    };
    let mut peers = Vec::new();
    for (id, authority) in [
        ("paired", Some(paired(OWNER_USER_ID))),
        ("other", Some(paired("member-fixture"))),
        ("ipc", None),
        (
            "loopback",
            Some(super::WebAuthority::Loopback(store.clone())),
        ),
    ] {
        let mut row = super::ConnectionState::new("127.0.0.1".parse().unwrap(), false);
        row.first_message = false;
        row.caller_role = "operator".into();
        row.caller_user = Some(OWNER_USER_ID.into());
        let peer = if let Some(auth) = authority {
            let expected = auth.snapshot(auth.current_role().unwrap());
            row.caller_role = expected.role.clone().unwrap();
            row.caller_user = expected.user.clone();
            row.verified_user = expected.verified_user.clone();
            row.device_id = expected.device_id.clone();
            super::DispatchPeer::web(
                gateway.connections.clone(),
                id.into(),
                expected,
                auth,
                CancellationToken::new(),
                false,
            )
        } else {
            super::DispatchPeer::desktop(
                gateway.connections.clone(),
                id.into(),
                store.clone(),
                CancellationToken::new(),
                false,
            )
        };
        gateway.connections.write().await.insert(id.into(), row);
        peers.push(peer);
    }
    let call = |index: usize, method: &'static str, params: Value| {
        let peer = &peers[index];
        let chain = &state.middleware_chain;
        async move {
            let req = JsonRpcRequest::with_id(method, Some(params), json!(1));
            assert!(v1_request_mounted(&req));
            let start = peer.snapshot().await.unwrap();
            let wire = dispatch::dispatch_for_peer(
                &serde_json::to_string(&req).unwrap(),
                chain,
                peer,
                &req,
                &start,
                None,
            )
            .await;
            serde_json::from_str::<Value>(&wire).unwrap()
        }
    };
    let list = "browser.viewer.resource.list";
    let issue = "browser.viewer.grant.issue";
    let revoke = "browser.viewer.grant.revoke";
    let params = json!({"resource_id":published.resource_id,"permissions":["frames"]});
    for permissions in [json!([]), json!(["input"]), json!(["frames", "input"])] {
        let request = JsonRpcRequest::with_id(
            issue,
            Some(json!({"resource_id":published.resource_id, "permissions":permissions})),
            json!(1),
        );
        assert!(!v1_request_mounted(&request));
    }
    let listed = call(0, list, json!({})).await;
    let result: ListResourcesResponse =
        serde_json::from_value(listed["result"].clone()).expect("paired list");
    assert_eq!(result.resources, vec![published]);
    let issued: IssueViewerGrantResponse =
        serde_json::from_value(call(0, issue, params.clone()).await["result"].clone()).unwrap();
    let grant = json!({"grant_id":issued.grant_id});
    assert_eq!(
        call(1, list, json!({})).await["result"]["resources"],
        json!([])
    );
    for index in 1..4 {
        for (method, args) in [
            (list, json!({})),
            (issue, params.clone()),
            (revoke, grant.clone()),
        ] {
            if index == 1 && method == list {
                continue;
            }
            let reply = call(index, method, args).await;
            assert_eq!(
                reply["error"]["code"], PERMISSION_DENIED,
                "peer {index} on {method}"
            );
            assert_eq!(reply["error"]["message"], "denied");
        }
    }
    for status in [StatusCode::OK, StatusCode::FORBIDDEN] {
        assert_eq!(
            app.clone()
                .oneshot(consume(&issued, ORIGIN))
                .await
                .unwrap()
                .status(),
            status
        );
    }
    let next: IssueViewerGrantResponse =
        serde_json::from_value(call(0, issue, params).await["result"].clone()).unwrap();
    assert!(call(0, revoke, json!({"grant_id":next.grant_id})).await["error"].is_null());
    assert_eq!(
        app.oneshot(consume(&next, ORIGIN)).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn web_binding_tracks_exact_token_device_user_and_deadline() {
    let (gateway, store, manager) = fixture(true);
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let paired = manager
        .exchange_bootstrap_ticket(&ticket, None, None, None)
        .unwrap();
    let token = manager
        .validate_device_token(&paired.device_token)
        .unwrap()
        .unwrap();
    let binding = super::WebBinding {
        store: store.clone(),
        origin: "https://localhost:8443".into(),
        token_id: token.token_id.clone(),
        device_id: token.device_id.clone(),
        user: "member-fixture".into(),
        expires: tokio::time::Instant::now()
            + crate::gateway::security::authorization::BROWSER_SESSION_TTL,
    };
    assert_eq!(binding.current_role(), Some("member"));
    let expected = super::WebAuthority::Device(binding.clone()).snapshot("member");
    let mut row = super::ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    row.first_message = false;
    row.caller_role = "member".into();
    row.caller_user = expected.user.clone();
    row.verified_user = expected.verified_user.clone();
    row.device_id = expected.device_id.clone();
    let connection_id = "still-connected".to_owned();
    gateway
        .connections
        .write()
        .await
        .insert(connection_id.clone(), row);
    let peer = |binding| {
        super::DispatchPeer::web(
            gateway.connections.clone(),
            connection_id.clone(),
            expected.clone(),
            super::WebAuthority::Device(binding),
            tokio_util::sync::CancellationToken::new(),
            false, // This fixture validates identity without negotiating live events.
        )
    };
    assert!(peer(binding.clone()).snapshot().await.is_some());
    store
        .issue_device_token(
            "expired-fixture",
            &binding.device_id,
            "expired-hash",
            "member",
            &[],
            -1,
        )
        .unwrap();
    let mut expired_token = binding.clone();
    expired_token.token_id = "expired-fixture".into();
    assert!(expired_token.expires > tokio::time::Instant::now());
    assert!(peer(expired_token).snapshot().await.is_none());
    assert!(gateway
        .connections
        .read()
        .await
        .contains_key(&connection_id));

    let mut expired = binding.clone();
    expired.expires = tokio::time::Instant::now();
    assert_eq!(expired.current_role(), None);
    let mut drifted = binding.clone();
    drifted.user = "u-owner".into();
    assert_eq!(drifted.current_role(), None);
    drifted.user = binding.user.clone();
    drifted.device_id = "another-device".into();
    assert_eq!(drifted.current_role(), None);
    assert_eq!(
        store
            .update_user(&binding.user, None, Some(UserRole::Admin), None)
            .unwrap(),
        1
    );
    assert_eq!(binding.current_role(), Some("operator"));
    assert_eq!(
        store
            .update_user(&binding.user, None, None, Some(UserStatus::Deactivated))
            .unwrap(),
        1
    );
    assert_eq!(binding.current_role(), None);
    assert_eq!(
        store
            .update_user(
                &binding.user,
                None,
                Some(UserRole::Member),
                Some(UserStatus::Active)
            )
            .unwrap(),
        1
    );
    assert_eq!(binding.current_role(), Some("member"));
    assert!(store.revoke_device_token(&token.token_id).unwrap());
    assert_eq!(binding.current_role(), None);
}

#[tokio::test]
#[ignore = "requires local Chrome and the workspace Playwright package"]
async fn web_socket_requires_hello_and_keeps_member_scope() {
    use crate::{
        gateway::{
            handlers::{connect, session::handle_list_db},
            router::SessionKey,
            session_store::{
                file_backend::{FileSessionStore, FileSessionStoreConfig},
                SessionStore,
            },
        },
        scope::{with_scope, ScopeAttribution},
    };
    use std::time::Duration;
    use tokio::time::{sleep, timeout};
    use tokio_util::sync::CancellationToken;

    super::super::super::install_ring_provider();
    let root = tempfile::tempdir().unwrap();
    let (mut gateway, store, manager) = fixture(true);
    gateway.config.max_connections = 2;
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let paired = manager
        .exchange_bootstrap_ticket(&ticket, None, None, None)
        .unwrap();
    let token = manager
        .validate_device_token(&paired.device_token)
        .unwrap()
        .unwrap();
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: root.path().join("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let own = SessionKey::main("web-member-fixture");
    let other = SessionKey::main("web-other-fixture");
    for (user, key) in [("member-fixture", &own), ("u-owner", &other)] {
        let metadata = with_scope(
            Some(ScopeAttribution::personal(user)),
            sessions.get_or_create(key),
        )
        .await
        .unwrap();
        assert_eq!(metadata.owner_user_id.as_deref(), Some(user));
    }
    super::super::transcript_fixture::mount_addressed_reads(
        &mut gateway,
        sessions.clone(),
        &own,
        &other,
    )
    .await;
    gateway
        .handlers_mut()
        .register("sessions.list", move |request| {
            handle_list_db(request, sessions.clone())
        });
    for method in [
        "graph.query",
        "graph.search",
        "graph.node_detail",
        "graph.update_note",
        "graph.rename_note",
        "graph.delete_note",
    ] {
        gateway
            .handlers_mut()
            .register(method, |request| async move {
                crate::gateway::protocol::JsonRpcResponse::success(
                    request.id,
                    serde_json::json!({"entered": request.method}),
                )
            });
    }
    let context = Arc::new(connect::ConnectContext {
        state_versions: gateway.state_versions.clone(),
        transport_policy: crate::gateway::handlers::auth::TransportPolicy::defaults(),
    });
    gateway.handlers_mut().register("connect", move |request| {
        connect::handle_connect(request, context.clone())
    });

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let cert =
        rcgen::generate_simple_self_signed(vec!["127.0.0.1".into(), "localhost".into()]).unwrap();
    let pem = cert.cert.pem();
    let tls = axum_server::tls_rustls::RustlsConfig::from_pem(
        pem.as_bytes().to_vec(),
        cert.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    let alternate = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    alternate.set_nonblocking(true).unwrap();
    let alternate_origin = format!("https://{}", alternate.local_addr().unwrap());
    let stop = CancellationToken::new();

    // Chromium exposes rejected upgrades as generic socket errors. Observe the
    // HTTP result around the real router without logging credentials.
    #[derive(Default)]
    struct Observed {
        issued: Option<uuid::Uuid>,
        refused_capacity: bool,
        refused_origin_with_cookie: bool,
    }
    let observed = Arc::new(std::sync::Mutex::new(Observed::default()));
    let router = gateway
        .network_router(
            gateway.build_shared_state(),
            stop.clone(),
            true,
            gateway.addr.unwrap(),
        )
        .layer(axum::middleware::from_fn({
            let observed = observed.clone();
            let alternate_origin = alternate_origin.clone();
            move |request: Request<Body>, next: axum::middleware::Next| {
                let observed = observed.clone();
                let alternate_origin = alternate_origin.clone();
                async move {
                    let session = request.uri().path() == "/v1/session";
                    let ws = request.uri().path() == "/v1/ws";
                    let foreign = ws
                        && request
                            .headers()
                            .get(header::ORIGIN)
                            .and_then(|origin| origin.to_str().ok())
                            == Some(alternate_origin.as_str());
                    let cookie = if foreign {
                        super::cookie_handle(request.headers())
                    } else {
                        None
                    };
                    let response = next.run(request).await;
                    let mut observed = observed.lock().unwrap();
                    if session && response.status() == StatusCode::NO_CONTENT {
                        observed.issued = response
                            .headers()
                            .get(header::SET_COOKIE)
                            .and_then(|value| value.to_str().ok())
                            .and_then(|value| value.split(';').next())
                            .and_then(|field| field.strip_prefix("__Host-aleph-v1="))
                            .and_then(|value| value.parse().ok());
                    }
                    if ws && response.status() == StatusCode::SERVICE_UNAVAILABLE {
                        observed.refused_capacity = true;
                    }
                    if foreign
                        && response.status() == StatusCode::FORBIDDEN
                        && cookie.is_some()
                        && cookie == observed.issued
                    {
                        observed.refused_origin_with_cookie = true;
                    }
                    response
                }
            }
        }));
    let handle = axum_server::Handle::new();
    let server = tokio::spawn(
        axum_server::from_tcp_rustls(listener, tls.clone())
            .unwrap()
            .handle(handle.clone())
            .serve(router.into_make_service_with_connect_info::<SocketAddr>()),
    );
    let alternate_handle = axum_server::Handle::new();
    let alternate_server = tokio::spawn(
        axum_server::from_tcp_rustls(alternate, tls)
            .unwrap()
            .handle(alternate_handle.clone())
            .serve(
                gateway
                    .build_router()
                    .into_make_service_with_connect_info::<SocketAddr>(),
            ),
    );
    let fixture = root.path().join("fixture.json");
    std::fs::write(
        &fixture,
        serde_json::json!({
            "origin": format!("https://{addr}"), "certificate":pem,
            "alternateOrigin": alternate_origin,
            "token":paired.device_token, "ownKey":own.to_key_string(), "foreignKey":other.to_key_string(),
        })
        .to_string(),
    )
    .unwrap();
    let mut browser = tokio::process::Command::new("node")
        .args(["qa/browser_live/web-v1.cjs"])
        .arg(&fixture)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let outcome = timeout(Duration::from_secs(45), async {
        loop {
            if root.path().join("revoke").is_file() {
                {
                    let observed = observed.lock().unwrap();
                    assert!(
                        observed.refused_capacity,
                        "pending hellos did not receive a 503"
                    );
                    assert!(
                        observed.refused_origin_with_cookie,
                        "cross-port upgrade did not offer the issued Cookie and receive a 403"
                    );
                }
                let connection_id = std::fs::read_to_string(root.path().join("revoke")).unwrap();
                assert!(gateway
                    .connections
                    .read()
                    .await
                    .contains_key(&connection_id));
                assert!(store.revoke_device_token(&token.token_id).unwrap());
                timeout(Duration::from_secs(3), async {
                    while gateway
                        .connections
                        .read()
                        .await
                        .contains_key(&connection_id)
                    {
                        sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("idle revoked Web v1 connection must release its Gateway row");
                std::fs::write(root.path().join("revoked"), "ok").unwrap();
                return browser.wait().await.unwrap();
            }
            if let Some(status) = browser.try_wait().unwrap() {
                return status;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    stop.cancel();
    handle.graceful_shutdown(Some(Duration::from_secs(2)));
    alternate_handle.graceful_shutdown(Some(Duration::from_secs(2)));
    for task in [server, alternate_server] {
        timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
    assert!(outcome.expect("browser fixture timed out").success());
    timeout(Duration::from_secs(2), async {
        while !gateway.connections.read().await.is_empty() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("v1 and legacy connection rows must be removed");
}

async fn get_panel(app: Router, path: &str) -> axum::response::Response {
    app.oneshot(
        Request::get(path)
            .header(header::HOST, "localhost:8443")
            .extension(ConnectInfo(
                "127.0.0.1:45000".parse::<SocketAddr>().unwrap(),
            ))
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn unconfigured_web_panel_uses_only_bundled_assets() {
    let (gateway, _, _) = fixture(true);
    let app = gateway.network_router(
        gateway.build_shared_state(),
        CancellationToken::new(),
        true,
        gateway.addr.unwrap(),
    );
    let response = get_panel(app, "/v1/panel/index.html").await;
    let expected = if cfg!(feature = "bundled-web-panel") {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    };
    assert_eq!(response.status(), expected);
}

#[tokio::test]
async fn web_root_requires_enabled_entry_and_an_installed_panel_index() {
    let package = tempfile::tempdir().unwrap();
    let (mut gateway, _, _) = fixture(true);
    gateway.config.panel_web_dir = Some(package.path().to_path_buf());
    let build_router = |gateway: &GatewayServer, native_tls| {
        gateway.network_router(
            gateway.build_shared_state(),
            CancellationToken::new(),
            native_tls,
            gateway.addr.unwrap(),
        )
    };
    let has_redirect =
        |response: &axum::response::Response| response.headers().contains_key(header::LOCATION);

    gateway.config.panel_web_root = true;
    gateway.config.panel_web_preview_bookmarks = false;
    assert_eq!(
        get_panel(build_router(&gateway, true), "/").await.status(),
        StatusCode::NOT_FOUND
    );
    std::fs::write(package.path().join("index.html"), "fixture panel").unwrap();
    gateway.config.panel_web_root = false;
    let disabled = build_router(&gateway, true);
    assert_eq!(
        get_panel(disabled.clone(), "/").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get_panel(disabled, "/v1/panel/").await.status(),
        StatusCode::OK
    );

    gateway.config.panel_web_root = true;
    let app = build_router(&gateway, true);
    let root = get_panel(app.clone(), "/").await;
    assert_eq!(root.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(root.headers()[header::LOCATION], "/v1/panel/");
    assert_eq!(root.headers()[header::CACHE_CONTROL], "no-store");
    let index = get_panel(app.clone(), "/v1/panel/").await;
    assert_eq!(index.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(index.into_body(), 64).await.unwrap(),
        "fixture panel"
    );
    for path in ["/?bt=fixture", "/?token=fixture", "/?panel=legacy"] {
        let response = get_panel(app.clone(), path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
        assert!(!has_redirect(&response), "{path}");
    }
    let script = get_panel(app.clone(), "/v1/panel-entry.js").await;
    assert_eq!(script.status(), StatusCode::OK);
    assert_eq!(script.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    for path in ["/terminal", "/more/alerts"] {
        let response = get_panel(app.clone(), path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert!(!has_redirect(&response), "{path}");
    }
    let viewer = get_panel(app.clone(), "/viewer/browser").await;
    assert_eq!(viewer.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(viewer.headers()[header::LOCATION], "/v1/panel/viewer.html");
    assert_eq!(viewer.headers()[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(viewer.headers()[header::CACHE_CONTROL], "no-store");
    let viewer_query = get_panel(app.clone(), "/viewer/browser?grant=fixture").await;
    assert_eq!(viewer_query.status(), StatusCode::BAD_REQUEST);
    assert!(!has_redirect(&viewer_query));
    assert!(!has_redirect(
        &get_panel(build_router(&gateway, false), "/").await
    ));
}

#[tokio::test]
async fn bookmarks_respect_disabled_entry_and_hand_off_queries_to_nsh() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("index.html"), "fixture panel").unwrap();
    let (mut gateway, _, _) = fixture(true);
    gateway.config.panel_web_dir = Some(root.path().to_path_buf());
    gateway.config.panel_web_preview_bookmarks = false;
    let build_router = |gateway: &GatewayServer| {
        gateway.network_router(
            gateway.build_shared_state(),
            CancellationToken::new(),
            true,
            gateway.addr.unwrap(),
        )
    };
    let default = get_panel(build_router(&gateway), "/dashboard/logs").await;
    assert_eq!(default.status(), StatusCode::NOT_FOUND);
    assert!(!default.headers().contains_key(header::LOCATION));
    let bookmarks = [
        ("/chat", "/v1/panel/#/chat"),
        ("/chat/", "/v1/panel/#/chat"),
        ("/chat/history", "/v1/panel/#/chat/history"),
        ("/dashboard", "/v1/panel/#/dashboard"),
        ("/dashboard/", "/v1/panel/#/dashboard"),
        ("/terminal", "/v1/panel/#/terminal"),
        ("/extensions", "/v1/panel/#/extensions"),
        ("/extensions/", "/v1/panel/#/extensions"),
        ("/more", "/v1/panel/#/more"),
        ("/more/", "/v1/panel/#/more"),
        ("/more/alerts", "/v1/panel/#/more/alerts"),
        ("/more/alerts/", "/v1/panel/#/more/alerts"),
        (
            "/panel/community.fixture/notes",
            "/v1/panel/#/panel/community.fixture/notes",
        ),
        ("/dashboard/overview", "/v1/panel/#/dashboard/overview"),
        ("/dashboard/subagents", "/v1/panel/#/dashboard/subagents"),
        ("/dashboard/cron", "/v1/panel/#/dashboard/cron"),
        ("/dashboard/tasks", "/v1/panel/#/dashboard/tasks"),
        ("/dashboard/logs", "/v1/panel/#/dashboard/logs"),
        ("/dashboard/runtimes", "/v1/panel/#/dashboard/runtimes"),
        ("/dashboard/trace", "/v1/panel/#/dashboard/trace"),
        ("/dashboard/usage", "/v1/panel/#/dashboard/usage"),
        ("/dashboard/memory", "/v1/panel/#/memory?view=table"),
        ("/memory", "/v1/panel/#/memory"),
        ("/memory/", "/v1/panel/#/memory"),
        ("/projects", "/v1/panel/#/projects"),
        ("/agents", "/v1/panel/#/agents"),
        ("/agents/", "/v1/panel/#/agents"),
        ("/agents/main", "/v1/panel/#/agents/main/overview"),
        ("/agents/main/files/", "/v1/panel/#/agents/main/files"),
        (
            "/agents/main/retired-tab",
            "/v1/panel/#/agents/main/overview",
        ),
        (
            "/agents/team%2Fblue%20%26%22%23/skills",
            "/v1/panel/#/agents/team%2Fblue%20%26%22%23/skills",
        ),
        ("/teams", "/v1/panel/#/teams"),
        ("/teams/", "/v1/panel/#/teams"),
        ("/projects/", "/v1/panel/#/projects"),
        ("/settings", "/v1/panel/#/settings"),
        ("/settings/", "/v1/panel/#/settings"),
        ("/settings/behavior", "/v1/panel/#/settings/behavior"),
        ("/settings/general", "/v1/panel/#/settings/general"),
        ("/settings/general/", "/v1/panel/#/settings/general"),
        ("/settings/browser", "/v1/panel/#/settings/browser"),
        ("/settings/browser/", "/v1/panel/#/settings/browser"),
        ("/settings/network", "/v1/panel/#/settings/network"),
        ("/settings/network/", "/v1/panel/#/settings/network"),
        ("/settings/workspaces", "/v1/panel/#/settings/workspaces"),
        ("/settings/workspaces/", "/v1/panel/#/settings/workspaces"),
        ("/settings/mcp", "/v1/panel/#/settings/mcp"),
        ("/settings/mcp/", "/v1/panel/#/settings/mcp"),
        ("/settings/acp", "/v1/panel/#/settings/acp"),
        ("/settings/acp/", "/v1/panel/#/settings/acp"),
        ("/settings/security", "/v1/panel/#/settings/security"),
        ("/settings/security/", "/v1/panel/#/settings/security"),
        ("/settings/channels", "/v1/panel/#/settings/channels"),
        (
            "/settings/channels/telegram",
            "/v1/panel/#/settings/channels/telegram",
        ),
        (
            "/settings/channels/voice_call/",
            "/v1/panel/#/settings/channels/voice_call",
        ),
        ("/settings/policies", "/v1/panel/#/settings/policies"),
        ("/settings/policies/", "/v1/panel/#/settings/policies"),
        (
            "/settings/generation-providers",
            "/v1/panel/#/settings/generation-providers",
        ),
        (
            "/settings/generation-providers/",
            "/v1/panel/#/settings/generation-providers",
        ),
        (
            "/settings/reranking-providers",
            "/v1/panel/#/settings/reranking-providers",
        ),
        (
            "/settings/reranking-providers/",
            "/v1/panel/#/settings/reranking-providers",
        ),
        ("/settings/search", "/v1/panel/#/settings/search"),
        ("/settings/search/", "/v1/panel/#/settings/search"),
        ("/settings/appearance", "/v1/panel/#/settings/appearance"),
        ("/settings/execution", "/v1/panel/#/settings/execution"),
        ("/settings/sessions", "/v1/panel/#/settings/sessions"),
        ("/settings/skills", "/v1/panel/#/settings/skills"),
        ("/settings/memory", "/v1/panel/#/settings/memory"),
        ("/settings/plugins", "/v1/panel/#/settings/plugins"),
        ("/settings/plugins/", "/v1/panel/#/settings/plugins"),
        ("/settings/providers", "/v1/panel/#/settings/providers"),
        (
            "/settings/embedding-providers",
            "/v1/panel/#/settings/embedding-providers",
        ),
    ];
    let disabled = build_router(&gateway);
    for (url, _) in bookmarks {
        let response = get_panel(disabled.clone(), url).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{url}");
        assert!(!response.headers().contains_key(header::LOCATION), "{url}");
    }
    let disabled_query = get_panel(disabled, "/dashboard/logs?token=fixture").await;
    assert_eq!(disabled_query.status(), StatusCode::NOT_FOUND);
    assert!(!disabled_query.headers().contains_key(header::LOCATION));

    gateway.config.panel_web_preview_bookmarks = true;
    let app = build_router(&gateway);
    for (url, destination) in bookmarks {
        let response = get_panel(app.clone(), url).await;
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(response.headers()[header::LOCATION], destination);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        for suffix in ["?bt=fixture-secret", "?view=fixture-secret"] {
            let url = format!("{url}{suffix}");
            let handoff = get_panel(app.clone(), &url).await;
            assert_eq!(handoff.status(), StatusCode::OK, "{url}");
            assert_eq!(handoff.headers()[header::REFERRER_POLICY], "no-referrer");
            assert_eq!(handoff.headers()[header::CACHE_CONTROL], "no-store");
            assert!(!handoff.headers().contains_key(header::LOCATION), "{url}");
            let body = axum::body::to_bytes(handoff.into_body(), 4096)
                .await
                .unwrap();
            let body = std::str::from_utf8(&body).unwrap();
            assert!(body.contains(destination), "{url}");
            assert!(body.contains("/v1/panel-entry.js"), "{url}");
            assert!(!body.contains("fixture-secret"), "{url}");
        }
        if !matches!(url, "/agents" | "/agents/" | "/agents/main") {
            let url = format!("{}/unmapped-fixture", url.trim_end_matches('/'));
            let fallback = get_panel(app.clone(), &url).await;
            assert!(!fallback.headers().contains_key(header::LOCATION), "{url}");
        }
    }
    for url in ["/dashboard/trace/other", "/agents/main%00/files"] {
        let response = get_panel(app.clone(), url).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{url}");
        assert!(!response.headers().contains_key(header::LOCATION), "{url}");
    }
}

#[test]
fn full_panel_module_chunk_fits_web_response() {
    use aleph_protocol::panel::{
        PanelModuleChunk, PANEL_MODULE_CHUNK_BYTES, PANEL_MODULE_MAX_BYTES,
    };
    use axum::extract::ws::Message;
    use base64::{engine::general_purpose::STANDARD, Engine};

    let chunk = PanelModuleChunk {
        bytes_base64: STANDARD.encode(vec![0; PANEL_MODULE_CHUNK_BYTES]),
        offset: 0,
        next_offset: PANEL_MODULE_CHUNK_BYTES,
        size: PANEL_MODULE_MAX_BYTES,
    };
    let response = crate::gateway::protocol::JsonRpcResponse::success(
        Some(serde_json::json!(2)),
        serde_json::to_value(chunk).unwrap(),
    );
    let Message::Binary(bytes) = super::response_message(&response).unwrap() else {
        panic!("expected a binary frame");
    };
    let (payload, _) = super::split_frame(&bytes, super::MAX_MESSAGE)
        .unwrap()
        .unwrap();
    let decoded: serde_json::Value = serde_json::from_str(payload).unwrap();
    assert_eq!(decoded["result"]["next_offset"], PANEL_MODULE_CHUNK_BYTES);
}

#[tokio::test]
async fn panel_route_serves_index_with_csp() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("index.html"), "<!doctype html>panel").unwrap();
    let (mut gateway, _, _) = fixture(true);
    gateway.config.panel_web_dir = Some(root.path().to_path_buf());
    let app = gateway.network_router(
        gateway.build_shared_state(),
        CancellationToken::new(),
        true,
        gateway.addr.unwrap(),
    );
    for path in ["/v1/panel/", "/v1/panel/index.html"] {
        let response = get_panel(app.clone(), path).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let csp = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let script = csp
            .strip_prefix("script-src 'self' 'wasm-unsafe-eval' 'sha256-")
            .and_then(|value| {
                value.strip_suffix("' blob:; img-src 'self' blob: data:; connect-src 'self'")
            })
            .expect("Panel CSP includes the community bridge hash");
        assert_eq!(script.len(), 44);
        assert!(!csp.contains("'unsafe-inline'"));
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
    }
}

#[tokio::test]
async fn panel_boot_nonce_matches_each_document_and_never_changes_asset_policy() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("index.html"),
        format!(
            "<!doctype html>{}0123456789.js\"></script>",
            super::NSH_BOOT_TAG
        ),
    )
    .unwrap();
    std::fs::write(root.path().join("runtime.js"), "export {};").unwrap();
    let app = super::panel_routes(Some(root.path()));
    let mut nonces = std::collections::HashSet::new();
    for path in [
        "/v1/panel/",
        "/v1/panel/index.html",
        "/v1/panel/viewer.html",
        "/v1/panel/",
    ] {
        let (parts, body) = get_panel(app.clone(), path).await.into_parts();
        assert_eq!(parts.status, StatusCode::OK, "{path}");
        assert_eq!(parts.headers[header::CACHE_CONTROL], "no-store");
        let csp = parts.headers[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let nonce = csp
            .split(';')
            .find_map(|directive| directive.trim().strip_prefix("script-src "))
            .and_then(|sources| {
                sources
                    .split_whitespace()
                    .find_map(|source| source.strip_prefix("'nonce-")?.strip_suffix('\''))
            })
            .expect("script-src has the document nonce");
        assert!(nonces.insert(nonce.to_owned()));
        assert!(!csp.contains("'unsafe-inline'"));
        let bytes = axum::body::to_bytes(body, 4096).await.unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains(&format!("nonce=\"{nonce}\" data-aleph-nsh-boot")));
    }
    let asset = get_panel(app, "/v1/panel/runtime.js").await;
    assert_eq!(asset.status(), StatusCode::OK);
    assert_eq!(
        asset.headers()[header::CONTENT_SECURITY_POLICY],
        super::panel_content_security_policy(None)
    );
}

#[tokio::test]
async fn plaintext_panel_requires_literal_private_loopback() {
    let package = tempfile::tempdir().unwrap();
    std::fs::write(package.path().join("index.html"), "NSH fixture").unwrap();
    let (mut gateway, _, _) = fixture(false);
    gateway.config.panel_web_dir = Some(package.path().to_path_buf());
    gateway.config.panel_web_root = true;
    let local: SocketAddr = "127.0.0.1:18790".parse().unwrap();
    let router = |listener| {
        gateway.network_router(
            gateway.build_shared_state(),
            CancellationToken::new(),
            false,
            listener,
        )
    };
    let app = router(local);
    let get = |app: Router, path: &str, peer: &str, host: &str, headers: &[(&str, &str)]| {
        let mut request = Request::get(path)
            .header(header::HOST, host)
            .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        for &(name, value) in headers {
            request = request.header(name, value);
        }
        app.oneshot(request.body(Body::empty()).unwrap())
    };
    let peer = "127.0.0.1:45000";
    let host = "127.0.0.1:18790";
    let response = get(app.clone(), "/", peer, host, &[]).await.unwrap();
    assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(response.headers()[header::LOCATION], "/v1/panel/");
    let response = get(app.clone(), "/v1/panel/", peer, host, &[])
        .await
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"NSH fixture");
    for (client, authority, headers) in [
        ("192.0.2.1:45000", host, &[][..]),
        (peer, "localhost:18790", &[][..]),
        (peer, "127.0.0.1:18791", &[][..]),
        (peer, host, &[("origin", "http://127.0.0.1:18791")][..]),
        (peer, host, &[("x-forwarded-for", "127.0.0.1")][..]),
        (peer, host, &[("forwarded", "for=127.0.0.1")][..]),
        (peer, host, &[("authorization", "Bearer fixture")][..]),
        (peer, host, &[("cookie", "__Host-aleph-v1=fixture")][..]),
    ] {
        let response = get(app.clone(), "/v1/panel/", client, authority, headers)
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "{client} {authority} {headers:?}"
        );
    }
    let wildcard = router("0.0.0.0:18790".parse().unwrap());
    let response = get(wildcard, "/", peer, host, &[]).await.unwrap();
    assert!(!response.headers().contains_key(header::LOCATION));
}

#[tokio::test]
async fn proxy_panel_requires_tls_from_a_configured_peer() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("index.html"), "<!doctype html>panel").unwrap();
    let (mut gateway, _, manager) = fixture(false);
    gateway.config.trusted_proxy_enabled = true;
    gateway.config.trusted_proxy_ips = vec!["127.0.0.1".parse().unwrap()];
    let stop = CancellationToken::new();
    let unconfigured = gateway.network_router(
        gateway.build_shared_state(),
        stop.clone(),
        false,
        gateway.addr.unwrap(),
    );
    let response = get_panel(unconfigured.clone(), "/v1/panel/").await;
    let fallback = axum::body::to_bytes(response.into_body(), 1_048_576)
        .await
        .unwrap();
    assert_ne!(fallback.as_ref(), b"<!doctype html>panel");
    let response = unconfigured
        .oneshot(Request::post("/v1/session").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    gateway.config.panel_web_dir = Some(root.path().to_path_buf());
    let app = gateway.network_router(
        gateway.build_shared_state(),
        stop,
        false,
        gateway.addr.unwrap(),
    );
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let body = serde_json::json!({"bootstrap_ticket": ticket}).to_string();
    let send = |peer: &str, proto: &[&str], origin: &str, session: bool| {
        let mut request = if session {
            Request::post("/v1/session").header(header::CONTENT_TYPE, "application/json")
        } else {
            Request::get("/v1/panel/")
        };
        request = request
            .header(header::HOST, "panel.example.test")
            .header(header::ORIGIN, origin)
            .header("x-forwarded-for", "203.0.113.7")
            .extension(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
        for value in proto {
            request = request.header("x-forwarded-proto", *value);
        }
        let body = if session {
            Body::from(body.clone())
        } else {
            Body::empty()
        };
        app.clone().oneshot(request.body(body).unwrap())
    };
    let origin = "https://panel.example.test";
    for session in [false, true] {
        for (peer, proto) in [
            ("127.0.0.2:45000", &["https"][..]),
            ("127.0.0.1:45000", &[][..]),
            ("127.0.0.1:45000", &["http"][..]),
            ("127.0.0.1:45000", &["https", "http"][..]),
        ] {
            let response = send(peer, proto, origin, session).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{peer} {proto:?}");
            assert!(!response.headers().contains_key(header::SET_COOKIE));
        }
    }
    let peer = "127.0.0.1:45000";
    let response = send(peer, &["https"], "https://other.example.test", true)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let response = send(peer, &["https"], origin, false).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 1_048_576)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), b"<!doctype html>panel");
    let response = send(peer, &["https"], origin, true).await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .contains("; Secure"));
}

#[tokio::test]
async fn panel_route_rejects_traversal() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("package");
    std::fs::create_dir(&package).unwrap();
    std::fs::write(root.path().join("secret.txt"), "outside").unwrap();
    let (mut gateway, _, _) = fixture(true);
    gateway.config.panel_web_dir = Some(package);
    let app = gateway.network_router(
        gateway.build_shared_state(),
        CancellationToken::new(),
        true,
        gateway.addr.unwrap(),
    );
    for path in ["/v1/panel/../secret.txt", "/v1/panel/%2e%2e/secret.txt"] {
        let response = get_panel(app.clone(), path).await;
        assert_ne!(response.status(), StatusCode::OK, "{path}");
    }
}

async fn call(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    request: serde_json::Value,
) -> serde_json::Value {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let text = request.to_string();
    let mut frame = super::encode_header(text.len(), super::MAX_MESSAGE)
        .unwrap()
        .to_vec();
    frame.extend_from_slice(text.as_bytes());
    socket.send(Message::Binary(frame.into())).await.unwrap();
    let response = socket.next().await.unwrap().unwrap().into_data();
    let (text, tail) = super::split_frame(&response, super::MAX_MESSAGE)
        .unwrap()
        .expect("complete response frame");
    assert!(tail.is_empty());
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn research_selection_hello_requires_paired_web_authority() {
    use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse};
    use aleph_protocol::system_hello::Feature::*;
    use serde_json::json;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{client_async, tungstenite::client::IntoClientRequest};

    let package = tempfile::tempdir().unwrap();
    std::fs::write(package.path().join("index.html"), "NSH fixture").unwrap();
    for paired in [false, true] {
        let (mut gateway, _, manager) = fixture(paired);
        gateway.config.panel_web_dir = Some(package.path().to_path_buf());
        let handler =
            |req: JsonRpcRequest| async move { JsonRpcResponse::success(req.id, json!({})) };
        gateway.handlers_mut().register_engine_chat_send(handler);
        for method in [
            "chat.history",
            "workbench.list",
            "workbench.get",
            "workbench.application",
            "research.list",
            "research.get",
        ] {
            gateway.handlers_mut().register(method, handler);
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let app = gateway.network_router(gateway.build_shared_state(), stop.clone(), paired, addr);
        let host = if paired {
            "localhost:8443".to_owned()
        } else {
            addr.to_string()
        };
        let origin = format!("{}://{host}", if paired { "https" } else { "http" });
        let mut request = format!("ws://{host}/v1/ws").into_client_request().unwrap();
        request
            .headers_mut()
            .insert(header::ORIGIN, origin.parse().unwrap());
        request.headers_mut().insert(
            header::SEC_WEBSOCKET_PROTOCOL,
            super::SUBPROTOCOL.parse().unwrap(),
        );
        if paired {
            let ticket = manager
                .create_bootstrap_ticket(None, Some("member-fixture"))
                .unwrap();
            let response = exchange(
                app.clone(),
                Some(&origin),
                json!({"bootstrap_ticket":ticket}),
            )
            .await;
            let cookie = response.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap();
            request
                .headers_mut()
                .insert(header::COOKIE, cookie.parse().unwrap());
        }
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let (mut socket, _) = client_async(request, TcpStream::connect(addr).await.unwrap())
            .await
            .unwrap();
        let features = [
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            ChatTranscript,
            WorkspaceDocumentV1,
            WorkspaceSelectionV2,
            WorkspaceSelectionV3,
            WorkspaceSelectionV4,
            WorkspaceAppsV1,
        ];
        let hello = json!({"jsonrpc":"2.0","id":0,"method":"system.hello","params":{
            "protocol":{"major":1,"minor":0},"client":{"name":"research","version":"1","platform":"test","ui_runtime":"test"},"features":features}});
        let reply = call(&mut socket, hello).await;
        stop.cancel();
        task.abort();
        let granted = reply["result"]["features"].as_array().unwrap();
        for feature in features {
            assert_eq!(
                granted.contains(&json!(feature)),
                paired || !matches!(feature, WorkspaceSelectionV4 | WorkspaceAppsV1),
                "{reply}"
            );
        }
    }
}

#[tokio::test]
async fn model_policy_web_v1_admin_only() {
    use serde_json::json;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{client_async, tungstenite::client::IntoClientRequest};
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let (mut gateway, store, manager) = fixture(true);
    store
        .create_user("policy-admin", "Policy admin", UserRole::Admin)
        .unwrap();
    super::super::mount_model_policy_fixture(&mut gateway);
    let stop = CancellationToken::new();
    let app = gateway.network_router(
        gateway.build_shared_state(),
        stop.clone(),
        true,
        gateway.addr.unwrap(),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = app.clone();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            serving.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let origin = "https://localhost:8443";
    for user in ["policy-admin", "member-fixture"] {
        let ticket = manager.create_bootstrap_ticket(None, Some(user)).unwrap();
        let response = exchange(
            app.clone(),
            Some(origin),
            json!({"bootstrap_ticket":ticket}),
        )
        .await;
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let mut request = "ws://localhost:8443/v1/ws".into_client_request().unwrap();
        for (name, value) in [
            (header::ORIGIN, origin),
            (header::SEC_WEBSOCKET_PROTOCOL, super::SUBPROTOCOL),
            (header::COOKIE, cookie),
        ] {
            request.headers_mut().insert(name, value.parse().unwrap());
        }
        let (mut socket, _) = client_async(request, TcpStream::connect(addr).await.unwrap())
            .await
            .unwrap();
        let hello = json!({"jsonrpc":"2.0","id":0,"method":"system.hello","params":{
            "protocol":{"major":1,"minor":0},"client":{"name":"policy","version":"1","platform":"test","ui_runtime":"test"},"features":[]}});
        assert!(call(&mut socket, hello).await.get("result").is_some());
        let read = call(
            &mut socket,
            json!({"jsonrpc":"2.0","id":1,"method":"providers.model_policy.get"}),
        )
        .await;
        let mut params = read["result"].clone();
        params["mode"] = json!("default");
        params["idempotency_key"] = json!(uuid::Uuid::new_v4());
        let write = call(&mut socket, json!({"jsonrpc":"2.0","id":2,"method":"providers.model_policy.update","params":params})).await;
        if user == "policy-admin" {
            assert_eq!(read["result"]["mode"], "auto", "{read}");
            assert_eq!(write["result"]["mode"], "default", "{write}");
        } else {
            for response in [read, write] {
                assert_eq!(
                    response["error"]["code"],
                    crate::gateway::protocol::AUTH_REQUIRED,
                    "{response}"
                );
            }
        }
    }
    stop.cancel();
    task.abort();
}

#[tokio::test]
async fn voice_turn_v1_ingress_is_server_derived() {
    use crate::gateway::handlers::voice_turn_tests::{
        mount_synthesis_bytes, transcribe_request, transcribe_request_with_samples,
        CaptureMediaFixture, SttFixture,
    };
    use aleph_protocol::panel_voice::{
        MAX_UTTERANCE_SAMPLES, VOICE_TURN_CAPTURE_CANCEL_METHOD, VOICE_TURN_CAPTURE_FINISH_METHOD,
        VOICE_TURN_CAPTURE_METHOD, VOICE_TURN_CAPTURE_READY_METHOD, VOICE_TURN_TRANSCRIBE_METHOD,
    };
    use serde_json::json;
    use std::sync::atomic::Ordering;
    use tokio::{
        net::{TcpListener, TcpStream},
        time::timeout,
    };
    use tokio_tungstenite::{client_async, tungstenite::client::IntoClientRequest};
    use tokio_util::sync::CancellationToken;

    let provider = SttFixture::new().await;
    let (mut gateway, _, manager) = fixture(true);
    gateway.config.require_idempotency_key = true;
    provider.mount(gateway.handlers_mut());
    let media = std::sync::Arc::new(CaptureMediaFixture::default());
    media.mount(gateway.handlers_mut());
    let tts_calls = mount_synthesis_bytes(gateway.handlers_mut(), 786_000);
    let stop = CancellationToken::new();
    let app = gateway.network_router(
        gateway.build_shared_state(),
        stop.clone(),
        true,
        gateway.addr.unwrap(),
    );
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let origin = "https://localhost:8443";
    let response = exchange(
        app.clone(),
        Some(origin),
        json!({"bootstrap_ticket":ticket}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    // Exercise the real native-router WebSocket admission and framed dispatch;
    // this loopback fixture does not repeat the separate TLS/browser test.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let outcome = timeout(std::time::Duration::from_secs(8), async {
        let upgrade = |cookie: &str| {
            let mut request = "ws://localhost:8443/v1/ws".into_client_request().unwrap();
            for (name, value) in [
                (header::ORIGIN, origin),
                (header::SEC_WEBSOCKET_PROTOCOL, super::SUBPROTOCOL),
                (header::COOKIE, cookie),
            ] {
                request.headers_mut().insert(name, value.parse().unwrap());
            }
            request
        };
        let error = client_async(
            upgrade("__Host-aleph-v1=invalid"),
            TcpStream::connect(addr).await.unwrap(),
        )
        .await
        .unwrap_err();
        assert!(matches!(
            error,
            tokio_tungstenite::tungstenite::Error::Http(response)
                if response.status() == StatusCode::UNAUTHORIZED
        ));
        assert_eq!(provider.calls(), 0);
        let (mut socket, _) =
            client_async(upgrade(cookie), TcpStream::connect(addr).await.unwrap())
                .await
                .unwrap();
        let hello = json!({"jsonrpc":"2.0","id":0,"method":"system.hello","params":{
            "protocol":{"major":1,"minor":0},
            "client":{"name":"voice-fixture","version":"1","platform":"test","ui_runtime":"test"},
            "features":[]
        }});
        let response = call(&mut socket, hello).await;
        assert!(response.get("result").is_some(), "{response}");
        let capture_id = uuid::Uuid::new_v4();
        for method in [VOICE_TURN_CAPTURE_METHOD, VOICE_TURN_CAPTURE_READY_METHOD,
            VOICE_TURN_CAPTURE_FINISH_METHOD, VOICE_TURN_CAPTURE_CANCEL_METHOD] {
            let response = call(&mut socket, json!({"jsonrpc":"2.0","id":"capture",
                "method":method,"params":{"capture_id":capture_id}})).await;
            assert_eq!(response["error"]["code"], crate::gateway::protocol::METHOD_NOT_FOUND);
        }
        let response = call(&mut socket, json!({"jsonrpc":"2.0","id":"indirect-capture",
            "method":VOICE_TURN_TRANSCRIBE_METHOD,"params":{
                "turn_id":uuid::Uuid::new_v4(),"capture_id":capture_id
            }})).await;
        assert_eq!(response["error"]["data"]["kind"], "permission_denied");
        let capture_entered = media.entered.notified();
        tokio::pin!(capture_entered);
        assert!(futures::poll!(&mut capture_entered).is_pending());
        assert_eq!(provider.calls(), 0);
        assert_eq!(
            call(&mut socket, transcribe_request_with_samples(MAX_UTTERANCE_SAMPLES)).await["result"]["text"],
            "fixture"
        );
        assert_eq!(provider.calls(), 1);
        let mut request = transcribe_request();
        request["method"] = json!("voice.transcribe");
        assert_eq!(
            call(&mut socket, request).await["error"]["code"],
            crate::gateway::protocol::METHOD_NOT_FOUND
        );
        assert_eq!(provider.calls(), 1);
        provider.config.write().await.generation.transcription_providers.clear();
        // Caller-supplied "desktop" metadata cannot elect offline fallback.
        assert_eq!(
            call(&mut socket, transcribe_request()).await["error"]["data"]["kind"],
            "not_configured"
        );
        assert_eq!(provider.calls(), 1);

        let mut request = json!({"jsonrpc":"2.0","id":"short","method":"voice.turn.synthesize","params":{
            "turn_id":"1b63aa6b-0688-4be3-991f-e6994e0f795c","text":""
        }});
        // Both Query methods work without a key under strict Web policy.
        let result = call(&mut socket, request.clone()).await;
        assert_eq!(result["error"]["data"]["kind"], "no_speech");
        assert_eq!(tts_calls.load(Ordering::SeqCst), 0);
        request["params"]["text"] = json!("Speak.");
        request["params"]["idempotency_key"] = json!("same");
        let result = call(&mut socket, request.clone()).await;
        assert_eq!(result["result"]["mime_type"], "audio/mpeg", "{:?}", result.get("error"));
        assert_eq!(
            result["result"]["audio_base64"].as_str().unwrap().len(),
            1_048_000
        );
        assert_eq!(tts_calls.load(Ordering::SeqCst), 1);
        let long_id = "\"".repeat(230);
        request["id"] = json!(long_id);
        // Identical caller key must not replay a body sized for a shorter id.
        let result = call(&mut socket, request).await;
        assert_eq!(result["id"], long_id);
        assert_eq!(result["error"]["data"]["kind"], "too_large");
        assert_eq!(tts_calls.load(Ordering::SeqCst), 2);
    })
    .await;
    stop.cancel();
    task.abort();
    outcome.unwrap();
}

#[tokio::test]
async fn drive_voice_media_reads_cancel_and_eof_before_stalled_reply_ack() {
    use crate::gateway::handlers::voice_turn_tests::{blocked_stt_cancel, blocked_stt_turn};
    use axum::extract::ws::Message;
    use serde_json::{json, Value};
    use tokio::sync::Notify;

    fn frame(request: Value) -> Result<Message, std::convert::Infallible> {
        Ok(super::wire_message(&request.to_string(), None, 0, false).unwrap())
    }

    for send_cancel in [true, false] {
        let (mut input, mut incoming) = futures::channel::mpsc::channel(2);
        let (writes, mut replies) = super::Writes::queue(2);
        let cancelled = Notify::new();
        let mut deferred = None;
        let active_id = Some(json!(1));
        let run = super::drive_voice_media(
            async {
                cancelled.notified().await;
                "cancelled".to_owned()
            },
            &mut incoming,
            &active_id,
            &mut deferred,
            &writes,
            |_, control| {
                if control.id == Some(json!(1001)) {
                    cancelled.notify_one();
                }
                std::future::ready(Some(Message::Binary(Vec::new().into())))
            },
        );
        let peer = async move {
            use futures::SinkExt;
            input.send(frame(blocked_stt_turn(3))).await.unwrap();
            input.send(frame(blocked_stt_cancel(2))).await.unwrap();
            let stalled_reply = replies.recv().await.unwrap();
            if send_cancel {
                input.send(frame(blocked_stt_cancel(1))).await.unwrap();
            }
            drop(input);
            // `join!` retains this item (and its ack sender) until the driver returns.
            (stalled_reply, replies)
        };
        let (result, _stalled_writer) =
            tokio::time::timeout(super::IO_TIMEOUT, async { tokio::join!(run, peer) })
                .await
                .expect("voice media must not wait for the blocked reply acknowledgment");
        assert_eq!(result.as_deref(), send_cancel.then_some("cancelled"));
        assert_eq!(deferred.unwrap().1.id, Some(json!(3)));
    }
}

#[tokio::test]
async fn drive_voice_media_reserves_control_id_until_write_ack() {
    use crate::gateway::handlers::voice_turn_tests::{blocked_stt_cancel, blocked_stt_turn};
    use axum::extract::ws::Message;
    use futures::SinkExt;
    use serde_json::{json, Value};
    use std::cell::Cell;

    fn frame(request: Value) -> Result<Message, std::convert::Infallible> {
        Ok(super::wire_message(&request.to_string(), None, 0, false).unwrap())
    }

    for second_is_cancel in [true, false] {
        for acknowledge in [false, true] {
            let (mut input, mut incoming) = futures::channel::mpsc::channel(2);
            let (writes, mut replies) = super::Writes::queue(super::MAX_PENDING_VOICE_CONTROLS + 1);
            let executed = Cell::new(0);
            let mut deferred = None;
            let active_id = Some(json!(1));
            let first = blocked_stt_cancel(2);
            let id = first["id"].clone();
            let mut second = if second_is_cancel {
                blocked_stt_cancel(3)
            } else {
                blocked_stt_turn(3)
            };
            second["id"] = id.clone();
            let run = super::drive_voice_media(
                std::future::pending::<String>(),
                &mut incoming,
                &active_id,
                &mut deferred,
                &writes,
                |_, _| {
                    executed.set(executed.get() + 1);
                    std::future::ready(Some(Message::Binary(Vec::new().into())))
                },
            );
            let peer = async move {
                input.send(frame(first)).await.unwrap();
                let reply = replies.recv().await.unwrap();
                let held = if acknowledge {
                    reply.sent.send(()).unwrap();
                    None
                } else {
                    Some(reply.sent)
                };
                input.send(frame(second)).await.unwrap();
                drop(input);
                // Retain both the held acknowledgment and the queue receiver
                // until the driver has admitted or refused the later frame.
                (held, replies)
            };
            let (result, _writer) =
                tokio::time::timeout(super::IO_TIMEOUT, async { tokio::join!(run, peer) })
                    .await
                    .expect("driver must not wait on a control write acknowledgment");
            assert!(result.is_none());
            assert_eq!(
                executed.get(),
                if acknowledge && second_is_cancel {
                    2
                } else {
                    1
                }
            );
            assert_eq!(
                deferred.and_then(|(_, request)| request.id),
                (acknowledge && !second_is_cancel).then_some(id)
            );
        }
    }
}

#[tokio::test]
async fn voice_turn_control_bypasses_full_web_query_lane() {
    blocked_voice_turn_web(true).await;
}

#[tokio::test]
async fn voice_turn_web_disconnect_drops_active_provider_wait() {
    blocked_voice_turn_web(false).await;
}

async fn blocked_voice_turn_web(cancel: bool) {
    use crate::gateway::{
        handlers::voice_turn_tests::{
            blocked_stt_cancel, blocked_stt_turn, fill_query_lane, BlockedSttFixture,
        },
        lane::ChannelClass,
    };
    use futures::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{
        client_async,
        tungstenite::{client::IntoClientRequest, Message},
        WebSocketStream,
    };

    async fn send(socket: &mut WebSocketStream<TcpStream>, request: Value) {
        let text = request.to_string();
        let mut frame = super::encode_header(text.len(), super::MAX_MESSAGE)
            .unwrap()
            .to_vec();
        frame.extend_from_slice(text.as_bytes());
        socket.send(Message::Binary(frame.into())).await.unwrap();
    }
    async fn receive(socket: &mut WebSocketStream<TcpStream>) -> Value {
        let bytes = socket.next().await.unwrap().unwrap().into_data();
        let (text, tail) = super::split_frame(&bytes, super::MAX_MESSAGE)
            .unwrap()
            .unwrap();
        assert!(tail.is_empty());
        serde_json::from_str(text).unwrap()
    }

    let (mut gateway, _, manager) = fixture(true);
    gateway.config.require_idempotency_key = true;
    let provider = BlockedSttFixture::new(gateway.handlers_mut()).await;
    let lanes = gateway.lane_manager.clone();
    let stop = tokio_util::sync::CancellationToken::new();
    let app = gateway.network_router(
        gateway.build_shared_state(),
        stop.clone(),
        true,
        gateway.addr.unwrap(),
    );
    let origin = "https://localhost:8443";
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let exchange_reply = exchange(
        app.clone(),
        Some(origin),
        json!({"bootstrap_ticket":ticket}),
    )
    .await;
    assert_eq!(exchange_reply.status(), StatusCode::NO_CONTENT);
    let cookie = exchange_reply.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        let mut request = "ws://localhost:8443/v1/ws".into_client_request().unwrap();
        for (name, value) in [(header::ORIGIN, origin), (header::SEC_WEBSOCKET_PROTOCOL, super::SUBPROTOCOL), (header::COOKIE, cookie)] {
            request.headers_mut().insert(name, value.parse().unwrap());
        }
        let (mut socket, _) = client_async(request, TcpStream::connect(addr).await.unwrap()).await.unwrap();
        send(&mut socket, json!({"jsonrpc":"2.0","id":0,"method":"system.hello","params":{
            "protocol":{"major":1,"minor":0},
            "client":{"name":"voice-control-fixture","version":"1","platform":"test","ui_runtime":"test"},
            "features":[]
        }})).await;
        assert!(receive(&mut socket).await.get("result").is_some());
        send(&mut socket, blocked_stt_turn(1)).await;
        provider.entered(1).await;
        let _remaining_query_permits = fill_query_lane(&lanes, ChannelClass::Bot).await;
        if cancel {
            send(&mut socket, blocked_stt_cancel(1)).await;
            let mut responses = [receive(&mut socket).await, receive(&mut socket).await];
            responses.sort_by_key(|response| response["id"].as_u64().unwrap());
            assert_eq!(responses[0]["error"]["data"]["kind"], "cancelled");
            assert_eq!(responses[1]["result"]["cancelled"], true);
        }
        drop(socket);
        provider.exited(1).await;
    }).await;
    stop.cancel();
    server.abort();
    outcome.expect("blocked Web provider wait must end without releasing the fixture");
}

#[tokio::test(flavor = "current_thread")]
async fn v1_event_bus_overflow_warns_and_closes() {
    use futures::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{
        client_async,
        tungstenite::{client::IntoClientRequest, Error, Message},
    };

    let (gateway, _, manager) = fixture(true);
    let bus = gateway.event_bus.clone();
    let stop = CancellationToken::new();
    let app = gateway.network_router(
        gateway.build_shared_state(),
        stop.clone(),
        true,
        gateway.addr.unwrap(),
    );
    let origin = "https://localhost:8443";
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let session = exchange(
        app.clone(),
        Some(origin),
        json!({"bootstrap_ticket": ticket}),
    )
    .await;
    assert_eq!(session.status(), StatusCode::NO_CONTENT);
    let cookie = session.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        let mut request = "ws://localhost:8443/v1/ws".into_client_request().unwrap();
        for (name, value) in [
            (header::ORIGIN, origin),
            (header::SEC_WEBSOCKET_PROTOCOL, super::SUBPROTOCOL),
            (header::COOKIE, cookie),
        ] {
            request.headers_mut().insert(name, value.parse().unwrap());
        }
        let (mut socket, _) = client_async(request, TcpStream::connect(addr).await.unwrap())
            .await
            .unwrap();
        let hello = json!({"jsonrpc":"2.0","id":0,"method":"system.hello","params":{
            "protocol":{"major":1,"minor":0},
            "client":{"name":"overflow-fixture","version":"1","platform":"test","ui_runtime":"test"},
            "features":["live_events"]
        }}).to_string();
        let mut request = super::encode_header(hello.len(), super::MAX_MESSAGE).unwrap().to_vec();
        request.extend_from_slice(hello.as_bytes());
        socket.send(Message::Binary(request.into())).await.unwrap();

        let decode = |message: Message| {
            let bytes = message.into_data();
            let (text, tail) = super::split_frame(&bytes, super::MAX_MESSAGE).unwrap().unwrap();
            assert!(tail.is_empty());
            serde_json::from_str::<Value>(text).unwrap()
        };
        let hello = decode(socket.next().await.unwrap().unwrap());
        assert_eq!(hello["result"]["features"], json!(["live_events"]));

        // On the single-threaded runtime the subscribed peer cannot drain the
        // real event bus until this publish burst yields.
        let event = json!({"jsonrpc":"2.0","method":"stream.run_accepted","params":{
            "type":"run_accepted","run_id":"v1-lag-fixture","session_key":"agent:main:main:qa"
        }}).to_string();
        for _ in 0..2048 {
            assert!(bus.publish(&event) > 0);
        }
        let warning = decode(socket.next().await.unwrap().unwrap());
        let data = &warning["params"]["data"];
        assert_eq!(warning["method"], aleph_protocol::jsonrpc::TOPIC_EVENT_METHOD);
        assert_eq!(warning["params"]["topic"], "connection.warning");
        assert_eq!(data["reason"], "events_overflow");
        assert_eq!(data["advice"], "reconnect");
        assert!(data["dropped"].as_u64().unwrap() > 0);
        assert_eq!(data["total_overflow"], data["dropped"]);
        let closed = socket.next().await;
        assert!(matches!(
            closed,
            None | Some(Ok(Message::Close(_))) | Some(Err(Error::Protocol(
                tokio_tungstenite::tungstenite::error::ProtocolError::ResetWithoutClosingHandshake
            )))
        ), "expected closed peer after overflow, got {closed:?}");
        eprintln!("real /v1/ws receiver warning {data}; peer closed: {closed:?}");
    }).await;
    stop.cancel();
    server.abort();
    outcome.expect("receiver should warn and close after the live bus overruns");
}

#[tokio::test(flavor = "current_thread")]
async fn legacy_ws_event_bus_overflow_warns_and_closes() {
    use futures::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::{
        client_async,
        tungstenite::{protocol::frame::coding::CloseCode, Message},
    };

    let (mut gateway, _, manager) = fixture(false);
    gateway.config.ping_interval_secs = 1;
    let context = Arc::new(crate::gateway::handlers::connect::ConnectContext {
        state_versions: gateway.state_versions.clone(),
        transport_policy: crate::gateway::handlers::auth::TransportPolicy::defaults(),
    });
    gateway.handlers_mut().register("connect", move |request| {
        crate::gateway::handlers::connect::handle_connect(request, context.clone())
    });
    let bus = gateway.event_bus.clone();
    let stop = CancellationToken::new();
    let app = gateway.network_router(
        gateway.build_shared_state(),
        stop.clone(),
        false,
        gateway.addr.unwrap(),
    );
    let ticket = manager
        .create_bootstrap_ticket(None, Some("member-fixture"))
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        let (mut socket, _) = client_async(format!("ws://{addr}/ws"), TcpStream::connect(addr).await.unwrap()).await.unwrap();
        socket.send(Message::Text(json!({"jsonrpc":"2.0", "id":1, "method":"connect", "params":{
            "device_id":"legacy-overflow-fixture", "device_name":"Legacy WS fixture", "bootstrap_ticket":ticket
        }}).to_string().into())).await.unwrap();
        let connected = loop {
            if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
                let value: Value = serde_json::from_str(&text).unwrap();
                if value["id"] == 1 { break value; }
            }
        };
        assert_eq!(connected["result"]["authorized"], true, "{connected}");
        let event = json!({"jsonrpc":"2.0", "method":"stream.run_accepted", "params":{
            "type":"run_accepted", "run_id":"legacy-lag-fixture", "session_key":"agent:main:main:qa"
        }}).to_string();
        for _ in 0..2048 {
            assert!(bus.publish(&event) > 0);
        }
        let mut warning = None;
        while let Some(frame) = socket.next().await {
            match frame.unwrap() {
                Message::Text(text) => {
                    let value: Value = serde_json::from_str(&text).unwrap();
                    if value["params"]["topic"] == "connection.warning" {
                        warning = Some(value["params"]["data"].clone());
                    }
                }
                Message::Close(Some(close)) => {
                    assert_eq!(close.code, CloseCode::Policy);
                    assert_eq!(close.reason, "slow consumer");
                    let warning = warning.expect("warning precedes the close frame");
                    eprintln!("real /ws receiver warning {warning}; close {close:?}");
                    assert_eq!(warning["reason"], "events_overflow");
                    assert_eq!(warning["advice"], "reconnect");
                    let dropped = warning["dropped"].as_u64().unwrap();
                    let total = warning["total_overflow"].as_u64().unwrap();
                    assert!(dropped > 0 && total >= dropped);
                    return;
                }
                _ => {}
            }
        }
        panic!("legacy /ws closed without the policy close frame");
    }).await;
    stop.cancel();
    server.abort();
    outcome.expect("legacy /ws overflow watchdog must warn and close");
}
