use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aleph_browser_provider_ipc::{
    BulkMessage, TransferChunk, TransferId, TransferManifest, MAX_CHUNK_BYTES, MAX_IN_FLIGHT,
    MAX_TRANSFER_BYTES,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, Mutex, Notify};

pub(crate) struct Artifacts {
    _root: tempfile::TempDir,
    generation: u64,
    incoming: Mutex<HashMap<TransferId, Arc<Incoming>>>,
    bulk: mpsc::Sender<BulkMessage>,
}

pub(crate) struct Stage {
    directory: tempfile::TempDir,
}

impl Stage {
    pub fn path(&self, basename: &str) -> PathBuf {
        self.directory.path().join(basename)
    }
}

struct Incoming {
    _stage: Stage,
    path: PathBuf,
    manifest: TransferManifest,
    progress: Mutex<Progress>,
    changed: Notify,
}

struct Progress {
    offset: u64,
    hash: Sha256,
    status: TransferStatus,
}

#[derive(PartialEq, Eq)]
enum TransferStatus {
    Receiving,
    Verified,
    Discarded,
}

impl Artifacts {
    pub fn new(generation: u64, bulk: mpsc::Sender<BulkMessage>) -> io::Result<Self> {
        Ok(Self {
            _root: tempfile::tempdir()?,
            generation,
            incoming: Mutex::new(HashMap::new()),
            bulk,
        })
    }

    pub fn stage(&self) -> io::Result<Stage> {
        Ok(Stage {
            directory: tempfile::tempdir_in(self._root.path())?,
        })
    }

    pub async fn begin(&self, manifest: TransferManifest) -> io::Result<()> {
        if manifest.len > MAX_TRANSFER_BYTES {
            return Err(invalid("artifact input exceeds the transfer limit"));
        }
        let mut incoming = self.incoming.lock().await;
        if incoming.len() >= MAX_IN_FLIGHT || incoming.contains_key(&manifest.transfer) {
            return Err(invalid(
                "artifact transfer already exists or too many inputs are staged",
            ));
        }
        let stage = self.stage()?;
        let path = stage.path("payload");
        tokio::fs::File::create_new(&path).await?;
        incoming.insert(
            manifest.transfer,
            Arc::new(Incoming {
                _stage: stage,
                path,
                manifest,
                progress: Mutex::new(Progress {
                    offset: 0,
                    hash: Sha256::new(),
                    status: TransferStatus::Receiving,
                }),
                changed: Notify::new(),
            }),
        );
        Ok(())
    }

    pub async fn chunk(&self, chunk: TransferChunk) -> io::Result<()> {
        let input = self.incoming.lock().await.get(&chunk.transfer).cloned();
        // Control and bulk have independent order. Bytes already queued when a
        // transfer is discarded have no destination and can be dropped here.
        let Some(input) = input else {
            return Ok(());
        };
        let mut state = input.progress.lock().await;
        if state.status == TransferStatus::Discarded {
            return Ok(());
        }
        let next = chunk
            .next_offset(&input.manifest, state.offset)
            .filter(|_| state.status == TransferStatus::Receiving)
            .ok_or_else(|| invalid("invalid artifact chunk"))?;
        let mut file = tokio::fs::OpenOptions::new()
            .append(true)
            .open(&input.path)
            .await?;
        file.write_all(&chunk.bytes).await?;
        file.flush().await?;
        state.hash.update(&chunk.bytes);
        state.offset = next;
        input.changed.notify_waiters();
        Ok(())
    }

    pub async fn finish(&self, transfer: TransferId) -> io::Result<()> {
        let input = self.incoming(transfer).await?;
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let changed = input.changed.notified();
                let mut state = input.progress.lock().await;
                if state.status == TransferStatus::Discarded {
                    return Err(invalid("artifact input was discarded"));
                }
                if state.offset == input.manifest.len {
                    let hash: [u8; 32] = state.hash.clone().finalize().into();
                    if hash != input.manifest.sha256 {
                        return Err(invalid("artifact digest does not match its manifest"));
                    }
                    state.status = TransferStatus::Verified;
                    return Ok(());
                }
                drop(state);
                changed.await;
            }
        })
        .await
        .map_err(|_| invalid("artifact input incomplete"))?
    }

    pub async fn discard(&self, transfer: TransferId) {
        let input = self.incoming.lock().await.remove(&transfer);
        if let Some(input) = input {
            input.progress.lock().await.status = TransferStatus::Discarded;
            input.changed.notify_waiters();
        }
    }

    async fn incoming(&self, transfer: TransferId) -> io::Result<Arc<Incoming>> {
        self.incoming
            .lock()
            .await
            .get(&transfer)
            .cloned()
            .ok_or_else(|| invalid("unknown artifact transfer"))
    }

    pub async fn copy_input(&self, transfer: TransferId, destination: &Path) -> io::Result<()> {
        let input = self.incoming(transfer).await?;
        if input.progress.lock().await.status != TransferStatus::Verified {
            return Err(invalid("artifact input is not verified"));
        }
        tokio::fs::copy(&input.path, destination).await?;
        Ok(())
    }

    pub async fn publish(&self, transfer: TransferId, path: &Path) -> io::Result<TransferManifest> {
        let mut file = tokio::fs::File::open(path).await?;
        let metadata = file.metadata().await?;
        let len = metadata.len();
        if !metadata.is_file() || len > MAX_TRANSFER_BYTES {
            return Err(invalid("artifact output is not a bounded regular file"));
        }
        let mut hash = Sha256::new();
        let mut offset = 0;
        let mut bytes = vec![0; MAX_CHUNK_BYTES];
        while offset < len {
            let count = (len - offset).min(MAX_CHUNK_BYTES as u64) as usize;
            file.read_exact(&mut bytes[..count]).await?;
            hash.update(&bytes[..count]);
            self.bulk
                .send(BulkMessage::Artifact {
                    generation: self.generation,
                    chunk: TransferChunk {
                        transfer,
                        offset,
                        bytes: bytes[..count].to_vec(),
                    },
                })
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::BrokenPipe, "artifact bulk lane closed")
                })?;
            offset += count as u64;
        }
        Ok(TransferManifest {
            transfer,
            len,
            sha256: hash.finalize().into(),
        })
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
