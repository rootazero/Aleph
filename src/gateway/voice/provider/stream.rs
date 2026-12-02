use aleph_voice_provider_ipc::{
    Operation, OperationResult, Reply, StreamConfig, StreamFinish, StreamHandles, StreamingTarget,
    StreamingTranscriber, TranscriptDelta,
};
use anyhow::{bail, Context};
use base64::Engine;
use tokio::sync::{mpsc, oneshot};

use super::process::Exchange;

pub fn build_transcriber(target: StreamingTarget) -> Box<dyn StreamingTranscriber> {
    Box::new(WorkerTranscriber(target))
}

struct WorkerTranscriber(StreamingTarget);

#[async_trait::async_trait]
impl StreamingTranscriber for WorkerTranscriber {
    async fn open(&self, config: StreamConfig) -> anyhow::Result<StreamHandles> {
        let provider =
            crate::config::live_apply::voice_provider().context("voice provider is unavailable")?;
        let work = provider.admit()?;
        let operation = Operation::Stream {
            target: self.0.clone(),
            config,
        };
        let mut exchange = provider.open(&work, operation).await?;
        let can_finish = match exchange.recv().await? {
            Reply::Started { can_finish, .. } => can_finish,
            Reply::Error { error, .. } => return Err(error.into()),
            _ => bail!("invalid voice stream acknowledgement"),
        };
        let (audio_tx, audio) = mpsc::channel(32);
        let (deltas, delta_rx) = mpsc::channel(16);
        let (request, finish_request) = oneshot::channel();
        let (completion, result) = oneshot::channel();
        let cancellation = work.cancellation().child_token();
        let stop = cancellation.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = stop.cancelled() => {}
                _ = pump(exchange, audio, deltas, finish_request, completion) => {}
            }
        });
        Ok(StreamHandles {
            audio_tx,
            delta_rx,
            finish: can_finish.then_some(StreamFinish { request, result }),
            cancellation,
        })
    }
}

async fn pump(
    mut exchange: Exchange,
    mut audio: mpsc::Receiver<Vec<u8>>,
    deltas: mpsc::Sender<TranscriptDelta>,
    mut finish_request: oneshot::Receiver<()>,
    completion: oneshot::Sender<aleph_protocol::panel_voice::VoiceStreamCompletion>,
) -> anyhow::Result<()> {
    let mut finish_pending = true;
    let mut audio_open = true;
    let mut finalizing = false;
    loop {
        tokio::select! {
            biased;
            request = &mut finish_request, if finish_pending => {
                finish_pending = false;
                if request.is_ok() {
                    // Relay enqueues AUDIO before FINISH. Drain those frames
                    // before forwarding the provider's finalizer.
                    while let Ok(frame) = audio.try_recv() {
                        exchange.audio(base64::engine::general_purpose::STANDARD.encode(frame)).await?;
                    }
                    exchange.finish().await?;
                    finalizing = true;
                }
            }
            reply = exchange.recv() => match reply? {
                Reply::Event { event, .. } => deltas.send(event).await?,
                Reply::Result { result: OperationResult::StreamFinished(result), .. } => {
                    let _ = completion.send(result);
                    return Ok(());
                }
                Reply::Error { .. } => {
                    let _ = deltas.send(TranscriptDelta {
                        error: Some("voice provider stream failed".into()),
                        ..Default::default()
                    }).await;
                    return Ok(());
                }
                _ => bail!("invalid voice stream reply"),
            },
            frame = audio.recv(), if audio_open => match frame {
                Some(frame) => exchange.audio(base64::engine::general_purpose::STANDARD.encode(frame)).await?,
                None if finalizing => audio_open = false,
                None => return Ok(()),
            },
        }
    }
}
