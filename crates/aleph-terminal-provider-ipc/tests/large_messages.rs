use std::cell::Cell;
use std::io::{self, Cursor};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use aleph_protocol::capability::PtySpawnParams;
use aleph_protocol::framing::{split_frame, DEFAULT_MAX_PAYLOAD_BYTES};
use aleph_protocol::pty::{
    PtyAttachResponse, PtyAttrs, PtyColor, PtyRowPatch, PtyScreenFrame, PtyScreenPatch, PtyStyleRun,
};
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderFrame, ProviderReply, ProviderRequest, RequestId, TerminalSpawn,
};
use aleph_terminal_provider_ipc::{
    provider_connection, read_frame, write_frame, MAX_MESSAGE_BYTES,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::de::DeserializeOwned;
use tokio::{io::AsyncWrite, time::timeout};

fn physical(body: &[u8]) -> Vec<u8> {
    [(body.len() as u32).to_be_bytes().as_slice(), body].concat()
}

async fn assert_chunked_round_trip<T: DeserializeOwned + PartialEq>(
    wire: Vec<u8>,
    frame: T,
) -> usize {
    let mut remaining = wire.as_slice();
    let (prelude, chunks) = split_frame(remaining, DEFAULT_MAX_PAYLOAD_BYTES)
        .unwrap()
        .unwrap();
    let total = serde_json::from_str::<serde_json::Value>(prelude).unwrap()["chunked"]
        .as_u64()
        .unwrap() as usize;
    assert!(total > DEFAULT_MAX_PAYLOAD_BYTES as usize);
    assert!(total <= MAX_MESSAGE_BYTES);
    remaining = chunks;
    let mut count = 1;
    while !remaining.is_empty() {
        let (chunk, rest) = split_frame(remaining, DEFAULT_MAX_PAYLOAD_BYTES)
            .unwrap()
            .unwrap();
        assert!(chunk.starts_with('"') && chunk.ends_with('"'));
        remaining = rest;
        count += 1;
    }
    assert!(count > 2);
    println!(
        "logical={total} bytes, wire={} bytes, physical frames={count}",
        wire.len()
    );
    let mut reader = Cursor::new(wire);
    assert!(read_frame::<T>(&mut reader).await.unwrap().unwrap() == frame);
    assert!(read_frame::<T>(&mut reader).await.unwrap().is_none());
    total
}

#[tokio::test]
async fn transports_a_64_mib_logical_stress_message() {
    // Generic codec stress. Capability input strings are capped at 65,536 bytes.
    let payload = vec!["a".repeat(16 * 1024); 4096];
    let mut wire = Vec::new();
    write_frame(&mut wire, &payload).await.unwrap();
    assert!(assert_chunked_round_trip(wire, payload).await >= 64 * 1024 * 1024);
}

const DIMENSION: u16 = 1000;

fn dense_patch() -> PtyScreenPatch {
    // The VT model stores one character per cell and folds neighboring
    // equal styles. Alternate 3-digit true-color styles and use a 4-byte,
    // single-width printable glyph to reach one max-size run per cell.
    let attrs =
        PtyAttrs(PtyAttrs::BOLD | PtyAttrs::ITALIC | PtyAttrs::UNDERLINE | PtyAttrs::REVERSE);
    let runs: Vec<_> = (0..DIMENSION)
        .map(|col| PtyStyleRun {
            text: "𐐀".into(),
            fg: PtyColor::Rgb(255, 255, 255),
            bg: PtyColor::Rgb(255, 255, 254 + (col % 2) as u8),
            attrs,
        })
        .collect();
    let rows = (0..DIMENSION)
        .map(|row| PtyRowPatch {
            row,
            runs: runs.clone(),
        })
        .collect();
    PtyScreenPatch {
        rows,
        cursor: Some((999, 999)),
        alt_screen: Some(false),
        title: Some(format!("{}abc", "𐐀".repeat(255))),
        cursor_visible: Some(false),
        bracketed_paste: Some(false),
        cwd: Some(format!("/{}", "𐐀".repeat(255))),
        bell: true,
    }
}

#[tokio::test]
async fn largest_snapshot_reserves_before_capture_and_round_trips_through_writer() {
    let (requests, mut worker, sender, mut writer) = provider_connection();
    for id in [u64::MAX - 1, u64::MAX] {
        requests
            .try_reserve()
            .unwrap()
            .enqueue(HostFrame::Request {
                generation: Generation(u64::MAX),
                id: RequestId(id),
                request: ProviderRequest::Snapshot {
                    session_id: "session".into(),
                },
            })
            .unwrap();
    }
    let first = worker
        .recv()
        .await
        .unwrap()
        .into_provider_request()
        .unwrap()
        .1;
    let second = worker
        .recv()
        .await
        .unwrap()
        .into_provider_request()
        .unwrap()
        .1;
    let capture = sender.reserve_response(first).await.unwrap();
    let next = sender.reserve_response(second);
    tokio::pin!(next);
    assert!(timeout(Duration::ZERO, &mut next).await.is_err());
    let snapshot = PtyAttachResponse {
        seq: u64::MAX,
        rows: DIMENSION,
        cols: DIMENSION,
        scrollback_len: u32::MAX,
        patch: dense_patch(),
    };
    let patch = &snapshot.patch;
    let retained = patch.rows.capacity() * size_of::<PtyRowPatch>()
        + patch
            .rows
            .iter()
            .map(|row| {
                row.runs.capacity() * size_of::<PtyStyleRun>()
                    + row
                        .runs
                        .iter()
                        .map(|run| run.text.capacity())
                        .sum::<usize>()
            })
            .sum::<usize>()
        + patch.title.as_ref().unwrap().capacity()
        + patch.cwd.as_ref().unwrap().capacity();
    println!("dense patch retained Vec/String capacity={retained} bytes");
    capture
        .send_response(Ok(ProviderReply::Snapshot(snapshot.clone())))
        .unwrap();
    assert!(timeout(Duration::ZERO, &mut next).await.is_err());
    let mut gate = Gate {
        record: true,
        ..Gate::default()
    };
    let flush = Arc::clone(&gate.flush);
    {
        let writing = writer.write_next(&mut gate);
        tokio::pin!(writing);
        assert!(timeout(Duration::ZERO, &mut writing).await.is_err());
        assert!(timeout(Duration::ZERO, &mut next).await.is_err());
        flush.store(true, Ordering::Relaxed);
        assert!(writing.await.unwrap());
    }
    drop(next.await.unwrap());
    let total = assert_chunked_round_trip(
        gate.wire,
        ProviderFrame::Response {
            generation: Generation(u64::MAX),
            id: RequestId(u64::MAX - 1),
            result: Ok(ProviderReply::Snapshot(snapshot)),
        },
    )
    .await;
    // Bound six-byte JSON escapes for every cell. Budget OSC title and cwd
    // again at their full bounds (1024 raw VTE bytes and 256 retained chars),
    // plus the additional outer fields of a screen event.
    let max_escaped = total + 2 * usize::from(DIMENSION).pow(2) + 6 * (1024 + 256) + 256;
    assert!(max_escaped <= MAX_MESSAGE_BYTES, "JSON bound {max_escaped}");
    println!("conservative screen/attach logical bound={max_escaped} bytes");
}

#[tokio::test]
async fn rejects_bad_chunk_aggregates_and_truncated_or_malformed_chunks() {
    for total in [0, 42, MAX_MESSAGE_BYTES + 1] {
        let wire = physical(format!("{{\"chunked\":{total}}}").as_bytes());
        let mut reader = Cursor::new(wire);
        assert_eq!(
            read_frame::<HostFrame>(&mut reader)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(reader.position(), reader.get_ref().len() as u64);
    }
    let prelude = physical(format!("{{\"chunked\":{}}}", DEFAULT_MAX_PAYLOAD_BYTES + 1).as_bytes());
    assert_eq!(
        read_frame::<HostFrame>(&mut Cursor::new(&prelude))
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::UnexpectedEof
    );

    let mut wrong_len = prelude.clone();
    wrong_len.extend(physical(b"\"bad length\""));
    let mut reader = Cursor::new(wrong_len);
    assert_eq!(
        read_frame::<HostFrame>(&mut reader)
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(reader.position() as usize, prelude.len() + 4);

    let mut bad_base64 = prelude;
    let chunk_physical_len = DEFAULT_MAX_PAYLOAD_BYTES - 2;
    bad_base64.extend(chunk_physical_len.to_be_bytes());
    bad_base64.push(b'"');
    bad_base64.resize(bad_base64.len() + chunk_physical_len as usize - 2, b'!');
    bad_base64.push(b'"');
    assert_eq!(
        read_frame::<HostFrame>(&mut Cursor::new(bad_base64))
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
}

#[tokio::test]
async fn refuses_oversize_logical_message_before_writing_any_header() {
    let mut wire = Vec::new();
    let data = "x".repeat(MAX_MESSAGE_BYTES);
    assert_eq!(
        write_frame(&mut wire, &data).await.unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(wire.is_empty());
}

#[derive(Default)]
struct Gate {
    flush: Arc<AtomicBool>,
    wire: Vec<u8>,
    record: bool,
}

impl AsyncWrite for Gate {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.record {
            self.wire.extend_from_slice(bytes);
        }
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.flush.load(Ordering::Relaxed) {
            Poll::Ready(Ok(()))
        } else {
            Poll::Pending
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}

#[tokio::test]
async fn screen_budget_counts_selected_frames_and_keeps_control_admitted() {
    let (_, _, sender, mut writer) = provider_connection();
    let generation = Generation(1);
    let large = sender.session(generation, "large".into()).unwrap();
    let next = sender.session(generation, "next".into()).unwrap();
    let last = sender.session(generation, "last".into()).unwrap();
    let screen = |session_id: &str| PtyScreenFrame {
        session_id: session_id.into(),
        seq: 1,
        rows: DIMENSION,
        cols: DIMENSION,
        patch: PtyScreenPatch::default(),
    };
    large
        .publish_screen(|| {
            Some(PtyScreenFrame {
                patch: dense_patch(),
                ..screen("large")
            })
        })
        .await
        .unwrap();
    let mut gate = Gate::default();
    let flush = Arc::clone(&gate.flush);
    {
        let writing = writer.write_next(&mut gate);
        tokio::pin!(writing);
        assert!(timeout(Duration::ZERO, &mut writing).await.is_err());
        let built_next = Cell::new(false);
        let publishing = next.publish_screen(|| {
            built_next.set(true);
            Some(screen("next"))
        });
        tokio::pin!(publishing);
        assert!(timeout(Duration::ZERO, &mut publishing).await.is_err());
        assert!(built_next.get());
        let built_last = Cell::new(false);
        let waiting = last.publish_screen(|| {
            built_last.set(true);
            Some(screen("last"))
        });
        tokio::pin!(waiting);
        assert!(timeout(Duration::ZERO, &mut waiting).await.is_err());
        assert!(!built_last.get());
        sender.send_stopped(generation).await.unwrap();
        flush.store(true, Ordering::Relaxed);
        assert!(writing.await.unwrap());
        publishing.await.unwrap();
        waiting.await.unwrap();
        assert!(built_last.get());
    }
    let mut wire = Vec::new();
    assert!(writer.write_next(&mut wire).await.unwrap());
    assert_eq!(
        read_frame(&mut Cursor::new(wire)).await.unwrap(),
        Some(ProviderFrame::Stopped { generation })
    );
}

#[tokio::test]
async fn rejects_oversized_type_mismatch_token_before_decoding_dense_collection() {
    // The row and run collections are valid at the actual private limits.
    let row = format!(
        r#"{{"row":0,"runs":[{}{{"text":""}}]}}"#,
        r#"{"text":""},"#.repeat(999)
    );
    let mut logical = format!(r#"{{"response":{{"generation":1,"id":2,"result":{{"Ok":{{"snapshot":{{"seq":1,"rows":1000,"cols":1000,"scrollback_len":0,"patch":{{"rows":[{}{row}],"cursor_visible":""#, format!("{row},").repeat(999)).into_bytes();
    let string_start = logical.len();
    let mut chunked = |chars: usize| {
        logical.truncate(string_start);
        logical.extend_from_slice("\u{80}".repeat(chars).as_bytes());
        logical.extend_from_slice(b"\"}}}}}}");
        let mut wire = physical(format!("{{\"chunked\":{}}}", logical.len()).as_bytes());
        let raw_chunk = ((DEFAULT_MAX_PAYLOAD_BYTES as usize - 2) / 4) * 3;
        for bytes in logical.chunks(raw_chunk) {
            let encoded = STANDARD.encode(bytes);
            wire.extend_from_slice(&physical(format!("\"{encoded}\"").as_bytes()));
        }
        Cursor::new(wire)
    };
    let bounded = read_frame::<ProviderFrame>(&mut chunked(9_000))
        .await
        .unwrap_err();
    assert_eq!(bounded.kind(), io::ErrorKind::InvalidData);
    let diagnostic = bounded.to_string();
    let column = diagnostic
        .strip_prefix("terminal provider JSON Data error at line 1 column ")
        .and_then(|column| column.parse::<usize>().ok());
    assert!(
        column.is_some_and(|column| column >= string_start),
        "{bounded}; token starts at {string_start}",
    );
    assert!(diagnostic.len() < 128);

    // This distinct error can only originate from the lexical pass, which
    // runs before the typed decoder or Serde's diagnostic formatter is called.
    let oversized = read_frame::<ProviderFrame>(&mut chunked(12_000_000))
        .await
        .unwrap_err();
    assert_eq!(oversized.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        oversized.to_string(),
        "terminal provider JSON string token exceeds encoded limit"
    );
}

#[tokio::test]
async fn long_private_journal_retains_its_full_text_limit() {
    use aleph_protocol::terminal_provider::MAX_TERMINAL_PROVIDER_STRING_BYTES;
    let frame = ProviderFrame::Response {
        generation: Generation(3),
        id: RequestId(4),
        result: Ok(ProviderReply::Close {
            screen: "\0".repeat(MAX_TERMINAL_PROVIDER_STRING_BYTES),
        }),
    };
    let mut wire = Vec::new();
    write_frame(&mut wire, &frame).await.unwrap();
    assert_chunked_round_trip(wire, frame).await;
}

#[tokio::test]
async fn spawn_preserves_escaped_and_unicode_requests_near_the_old_logical_limit() {
    const FIELD: usize = 2 * 1024 * 1024;
    let escaped = "\u{1}".repeat(FIELD);
    let unicode = "𐐀".repeat(FIELD / 4 - 1) + "éλ";
    let cases = [
        (
            "reviewer workload",
            PtySpawnParams {
                command: Some(escaped.clone()),
                cwd: Some(escaped.clone()),
                args: vec![escaped.clone(); 4],
                env: [("A".into(), "\u{1}".repeat(1_397_000))].into(),
                ..Default::default()
            },
            true,
        ),
        (
            "mixed near-ceiling workload",
            PtySpawnParams {
                command: Some(unicode.clone()),
                cwd: Some(escaped.clone()),
                args: vec![escaped.clone(); 4],
                env: [
                    ("A".into(), escaped),
                    ("B".into(), "\u{1}".repeat(FIELD / 2 - 64)),
                ]
                .into(),
                ..Default::default()
            },
            false,
        ),
        (
            "maximum low-escape text workload",
            PtySpawnParams {
                command: Some(unicode.clone()),
                cwd: Some(unicode.clone()),
                args: vec![unicode.clone(); 4],
                env: ["A", "B", "C", "D"]
                    .into_iter()
                    .map(|key| (key.into(), "𐐀".repeat(FIELD / 4 - 1) + "abc"))
                    .collect(),
                ..Default::default()
            },
            false,
        ),
    ];
    for (index, (label, params, command_is_base64)) in cases.into_iter().enumerate() {
        let public = serde_json::to_vec(&params).unwrap();
        // Round 1 embedded the public Spawn params JSON directly in the
        // private envelope. This prefix and suffix reproduce its exact size.
        let prefix = br#"{"request":{"generation":1,"id":2,"request":{"spawn":{"session_id":"active","params":"#;
        let suffix = br#","scrollback_lines":0}}}}"#;
        let old_bytes = prefix.len() + public.len() + suffix.len();
        let params: PtySpawnParams = serde_json::from_slice(&public).unwrap();
        drop(public);
        let fields = params
            .command
            .iter()
            .chain(&params.cwd)
            .chain(&params.args)
            .map(String::as_str)
            .chain(
                params
                    .env
                    .iter()
                    .flat_map(|(key, val)| [key.as_str(), val.as_str()]),
            );
        let round2_bytes = old_bytes
            + 2 * params.env.len()
            + fields
                .map(|mut value| {
                    let mut chunks = 0;
                    while !value.is_empty() {
                        value = &value[value.floor_char_boundary(4096)..];
                        chunks += 1;
                    }
                    (3usize * chunks).saturating_sub(1)
                })
                .sum::<usize>();
        assert!(old_bytes <= MAX_MESSAGE_BYTES, "{label}: {old_bytes}");
        if index < 2 {
            assert!(old_bytes > MAX_MESSAGE_BYTES - 7_000);
            assert!(round2_bytes > MAX_MESSAGE_BYTES, "{label}: {round2_bytes}");
        }

        let frame = HostFrame::Request {
            generation: Generation(1),
            id: RequestId(2),
            request: ProviderRequest::Spawn(TerminalSpawn {
                session_id: "active".into(),
                params,
                scrollback_lines: 0,
            }),
        };
        let logical = serde_json::to_vec(&frame).unwrap();
        let marker = if command_is_base64 {
            br#""command":{"base64":["#.as_slice()
        } else {
            br#""command":["#.as_slice()
        };
        assert!(logical.windows(marker.len()).any(|part| part == marker));
        if index == 2 {
            assert_eq!(logical.len(), round2_bytes);
            assert!(!logical
                .windows(b"base64".len())
                .any(|part| part == b"base64"));
        }
        println!(
            "{label}: old={old_bytes}, round2={round2_bytes}, adaptive={} bytes",
            logical.len()
        );
        let expected = logical.len();
        drop(logical);
        let mut wire = Vec::new();
        write_frame(&mut wire, &frame).await.unwrap();
        assert_eq!(assert_chunked_round_trip(wire, frame).await, expected);
    }
}
