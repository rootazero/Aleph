use aleph_feishu_provider_ipc::{
    read_frame, write_frame, Compatibility, CoreRequest, Duplex, Effect, Frame, FrameBody,
    ProviderReply, RequestId, Role, StreamCleanupOutcomeWire, StreamSettlementWire,
    StreamTextOutcomeWire, CONTROL_TIMEOUT, HANDSHAKE_LIMIT,
};
use std::{io, process::ExitCode};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{timeout, Instant},
};

fn main() -> ExitCode {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    let result = runtime.block_on(run(tokio::io::stdin(), tokio::io::stdout()));
    // Tokio's inherited stdin reader may be blocked in an OS read when Stop
    // has flushed. The process exit closes that private handle.
    runtime.shutdown_background();
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn run(
    mut reader: impl AsyncRead + Unpin + Send + 'static,
    mut writer: impl AsyncWrite + Unpin + Send + 'static,
) -> io::Result<()> {
    let compatibility = Compatibility::local();
    let preflight = timeout(CONTROL_TIMEOUT, read_frame(&mut reader, HANDSHAKE_LIMIT)).await??;
    let FrameBody::CoreRequest(CoreRequest::Preflight {
        compatibility: expected,
        shape,
    }) = preflight.body
    else {
        return Err(protocol_error());
    };
    if preflight.generation.is_some()
        || preflight.id != RequestId(1)
        || preflight.binding.0.is_nil()
        || expected != compatibility
        || !shape.is_valid()
    {
        return Err(protocol_error());
    }
    let binding = preflight.binding;
    let reply = |id, generation, reply| Frame {
        binding,
        generation,
        id,
        body: FrameBody::ProviderReply(reply),
    };
    timeout(
        CONTROL_TIMEOUT,
        write_frame(
            &mut writer,
            &reply(RequestId(1), None, ProviderReply::Preflight(compatibility)),
            HANDSHAKE_LIMIT,
        ),
    )
    .await??;

    // A prepared candidate can sit idle while its incumbent is still serving.
    // EOF retires it. The host bounds each exchange and owns process reaping.
    let activation = read_frame(&mut reader, HANDSHAKE_LIMIT).await?;
    if activation.binding != binding || activation.id != RequestId(2) {
        return Err(protocol_error());
    }
    let generation = match (activation.generation, activation.body) {
        (Some(generation), FrameBody::CoreRequest(CoreRequest::Activate(config)))
            if config.is_valid() =>
        {
            generation
        }
        (None, FrameBody::CoreRequest(CoreRequest::Stop)) => {
            timeout(
                CONTROL_TIMEOUT,
                write_frame(
                    &mut writer,
                    &reply(RequestId(2), None, ProviderReply::Stopped),
                    HANDSHAKE_LIMIT,
                ),
            )
            .await??;
            return Ok(());
        }
        _ => return Err(protocol_error()),
    };
    timeout(
        CONTROL_TIMEOUT,
        write_frame(
            &mut writer,
            &reply(RequestId(2), Some(generation), ProviderReply::Activated),
            HANDSHAKE_LIMIT,
        ),
    )
    .await??;
    let (_connection, mut incoming) =
        Duplex::start(reader, writer, Role::Provider, binding, generation);
    while let Some((frame, responder)) = incoming.recv().await {
        let reply = match frame.body {
            FrameBody::CoreRequest(CoreRequest::Stop) => {
                return responder
                    .reply_and_flush(
                        FrameBody::ProviderReply(ProviderReply::Stopped),
                        Instant::now() + CONTROL_TIMEOUT,
                    )
                    .await;
            }
            // Platform effects and Ready publication arrive with their transports.
            FrameBody::CoreRequest(CoreRequest::Send(_)) => {
                ProviderReply::Sent(Effect::DefinitelyUnsent)
            }
            FrameBody::CoreRequest(CoreRequest::OpenStream { .. }) => {
                ProviderReply::Opened(Effect::DefinitelyUnsent)
            }
            FrameBody::CoreRequest(CoreRequest::Snapshot { .. }) => {
                ProviderReply::Snapshot(Effect::DefinitelyUnsent)
            }
            FrameBody::CoreRequest(CoreRequest::Settle { .. }) => {
                ProviderReply::Settled(StreamSettlementWire {
                    text: StreamTextOutcomeWire::CardAbsent,
                    cleanup: StreamCleanupOutcomeWire::NotRequired,
                })
            }
            _ => return Err(protocol_error()),
        };
        responder.reply(FrameBody::ProviderReply(reply))?;
    }
    Ok(())
}

fn protocol_error() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Feishu IPC handshake")
}
