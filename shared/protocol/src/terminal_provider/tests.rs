use super::*;
use serde_json::json;

fn check_round_trip<T>(frame: T)
where
    T: Serialize + for<'de> Deserialize<'de> + std::fmt::Debug + PartialEq,
{
    let json = serde_json::to_vec(&frame).unwrap();
    assert_eq!(serde_json::from_slice::<T>(&json).unwrap(), frame);
}

#[test]
fn terminal_provider_round_trips_all_requests_and_replies() {
    let sid = || "host-assigned".into();
    for (index, request) in [
        ProviderRequest::Spawn(TerminalSpawn {
            session_id: sid(),
            params: PtySpawnParams {
                rows: 24,
                cols: 80,
                ..Default::default()
            },
            scrollback_lines: 1234,
        }),
        ProviderRequest::Input {
            session_id: sid(),
            data: "λ".into(),
            base64: false,
        },
        ProviderRequest::Resize {
            session_id: sid(),
            rows: 42,
            cols: 143,
        },
        ProviderRequest::Snapshot { session_id: sid() },
        ProviderRequest::History(PtyHistoryRequest {
            session_id: sid(),
            before: Some("22".into()),
            limit: 5,
        }),
        ProviderRequest::Close { session_id: sid() },
    ]
    .into_iter()
    .enumerate()
    {
        check_round_trip(HostFrame::Request {
            generation: Generation(7),
            id: RequestId(index as u64),
            request,
        });
    }
    for (index, reply) in [
        ProviderReply::Spawn {
            terminal: PtySpawnResponse {
                session_id: sid(),
                shell: "sh".into(),
                seq: 0,
                rows: 24,
                cols: 80,
            },
            pid: Some(42),
        },
        ProviderReply::Input,
        ProviderReply::Resize,
        ProviderReply::Snapshot(PtyAttachResponse {
            seq: 2,
            rows: 24,
            cols: 80,
            patch: Default::default(),
            scrollback_len: 6,
        }),
        ProviderReply::History(PtyHistoryResponse {
            rows: vec![],
            older_before: Some("22".into()),
            evicted: false,
        }),
        ProviderReply::Close {
            screen: "last line".into(),
        },
    ]
    .into_iter()
    .enumerate()
    {
        check_round_trip(ProviderFrame::Response {
            generation: Generation(7),
            id: RequestId(index as u64),
            result: Ok(reply),
        });
    }
    check_round_trip(HostFrame::Stop {
        generation: Generation(7),
    });
    check_round_trip(ProviderFrame::Stopped {
        generation: Generation(7),
    });
}

#[test]
fn terminal_provider_failures_are_typed_on_the_wire() {
    for failure in [
        ProviderFailure::WrongRevision {
            expected: "a".into(),
            received: "b".into(),
        },
        ProviderFailure::WrongProtocol {
            expected: 1,
            received: 2,
        },
        ProviderFailure::StaleGeneration {
            expected: Generation(7),
            received: Generation(5),
        },
        ProviderFailure::UnknownSession {
            session_id: "other".into(),
        },
        ProviderFailure::InvalidRequest {
            message: "invalid geometry".into(),
        },
        ProviderFailure::NativeFailure {
            message: "spawn error".into(),
        },
        ProviderFailure::CleanupFailure {
            message: "reaping failed".into(),
        },
    ] {
        check_round_trip(ProviderFrame::Response {
            generation: Generation(7),
            id: RequestId(9),
            result: Err(failure),
        });
    }
    assert_eq!(
        serde_json::to_value(ProviderFrame::Response {
            generation: Generation(7),
            id: RequestId(9),
            result: Err(ProviderFailure::WrongProtocol {
                expected: 1,
                received: 2
            }),
        })
        .unwrap(),
        json!({"kind":"response","generation":7,"id":9,"result":{"Err":{"wrong_protocol":{"expected":1,"received":2}}}})
    );
}
