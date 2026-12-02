use std::io;
use std::time::Duration;

use aleph_protocol::subagents_provider::{
    Bootstrap, CoreMessage, GenerationId, ProviderMessage, SUBAGENTS_PROVIDER_PROTOCOL,
};
use serde::{de::DeserializeOwned, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::framing::{read_frame, write_frame};

const PIPE_QUEUE_CAPACITY: usize = 8;

pub type CoreConnection = Connection<CoreMessage, ProviderMessage>;
pub type ProviderConnection = Connection<ProviderMessage, CoreMessage>;

/// Establish an exact generation and protocol before starting the pipe tasks.
pub async fn connect_core<R, W>(
    mut reader: R,
    mut writer: W,
    generation: GenerationId,
    deadline: Duration,
) -> io::Result<CoreConnection>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let handshake = Bootstrap {
        protocol: SUBAGENTS_PROVIDER_PROTOCOL,
        generation,
    };
    tokio::time::timeout(deadline, async {
        write_frame(&mut writer, &CoreMessage::Bootstrap(handshake.clone())).await?;
        if read_frame(&mut reader).await? != Some(ProviderMessage::Hello(handshake)) {
            return Err(handshake_error());
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Subagents handshake timed out"))??;
    Ok(Connection::new(reader, writer))
}

pub async fn connect_provider<R, W>(
    mut reader: R,
    mut writer: W,
    deadline: Duration,
) -> io::Result<(GenerationId, ProviderConnection)>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let generation = tokio::time::timeout(deadline, async {
        let Some(CoreMessage::Bootstrap(bootstrap)) = read_frame(&mut reader).await? else {
            return Err(handshake_error());
        };
        if bootstrap.protocol != SUBAGENTS_PROVIDER_PROTOCOL {
            return Err(handshake_error());
        }
        let generation = bootstrap.generation;
        write_frame(&mut writer, &ProviderMessage::Hello(bootstrap)).await?;
        Ok(generation)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Subagents handshake timed out"))??;
    Ok((generation, Connection::new(reader, writer)))
}

fn handshake_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Subagents protocol or generation handshake mismatch",
    )
}

/// The pipe tasks serialize each direction independently. Dispatch incoming
/// callbacks from the owner so a pending application future cannot hold the reader.
pub struct Connection<Out, In> {
    outgoing: mpsc::Sender<Out>,
    incoming: mpsc::Receiver<In>,
    stop: CancellationToken,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl<Out: Serialize + Send + Sync + 'static, In: DeserializeOwned + Send + 'static>
    Connection<Out, In>
{
    fn new<R, W>(mut reader: R, mut writer: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outgoing, mut outgoing_rx) = mpsc::channel::<Out>(PIPE_QUEUE_CAPACITY);
        let (incoming_tx, incoming) = mpsc::channel(PIPE_QUEUE_CAPACITY);
        let stop = CancellationToken::new();
        let pipe_stop = stop.clone();
        let task = tokio::spawn(async move {
            let read = async {
                while let Some(message) = read_frame(&mut reader).await? {
                    if incoming_tx.send(message).await.is_err() {
                        break;
                    }
                }
                Ok(())
            };
            let write = async {
                while let Some(message) = outgoing_rx.recv().await {
                    write_frame(&mut writer, &message).await?;
                }
                writer.shutdown().await
            };
            let result = tokio::select! {
                _ = pipe_stop.cancelled() => Ok(()),
                result = read => result,
                result = write => result,
            };
            pipe_stop.cancel();
            result
        });
        Self {
            outgoing,
            incoming,
            stop,
            task: Some(task),
        }
    }

    pub fn sender(&self) -> mpsc::Sender<Out> {
        self.outgoing.clone()
    }

    pub async fn recv(&mut self) -> Option<In> {
        self.incoming.recv().await
    }

    pub fn closed(&self) -> CancellationToken {
        self.stop.clone()
    }

    /// Join after end-of-stream or call `close` to discard both pipes explicitly.
    pub async fn join(mut self) -> io::Result<()> {
        self.task
            .take()
            .expect("connection always owns its join handle")
            .await
            .map_err(io::Error::other)?
    }

    pub async fn close(self) -> io::Result<()> {
        self.stop.cancel();
        self.join().await
    }
}

impl<Out, In> Drop for Connection<Out, In> {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
