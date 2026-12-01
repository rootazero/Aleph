use aleph_feishu_provider_ipc::{
    read_frame, write_frame, Compatibility, CoreRequest, Duplex, Effect, Frame, FrameBody,
    ProviderReply, RequestId, Role, StreamCleanupOutcomeWire, StreamSettlementWire,
    StreamTextOutcomeWire, CONTROL_TIMEOUT, HANDSHAKE_LIMIT,
};
mod gateway;
mod rest;
mod runtime;
mod websocket;

use std::{io, process::ExitCode, sync::Arc};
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
    let (generation, config) = match (activation.generation, activation.body) {
        (Some(generation), FrameBody::CoreRequest(CoreRequest::Activate(config)))
            if config.is_valid() =>
        {
            (generation, config)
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
    let prepared = tokio::select! {
        biased;
        _ = read_frame(&mut reader, HANDSHAKE_LIMIT) => return Err(protocol_error()),
        prepared = timeout(CONTROL_TIMEOUT, runtime::FeishuRuntime::prepare(shape, config)) => prepared??,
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
    let (connection, mut incoming) =
        Duplex::start(reader, writer, Role::Provider, binding, generation);
    let connection = Arc::new(connection);
    let mut runtime =
        runtime::FeishuRuntime::activate(prepared, runtime::ProviderIngress(connection.clone()));
    runtime
        .state
        .health(aleph_feishu_provider_ipc::Health::Ready);
    let mut sends = tokio::task::JoinSet::new();
    let result = loop {
        let (frame, responder) = tokio::select! {
            incoming = incoming.recv() => match incoming { Some(incoming) => incoming, None => break Ok(None) },
            _ = sends.join_next(), if !sends.is_empty() => continue,
        };
        let reply = match frame.body {
            FrameBody::CoreRequest(CoreRequest::Stop) => break Ok(Some(responder)),
            FrameBody::CoreRequest(CoreRequest::Send(send)) if sends.len() < 8 => {
                let state = runtime.state.clone();
                sends.spawn(async move {
                    let effect = state.send(send).await;
                    let _ = responder.reply(FrameBody::ProviderReply(ProviderReply::Sent(effect)));
                });
                continue;
            }
            FrameBody::CoreRequest(CoreRequest::Send(_)) => ProviderReply::Busy,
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
            _ => break Err(protocol_error()),
        };
        if let Err(error) = responder.reply(FrameBody::ProviderReply(reply)) {
            break Err(error);
        }
    };
    connection.revoke_application();
    sends.shutdown().await;
    runtime.stop().await;
    let result = match result {
        Ok(Some(responder)) => {
            responder
                .reply_and_flush(
                    FrameBody::ProviderReply(ProviderReply::Stopped),
                    Instant::now() + CONTROL_TIMEOUT,
                )
                .await
        }
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    connection.close_and_wait().await;
    result
}

fn protocol_error() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Feishu IPC handshake")
}
