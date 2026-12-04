use std::io;
use std::sync::Arc;
use std::time::Duration;

use aleph_browser_provider_ipc::{
    read_frame, write_frame, BulkHello, BulkMessage, ControlMessage, FailureKind, Hello, Ready,
    Reply, ReplyEnvelope, Request, RequestEnvelope, BULK_FRAME_LIMIT, CONTROL_FRAME_LIMIT,
    MAX_IN_FLIGHT, PROTOCOL_VERSION,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::artifacts::Artifacts;
use crate::dispatch::{Dispatch, DispatchError};
use crate::viewers::{ControlOutput, Viewers};

const RELEASE_REVISION: Option<&str> = option_env!("ALEPH_BROWSER_PROVIDER_REVISION");

fn accepts_revision(revision: &str) -> bool {
    if let Some(expected) = RELEASE_REVISION {
        return revision == expected;
    }
    revision == env!("CARGO_PKG_VERSION")
        || revision.strip_prefix("dev-").is_some_and(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
        })
}
const CLEANUP_BUDGET: Duration = Duration::from_secs(2);

/// Serve one supervisor connection over inherited control handles and a separately
/// authenticated loopback bulk lane.
pub async fn serve(
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let (hello, bulk) = tokio::time::timeout(Duration::from_secs(10), async {
        let hello = read_frame::<Hello>(&mut input, CONTROL_FRAME_LIMIT)
            .await?
            .ok_or_else(|| invalid("missing browser provider hello"))?;
        if !accepts_revision(&hello.revision) {
            return Err(invalid("browser provider revision mismatch"));
        }
        hello.validate(&hello.revision).map_err(invalid)?;
        hello.settings.validate().map_err(invalid)?;
        let mut bulk = TcpStream::connect(hello.bulk.addr).await?;
        write_frame(
            &mut bulk,
            &BulkHello {
                generation: hello.generation,
                challenge: hello.bulk.challenge,
            },
            CONTROL_FRAME_LIMIT,
        )
        .await?;
        Ok::<_, io::Error>((hello, bulk))
    })
    .await
    .map_err(|_| {
        io::Error::new(
            io::ErrorKind::TimedOut,
            "browser provider handshake timed out",
        )
    })??;

    let generation = hello.generation;
    let (control_tx, mut control_rx) = mpsc::channel(MAX_IN_FLIGHT * 4);
    let (bulk_tx, mut bulk_rx) = mpsc::channel(4);
    let (input_tx, input_rx) = mpsc::channel(MAX_IN_FLIGHT);
    let (failed_tx, mut failed_rx) = watch::channel(false);
    let (written_tx, written_rx) = watch::channel(None);
    let control = Arc::new(ControlOutput::new(generation, control_tx, failed_tx));
    let viewers = Arc::new(Viewers::new(generation, control.clone(), bulk_tx.clone()));
    let artifacts = Arc::new(Artifacts::new(generation, bulk_tx)?);
    let dispatch = Arc::new(Dispatch::new(
        hello.settings,
        hello.config_revision,
        artifacts,
        viewers.clone(),
    ));
    write_frame(
        &mut output,
        &Ready {
            protocol: PROTOCOL_VERSION,
            generation,
            revision: hello.revision,
            config_revision: hello.config_revision,
        },
        CONTROL_FRAME_LIMIT,
    )
    .await?;

    let (mut bulk_input, mut bulk_output) = bulk.into_split();
    let mut jobs = JoinSet::new();
    // Readers own the frame parser for their entire lifetime. A partial frame
    // can only be interrupted when its lane is being discarded.
    let result = tokio::select! {
        result = async {
            while let Some(request) = read_frame(&mut input, CONTROL_FRAME_LIMIT).await? {
                input_tx.send(request).await.map_err(closed)?;
            }
            Err(io::Error::new(io::ErrorKind::UnexpectedEof, "browser control lane closed"))
        } => result,
        result = async {
            while let Some(message) = control_rx.recv().await {
                write_frame(&mut output, &message, CONTROL_FRAME_LIMIT).await?;
                if let ControlMessage::Reply { reply } = message {
                    written_tx.send_replace(Some(reply.id));
                }
            }
            Err(closed("browser control output closed"))
        } => result,
        result = async {
            while let Some(message) = read_frame(&mut bulk_input, BULK_FRAME_LIMIT).await? {
                match message {
                    BulkMessage::Artifact { generation: current, chunk } if current == generation => {
                        dispatch.artifacts.chunk(chunk).await?;
                    }
                    _ => return Err(invalid("invalid browser bulk message")),
                }
            }
            Err(io::Error::new(io::ErrorKind::UnexpectedEof, "browser bulk lane closed"))
        } => result,
        result = async {
            while let Some(message) = bulk_rx.recv().await {
                if matches!(&message, BulkMessage::Frame { frame } if !viewers.frame_current(frame)) {
                    continue;
                }
                write_frame(&mut bulk_output, &message, BULK_FRAME_LIMIT).await?;
            }
            Err(closed("browser bulk output closed"))
        } => result,
        _ = failed_rx.changed() => Err(closed("reliable browser control output overflowed")),
        result = dispatch_requests(generation, input_rx, written_rx, &dispatch, &control, &mut jobs) => result,
    };
    jobs.shutdown().await;
    if result.is_err() {
        let _ = tokio::time::timeout(CLEANUP_BUDGET, viewers.close()).await;
        dispatch.manager.shutdown_browsers(CLEANUP_BUDGET).await;
    }
    result
}

async fn dispatch_requests(
    generation: u64,
    mut requests: mpsc::Receiver<RequestEnvelope>,
    mut written: watch::Receiver<Option<u64>>,
    dispatch: &Arc<Dispatch>,
    control: &Arc<ControlOutput>,
    jobs: &mut JoinSet<(u64, Reply)>,
) -> io::Result<()> {
    let mut last_id = 0;
    let mut active = None;
    let mut demand_poll = tokio::time::interval(Duration::from_millis(250));
    demand_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut reaper = JoinSet::new();
    let mut reap = tokio::time::interval(Duration::from_secs(30));
    reap.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    reap.tick().await;
    publish_demand(control, generation, &mut active, dispatch)?;
    loop {
        tokio::select! {
            Some(request) = requests.recv() => {
                let id = request.id;
                if request.generation != generation || id <= last_id {
                    return Err(invalid("browser request generation or sequence mismatch"));
                }
                last_id = id;
                if let Err(error) = request.validate(generation) {
                    send_reply(control, generation, id, failed(DispatchError::rejected(FailureKind::InvalidRequest, error)))?;
                    continue;
                }
                match request.request {
                    Request::Shutdown => {
                        dispatch.workspace.stop();
                        // Continue draining reliable output and bulk I/O while
                        // already-dispatched work gets its bounded window.
                        let _ = tokio::time::timeout(CLEANUP_BUDGET, async {
                            while let Some(job) = jobs.join_next().await {
                                let (id, reply) = job.map_err(io::Error::other)?;
                                send_reply(control, generation, id, reply)?;
                            }
                            Ok::<(), io::Error>(())
                        }).await;
                        jobs.shutdown().await;
                        reaper.shutdown().await;
                        let _ = tokio::time::timeout(CLEANUP_BUDGET, dispatch.viewers.close()).await;
                        dispatch.manager.shutdown_browsers(CLEANUP_BUDGET).await;
                        send_reply(control, generation, id, Reply::Acknowledged)?;
                        written.wait_for(|value| *value == Some(id)).await.map_err(closed)?;
                        return Ok(());
                    }
                    Request::Cancel { request_id } if request_id < id => {
                        // A dispatched browser action may still take effect.
                        // Keep its job and terminal reply; the caller has only
                        // withdrawn its waiter for that reply.
                        send_reply(control, generation, id, Reply::Acknowledged)?;
                    }
                    Request::Cancel { .. } => {
                        send_reply(control, generation, id, failed(DispatchError::rejected(
                            FailureKind::InvalidRequest, "cancel references an unissued request"
                        )))?;
                    }
                    request if jobs.len() < MAX_IN_FLIGHT => {
                        let dispatch = dispatch.clone();
                        jobs.spawn(async move {
                            (id, dispatch.request(request).await.unwrap_or_else(failed))
                        });
                    }
                    _ => {
                        send_reply(control, generation, id, failed(DispatchError::rejected(
                            FailureKind::Admission, "browser provider request limit reached"
                        )))?;
                    }
                }
            }
            Some(job) = jobs.join_next() => {
                let (id, reply) = job.map_err(io::Error::other)?;
                publish_demand(control, generation, &mut active, dispatch)?;
                let attachment = match &reply {
                    Reply::ViewerAttached { attachment } => Some(attachment.clone()),
                    _ => None,
                };
                send_reply(control, generation, id, reply)?;
                if let Some(attachment) = attachment {
                    dispatch.viewers.publish_state(&attachment);
                }
            }
            _ = demand_poll.tick() => {
                publish_demand(control, generation, &mut active, dispatch)?;
            }
            _ = reap.tick(), if reaper.is_empty() => {
                let dispatch = dispatch.clone();
                reaper.spawn(async move {
                    dispatch.manager.reap_idle().await;
                    dispatch.manager.reap_idle_tabs(|profile, target| {
                        dispatch.workspace.owns_target(profile, target)
                    }).await;
                });
            }
            Some(result) = reaper.join_next() => { result.map_err(io::Error::other)?; }
        }
    }
}

fn publish_demand(
    output: &ControlOutput,
    generation: u64,
    previous: &mut Option<bool>,
    dispatch: &Dispatch,
) -> io::Result<()> {
    let active = dispatch.active();
    if Some(active) != *previous {
        output
            .messages
            .try_send(ControlMessage::Demand { generation, active })
            .map_err(closed)?;
        *previous = Some(active);
    }
    Ok(())
}

fn send_reply(output: &ControlOutput, generation: u64, id: u64, reply: Reply) -> io::Result<()> {
    output
        .messages
        .try_send(ControlMessage::Reply {
            reply: ReplyEnvelope {
                generation,
                id,
                reply,
            },
        })
        .map_err(closed)
}

fn failed(error: DispatchError) -> Reply {
    Reply::Failed {
        disposition: error.disposition,
        error: error.error,
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn closed(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU64;

    use aleph_browser_provider_ipc::config::BrowserSystemConfig;
    use aleph_browser_provider_ipc::{
        BulkEndpoint, ProfileScope, TransferChunk, TransferId, TransferManifest, MAX_TRANSFER_BYTES,
    };
    use sha2::{Digest, Sha256};
    use tokio::io::{DuplexStream, ReadHalf, WriteHalf};
    use tokio::net::TcpListener;

    struct Fixture {
        input: WriteHalf<DuplexStream>,
        output: ReadHalf<DuplexStream>,
        bulk: TcpStream,
        worker: tokio::task::JoinHandle<io::Result<()>>,
    }

    impl Fixture {
        async fn start() -> Self {
            let (client, provider) = tokio::io::duplex(16 * 1024);
            let (mut output, mut input) = tokio::io::split(client);
            let (provider_input, provider_output) = tokio::io::split(provider);
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let worker = tokio::spawn(serve(provider_input, provider_output));
            let challenge = [7; 32];
            write_frame(
                &mut input,
                &Hello {
                    protocol: PROTOCOL_VERSION,
                    generation: 1,
                    revision: RELEASE_REVISION
                        .unwrap_or(env!("CARGO_PKG_VERSION"))
                        .to_owned(),
                    config_revision: 2,
                    settings: BrowserSystemConfig::default(),
                    bulk: BulkEndpoint {
                        addr: listener.local_addr().unwrap(),
                        challenge,
                    },
                },
                CONTROL_FRAME_LIMIT,
            )
            .await
            .unwrap();
            let (mut bulk, _) = listener.accept().await.unwrap();
            let proof = read_frame::<BulkHello>(&mut bulk, CONTROL_FRAME_LIMIT)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(proof.generation, 1);
            assert_eq!(proof.challenge, challenge);
            let ready = read_frame::<Ready>(&mut output, CONTROL_FRAME_LIMIT)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(ready.config_revision, 2);
            assert_eq!(
                ready.revision,
                RELEASE_REVISION.unwrap_or(env!("CARGO_PKG_VERSION"))
            );
            let initial = tokio::time::timeout(
                Duration::from_secs(2),
                read_frame::<ControlMessage>(&mut output, CONTROL_FRAME_LIMIT),
            )
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert!(matches!(
                initial,
                ControlMessage::Demand {
                    generation: 1,
                    active: false
                }
            ));
            Self {
                input,
                output,
                bulk,
                worker,
            }
        }

        async fn send(&mut self, id: u64, request: Request) {
            write_frame(
                &mut self.input,
                &RequestEnvelope {
                    generation: 1,
                    id,
                    request,
                },
                CONTROL_FRAME_LIMIT,
            )
            .await
            .unwrap();
        }

        async fn reply(&mut self, id: u64) -> Reply {
            let message = read_frame::<ControlMessage>(&mut self.output, CONTROL_FRAME_LIMIT)
                .await
                .unwrap()
                .unwrap();
            let ControlMessage::Reply { reply } = message else {
                panic!("expected reply, got {message:?}");
            };
            reply.validate(1, id).unwrap();
            reply.reply
        }

        async fn chunk(&mut self, transfer: TransferId, offset: u64, bytes: &[u8]) {
            write_frame(
                &mut self.bulk,
                &BulkMessage::Artifact {
                    generation: 1,
                    chunk: TransferChunk {
                        transfer,
                        offset,
                        bytes: bytes.to_vec(),
                    },
                },
                BULK_FRAME_LIMIT,
            )
            .await
            .unwrap();
        }

        async fn stop(mut self, id: u64) {
            self.send(id, Request::Shutdown).await;
            assert!(matches!(self.reply(id).await, Reply::Acknowledged));
            self.worker.await.unwrap().unwrap();
        }
    }

    #[tokio::test]
    async fn transfer_completion_checks_exact_bytes_without_blocking_control() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut fixture = Fixture::start().await;
            let transfer = TransferId(NonZeroU64::MIN);
            let bytes = b"verified transfer";
            let manifest = TransferManifest { transfer, len: bytes.len() as u64, sha256: Sha256::digest(bytes).into() };
            fixture.send(1, Request::BeginTransfer { manifest: manifest.clone() }).await;
            assert!(matches!(fixture.reply(1).await, Reply::Acknowledged));
            fixture.chunk(transfer, 0, &bytes[..4]).await;
            fixture.send(2, Request::FinishTransfer { transfer }).await;
            fixture.send(3, Request::ListProfiles { scope: ProfileScope::MachineOwner }).await;
            assert!(matches!(fixture.reply(3).await, Reply::Profiles { .. }));
            fixture.chunk(transfer, 4, &bytes[4..]).await;
            assert!(matches!(fixture.reply(2).await, Reply::Acknowledged));
            fixture.send(4, Request::BeginTransfer { manifest: TransferManifest { len: MAX_TRANSFER_BYTES + 1, ..manifest } }).await;
            assert!(matches!(fixture.reply(4).await, Reply::Failed { error, .. } if error.kind == FailureKind::InvalidRequest));
            fixture.stop(5).await;
        }).await.expect("IPC fixture timed out");
    }

    #[tokio::test]
    async fn corrupt_or_discarded_transfer_cannot_be_finished() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut fixture = Fixture::start().await;
            let transfer = TransferId(NonZeroU64::MIN);
            fixture.send(1, Request::BeginTransfer { manifest: TransferManifest { transfer, len: 4, sha256: Sha256::digest(b"good").into() } }).await;
            assert!(matches!(fixture.reply(1).await, Reply::Acknowledged));
            fixture.chunk(transfer, 0, b"evil").await;
            fixture.send(2, Request::FinishTransfer { transfer }).await;
            assert!(matches!(fixture.reply(2).await, Reply::Failed { error, .. } if error.kind == FailureKind::Artifact));
            fixture.send(3, Request::DiscardTransfer { transfer }).await;
            assert!(matches!(fixture.reply(3).await, Reply::Acknowledged));
            fixture.send(4, Request::BeginTransfer { manifest: TransferManifest { transfer, len: 4, sha256: Sha256::digest(b"good").into() } }).await;
            assert!(matches!(fixture.reply(4).await, Reply::Acknowledged));
            fixture.chunk(transfer, 0, b"go").await;
            fixture.send(5, Request::FinishTransfer { transfer }).await;
            fixture.send(6, Request::DiscardTransfer { transfer }).await;
            let mut seen = Vec::new();
            for _ in 0..2 {
                let ControlMessage::Reply { reply } = read_frame::<ControlMessage>(&mut fixture.output, CONTROL_FRAME_LIMIT)
                    .await.unwrap().unwrap() else { panic!("expected reply"); };
                match reply.id {
                    5 => assert!(matches!(reply.reply, Reply::Failed { error, .. } if error.kind == FailureKind::Artifact)),
                    6 => assert!(matches!(reply.reply, Reply::Acknowledged)),
                    _ => panic!("unexpected reply ID"),
                }
                seen.push(reply.id);
            }
            seen.sort_unstable();
            assert_eq!(seen, [5, 6]);
            fixture.stop(7).await;
        }).await.expect("IPC fixture timed out");
    }
}
