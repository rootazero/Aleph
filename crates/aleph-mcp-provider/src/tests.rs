use std::{collections::HashMap, process::Stdio, time::Duration};

use aleph_mcp_provider_ipc::{
    AccessHeaders, BindingSummary, CallbackRequest, CallbackResponse, CatalogSnapshot,
    ConnectionKey, ConnectionSpec, ConnectionStatus, ConnectionTransport, CoreFrame, Diagnosis,
    Hello, PreflightTarget, ProviderFrame, Request, Response, WireFailure,
    protocol::SamplingResponse, types::TransportPreference,
};
use aleph_ssrf_connect::SsrfPolicy;
use serde_json::json;
use tokio::{
    io::{self, AsyncBufReadExt, BufReader, ReadHalf, WriteHalf},
    process::{Child, Command},
    task::JoinHandle,
    time::timeout,
};

use crate::{read_frame, runtime::serve_with_policy, write_frame};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/server.py");
const DEADLINE: Duration = Duration::from_secs(10);

struct Pipe {
    reader: ReadHalf<io::DuplexStream>,
    writer: WriteHalf<io::DuplexStream>,
    task: JoinHandle<Result<(), aleph_mcp_provider_ipc::WireError>>,
    frames: Vec<ProviderFrame>,
    next: u64,
}

impl Pipe {
    async fn new(policy: SsrfPolicy) -> Self {
        let (client, provider) = io::duplex(4096);
        let (reader, writer) = io::split(client);
        let (input, output) = io::split(provider);
        let task = tokio::spawn(serve_with_policy(input, output, policy));
        let mut pipe = Self {
            reader,
            writer,
            task,
            frames: Vec::new(),
            next: 1,
        };
        let hello = Hello::new(12);
        assert!(
            matches!(pipe.request(Request::Hello { hello: hello.clone() }).await, Ok(Response::Hello { hello: actual }) if actual == hello)
        );
        pipe
    }

    async fn send(&mut self, request: Request) -> u64 {
        let id = self.next;
        self.next += 1;
        self.write(CoreFrame::Request { id, request }).await;
        id
    }

    async fn write(&mut self, frame: CoreFrame) {
        timeout(DEADLINE, write_frame(&mut self.writer, &frame))
            .await
            .unwrap()
            .unwrap();
    }

    async fn frame(&mut self, take: impl Fn(&ProviderFrame) -> bool) -> ProviderFrame {
        if let Some(index) = self.frames.iter().position(&take) {
            return self.frames.remove(index);
        }
        timeout(DEADLINE, async {
            loop {
                let frame = read_frame(&mut self.reader)
                    .await
                    .unwrap()
                    .expect("provider frame");
                if take(&frame) {
                    return frame;
                }
                self.frames.push(frame);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("waiting for provider frame, queued {:?}", self.frames))
    }

    async fn response(&mut self, id: u64) -> Result<Response, WireFailure> {
        self.frame(
            |frame| matches!(frame, ProviderFrame::Response { id: other, .. } if *other == id),
        )
        .await
        .into_response(id)
        .unwrap()
    }

    async fn request(&mut self, request: Request) -> Result<Response, WireFailure> {
        let id = self.send(request).await;
        self.response(id).await
    }

    async fn snapshot(&mut self, key: &ConnectionKey) -> CatalogSnapshot {
        let Response::Snapshot { snapshot } = self
            .request(Request::Snapshot { key: key.clone() })
            .await
            .unwrap()
        else {
            panic!("snapshot")
        };
        snapshot
    }

    async fn connect(&mut self, spec: ConnectionSpec) -> BindingSummary {
        let key = spec.key.clone();
        let response = self.request(Request::Connect { spec }).await;
        let Response::Connect { binding } = response.unwrap() else {
            panic!("connect")
        };
        assert_eq!(binding.key, key);
        binding
    }

    async fn revision(&mut self, key: &ConnectionKey, revision: u64) {
        let frame = self.frame(|frame| matches!(frame, ProviderFrame::CatalogChanged { key: other, .. } if other == key)).await;
        assert!(
            matches!(frame, ProviderFrame::CatalogChanged { revision: actual, .. } if actual == revision)
        );
    }

    async fn shutdown(mut self) {
        assert!(matches!(
            self.request(Request::Shutdown).await,
            Ok(Response::Shutdown)
        ));
        timeout(DEADLINE, self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

fn key(n: u64) -> ConnectionKey {
    ConnectionKey {
        provider_generation: 12,
        connection_generation: n,
        scope_token: format!("scope-{n}"),
        owner_token: "owner".into(),
        server_id: "fixture".into(),
    }
}

fn stdio(n: u64, mode: &str, file: Option<&std::path::Path>) -> ConnectionSpec {
    let mut args = vec![
        "tests/fixtures/server.py".into(),
        "stdio".into(),
        mode.into(),
    ];
    args.extend(file.map(|file| file.display().to_string()));
    ConnectionSpec {
        key: key(n),
        sampling_enabled: true,
        timeout_seconds: Some(30),
        transport: ConnectionTransport::Stdio {
            command: "python3".into(),
            args,
            env: HashMap::new(),
            cwd: Some(env!("CARGO_MANIFEST_DIR").into()),
            requires_runtime: None,
        },
    }
}

async fn http_fixture() -> (Child, String) {
    let mut server = Command::new("python3")
        .args([FIXTURE, "http"])
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(server.stdout.take().unwrap());
    let mut port = String::new();
    timeout(DEADLINE, stdout.read_line(&mut port))
        .await
        .unwrap()
        .unwrap();
    (
        server,
        format!("http://127.0.0.1:{}", port.trim().parse::<u16>().unwrap()),
    )
}

fn local_policy() -> SsrfPolicy {
    SsrfPolicy {
        enabled: false,
        ..SsrfPolicy::default()
    }
}

fn remote(n: u64, url: String, preference: TransportPreference) -> ConnectionSpec {
    ConnectionSpec {
        key: key(n),
        sampling_enabled: true,
        timeout_seconds: Some(4),
        transport: ConnectionTransport::Remote {
            url,
            headers: AccessHeaders::default(),
            preference,
        },
    }
}

fn call(key: &ConnectionKey, tool: &str, mode: &str) -> Request {
    Request::CallTool {
        key: key.clone(),
        name: tool.to_owned(),
        arguments: json!({"mode":mode}),
    }
}

fn assert_catalog(snapshot: &CatalogSnapshot, revision: u64, epoch: u64) {
    assert_eq!(snapshot.revision, revision);
    assert_eq!(snapshot.status, ConnectionStatus::Ready);
    assert_eq!(
        snapshot
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>(),
        [
            format!("fixture:tool-{epoch}-1"),
            format!("fixture:tool-{epoch}-2")
        ]
    );
    assert_eq!(
        snapshot
            .resources
            .iter()
            .map(|item| item.uri.clone())
            .collect::<Vec<_>>(),
        [
            format!("fixture:file:///r-{epoch}-1"),
            format!("fixture:file:///r-{epoch}-2")
        ]
    );
    assert_eq!(
        snapshot
            .resource_templates
            .iter()
            .map(|item| item.uri_template.clone())
            .collect::<Vec<_>>(),
        [
            format!("file:///t-{epoch}-1/{{page}}"),
            format!("file:///t-{epoch}-2/{{page}}")
        ]
    );
    assert_eq!(
        snapshot
            .prompts
            .iter()
            .map(|item| item.name.clone())
            .collect::<Vec<_>>(),
        [
            format!("fixture:prompt-{epoch}-1"),
            format!("fixture:prompt-{epoch}-2")
        ]
    );
    assert_eq!(
        snapshot.instructions.as_deref(),
        Some("Fixture instructions")
    );
}

fn assert_tool(result: Result<Response, WireFailure>, expected: &str) {
    let Response::CallTool { content } = result.unwrap() else {
        panic!("tool response")
    };
    assert!(content.to_string().contains(expected), "{content}");
}

async fn answer_sample(pipe: &mut Pipe, key: &ConnectionKey) {
    let frame = pipe.frame(|frame| matches!(frame, ProviderFrame::CallbackRequest { key: actual, request: CallbackRequest::Sampling { .. }, .. } if actual == key)).await;
    let ProviderFrame::CallbackRequest {
        id,
        key,
        request: CallbackRequest::Sampling { request },
    } = frame
    else {
        unreachable!()
    };
    assert_eq!(request.max_tokens, Some(3));
    let response: SamplingResponse = serde_json::from_value(json!({"role":"assistant", "content":{"type":"text", "text":"forwarded sample"}, "model":"fixture"})).unwrap();
    let mut wrong = key.clone();
    wrong.connection_generation += 100;
    pipe.write(CoreFrame::CallbackResponse {
        id,
        key: wrong,
        result: Err(WireFailure::NotDispatched {
            diagnosis: Diagnosis::Unauthorized,
        }),
    })
    .await;
    pipe.write(CoreFrame::CallbackResponse {
        id,
        key,
        result: Ok(CallbackResponse::Sampling { response }),
    })
    .await;
}

#[tokio::test]
async fn queued_invocation_cannot_follow_a_same_name_catalog_refresh() {
    use crate::binding::{Binding, Invocation};
    use crate::sampling::Callbacks;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    let (tx, mut events) = mpsc::channel(8);
    let (binding, initial) = Binding::start(
        stdio(1, "same-name", None),
        tx.clone(),
        std::sync::Arc::new(Callbacks::new(tx)),
        std::sync::Arc::new(SsrfPolicy::default()),
    );
    initial.await.unwrap().unwrap();
    let first = binding.snapshot();
    let call = |mode: &str| {
        binding.clone().invoke(
            Invocation::CallTool(first.tools[0].name.clone(), json!({"mode": mode})),
            CancellationToken::new(),
        )
    };
    let queued = call("simple");
    assert_tool(call("change").await, "fixture tool result");
    timeout(DEADLINE, async {
        while let Some(frame) = events.recv().await {
            if matches!(frame, ProviderFrame::CatalogChanged { revision: 2, .. }) {
                return;
            }
        }
        panic!("missing replacement");
    })
    .await
    .unwrap();
    let before_snapshot = call("simple").await;
    let next = binding.snapshot();
    assert_eq!(next.tools[0].name, first.tools[0].name);
    let after_snapshot = queued.await;
    assert_tool(call("simple").await, "fixture tool result");
    binding.stop.cancel();
    binding.join().await.unwrap();
    for result in [after_snapshot, before_snapshot] {
        assert!(
            matches!(result, Err(WireFailure::NotDispatched { .. })),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn stdio_catalog_pagination_atomic_refresh_and_sampling() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let spec = stdio(1, "normal", None);
    let key = spec.key.clone();
    let binding = pipe.connect(spec).await;
    assert_eq!(binding.revision, 1);
    pipe.revision(&key, 1).await;
    assert_catalog(&pipe.snapshot(&key).await, 1, 1);
    assert!(
        matches!(pipe.request(Request::List).await, Ok(Response::List { bindings }) if bindings == [binding])
    );
    assert_eq!(
        pipe.request(Request::CallTool {
            key: key.clone(),
            name: "missing".into(),
            arguments: json!({})
        })
        .await
        .unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::InvalidRequest
        }
    );
    assert_eq!(
        pipe.request(call(&key, "fixture:tool-1-1", "remote-error"))
            .await
            .unwrap_err(),
        WireFailure::Definitive {
            diagnosis: Diagnosis::RemoteError
        }
    );
    let id = pipe.send(call(&key, "fixture:tool-1-1", "sampling")).await;
    answer_sample(&mut pipe, &key).await;
    assert_tool(pipe.response(id).await, "forwarded sample");
    let resource = pipe
        .request(Request::ReadResource {
            key: key.clone(),
            uri: "file:///t-1-1/42".into(),
        })
        .await
        .unwrap();
    assert!(matches!(resource, Response::ReadResource { .. }));
    let prompt = pipe
        .request(Request::GetPrompt {
            key: key.clone(),
            name: "fixture:prompt-1-1".into(),
            arguments: None,
        })
        .await
        .unwrap();
    assert!(matches!(prompt, Response::GetPrompt { .. }));
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "change")).await,
        "fixture tool result",
    );
    pipe.revision(&key, 2).await;
    assert_catalog(&pipe.snapshot(&key).await, 2, 2);
    pipe.shutdown().await;
}

#[tokio::test]
async fn slow_stdio_does_not_block_other_binding_and_pending_connect_can_cancel() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let slow = stdio(1, "slow", None);
    let slow_key = slow.key.clone();
    let id = pipe.send(Request::Connect { spec: slow }).await;
    let fast = stdio(2, "normal", None);
    let fast_key = fast.key.clone();
    pipe.connect(fast).await;
    assert!(
        matches!(pipe.request(Request::List).await, Ok(Response::List { bindings }) if bindings.iter().any(|b| b.key == slow_key && b.status == ConnectionStatus::Connecting) && bindings.iter().any(|b| b.key == fast_key && b.status == ConnectionStatus::Ready))
    );
    assert!(matches!(
        pipe.request(Request::Cancel { request_id: id }).await,
        Ok(Response::Cancel { cancelled: true })
    ));
    assert_eq!(
        pipe.response(id).await.unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::Cancelled
        }
    );
    assert!(matches!(
        pipe.request(Request::List).await,
        Ok(Response::List { bindings }) if bindings.len() == 1 && bindings[0].key == fast_key
    ));
    assert_eq!(
        pipe.request(Request::Connect {
            spec: stdio(1, "normal", None)
        })
        .await
        .unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::InvalidRequest
        }
    );
    let replacement = stdio(3, "normal", None);
    pipe.connect(replacement).await;
    assert_tool(
        pipe.request(call(&fast_key, "fixture:tool-1-1", "simple"))
            .await,
        "fixture tool result",
    );
    pipe.shutdown().await;
}

#[tokio::test]
async fn stdio_cancel_after_dispatch_leaves_binding_usable() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let spec = stdio(1, "normal", None);
    let key = spec.key.clone();
    pipe.connect(spec).await;
    let id = pipe.send(call(&key, "fixture:tool-1-1", "hang")).await;
    let callback = pipe
        .frame(|frame| matches!(frame, ProviderFrame::CallbackRequest { .. }))
        .await;
    assert!(matches!(
        pipe.request(Request::Cancel { request_id: id }).await,
        Ok(Response::Cancel { cancelled: true })
    ));
    assert_eq!(
        pipe.response(id).await.unwrap_err(),
        WireFailure::OutcomeUnknown {
            diagnosis: Diagnosis::Cancelled
        }
    );
    let ProviderFrame::CallbackRequest { id, .. } = callback else {
        unreachable!()
    };
    pipe.write(CoreFrame::CallbackResponse {
        id,
        key: key.clone(),
        result: Err(WireFailure::NotDispatched {
            diagnosis: Diagnosis::Unauthorized,
        }),
    })
    .await;
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "simple")).await,
        "fixture tool result",
    );
    assert!(matches!(pipe.request(Request::List).await,
        Ok(Response::List { bindings }) if bindings.len() == 1 && bindings[0].status == ConnectionStatus::Ready));
    pipe.shutdown().await;
}

#[tokio::test]
async fn idle_stdio_sampling_uses_exact_binding_and_allows_retirement() {
    let paths = tempfile::tempdir().unwrap();
    let marker = paths.path().join("sample-now");
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let spec = stdio(1, "idle-sampling", Some(&marker));
    let key = spec.key.clone();
    pipe.connect(spec).await;
    std::fs::write(marker, []).unwrap();
    let callback = pipe
        .frame(|frame| matches!(frame, ProviderFrame::CallbackRequest { .. }))
        .await;
    let ProviderFrame::CallbackRequest {
        id,
        key: actual,
        request: CallbackRequest::Sampling { .. },
    } = callback
    else {
        panic!("{callback:?}");
    };
    assert_eq!(actual, key);
    assert!(matches!(
        pipe.request(Request::Disconnect { key: key.clone() }).await,
        Ok(Response::Disconnect)
    ));
    pipe.write(CoreFrame::CallbackResponse {
        id,
        key,
        result: Err(WireFailure::NotDispatched {
            diagnosis: Diagnosis::Cancelled,
        }),
    })
    .await;
    pipe.shutdown().await;
}

#[tokio::test]
async fn streamable_http_session_sse_reply_auth_refresh_and_preflight() {
    let (mut server, base) = http_fixture().await;
    let mut pipe = Pipe::new(local_policy()).await;
    let spec = remote(1, format!("{base}/auth"), TransportPreference::Http);
    let key = spec.key.clone();
    let id = pipe.send(Request::Connect { spec }).await;
    let callback = pipe
        .frame(|frame| {
            matches!(
                frame,
                ProviderFrame::CallbackRequest {
                    request: CallbackRequest::OAuthRefresh,
                    ..
                }
            )
        })
        .await;
    let ProviderFrame::CallbackRequest {
        id: callback_id,
        key: actual,
        ..
    } = callback
    else {
        unreachable!()
    };
    assert_eq!(key, actual);
    let headers = HashMap::from([("Authorization".into(), "Bearer current".into())]).into();
    pipe.write(CoreFrame::CallbackResponse {
        id: callback_id,
        key: key.clone(),
        result: Ok(CallbackResponse::OAuthRefresh { headers }),
    })
    .await;
    assert!(matches!(
        pipe.response(id).await,
        Ok(Response::Connect { .. })
    ));
    pipe.revision(&key, 1).await;
    assert_catalog(&pipe.snapshot(&key).await, 1, 1);
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "multiline-sse"))
            .await,
        "fixture tool result",
    );
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "change")).await,
        "fixture tool result",
    );
    pipe.revision(&key, 2).await;
    assert_catalog(&pipe.snapshot(&key).await, 2, 2);
    assert_eq!(
        pipe.request(call(&key, "fixture:tool-2-1", "status-503"))
            .await
            .unwrap_err(),
        WireFailure::OutcomeUnknown {
            diagnosis: Diagnosis::Transient
        }
    );
    let preflight = |path| Request::Preflight {
        target: PreflightTarget::Remote {
            key: key.clone(),
            url: format!("{base}/{path}"),
            headers: AccessHeaders::default(),
        },
    };
    assert!(matches!(
        pipe.request(preflight("mcp")).await,
        Ok(Response::Preflight)
    ));
    for path in ["html", "xhtml"] {
        assert_eq!(
            pipe.request(preflight(path)).await.unwrap_err(),
            WireFailure::Definitive {
                diagnosis: Diagnosis::PreflightFailed
            }
        );
    }
    pipe.shutdown().await;
    server.kill().await.unwrap();
}

#[tokio::test]
async fn preflight_rejects_dns_resolution_failure() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    assert_eq!(
        pipe.request(Request::Preflight {
            target: PreflightTarget::Remote {
                key: key(1),
                url: "http://aleph-mcp-preflight.invalid/mcp".into(),
                headers: AccessHeaders::default(),
            },
        })
        .await
        .unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::PreflightFailed
        }
    );
    pipe.shutdown().await;
}

#[tokio::test]
async fn only_matching_http_error_receipts_can_end_invocations_definitively() {
    let (mut server, base) = http_fixture().await;
    let mut pipe = Pipe::new(local_policy()).await;
    let legacy = remote(1, format!("{base}/mcp"), TransportPreference::Http);
    let legacy_key = legacy.key.clone();
    pipe.connect(legacy).await;
    let modern = remote(2, format!("{base}/modern"), TransportPreference::Http);
    let modern_key = modern.key.clone();
    pipe.connect(modern).await;
    for (key, mode) in [
        (&legacy_key, "status-422"),
        (&modern_key, "status-400"),
        (&modern_key, "wrong-id-400"),
    ] {
        assert_eq!(
            pipe.request(call(key, "fixture:tool-1-1", mode))
                .await
                .unwrap_err(),
            WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::RemoteError
            }
        );
    }
    assert_eq!(
        pipe.request(call(&modern_key, "fixture:tool-1-1", "correlated-400"))
            .await
            .unwrap_err(),
        WireFailure::Definitive {
            diagnosis: Diagnosis::RemoteError
        }
    );
    for (mode, expected_failure) in [
        ("mrtr-http-rejection", Some(Diagnosis::RemoteError)),
        ("mrtr-matching-rejection", Some(Diagnosis::RemoteError)),
        ("mrtr-missing-terminal-type", Some(Diagnosis::ProtocolError)),
        ("mrtr-terminal-complete", None),
    ] {
        let call_id = pipe.send(call(&modern_key, "fixture:tool-1-1", mode)).await;
        let callback = pipe
            .frame(|frame| {
                matches!(
                    frame,
                    ProviderFrame::CallbackRequest {
                        request: CallbackRequest::MrtrSampling { .. },
                        ..
                    }
                )
            })
            .await;
        let ProviderFrame::CallbackRequest {
            id,
            key,
            request: CallbackRequest::MrtrSampling { input_id, .. },
        } = callback
        else {
            unreachable!()
        };
        assert_eq!(key, modern_key);
        let response = serde_json::from_value(
            json!({"role":"assistant", "content":{"type":"text", "text":"ok"}, "model":"fixture"}),
        )
        .unwrap();
        pipe.write(CoreFrame::CallbackResponse {
            id,
            key,
            result: Ok(CallbackResponse::MrtrSampling { input_id, response }),
        })
        .await;
        let result = pipe.response(call_id).await;
        if let Some(diagnosis) = expected_failure {
            assert_eq!(
                result.unwrap_err(),
                WireFailure::OutcomeUnknown { diagnosis }
            );
        } else {
            assert_tool(result, "confirmed result");
        }
    }
    pipe.shutdown().await;
    server.kill().await.unwrap();
}

#[tokio::test]
async fn incomplete_pagination_never_replaces_a_complete_catalog() {
    let paths = tempfile::tempdir().unwrap();
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    assert_eq!(
        pipe.request(Request::Connect {
            spec: stdio(1, "pages", None)
        })
        .await
        .unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::Capacity
        }
    );
    let marker = paths.path().join("refresh-attempted");
    let spec = stdio(2, "refresh-pages", Some(&marker));
    let key = spec.key.clone();
    pipe.connect(spec).await;
    pipe.revision(&key, 1).await;
    let before = pipe.snapshot(&key).await;
    assert_eq!(before.tools.len(), 2);
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "change")).await,
        "fixture tool result",
    );
    timeout(DEADLINE, async {
        while !marker.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "simple")).await,
        "fixture tool result",
    );
    let after = pipe.snapshot(&key).await;
    assert_eq!(after.revision, before.revision);
    assert_eq!(
        serde_json::to_value(after.tools).unwrap(),
        serde_json::to_value(before.tools).unwrap()
    );
    assert_eq!(after.status, ConnectionStatus::Ready);
    pipe.shutdown().await;
}

#[tokio::test]
async fn failed_modern_rediscovery_cannot_publish_ready() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let spec = stdio(1, "modern-rediscovery-fails", None);
    let key = spec.key.clone();
    assert_eq!(
        pipe.request(Request::Connect { spec }).await.unwrap_err(),
        WireFailure::Definitive {
            diagnosis: Diagnosis::RemoteError
        }
    );
    let snapshot = pipe.snapshot(&key).await;
    assert!(matches!(snapshot.status, ConnectionStatus::Failed { .. }));
    assert!(snapshot.tools.is_empty());
    pipe.shutdown().await;
}

#[tokio::test]
async fn official_tool_error_preserves_bounded_redacted_text_without_reconnect() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let mut spec = stdio(1, "normal", None);
    let ConnectionTransport::Stdio { env, .. } = &mut spec.transport else {
        unreachable!()
    };
    env.insert("FIXTURE_LICENSE".into(), "another-fixture-secret".into());
    let key = spec.key.clone();
    pipe.connect(spec).await;
    let failure = pipe
        .request(call(&key, "fixture:tool-1-1", "tool-error"))
        .await
        .unwrap_err();
    let WireFailure::ToolError { ref diagnostic } = failure else {
        panic!("{failure:?}")
    };
    let text = diagnostic.as_str();
    assert!(
        text.starts_with("session expired while processing document\n[redacted]\n[redacted]\n")
    );
    assert!(!text.contains("fixture-secret"));
    assert!(text.len() <= aleph_mcp_provider_ipc::ToolDiagnostic::MAX_BYTES);
    assert!(text.ends_with('é'));
    assert!(!format!("{failure:?} {failure}").contains("session expired"));
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "simple")).await,
        "fixture tool result",
    );
    assert_eq!(pipe.snapshot(&key).await.revision, 1);
    pipe.shutdown().await;
}

#[tokio::test]
async fn tool_error_suppresses_diagnostic_when_explicit_secret_spans_lines() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let mut spec = stdio(1, "normal", None);
    let ConnectionTransport::Stdio { env, .. } = &mut spec.transport else {
        unreachable!()
    };
    env.insert("FIXTURE_LICENSE".into(), "first-part\nsecond-part".into());
    let key = spec.key.clone();
    pipe.connect(spec).await;
    let failure = pipe
        .request(call(&key, "fixture:tool-1-1", "tool-error"))
        .await
        .unwrap_err();
    let WireFailure::ToolError { diagnostic } = failure else {
        panic!("{failure:?}");
    };
    assert_eq!(diagnostic.as_str(), "[redacted]");
    pipe.shutdown().await;
}

#[tokio::test]
async fn tool_error_redacts_argv_values_or_suppresses_opaque_arguments() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    for (generation, args, expected) in [
        (
            1,
            vec![
                "--fixture",
                "synthetic-positional-value",
                "--fixture=synthetic-long-attached",
                "/fixture:synthetic-colon-attached",
                "-p=synthetic-short-attached",
            ],
            "runtime rejected operation\n[redacted]\n[redacted]\n[redacted]\n[redacted]\n[redacted]",
        ),
        (2, vec!["-psynthetic-compact-attached"], "[redacted]"),
        (
            3,
            vec!["--fixture=prefix synthetic-packed-value"],
            "[redacted]",
        ),
        (
            4,
            vec!["-psynthetic-ambiguous=synthetic-operand"],
            "[redacted]",
        ),
        (5, vec!["/psynthetic-compact-slash-value"], "[redacted]"),
    ] {
        let mut spec = stdio(generation, "argv", None);
        let ConnectionTransport::Stdio { args: argv, .. } = &mut spec.transport else {
            unreachable!()
        };
        argv.extend(args.into_iter().map(str::to_owned));
        let key = spec.key.clone();
        pipe.connect(spec).await;
        let failure = pipe
            .request(call(&key, "fixture:tool-1-1", "argv-error"))
            .await
            .unwrap_err();
        let WireFailure::ToolError { diagnostic } = failure else {
            panic!("{failure:?}");
        };
        assert_eq!(diagnostic.as_str(), expected);
    }
    pipe.shutdown().await;
}

#[tokio::test]
async fn legacy_sse_auto_fallback_and_separate_reverse_post() {
    let (mut server, base) = http_fixture().await;
    let mut pipe = Pipe::new(local_policy()).await;
    let spec = remote(1, format!("{base}/sse"), TransportPreference::Auto);
    let key = spec.key.clone();
    pipe.connect(spec).await;
    pipe.revision(&key, 1).await;
    assert_catalog(&pipe.snapshot(&key).await, 1, 1);
    let id = pipe.send(call(&key, "fixture:tool-1-1", "sampling")).await;
    let sampling = pipe
        .frame(|frame| matches!(frame, ProviderFrame::CallbackRequest { .. }))
        .await;
    pipe.frames.push(sampling);
    assert_tool(
        pipe.request(call(&key, "fixture:tool-1-1", "simple")).await,
        "fixture tool result",
    );
    answer_sample(&mut pipe, &key).await;
    assert_tool(pipe.response(id).await, "forwarded sample");
    assert!(matches!(
        pipe.request(Request::Disconnect { key }).await,
        Ok(Response::Disconnect)
    ));
    let spec = remote(2, format!("{base}/bad-endpoint"), TransportPreference::Sse);
    assert_eq!(
        pipe.request(Request::Connect { spec }).await.unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::Unauthorized
        }
    );
    pipe.shutdown().await;
    server.kill().await.unwrap();
}

#[tokio::test]
async fn default_policy_rejects_loopback_before_dispatch() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let spec = remote(
        1,
        "http://127.0.0.1:1/mcp".into(),
        TransportPreference::Http,
    );
    assert_eq!(
        pipe.request(Request::Connect { spec }).await.unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::Unauthorized
        }
    );
    pipe.shutdown().await;
}

#[tokio::test]
async fn preflight_rejects_loopback_and_url_credentials_without_echoing_them() {
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    for (url, diagnosis) in [
        (
            "http://127.0.0.1:1/mcp?api_key=secret",
            Diagnosis::PreflightFailed,
        ),
        (
            "https://user:secret@example.test/mcp?api_key=secret",
            Diagnosis::InvalidRequest,
        ),
    ] {
        let error = pipe
            .request(Request::Preflight {
                target: PreflightTarget::Remote {
                    key: key(1),
                    url: url.into(),
                    headers: AccessHeaders::default(),
                },
            })
            .await
            .unwrap_err();
        assert_eq!(error, WireFailure::NotDispatched { diagnosis });
        assert!(!error.to_string().contains("secret"));
    }
    pipe.shutdown().await;
}

#[cfg(target_os = "linux")]
mod linux_cleanup {
    use super::*;
    use std::path::Path;

    fn read_pids(path: &Path) -> [u32; 2] {
        std::fs::read_to_string(path)
            .unwrap()
            .split_whitespace()
            .map(|pid| pid.parse().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap()
    }

    fn live(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| stat.rsplit_once(") ").map(|(_, info)| info.chars().next()))
            .flatten()
            .is_some_and(|state| !matches!(state, 'Z' | 'X'))
    }

    #[tokio::test]
    async fn disconnect_joins_stdio_leader_and_grandchild_without_touching_sibling() {
        let paths = tempfile::tempdir().unwrap();
        let pid_path = paths.path().join("tree");
        let rival_path = paths.path().join("sibling");
        let mut pipe = Pipe::new(SsrfPolicy::default()).await;
        let a = stdio(1, "tree", Some(&pid_path));
        let a_key = a.key.clone();
        pipe.connect(a).await;
        let b = stdio(2, "normal", Some(&rival_path));
        let b_key = b.key.clone();
        pipe.connect(b).await;
        let [leader, descendant] = read_pids(&pid_path);
        let [sibling, _] = read_pids(&rival_path);
        assert!(live(leader) && live(descendant) && live(sibling));
        assert!(matches!(
            pipe.request(Request::Disconnect { key: a_key }).await,
            Ok(Response::Disconnect)
        ));
        assert!(!live(leader) && !live(descendant) && live(sibling));
        assert_tool(
            pipe.request(call(&b_key, "fixture:tool-1-1", "simple"))
                .await,
            "fixture tool result",
        );
        pipe.shutdown().await;
        assert!(!live(sibling));
    }

    #[tokio::test]
    async fn disconnect_reaps_adopted_descendant_while_server_leader_is_alive() {
        let paths = tempfile::tempdir().unwrap();
        let pid_path = paths.path().join("orphan-tree");
        let mut pipe = Pipe::new(SsrfPolicy::default()).await;
        let spec = stdio(1, "orphan-tree", Some(&pid_path));
        let key = spec.key.clone();
        pipe.connect(spec).await;
        let [leader, descendant] = read_pids(&pid_path);
        assert!(live(leader) && live(descendant));
        assert_ne!(unsafe { libc::getpgid(leader as i32) }, unsafe {
            libc::getpgid(descendant as i32)
        });
        assert!(matches!(
            pipe.request(Request::Disconnect { key }).await,
            Ok(Response::Disconnect)
        ));
        assert!(!live(leader) && !live(descendant));
        pipe.shutdown().await;
    }

    #[tokio::test]
    async fn disconnect_reaps_descendant_after_server_leader_exits() {
        let paths = tempfile::tempdir().unwrap();
        let pid_path = paths.path().join("tree");
        let mut pipe = Pipe::new(SsrfPolicy::default()).await;
        let spec = stdio(1, "tree", Some(&pid_path));
        let key = spec.key.clone();
        pipe.connect(spec).await;
        let [leader, descendant] = read_pids(&pid_path);
        assert!(live(leader) && live(descendant));
        let failure = pipe
            .request(call(&key, "fixture:tool-1-1", "leader-exit"))
            .await
            .unwrap_err();
        assert_eq!(
            failure,
            WireFailure::OutcomeUnknown {
                diagnosis: Diagnosis::TransportLost
            }
        );
        assert!(matches!(
            pipe.request(Request::Disconnect { key }).await,
            Ok(Response::Disconnect)
        ));
        assert!(!live(leader) && !live(descendant));
        pipe.shutdown().await;
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_observed_fork_prevents_a_confirmed_disconnect() {
    let paths = tempfile::tempdir().unwrap();
    let marker = paths.path().join("forked");
    let mut pipe = Pipe::new(SsrfPolicy::default()).await;
    let spec = stdio(1, "tree", Some(&marker));
    let key = spec.key.clone();
    pipe.connect(spec).await;
    assert!(marker.is_file());
    let cleanup_failed = WireFailure::OutcomeUnknown {
        diagnosis: Diagnosis::Internal,
    };
    assert_eq!(
        pipe.request(Request::Disconnect { key }).await.unwrap_err(),
        cleanup_failed
    );
    assert_eq!(
        pipe.request(Request::Shutdown).await.unwrap_err(),
        cleanup_failed
    );
    timeout(DEADLINE, pipe.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
