use std::cell::Cell;
use std::io::{self, Cursor};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use aleph_protocol::framing::{split_frame, DEFAULT_MAX_PAYLOAD_BYTES};
use aleph_protocol::pty::{
    PtyAttachResponse, PtyAttrs, PtyColor, PtyRowPatch, PtyScreenFrame, PtyScreenPatch, PtyStyleRun,
};
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderFrame, ProviderReply, ProviderRequest, RequestId,
};
use aleph_terminal_provider_ipc::{
    provider_output, read_frame, request_channel, write_frame, MAX_MESSAGE_BYTES,
};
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
    let payload: [String; 4] = std::array::from_fn(|_| "a".repeat(16 * 1024 * 1024));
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
    let (sender, mut writer) = provider_output();
    let (requests, mut worker) = request_channel();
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
    let (sender, mut writer) = provider_output();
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
