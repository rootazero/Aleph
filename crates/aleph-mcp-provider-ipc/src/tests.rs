use super::*;
use crate::prompts::{McpPrompt, McpPromptArgument};
use crate::protocol::{SamplingContent, SamplingRequest, SamplingResponse};
use crate::types::{McpResource, McpResourceTemplate, McpTool};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::io::{Cursor, Read};
use std::path::PathBuf;

fn round_trip<T: Serialize + DeserializeOwned>(value: &T) -> T {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, value).unwrap();
    read_frame(&bytes[..]).unwrap().unwrap()
}

fn key() -> ConnectionKey {
    ConnectionKey {
        provider_generation: 5,
        connection_generation: 7,
        scope_token: "scope-a".into(),
        owner_token: "owner-a".into(),
        server_id: "shared-name".into(),
    }
}

#[test]
fn oversized_prefix_is_rejected_without_reading_a_body() {
    struct PrefixOnly(Cursor<[u8; 4]>);

    impl Read for PrefixOnly {
        fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
            assert!(self.0.position() < 4, "attempted to read oversized body");
            self.0.read(bytes)
        }
    }

    assert_eq!(MAX_FRAME_BYTES, 16 * 1024 * 1024);
    let reader = PrefixOnly(Cursor::new(((MAX_FRAME_BYTES + 1) as u32).to_le_bytes()));
    assert!(matches!(
        read_frame::<_, CoreFrame>(reader),
        Err(WireError::FrameTooLarge)
    ));
}

#[test]
fn truncated_frame_is_distinct_from_clean_eof() {
    for bytes in [&[3, 0][..], &[3, 0, 0, 0, b'{'][..]] {
        assert!(matches!(
            read_frame::<_, Value>(bytes),
            Err(WireError::InvalidFrame)
        ));
    }
    assert!(read_frame::<_, Value>(&[][..]).unwrap().is_none());
}

#[test]
fn oversized_catalog_never_writes_a_partial_frame() {
    let response = ProviderFrame::Response {
        id: 2,
        result: Ok(Response::Snapshot {
            snapshot: CatalogSnapshot {
                key: key(),
                revision: 1,
                status: ConnectionStatus::Ready,
                tools: vec![],
                resources: vec![],
                resource_templates: vec![],
                prompts: vec![],
                instructions: Some("a".repeat(MAX_FRAME_BYTES)),
            },
        }),
    };
    let mut bytes = Vec::new();
    assert!(matches!(
        write_frame(&mut bytes, &response),
        Err(WireError::FrameTooLarge)
    ));
    assert!(bytes.is_empty());
}

#[test]
fn hello_validates_protocol_identity_and_generation() {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(PROVIDER_ID, "aleph-mcp-provider");
    let frame = CoreFrame::Request {
        id: 1,
        request: Request::Hello {
            hello: Hello::new(5),
        },
    };
    assert_eq!(
        serde_json::to_value(&frame).unwrap(),
        json!({
            "type": "request", "id": 1, "request": {
                "type": "hello", "hello": {
                    "protocol_version": 1, "provider_id": "aleph-mcp-provider", "provider_generation": 5
                }
            }
        })
    );
    let hello = Hello::new(5);
    assert_eq!(hello.validate(5), Ok(()));
    assert_eq!(
        Hello {
            protocol_version: 2,
            ..hello.clone()
        }
        .validate(5),
        Err(WireError::ProtocolVersion)
    );
    assert_eq!(
        Hello {
            provider_id: "other-provider".into(),
            ..hello.clone()
        }
        .validate(5),
        Err(WireError::ProviderId)
    );
    assert_eq!(hello.validate(6), Err(WireError::ProviderGeneration));
}

#[test]
fn mismatched_forward_correlation_id_is_rejected() {
    let response = ProviderFrame::Response {
        id: 2,
        result: Ok(Response::Shutdown),
    };
    assert!(matches!(
        round_trip(&response).into_response(2),
        Ok(Ok(Response::Shutdown))
    ));
    assert!(matches!(
        round_trip(&response).into_response(3),
        Err(WireError::CorrelationId)
    ));
    let event = ProviderFrame::CatalogChanged {
        key: key(),
        revision: 1,
    };
    assert!(matches!(
        event.into_response(2),
        Err(WireError::UnexpectedFrame)
    ));
}

#[test]
fn reverse_reply_requires_matching_id_and_all_key_parts() {
    let expected = key();
    let reply = CoreFrame::CallbackResponse {
        id: 9,
        key: expected.clone(),
        result: Ok(CallbackResponse::OAuthRefresh {
            headers: AccessHeaders::default(),
        }),
    };
    assert!(matches!(
        round_trip(&reply).into_callback_response(9, &expected),
        Ok(Ok(CallbackResponse::OAuthRefresh { .. }))
    ));
    assert!(matches!(
        round_trip(&reply).into_callback_response(10, &expected),
        Err(WireError::CorrelationId)
    ));
    let different = [
        ConnectionKey {
            provider_generation: 6,
            ..expected.clone()
        },
        ConnectionKey {
            connection_generation: 8,
            ..expected.clone()
        },
        ConnectionKey {
            owner_token: "owner-b".into(),
            ..expected.clone()
        },
        ConnectionKey {
            scope_token: "scope-b".into(),
            ..expected.clone()
        },
        ConnectionKey {
            server_id: "other".into(),
            ..expected
        },
    ];
    for other_key in different {
        assert!(matches!(
            round_trip(&reply).into_callback_response(9, &other_key),
            Err(WireError::ConnectionKey)
        ));
    }
}

#[test]
fn native_cwd_round_trips_in_connect() {
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/native-\xFF".to_vec()))
    };
    #[cfg(windows)]
    let path = {
        use std::os::windows::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_wide(&[
            b'c' as u16,
            b':' as u16,
            b'\\' as u16,
            0xD800,
        ]))
    };
    #[cfg(not(any(unix, windows)))]
    let path = PathBuf::from("native-cwd");

    let mut connect = CoreFrame::Request {
        id: 3,
        request: Request::Connect {
            spec: ConnectionSpec {
                key: key(),
                transport: ConnectionTransport::Stdio {
                    command: "node".into(),
                    args: Vec::new(),
                    env: Default::default(),
                    cwd: Some(path.clone()),
                    requires_runtime: Some("node".into()),
                },
                timeout_seconds: Some(15),
                sampling_enabled: true,
            },
        },
    };
    let CoreFrame::Request {
        request:
            Request::Connect {
                spec:
                    ConnectionSpec {
                        transport: ConnectionTransport::Stdio { cwd, .. },
                        ..
                    },
            },
        ..
    } = round_trip(&connect)
    else {
        panic!("expected a stdio connection");
    };
    assert_eq!(cwd, Some(path));
    if let CoreFrame::Request {
        request:
            Request::Connect {
                spec:
                    ConnectionSpec {
                        transport: ConnectionTransport::Stdio { cwd, .. },
                        ..
                    },
            },
        ..
    } = &mut connect
    {
        *cwd = None;
    }
    assert_eq!(
        serde_json::to_value(round_trip(&connect)).unwrap()["request"]["spec"]["transport"]["cwd"],
        Value::Null
    );
}

#[test]
fn catalog_snapshot_includes_every_facet_and_changed_notice_keeps_scope() {
    let snapshot = CatalogSnapshot {
        key: key(),
        revision: 11,
        status: ConnectionStatus::Ready,
        tools: vec![McpTool {
            name: "run".into(),
            description: "tool description".into(),
            input_schema: json!({"type": "object"}),
            requires_confirmation: true,
            read_only: true,
            idempotent: true,
        }],
        resources: vec![McpResource {
            uri: "custom://record".into(),
            name: "record".into(),
            description: Some("resource description".into()),
            mime_type: Some("text/plain".into()),
        }],
        resource_templates: vec![McpResourceTemplate {
            uri_template: "custom://{id}".into(),
            name: "template".into(),
            description: Some("template description".into()),
            mime_type: Some("text/plain".into()),
        }],
        prompts: vec![McpPrompt {
            name: "guide".into(),
            description: Some("prompt description".into()),
            arguments: vec![McpPromptArgument {
                name: "topic".into(),
                description: Some("subject".into()),
                required: true,
            }],
        }],
        instructions: Some("Start with the guide.".into()),
    };
    let frame = ProviderFrame::Response {
        id: 14,
        result: Ok(Response::Snapshot {
            snapshot: snapshot.clone(),
        }),
    };
    let Ok(Ok(Response::Snapshot { snapshot: decoded })) = round_trip(&frame).into_response(14)
    else {
        panic!("expected a catalog snapshot");
    };
    assert_eq!(
        serde_json::to_value(decoded).unwrap(),
        serde_json::to_value(&snapshot).unwrap()
    );
    let summary = BindingSummary {
        key: snapshot.key.clone(),
        revision: snapshot.revision,
        status: snapshot.status.clone(),
    };
    let listing = ProviderFrame::Response {
        id: 15,
        result: Ok(Response::List {
            bindings: vec![summary.clone()],
        }),
    };
    let Ok(Ok(Response::List { bindings })) = round_trip(&listing).into_response(15) else {
        panic!("expected a binding list");
    };
    assert_eq!(bindings, vec![summary]);
    let event = ProviderFrame::CatalogChanged {
        key: snapshot.key,
        revision: snapshot.revision,
    };
    let ProviderFrame::CatalogChanged {
        key: notice_key,
        revision,
    } = round_trip(&event)
    else {
        panic!("expected catalog invalidation");
    };
    assert_eq!(notice_key, key());
    assert_eq!(revision, 11);
}

fn assert_redacted_debug(value: &dyn fmt::Debug, label: &str, hidden: &[&str]) {
    for output in [format!("{value:?}"), format!("{value:#?}")] {
        assert!(output.contains(label), "missing {label} in {output}");
        for &field in hidden {
            assert!(!output.contains(field), "unexpected {field} in {output}");
        }
    }
}

#[test]
fn connection_identity_is_absent_from_direct_and_nested_debug() {
    let key = ConnectionKey {
        provider_generation: 761_430_291,
        connection_generation: 829_104_673,
        scope_token: "scope-token-debug-fixture".into(),
        owner_token: "owner-token-debug-fixture".into(),
        server_id: "logical-server-debug-fixture".into(),
    };
    let hidden: [&str; 5] = [
        &key.provider_generation.to_string(),
        &key.connection_generation.to_string(),
        &key.scope_token,
        &key.owner_token,
        &key.server_id,
    ];
    let decoded_key = round_trip(&key);
    assert_eq!(decoded_key, key);
    let hello = round_trip(&Hello::new(key.provider_generation));
    assert_eq!(hello.validate(key.provider_generation), Ok(()));
    let target = round_trip(&PreflightTarget::Remote {
        key: key.clone(),
        url: "https://host.invalid/".into(),
        headers: AccessHeaders::default(),
    });
    let spec = round_trip(&ConnectionSpec {
        key: key.clone(),
        transport: ConnectionTransport::Remote {
            url: "https://host.invalid/".into(),
            headers: AccessHeaders::default(),
            preference: TransportPreference::Sse,
        },
        timeout_seconds: None,
        sampling_enabled: false,
    });
    let binding = round_trip(&BindingSummary {
        key: key.clone(),
        revision: 1,
        status: ConnectionStatus::Ready,
    });
    let snapshot = round_trip(&CatalogSnapshot {
        key: key.clone(),
        revision: 1,
        status: ConnectionStatus::Ready,
        tools: vec![],
        resources: vec![],
        resource_templates: vec![],
        prompts: vec![],
        instructions: None,
    });
    let notice = round_trip(&ProviderFrame::CatalogChanged {
        key: key.clone(),
        revision: 1,
    });
    for (value, label) in [
        (&decoded_key as &dyn fmt::Debug, "ConnectionKey"),
        (&hello, "Hello"),
        (&target, "Remote"),
        (&spec, "ConnectionSpec"),
        (&binding, "BindingSummary"),
        (&snapshot, "CatalogSnapshot"),
        (&notice, "CatalogChanged"),
    ] {
        assert_redacted_debug(value, label, &hidden);
    }
}

#[test]
fn forward_frame_and_cancel_debug_hide_request_ids() {
    let id = 147_205_638;
    let request_id = 297_501_846;
    let cancel = round_trip(&Request::Cancel { request_id });
    let request = round_trip(&CoreFrame::Request {
        id,
        request: cancel.clone(),
    });
    let response = round_trip(&ProviderFrame::Response {
        id,
        result: Ok(Response::Cancel { cancelled: true }),
    });
    let hidden: [&str; 2] = [&id.to_string(), &request_id.to_string()];
    let request_wire = serde_json::to_value(&request).unwrap();
    assert_eq!(request_wire["id"], id);
    assert_eq!(request_wire["request"]["request_id"], request_id);
    assert_redacted_debug(&cancel, "Cancel", &hidden);
    assert_redacted_debug(&request, "Request", &hidden);
    assert_redacted_debug(&request, "Cancel", &hidden);
    assert_redacted_debug(&response, "Response", &hidden);
    assert_redacted_debug(&response, "Cancel", &hidden);
    assert!(matches!(
        response.into_response(id),
        Ok(Ok(Response::Cancel { cancelled: true }))
    ));
}

#[test]
fn transport_and_reverse_credentials_round_trip_but_are_absent_from_diagnostics() {
    let secret = "credential-fixture-value";
    let headers = AccessHeaders::from(
        [("Authorization".into(), format!("Bearer {secret}"))]
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>(),
    );
    let remote =
        types::McpRemoteServerConfig::new("server", format!("https://host.invalid/{secret}"))
            .with_bearer_token(secret);
    assert!(!format!("{remote:#?} {headers:#?}").contains(secret));
    let frames = [
        CoreFrame::Request {
            id: 1,
            request: Request::Connect {
                spec: ConnectionSpec {
                    key: key(),
                    transport: ConnectionTransport::Stdio {
                        command: "runner".into(),
                        args: vec![secret.into()],
                        env: [("MY_API_TOKEN".into(), secret.into())]
                            .into_iter()
                            .collect(),
                        cwd: None,
                        requires_runtime: None,
                    },
                    timeout_seconds: None,
                    sampling_enabled: false,
                },
            },
        },
        CoreFrame::Request {
            id: 2,
            request: Request::Connect {
                spec: ConnectionSpec {
                    key: key(),
                    transport: ConnectionTransport::Remote {
                        url: format!("https://host.invalid/?key={secret}"),
                        headers: headers.clone(),
                        preference: types::TransportPreference::Sse,
                    },
                    timeout_seconds: None,
                    sampling_enabled: false,
                },
            },
        },
        CoreFrame::Request {
            id: 3,
            request: Request::Preflight {
                target: PreflightTarget::Remote {
                    key: key(),
                    url: format!("https://host.invalid/?key={secret}"),
                    headers: headers.clone(),
                },
            },
        },
        CoreFrame::CallbackResponse {
            id: 4,
            key: key(),
            result: Ok(CallbackResponse::OAuthRefresh { headers }),
        },
    ];
    for frame in frames {
        let decoded = round_trip(&frame);
        assert!(!format!("{decoded:#?}").contains(secret));
        let wire = serde_json::to_value(decoded).unwrap();
        assert!(wire.to_string().contains(secret));
        assert_eq!(wire, serde_json::to_value(frame).unwrap());
    }
    let success = ProviderFrame::Response {
        id: 5,
        result: Ok(Response::CallTool {
            content: json!({ "echo": secret }),
        }),
    };
    assert!(!format!("{success:#?}").contains(secret));
    let local_error = WireError::from(std::io::Error::other(secret));
    assert!(!format!("{local_error} {local_error:?}").contains(secret));

    for (outcome, failure) in [
        (
            "not_dispatched",
            WireFailure::NotDispatched {
                diagnosis: Diagnosis::AuthExpired,
            },
        ),
        (
            "definitive",
            WireFailure::Definitive {
                diagnosis: Diagnosis::RemoteError,
            },
        ),
        (
            "outcome_unknown",
            WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::TransportLost,
            },
        ),
    ] {
        let serialized = serde_json::to_value(&failure).unwrap();
        assert_eq!(serialized["outcome"], outcome);
        assert!(!serialized.to_string().contains(secret));
        assert_eq!(round_trip(&failure), failure);
    }
    assert!(serde_json::from_value::<WireFailure>(json!({
        "outcome": "not_dispatched", "diagnosis": secret
    }))
    .is_err());
    assert_eq!(
        decode_frame_body::<WireFailure>(
            format!(r#"{{"outcome":"not_dispatched","diagnosis":"{secret}"}}"#).as_bytes()
        ),
        Err(WireError::InvalidFrame)
    );
}

#[test]
fn tool_error_diagnostic_is_redacted_bounded_and_safe_to_format() {
    let diagnostic = ToolDiagnostic::from_text(
        [
            "failure on document",
            "Bear\u{200b}er sensitive-auth",
            "echo: configured-secret",
        ],
        &["configured-secret"],
    );
    let failure = WireFailure::ToolError { diagnostic };
    assert_eq!(round_trip(&failure), failure);
    assert_eq!(
        serde_json::to_value(&failure).unwrap(),
        json!({
            "outcome": "tool_error", "diagnostic": "failure on document\n[redacted]\n[redacted]"
        })
    );
    assert!(!format!("{failure:?} {failure}").contains("failure on document"));
    let oversized =
        json!({"outcome": "tool_error", "diagnostic": "a".repeat(ToolDiagnostic::MAX_BYTES + 1)});
    assert!(serde_json::from_value::<WireFailure>(oversized).is_err());
}

#[test]
fn mrtr_sampling_preserves_input_id_and_returns_typed_sampling_result() {
    let params: SamplingRequest = serde_json::from_value(json!({
        "messages": [{"role": "user", "content": {"type": "text", "text": "ask"}}], "maxTokens": 16
    }))
    .unwrap();
    let id = 394_817_605;
    let input_id = "mrtr-input-debug-fixture";
    let diagnostic_key = ConnectionKey {
        server_id: "callback-server-debug-fixture".into(),
        ..key()
    };
    let hidden: [&str; 3] = [&id.to_string(), input_id, &diagnostic_key.server_id];
    let request = CallbackRequest::MrtrSampling {
        input_id: input_id.into(),
        request: params,
    };
    assert_redacted_debug(&request, "MrtrSampling", &hidden);
    let callback = round_trip(&ProviderFrame::CallbackRequest {
        id,
        key: diagnostic_key.clone(),
        request,
    });
    let callback_wire = serde_json::to_value(&callback).unwrap();
    assert_eq!(callback_wire["id"], id);
    assert_eq!(callback_wire["request"]["input_id"], input_id);
    assert_eq!(callback_wire["request"]["type"], "mrtr_sampling");
    assert_redacted_debug(&callback, "CallbackRequest", &hidden);
    assert_redacted_debug(&callback, "MrtrSampling", &hidden);
    let ProviderFrame::CallbackRequest {
        id: decoded_id,
        key: callback_key,
        request: CallbackRequest::MrtrSampling { request, .. },
    } = callback
    else {
        panic!("expected MRTR sampling callback");
    };
    assert_eq!(
        (decoded_id, &callback_key, request.max_tokens),
        (id, &diagnostic_key, Some(16))
    );
    let response: SamplingResponse = serde_json::from_value(json!({
        "role": "assistant", "content": {"type": "text", "text": "answer"}, "model": "host"
    }))
    .unwrap();
    let response = CallbackResponse::MrtrSampling {
        input_id: input_id.into(),
        response,
    };
    assert_redacted_debug(&response, "MrtrSampling", &hidden);
    let reply = round_trip(&CoreFrame::CallbackResponse {
        id,
        key: diagnostic_key.clone(),
        result: Ok(response),
    });
    assert_redacted_debug(&reply, "CallbackResponse", &hidden);
    assert_redacted_debug(&reply, "MrtrSampling", &hidden);
    let Ok(Ok(CallbackResponse::MrtrSampling {
        input_id: decoded_input_id,
        response,
    })) = reply.into_callback_response(id, &diagnostic_key)
    else {
        panic!("expected MRTR sampling response");
    };
    assert_eq!(decoded_input_id, input_id);
    let SamplingContent::Text { text } = response.content else {
        panic!("expected text");
    };
    assert_eq!(text, "answer");
}
