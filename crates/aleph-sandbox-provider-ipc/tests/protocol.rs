use aleph_sandbox_provider_ipc::{
    read_frame, write_frame, ExecutionId, Sequence, StreamChunk, MAX_PAYLOAD_BYTES,
    MAX_STREAM_BYTES,
};
use tokio::io::AsyncWriteExt;

#[test]
fn git_object_type_uses_a_typed_mode_without_ipc_input() {
    use aleph_sandbox_provider_ipc::{ExecutionMode, SandboxEvent, SandboxRequest};

    assert_eq!(
        serde_json::to_value(ExecutionMode::GitObjectType).unwrap(),
        "git_object_type"
    );
    #[cfg(windows)]
    assert!(!aleph_sandbox_provider_ipc::execution_modes().contains(&ExecutionMode::GitObjectType));
    assert!(serde_json::from_value::<SandboxRequest>(serde_json::json!({
        "request": "dialogue_input",
        "id": {"generation": 2, "sequence": 1},
        "sequence": 1,
        "frame": {"kind": "eof"}
    }))
    .is_err());
    assert!(serde_json::from_value::<SandboxEvent>(serde_json::json!({
        "event": "dialogue_input_written",
        "id": {"generation": 2, "sequence": 1},
        "sequence": 1
    }))
    .is_err());
}

#[tokio::test]
async fn rejects_oversize_and_wrong_generation() {
    let payload = "x".repeat(MAX_PAYLOAD_BYTES as usize - 2);
    let (mut writer, mut reader) = tokio::io::duplex(1024);
    let (sent, received) = tokio::join!(
        write_frame(&mut writer, &payload),
        read_frame::<_, String>(&mut reader)
    );
    sent.unwrap();
    assert_eq!(received.unwrap(), Some(payload));

    writer
        .write_all(&(MAX_PAYLOAD_BYTES + 1).to_be_bytes())
        .await
        .unwrap();
    assert_eq!(
        read_frame::<_, String>(&mut reader)
            .await
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidData
    );

    let mut sequence = Sequence::new(2);
    let stale = ExecutionId {
        generation: 1,
        sequence: 1,
    };
    let current = ExecutionId {
        generation: 2,
        sequence: 1,
    };
    assert!(!sequence.admit(stale));
    assert!(sequence.admit(current));
    assert!(!sequence.admit(current));
    assert!(!sequence.owns(stale));
    assert!(sequence.owns(current));
}

#[tokio::test]
async fn partial_frame_is_connection_failure() {
    for prefix in [&b""[..], b"\0\0", b"\0\0\0\x04nu"] {
        let (mut writer, mut reader) = tokio::io::duplex(16);
        writer.write_all(prefix).await.unwrap();
        drop(writer);
        let result = read_frame::<_, serde_json::Value>(&mut reader).await;
        if prefix.is_empty() {
            assert_eq!(result.unwrap(), None);
        } else {
            assert_eq!(
                result.unwrap_err().kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        }
    }
}

#[test]
fn stream_chunks_use_standard_base64_and_are_bounded() {
    let bytes = vec![255; MAX_STREAM_BYTES];
    let chunk = StreamChunk::new(bytes.clone()).unwrap();
    let encoded = serde_json::to_string(&chunk).unwrap();
    assert!(encoded.starts_with("\"////"));
    assert_eq!(
        serde_json::from_str::<StreamChunk>(&encoded)
            .unwrap()
            .into_bytes(),
        bytes
    );
    assert!(StreamChunk::new(vec![0; MAX_STREAM_BYTES + 1]).is_err());
}

#[tokio::test]
async fn lossless_streams_under_backpressure() {
    use aleph_sandbox_provider_ipc::{queue::outbound, OutputStream, SandboxEvent, QUEUE_FRAMES};
    use std::time::Duration;

    let id = ExecutionId {
        generation: 5,
        sequence: 1,
    };
    let (out, frames) = outbound();
    let streams = [OutputStream::Stdout, OutputStream::Stderr];
    let bytes = [vec![0xfe; MAX_STREAM_BYTES], vec![0x81; MAX_STREAM_BYTES]];
    for (n, stream) in streams
        .into_iter()
        .cycle()
        .take(QUEUE_FRAMES - 2)
        .enumerate()
    {
        out.data
            .try_send(SandboxEvent::Output {
                id,
                stream,
                chunk: StreamChunk::new(bytes[n % 2].clone()).unwrap(),
            })
            .unwrap();
    }
    for stream in streams {
        out.data
            .try_send(SandboxEvent::OutputEof { id, stream })
            .unwrap();
    }
    assert_eq!(out.data.capacity(), 0);
    out.control
        .try_send(SandboxEvent::InputRetired { id })
        .unwrap();
    drop(out);

    let (writer, mut reader) = tokio::io::duplex(1024);
    let sender = tokio::spawn(frames.write_to(writer));
    tokio::time::timeout(Duration::from_secs(5), async {
        assert!(matches!(read_frame(&mut reader).await.unwrap(), Some(SandboxEvent::InputRetired { id: reported }) if reported == id));
        let mut chunks = [0, 0];
        let mut eofs = [false, false];
        while let Some(frame) = read_frame(&mut reader).await.unwrap() {
            match frame {
                SandboxEvent::Output { id: reported, stream, chunk } => {
                    assert_eq!(reported, id);
                    let i = usize::from(stream == OutputStream::Stderr);
                    assert!(!eofs[i]);
                    assert_eq!(chunk.into_bytes(), bytes[i]);
                    chunks[i] += 1;
                }
                SandboxEvent::OutputEof { id: reported, stream } => {
                    assert_eq!(reported, id);
                    let i = usize::from(stream == OutputStream::Stderr);
                    assert!(!eofs[i]);
                    eofs[i] = true;
                }
                event => panic!("unexpected event: {event:?}"),
            }
        }
        assert_eq!(chunks, [(QUEUE_FRAMES - 2) / 2; 2]);
        assert_eq!(eofs, [true; 2]);
        sender.await.unwrap().unwrap();
    }).await.unwrap();
}

#[tokio::test]
async fn cancel_frame_is_read_before_saturated_stdin_queue() {
    use aleph_sandbox_provider_ipc::{queue::outbound, SandboxRequest, QUEUE_FRAMES};
    let id = ExecutionId {
        generation: 5,
        sequence: 1,
    };
    let (out, frames) = outbound();
    for _ in 0..QUEUE_FRAMES {
        out.data
            .try_send(SandboxRequest::Stdin {
                id,
                chunk: StreamChunk::new(vec![1; MAX_STREAM_BYTES]).unwrap(),
            })
            .unwrap();
    }
    assert_eq!(out.data.capacity(), 0);
    out.control.try_send(SandboxRequest::Cancel { id }).unwrap();
    let (writer, mut reader) = tokio::io::duplex(1024);
    let writer = tokio::spawn(frames.write_to(writer));
    let first = tokio::time::timeout(std::time::Duration::from_secs(2), read_frame(&mut reader))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(first, Some(SandboxRequest::Cancel { id: reported }) if reported == id));
    writer.abort();
}
