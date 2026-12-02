mod outbound;

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use aleph_protocol::a2a_provider::{
    A2A_PROVIDER_PROTOCOL, Generation, HostFrame, MAX_FRAME_BYTES, OutboundEvent, ProviderFrame,
    RequestId, encode_frame,
};
use aleph_protocol::framing::{HEADER_BYTES, decode_header};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

const MAX_ACTIVE: usize = 32;
const FRAME_QUEUE: usize = 64;
const DRAIN_GRACE: Duration = Duration::from_secs(3);

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    match serve(tokio::io::stdin(), tokio::io::stdout()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("A2A provider pipe: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn serve(
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let HostFrame::Hello {
        protocol,
        generation,
        nonce,
    } = read_frame(&mut input).await?
    else {
        return Err(io::Error::other("A2A provider expected hello"));
    };
    if protocol != A2A_PROVIDER_PROTOCOL || generation.0 == 0 {
        return Err(io::Error::other("A2A provider protocol mismatch"));
    }
    write_frame(
        &mut output,
        ProviderFrame::Hello {
            protocol,
            generation,
            nonce,
            release_revision: include_str!("../../../VERSION").trim().to_owned(),
        },
    )
    .await?;

    let (frames, mut responses) = mpsc::channel(FRAME_QUEUE);
    let mut jobs = JoinSet::new();
    let active = Arc::new(Mutex::new(HashMap::<RequestId, CancellationToken>::new()));
    let mut last_request = 0;
    let mut reading = Box::pin(read_frame(&mut input));
    let mut writing = Box::pin(async {
        while let Some(frame) = responses.recv().await {
            write_frame(&mut output, frame).await?;
        }
        Ok::<_, io::Error>(())
    });

    let reason = loop {
        tokio::select! {
            frame = &mut reading => {
                drop(reading);
                match frame {
                    Ok(HostFrame::Request { generation: actual, request_id, request })
                        if actual == generation && request_id.0 > last_request =>
                    {
                        last_request = request_id.0;
                        let cancel = CancellationToken::new();
                        {
                            let mut entries = active.lock().expect("active requests lock poisoned");
                            if entries.len() == MAX_ACTIVE {
                                break Err(io::Error::other("A2A provider capacity exceeded"));
                            }
                            entries.insert(request_id, cancel.clone());
                        }
                        let active = active.clone();
                        let emitter = Emitter { generation, request_id, frames: frames.clone() };
                        jobs.spawn(async move {
                            let result = outbound::execute(*request, &emitter, &cancel).await;
                            // Core can refill this slot as soon as it observes the response.
                            active.lock().expect("active requests lock poisoned").remove(&request_id);
                            let _ = emitter.send(OutboundEvent::Response { result }).await;
                        });
                    }
                    Ok(HostFrame::Cancel { generation: actual, request_id })
                        if actual == generation && request_id.0 <= last_request =>
                    {
                        if let Some(cancel) = active.lock().expect("active requests lock poisoned").get(&request_id) {
                            cancel.cancel();
                        }
                    }
                    Ok(HostFrame::Shutdown { generation: actual }) if actual == generation => break Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => break Ok(()),
                    Err(error) => break Err(error),
                    _ => break Err(io::Error::other("invalid A2A provider command")),
                }
                reading = Box::pin(read_frame(&mut input));
            }
            result = &mut writing => return result,
            Some(result) = jobs.join_next(), if !jobs.is_empty() => {
                result.map_err(io::Error::other)?;
            }
        }
    };
    for cancel in active
        .lock()
        .expect("active requests lock poisoned")
        .values()
    {
        cancel.cancel();
    }
    drop(frames);
    let _ = tokio::time::timeout(DRAIN_GRACE, &mut writing).await;
    jobs.shutdown().await;
    reason
}

struct Emitter {
    generation: Generation,
    request_id: RequestId,
    frames: mpsc::Sender<ProviderFrame>,
}

impl Emitter {
    async fn send(&self, event: OutboundEvent) -> io::Result<()> {
        self.frames
            .send(ProviderFrame::Event {
                generation: self.generation,
                request_id: self.request_id,
                event,
            })
            .await
            .map_err(|_| io::Error::other("A2A provider response channel closed"))
    }
}

async fn read_frame(input: &mut (impl AsyncRead + Unpin)) -> io::Result<HostFrame> {
    let mut header = [0; HEADER_BYTES];
    input.read_exact(&mut header).await?;
    let length = decode_header(header, MAX_FRAME_BYTES)
        .map_err(|_| io::Error::other("invalid A2A provider frame length"))?;
    let mut payload = vec![0; length as usize];
    input.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload)
        .map_err(|_| io::Error::other("invalid A2A provider frame body"))
}

async fn write_frame(
    output: &mut (impl AsyncWrite + Unpin),
    frame: ProviderFrame,
) -> io::Result<()> {
    let bytes = encode_frame(&frame)
        .map_err(|_| io::Error::other("invalid or oversized A2A response frame"))?;
    output.write_all(&bytes).await?;
    output.flush().await
}
