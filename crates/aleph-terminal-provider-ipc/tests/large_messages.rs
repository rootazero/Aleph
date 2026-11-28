use std::io::{self, Cursor};

use aleph_protocol::framing::{split_frame, DEFAULT_MAX_PAYLOAD_BYTES};
use aleph_protocol::pty::{
    PtyAttachResponse, PtyAttrs, PtyColor, PtyRowPatch, PtyScreenPatch, PtyStyleRun,
};
use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderFrame, ProviderReply, ProviderRequest, RequestId,
};
use aleph_terminal_provider_ipc::{read_frame, write_frame, MAX_MESSAGE_BYTES};
use serde::{de::DeserializeOwned, Serialize};

fn physical(body: &[u8]) -> Vec<u8> {
    [(body.len() as u32).to_be_bytes().as_slice(), body].concat()
}

async fn assert_chunked_round_trip<T>(frame: T) -> usize
where
    T: Serialize + DeserializeOwned + PartialEq,
{
    let mut wire = Vec::new();
    write_frame(&mut wire, &frame).await.unwrap();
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
async fn preserves_largest_legacy_input_and_max_dimension_snapshot() {
    // The legacy /ws upgrade inherits a 64 MiB assembled message limit. Its
    // input string has no PTY-specific cap. The public request below fills it.
    const LEGACY_MESSAGE_LIMIT: usize = 64 * 1024 * 1024;
    let session_id = "b2699d92-7dbf-4d99-99be-776f7d82a29e";
    let public = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "pty.input",
        "params": { "session_id": session_id, "data": "" }
    });
    let data = "a".repeat(LEGACY_MESSAGE_LIMIT - serde_json::to_vec(&public).unwrap().len());
    assert!(
        assert_chunked_round_trip(HostFrame::Request {
            generation: Generation(u64::MAX),
            id: RequestId(u64::MAX),
            request: ProviderRequest::Input {
                session_id: session_id.into(),
                data,
                base64: false
            },
        })
        .await
            >= LEGACY_MESSAGE_LIMIT
    );

    // The VT model stores one character per cell and folds neighboring
    // equal styles. Alternate 3-digit true-color styles and use a 4-byte,
    // single-width printable glyph to reach one max-size run per cell.
    const DIMENSION: u16 = 1000;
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
    let total = assert_chunked_round_trip(ProviderFrame::Response {
        generation: Generation(u64::MAX),
        id: RequestId(u64::MAX),
        result: Ok(ProviderReply::Snapshot(PtyAttachResponse {
            seq: u64::MAX,
            rows: DIMENSION,
            cols: DIMENSION,
            scrollback_len: u32::MAX,
            patch: PtyScreenPatch {
                rows,
                cursor: Some((999, 999)),
                alt_screen: Some(false),
                title: Some(format!("{}abc", "𐐀".repeat(255))),
                cursor_visible: Some(false),
                bracketed_paste: Some(false),
                cwd: Some(format!("/{}", "𐐀".repeat(255))),
                bell: true,
            },
        })),
    })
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
