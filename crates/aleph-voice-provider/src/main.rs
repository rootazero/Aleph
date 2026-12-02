mod backend;
mod streaming;

mod generation {
    pub use aleph_generation_api::*;
    pub mod providers {
        pub use aleph_generation_api::http;
    }
}

use std::collections::HashMap;
use std::io;

use aleph_generation_api::{GenerationError, GenerationResult};
use aleph_protocol::panel_voice::VoiceStreamCompletion;
use aleph_voice_provider_ipc::{
    read_frame, write_frame, Command, Operation, OperationResult, Reply, StreamConfig,
    StreamingTarget, PROTOCOL_VERSION,
};
use base64::Engine;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

const MAX_OPERATIONS: usize = 8;
const AUDIO_QUEUE: usize = 64;
type Ticket = (u64, u64);

struct Running {
    stream: Option<mpsc::Sender<StreamCommand>>,
    stop: CancellationToken,
}

enum StreamCommand {
    Audio(String),
    Finish,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let mut input = tokio::io::stdin();
    let mut output = tokio::io::stdout();
    let Some(Command::Hello {
        version: PROTOCOL_VERSION,
        nonce,
    }) = read_frame(&mut input).await?
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid voice handshake",
        ));
    };
    write_frame(
        &mut output,
        &Reply::Hello {
            version: PROTOCOL_VERSION,
            nonce,
        },
    )
    .await?;

    // A frame read or write must run to completion even when a task completes.
    let (commands, mut incoming) = mpsc::channel(8);
    let reader = tokio::spawn(async move {
        while let Some(command) = read_frame::<Command>(&mut input).await? {
            if commands.send(command).await.is_err() {
                break;
            }
        }
        Ok::<_, io::Error>(())
    });
    let (outgoing, mut replies) = mpsc::channel(8);
    let mut writer = tokio::spawn(async move {
        while let Some(reply) = replies.recv().await {
            write_frame(&mut output, &reply).await?;
        }
        Ok::<_, io::Error>(())
    });

    let mut operations = JoinSet::new();
    let mut running = HashMap::<Ticket, Running>::new();
    loop {
        tokio::select! {
            result = &mut writer => return result.map_err(io::Error::other)?,
            result = operations.join_next(), if !operations.is_empty() => {
                if let Some(result) = result {
                    let ticket = result.map_err(io::Error::other)?;
                    running.remove(&ticket);
                }
            }
            command = incoming.recv() => match command {
                Some(Command::Invoke { generation, id, operation }) => {
                    let ticket = (generation, id);
                    if running.contains_key(&ticket) || running.len() >= MAX_OPERATIONS {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid voice operation ticket"));
                    }
                    let (send, recv) = mpsc::channel(AUDIO_QUEUE);
                    let stop = CancellationToken::new();
                    let is_stream = matches!(operation, Operation::Stream { .. });
                    running.insert(ticket, Running { stream: is_stream.then_some(send), stop: stop.clone() });
                    let outgoing = outgoing.clone();
                    operations.spawn(async move {
                        let result = tokio::select! {
                            biased;
                            _ = stop.cancelled() => Err(GenerationError::Cancelled),
                            result = run_operation(ticket, operation, recv, &outgoing) => result,
                        };
                        let reply = match result {
                            Ok(result) => Reply::Result { generation, id, result },
                            Err(error) => Reply::Error { generation, id, error },
                        };
                        let _ = outgoing.send(reply).await;
                        ticket
                    });
                }
                Some(Command::Audio { generation, id, audio_b64 }) => {
                    stream_command(&running, (generation, id), StreamCommand::Audio(audio_b64));
                }
                Some(Command::Finish { generation, id }) => {
                    stream_command(&running, (generation, id), StreamCommand::Finish);
                }
                Some(Command::Cancel { generation, id }) => {
                    if let Some(operation) = running.get(&(generation, id)) {
                        operation.stop.cancel();
                    }
                }
                Some(Command::Shutdown) => {
                    operations.shutdown().await;
                    let _ = outgoing.send(Reply::Shutdown).await;
                    break;
                }
                None => {
                    operations.shutdown().await;
                    break;
                }
                Some(Command::Hello { .. }) => return Err(io::ErrorKind::InvalidData.into()),
            },
        }
    }
    drop(outgoing);
    reader.abort();
    writer.await.map_err(io::Error::other)?
}

fn stream_command(running: &HashMap<Ticket, Running>, ticket: Ticket, command: StreamCommand) {
    if let Some(operation) = running.get(&ticket) {
        if operation
            .stream
            .as_ref()
            .is_some_and(|stream| stream.try_send(command).is_err())
        {
            operation.stop.cancel();
        }
    }
}

async fn run_operation(
    ticket: Ticket,
    operation: Operation,
    input: mpsc::Receiver<StreamCommand>,
    output: &mpsc::Sender<Reply>,
) -> GenerationResult<OperationResult> {
    match operation {
        Operation::Stream { target, config } => {
            run_stream(ticket, target, config, input, output).await
        }
        Operation::Generate { backend, request } => backend::generate(backend, *request)
            .await
            .map(OperationResult::Generated),
        Operation::Voices { url, api_key } => backend::voices(url, api_key)
            .await
            .map(OperationResult::Voices),
        Operation::Transcribe {
            config,
            audio_b64,
            filename,
            mime,
            language,
        } => backend::transcribe(&config, &audio_b64, &filename, &mime, language.as_deref())
            .await
            .map(OperationResult::Transcript),
    }
}

async fn run_stream(
    (generation, id): Ticket,
    target: StreamingTarget,
    config: StreamConfig,
    mut input: mpsc::Receiver<StreamCommand>,
    output: &mpsc::Sender<Reply>,
) -> GenerationResult<OperationResult> {
    let stream = streaming::build_transcriber(target);
    let mut handles = stream
        .open(config)
        .await
        .map_err(|_| GenerationError::network("voice stream open failed"))?;
    let _stop = handles.cancellation.drop_guard();
    let can_finish = handles.finish.is_some();
    output
        .send(Reply::Started {
            generation,
            id,
            can_finish,
        })
        .await
        .map_err(|_| GenerationError::Cancelled)?;
    let mut audio = Some(handles.audio_tx);
    let mut completion = None;
    let mut reading_deltas = true;
    let outcome = loop {
        tokio::select! {
            event = handles.delta_rx.recv(), if reading_deltas => match event {
                Some(event) => output.send(Reply::Event { generation, id, event }).await.map_err(|_| GenerationError::Cancelled)?,
                None if completion.is_none() => break VoiceStreamCompletion::Failed,
                None => reading_deltas = false,
            },
            command = input.recv(), if audio.is_some() => match command {
                Some(StreamCommand::Audio(encoded)) => {
                    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)
                        .map_err(|_| GenerationError::invalid_parameters("invalid PCM frame", None))?;
                    audio.as_ref().expect("audio is open").send(bytes).await.map_err(|_| GenerationError::Cancelled)?;
                }
                Some(StreamCommand::Finish) => {
                    let Some(finish) = handles.finish.take() else { break VoiceStreamCompletion::Failed; };
                    let _ = finish.request.send(());
                    completion = Some(finish.result);
                    audio.take();
                }
                None => return Err(GenerationError::Cancelled),
            },
            result = async { completion.as_mut().expect("finish requested").await }, if completion.is_some() => {
                break result.unwrap_or(VoiceStreamCompletion::Failed);
            }
        }
    };
    Ok(OperationResult::StreamFinished(outcome))
}
