//! Download a scoped artifact into a destination selected in the native dialog.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use aleph_protocol::artifact::{
    ArtifactSource, ReadChunkParams, ReadChunkResult, DOWNLOAD_CHUNK_BYTES, MAX_ARTIFACT_BYTES,
    READ_CHUNK_METHOD,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use aleph_protocol::workspace_tray::{TrayChunk, METHOD as TRAY_METHOD};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use super::{AlephClient, Shared};

pub(crate) const BINDING_METHOD: &str = "aleph.artifactSaveBinding";
static SURFACE: Mutex<Weak<Shared>> = Mutex::new(Weak::new());

pub(super) fn bind(shared: &Arc<Shared>) {
    *SURFACE.lock().unwrap_or_else(|error| error.into_inner()) = Arc::downgrade(shared);
}

pub(crate) struct PreparedSave {
    shared: Arc<Shared>,
    client: Arc<AlephClient>,
    params: ReadChunkParams,
    source: ArtifactSource,
    filename: String,
    size: u64,
}

pub(crate) async fn prepare(
    binding: &str,
    session_key: String,
    id: String,
    source: ArtifactSource,
) -> Result<PreparedSave, String> {
    let binding = uuid::Uuid::parse_str(binding).map_err(|_| "The desktop Panel has stopped")?;
    let shared = SURFACE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .upgrade()
        .filter(|shared| shared.artifact_binding == binding)
        .ok_or("The desktop Panel has stopped")?;
    let client = shared
        .link()
        .client
        .clone()
        .ok_or("Connect to the Gateway before saving a file")?;
    let params = ReadChunkParams {
        session_key,
        id,
        offset: 0,
    };
    let runtime = shared.runtime.clone();
    let job = runtime.spawn(async move {
        let first = read_chunk(&client, &params, source).await?;
        checked_data(&first, 0, first.size)?;
        Ok(PreparedSave {
            shared,
            client,
            params,
            source,
            filename: first.filename,
            size: first.size,
        })
    });
    let _cancel = Cancel(job.abort_handle());
    job.await.map_err(|_| "The desktop connection ended")?
}

impl PreparedSave {
    pub(crate) fn filename(&self) -> &str {
        let name = self.filename.as_str();
        if name.is_empty()
            || matches!(name, "." | "..")
            || name
                .chars()
                .any(|c| matches!(c, '/' | '\\' | ':') || c.is_control())
        {
            "artifact"
        } else {
            name
        }
    }

    pub(crate) async fn save(self, destination: PathBuf) -> Result<(), String> {
        let runtime = self.shared.runtime.clone();
        let job = runtime.spawn(self.write(destination));
        let _cancel = Cancel(job.abort_handle());
        job.await.map_err(|_| "The desktop connection ended")?
    }

    async fn write(mut self, destination: PathBuf) -> Result<(), String> {
        let parent = destination
            .parent()
            .filter(|_| destination.is_absolute() && destination.file_name().is_some())
            .ok_or("Choose a file to save the artifact")?;
        let replace = tokio::fs::try_exists(&destination)
            .await
            .map_err(file_error)?;
        self.ensure_current(&self.shared.link())?;
        let (file, temporary) = tempfile::NamedTempFile::new_in(parent)
            .map_err(file_error)?
            .into_parts();
        let mut file = tokio::fs::File::from_std(file);
        loop {
            self.ensure_current(&self.shared.link())?;
            let chunk = read_chunk(&self.client, &self.params, self.source).await?;
            let bytes = checked_data(&chunk, self.params.offset, self.size)?;
            file.write_all(&bytes).await.map_err(file_error)?;
            self.params.offset += bytes.len() as u64;
            if self.params.offset == self.size {
                break;
            }
        }
        file.sync_all().await.map_err(file_error)?;
        drop(file);

        let link = self.shared.link();
        self.ensure_current(&link)?;
        if replace {
            temporary.persist(&destination)
        } else {
            temporary.persist_noclobber(&destination)
        }
        .map_err(|error| file_error(error.error))
    }

    fn ensure_current(&self, link: &super::Link) -> Result<(), String> {
        if link.closed
            || !link
                .client
                .as_ref()
                .is_some_and(|client| Arc::ptr_eq(client, &self.client))
        {
            return Err("The desktop connection changed while saving the artifact".into());
        }
        Ok(())
    }
}

async fn read_chunk(
    client: &AlephClient,
    params: &ReadChunkParams,
    source: ArtifactSource,
) -> Result<ReadChunkResult, String> {
    let result = match source {
        ArtifactSource::Conversation => client.call(READ_CHUNK_METHOD, Some(params)).await,
        ArtifactSource::Tray => {
            client.call::<_, TrayChunk>(TRAY_METHOD,
                Some(json!({ "op": "read", "id": params.id, "offset": params.offset })),
            ).await.map(|chunk| ReadChunkResult {
                filename: chunk.filename, size: chunk.size, offset: chunk.offset, data: chunk.data.concat(),
            })
        }
        ArtifactSource::Archive => {
            client
                .call(
                    "memory.sessions.preview",
                    Some(json!({
                        "session_id": params.session_key,
                        "section": "attachment_chunk",
                        "attachment_id": params.id,
                        "offset": params.offset,
                    })),
                )
                .await
        }
    };
    result.map_err(|_| "The Gateway could not read the artifact".into())
}

fn checked_data(chunk: &ReadChunkResult, offset: u64, size: u64) -> Result<Vec<u8>, String> {
    if chunk.offset != offset || chunk.size != size || size > MAX_ARTIFACT_BYTES || offset > size {
        return Err("The Gateway returned inconsistent artifact metadata".into());
    }
    let expected = (size - offset).min(DOWNLOAD_CHUNK_BYTES) as usize;
    if chunk.data.len() != expected.div_ceil(3) * 4 {
        return Err("The Gateway returned an incomplete artifact".into());
    }
    let bytes = STANDARD
        .decode(&chunk.data)
        .map_err(|_| "The Gateway returned invalid artifact data")?;
    if bytes.len() != expected {
        return Err("The Gateway returned an incomplete artifact".into());
    }
    Ok(bytes)
}

fn file_error(error: std::io::Error) -> String {
    format!("Could not save the file: {error}")
}

struct Cancel(tokio::task::AbortHandle);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.abort();
    }
}
