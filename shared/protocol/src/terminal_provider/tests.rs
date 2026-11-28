use super::*;
use crate::pty::{PtyRowPatch, PtyScreenPatch, PtyStyleRun};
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
        json!({"response":{"generation":7,"id":9,"result":{"Err":{"wrong_protocol":{"expected":1,"received":2}}}}})
    );
}

#[test]
fn terminal_provider_rejects_unknown_variants_and_fields_before_reading_their_values() {
    // These values are intentionally malformed. A buffered enum or field
    // would fail on their syntax before it could report the unknown key.
    for (input, expected) in [
        (r#"{"unknown":[{"#, "unknown variant `unknown`"),
        (
            r#"{"response":{"unexpected":[{"#,
            "unknown field `unexpected`",
        ),
        (
            r#"{"response":{"generation":1,"id":2,"result":{"Ok":{"unknown":[{"#,
            "unknown variant `unknown`",
        ),
        (
            r#"{"event":{"generation":1,"session_id":"t","event":{"unknown":[{"#,
            "unknown variant `unknown`",
        ),
    ] {
        let error = serde_json::from_str::<ProviderFrame>(input).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert!(error.column() < input.len(), "{error}");
    }
    let input = r#"{"request":{"generation":1,"id":2,"request":{"unknown":[{"#;
    let error = serde_json::from_str::<HostFrame>(input).unwrap_err();
    assert!(
        error.to_string().contains("unknown variant `unknown`"),
        "{error}"
    );
    assert!(error.column() < input.len());
}

#[test]
fn terminal_provider_screen_checks_collection_limit_before_decoding_extra_element() {
    let prefix = r#"{"response":{"generation":1,"id":2,"result":{"Ok":{"snapshot":{"seq":1,"rows":1000,"cols":1000,"patch":{"rows":["#;
    let row = r#"{"row":0,"runs":[]},"#;
    let input = format!(
        "{prefix}{}[{{",
        row.repeat(crate::capability::MAX_PTY_DIMENSION.into())
    );
    let error = serde_json::from_str::<ProviderFrame>(&input).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("terminal provider collection element limit"),
        "{error}"
    );
    assert!(error.column() < input.len());

    let prefix = format!(r#"{prefix}{{"row":0,"runs":["#);
    let run = r#"{"text":"a"},"#;
    let input = format!(
        "{prefix}{}[{{",
        run.repeat(crate::capability::MAX_PTY_DIMENSION.into())
    );
    let error = serde_json::from_str::<ProviderFrame>(&input).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("terminal provider collection element limit"),
        "{error}"
    );
    assert!(error.column() < input.len());
}

#[test]
fn terminal_provider_caps_individual_and_aggregate_row_text_without_changing_public_pty() {
    let oversized_single = vec![PtyStyleRun {
        text: "x".repeat(4001),
        fg: Default::default(),
        bg: Default::default(),
        attrs: Default::default(),
    }];
    let aggregate = vec![
        PtyStyleRun {
            text: "x".repeat(2001),
            ..oversized_single[0].clone()
        };
        2
    ];
    for (runs, expected) in [
        (oversized_single, "a string of at most 4000 UTF-8 bytes"),
        (aggregate, "terminal provider collection byte limit"),
    ] {
        let patch = PtyScreenPatch {
            rows: vec![PtyRowPatch { row: 0, runs }],
            ..Default::default()
        };
        check_round_trip(patch.clone());
        let frame = ProviderFrame::Response {
            generation: Generation(1),
            id: RequestId(2),
            result: Ok(ProviderReply::Snapshot(PtyAttachResponse {
                seq: 1,
                rows: 1000,
                cols: 1000,
                scrollback_len: 0,
                patch,
            })),
        };
        let error = serde_json::from_slice::<ProviderFrame>(&serde_json::to_vec(&frame).unwrap())
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}
