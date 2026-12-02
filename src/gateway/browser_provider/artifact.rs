use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use aleph_browser_provider_ipc::{
    BulkMessage, Reply, Request, TransferChunk, TransferId, TransferManifest, MAX_CHUNK_BYTES,
    MAX_TRANSFER_BYTES,
};
use sha2::{Digest, Sha256};
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{watch, Mutex as AsyncMutex};

use super::client::Client;
use super::{
    BrowserProviderDemand, BrowserProviderError, BrowserProviderLease, BrowserProviderRuntime,
};

const MAX_OUTPUT_TRANSFERS: usize = 4;
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct Artifacts {
    next_id: u64,
    incoming: HashMap<TransferId, Arc<Incoming>>,
}

struct Incoming {
    spool: AsyncMutex<Spool>,
    len: watch::Sender<u64>,
}

struct Spool {
    file: File,
    len: u64,
    digest: Sha256,
}

/// A registered generation-scoped output destination. Drop releases its spool.
pub struct BrowserProviderArtifact {
    lease: BrowserProviderLease,
    transfer: TransferId,
    incoming: Arc<Incoming>,
    _demand: BrowserProviderDemand,
}

impl BrowserProviderArtifact {
    pub fn id(&self) -> TransferId {
        self.transfer
    }

    pub async fn receive(
        self,
        manifest: TransferManifest,
    ) -> Result<Vec<u8>, BrowserProviderError> {
        let mut bytes = Vec::new();
        self.receive_into(manifest, &mut bytes).await?;
        Ok(bytes)
    }

    /// Write verified bytes to a destination opened and committed by the caller.
    pub async fn receive_into(
        self,
        manifest: TransferManifest,
        destination: &mut (impl AsyncWrite + Unpin),
    ) -> Result<(), BrowserProviderError> {
        if manifest.transfer != self.transfer || manifest.len > MAX_TRANSFER_BYTES {
            return Err(artifact_error("invalid browser artifact manifest"));
        }
        let mut changed = self.incoming.len.subscribe();
        tokio::time::timeout(TRANSFER_TIMEOUT, async {
            tokio::select! {
                length = changed.wait_for(|len| *len >= manifest.len) => {
                    length.map_err(artifact_error)?;
                }
                _ = self.lease.client.wait_closed() => return Err(BrowserProviderError::OutcomeUnknown),
            }
            let mut spool = self.incoming.spool.lock().await;
            let actual: [u8; 32] = spool.digest.clone().finalize().into();
            if spool.len != manifest.len || actual != manifest.sha256 {
                return Err(artifact_error("browser artifact does not match its manifest"));
            }
            spool.file.seek(std::io::SeekFrom::Start(0)).await.map_err(artifact_error)?;
            let mut source = (&mut spool.file).take(manifest.len);
            let copied = tokio::io::copy(&mut source, destination).await.map_err(artifact_error)?;
            if copied != manifest.len {
                return Err(artifact_error("verified browser artifact spool ended early"));
            }
            Ok(())
        }).await.map_err(|_| artifact_error("browser artifact delivery timed out"))?
    }
}

impl Drop for BrowserProviderArtifact {
    fn drop(&mut self) {
        self.lease
            .client
            .artifacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .incoming
            .remove(&self.transfer);
    }
}

impl Artifacts {
    fn allocate(&mut self) -> Result<TransferId, BrowserProviderError> {
        let next = self
            .next_id
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(BrowserProviderError::Busy)?;
        self.next_id = next.get();
        Ok(TransferId(next))
    }
}

impl BrowserProviderRuntime {
    pub fn reserve_artifact(
        &self,
        lease: &BrowserProviderLease,
    ) -> Result<BrowserProviderArtifact, BrowserProviderError> {
        let demand = self.hold(lease)?;
        let mut artifacts = lease
            .client
            .artifacts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if artifacts.incoming.len() >= MAX_OUTPUT_TRANSFERS {
            return Err(BrowserProviderError::Busy);
        }
        let transfer = artifacts.allocate()?;
        let file = tempfile::tempfile().map_err(artifact_error)?;
        let incoming = Arc::new(Incoming {
            spool: AsyncMutex::new(Spool {
                file: File::from_std(file),
                len: 0,
                digest: Sha256::new(),
            }),
            len: watch::channel(0).0,
        });
        artifacts.incoming.insert(transfer, incoming.clone());
        Ok(BrowserProviderArtifact {
            lease: lease.clone(),
            transfer,
            incoming,
            _demand: demand,
        })
    }

    /// Stage one bounded, checksummed input on the current generation.
    pub async fn stage(
        &self,
        lease: &BrowserProviderLease,
        bytes: &[u8],
    ) -> Result<TransferId, BrowserProviderError> {
        let len = u64::try_from(bytes.len()).map_err(artifact_error)?;
        if len > MAX_TRANSFER_BYTES {
            return Err(artifact_error("browser input exceeds the transfer limit"));
        }
        let _demand = self.hold(lease)?;
        self.stage_verified(lease, bytes, len, Sha256::digest(bytes).into())
            .await
    }

    /// Snapshot and stage bytes from the current cursor of a caller-authorized file.
    pub async fn stage_file(
        &self,
        lease: &BrowserProviderLease,
        file: &mut File,
    ) -> Result<TransferId, BrowserProviderError> {
        let _demand = self.hold(lease)?;
        let spool = tempfile::tempfile().map_err(artifact_error)?;
        let mut spool = File::from_std(spool);
        let mut source = file.take(MAX_TRANSFER_BYTES + 1);
        let mut digest = Sha256::new();
        let mut len = 0;
        let mut buffer = vec![0; MAX_CHUNK_BYTES];
        loop {
            let read = source.read(&mut buffer).await.map_err(artifact_error)?;
            if read == 0 {
                break;
            }
            len += read as u64;
            if len > MAX_TRANSFER_BYTES {
                return Err(artifact_error("browser input exceeds the transfer limit"));
            }
            let bytes = &buffer[..read];
            digest.update(bytes);
            spool.write_all(bytes).await.map_err(artifact_error)?;
        }
        spool
            .seek(std::io::SeekFrom::Start(0))
            .await
            .map_err(artifact_error)?;
        self.stage_verified(lease, spool, len, digest.finalize().into())
            .await
    }

    async fn stage_verified(
        &self,
        lease: &BrowserProviderLease,
        mut source: impl AsyncRead + Unpin,
        len: u64,
        sha256: [u8; 32],
    ) -> Result<TransferId, BrowserProviderError> {
        let transfer = lease
            .client
            .artifacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .allocate()?;
        let manifest = TransferManifest {
            transfer,
            len,
            sha256,
        };
        let mut cleanup = Staging {
            runtime: self.clone(),
            lease: lease.clone(),
            transfer,
            committed: false,
        };
        let result = tokio::time::timeout(TRANSFER_TIMEOUT, async {
            expect_transfer_ack(
                self.execute(
                    lease,
                    Request::BeginTransfer {
                        manifest: manifest.clone(),
                    },
                )
                .await?,
                &manifest,
            )?;
            let mut offset = 0u64;
            let mut buffer = vec![0; MAX_CHUNK_BYTES];
            while offset < len {
                let chunk = (len - offset).min(MAX_CHUNK_BYTES as u64) as usize;
                let bytes = &mut buffer[..chunk];
                source.read_exact(bytes).await.map_err(artifact_error)?;
                let permit = lease.client.reserve_bulk().await?;
                let mut state = self.0.lock();
                state.validate(lease)?;
                permit.send(BulkMessage::Artifact {
                    generation: lease.generation(),
                    chunk: TransferChunk {
                        transfer,
                        offset,
                        bytes: bytes.to_vec(),
                    },
                });
                offset += chunk as u64;
            }
            expect_transfer_ack(
                self.execute(lease, Request::FinishTransfer { transfer })
                    .await?,
                &manifest,
            )
        })
        .await
        .map_err(|_| artifact_error("browser input staging timed out"))?;
        result?;
        cleanup.committed = true;
        Ok(transfer)
    }
}

struct Staging {
    runtime: BrowserProviderRuntime,
    lease: BrowserProviderLease,
    transfer: TransferId,
    committed: bool,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.committed {
            let runtime = self.runtime.clone();
            let lease = self.lease.clone();
            let transfer = self.transfer;
            tokio::spawn(async move {
                let _ = runtime
                    .execute(&lease, Request::DiscardTransfer { transfer })
                    .await;
            });
        }
    }
}

impl Client {
    pub(super) async fn receive_artifact(&self, chunk: TransferChunk) -> std::io::Result<()> {
        let incoming = self
            .artifacts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .incoming
            .get(&chunk.transfer)
            .cloned();
        if let Some(incoming) = incoming {
            let mut spool = incoming.spool.lock().await;
            let next = chunk
                .next_offset(
                    &TransferManifest {
                        transfer: chunk.transfer,
                        len: MAX_TRANSFER_BYTES,
                        sha256: [0; 32],
                    },
                    spool.len,
                )
                .ok_or_else(|| std::io::Error::other("invalid browser artifact chunk"))?;
            spool.file.write_all(&chunk.bytes).await?;
            spool.file.flush().await?;
            spool.digest.update(&chunk.bytes);
            spool.len = next;
            incoming.len.send_replace(next);
        }
        Ok(())
    }
}

fn expect_transfer_ack(
    reply: Reply,
    expected: &TransferManifest,
) -> Result<(), BrowserProviderError> {
    match reply {
        Reply::Acknowledged => Ok(()),
        Reply::Artifact { manifest, .. } if manifest == *expected => Ok(()),
        Reply::Failed { error, .. } => Err(artifact_error(error.detail)),
        _ => Err(artifact_error(
            "unexpected browser transfer acknowledgement",
        )),
    }
}

fn artifact_error(error: impl std::fmt::Display) -> BrowserProviderError {
    BrowserProviderError::Artifact(error.to_string())
}
