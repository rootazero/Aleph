//! Gateway projection of the caller's private tray.

use std::io::ErrorKind;

use aleph_protocol::artifact::{DOWNLOAD_CHUNK_BYTES, MAX_ARTIFACT_BYTES};
use aleph_protocol::jsonrpc::AUTH_REQUIRED;
use aleph_protocol::workspace_tray::{TrayChunk, TrayRequest, TraySource, BASE64_FRAGMENT_BYTES};
use serde_json::Value;
use uuid::Uuid;

use super::*;
use crate::artifacts::{tray::new_item, ArtifactError};
use crate::gateway::caller_identity::current_session_control_user;

pub async fn handle_workspace_tray(
    request: JsonRpcRequest,
    artifacts: Arc<ArtifactStore>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let Some(owner) = current_session_control_user() else {
        return JsonRpcResponse::error(request.id, AUTH_REQUIRED, "A verified account is required");
    };
    let params: TrayRequest = match parse_params(&request) {
        Ok(params) => params,
        Err(response) => return response,
    };
    match dispatch(&request, &artifacts, &*sessions, &owner, params).await {
        Ok(result) => JsonRpcResponse::success(request.id, result),
        Err(response) => response,
    }
}

async fn dispatch(
    request: &JsonRpcRequest,
    artifacts: &ArtifactStore,
    sessions: &dyn SessionStore,
    owner: &str,
    params: TrayRequest,
) -> Result<Value, JsonRpcResponse> {
    let tray = artifacts.tray();
    let storage_error = |error: std::io::Error| {
        let (code, message) = match error.kind() {
            ErrorKind::NotFound => (RESOURCE_NOT_FOUND, "Tray item not found"),
            ErrorKind::InvalidInput => (INVALID_PARAMS, "Invalid tray upload or read"),
            _ => {
                tracing::warn!(%error, "Workspace tray storage error");
                (INTERNAL_ERROR, "Workspace tray storage error")
            }
        };
        JsonRpcResponse::error(request.id.clone(), code, message)
    };
    match params {
        TrayRequest::List => {
            let mut items = Vec::new();
            for item in tray.list(owner).await.map_err(storage_error)? {
                if let TraySource::Artifact { session_key, id } = &item.source {
                    if read_source(request, artifacts, sessions, session_key, id, 0, 0)
                        .await
                        .is_err()
                    {
                        continue;
                    }
                }
                items.push(item);
            }
            Ok(json!({"items": items}))
        }
        TrayRequest::PinArtifact { session_key, id } => {
            let (record, _) =
                read_source(request, artifacts, sessions, &session_key, &id, 0, 0).await?;
            let item = new_item(
                Uuid::new_v4(),
                &record.filename,
                &record.mime_type,
                record.size,
                TraySource::Artifact {
                    session_key: record.session_key,
                    id: record.id,
                },
            );
            let item = tray
                .pin_artifact(owner, item)
                .await
                .map_err(storage_error)?;
            Ok(json!({"item": item}))
        }
        TrayRequest::Upload {
            id,
            filename,
            mime_type,
            size,
            offset,
            data,
        } => {
            let invalid = || {
                JsonRpcResponse::error(
                    request.id.clone(),
                    INVALID_PARAMS,
                    "Invalid tray upload chunk",
                )
            };
            let max_encoded = (DOWNLOAD_CHUNK_BYTES as usize).div_ceil(3) * 4;
            if size > MAX_ARTIFACT_BYTES
                || data.len() > max_encoded.div_ceil(BASE64_FRAGMENT_BYTES)
                || data
                    .iter()
                    .any(|part| part.is_empty() || part.len() > BASE64_FRAGMENT_BYTES)
                || data.iter().map(String::len).sum::<usize>() > max_encoded
            {
                return Err(invalid());
            }
            let bytes = STANDARD.decode(data.concat()).map_err(|_| invalid())?;
            let item = new_item(id, &filename, &mime_type, size, TraySource::File);
            let item = tray
                .put_chunk(owner, item, offset, &bytes)
                .await
                .map_err(storage_error)?;
            Ok(json!({"item": item}))
        }
        TrayRequest::Read { id, offset } => {
            let (item, mut bytes) = tray.read(owner, id, offset).await.map_err(storage_error)?;
            if let TraySource::Artifact { session_key, id } = &item.source {
                (_, bytes) = read_source(
                    request,
                    artifacts,
                    sessions,
                    session_key,
                    id,
                    offset,
                    DOWNLOAD_CHUNK_BYTES,
                )
                .await?;
            }
            let encoded = STANDARD.encode(bytes);
            let data = encoded
                .as_bytes()
                .chunks(BASE64_FRAGMENT_BYTES)
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect();
            Ok(json!(TrayChunk {
                filename: item.filename,
                size: item.size,
                offset,
                data
            }))
        }
        TrayRequest::Remove { id } => {
            tray.remove(owner, id).await.map_err(storage_error)?;
            Ok(json!({}))
        }
    }
}

async fn read_source(
    request: &JsonRpcRequest,
    artifacts: &ArtifactStore,
    sessions: &dyn SessionStore,
    raw: &str,
    id: &str,
    offset: u64,
    limit: u64,
) -> Result<(ArtifactRecord, Vec<u8>), JsonRpcResponse> {
    let key = resolve_session(request, raw)?;
    if let Some(response) = deny_unless_visible(request, sessions, &key).await {
        return Err(response);
    }
    artifacts
        .read_chunk(&key.to_key_string(), id, offset, limit)
        .await
        .map_err(|error| {
            let (code, message) = match error {
                ArtifactError::NotFound(_) | ArtifactError::InvalidId(_) => {
                    (RESOURCE_NOT_FOUND, "Artifact not found")
                }
                ArtifactError::InvalidOffset => {
                    (INVALID_PARAMS, "Artifact offset is outside the file")
                }
                _ => {
                    tracing::warn!(%error, "Workspace tray source read error");
                    (INTERNAL_ERROR, "Artifact could not be read")
                }
            };
            JsonRpcResponse::error(request.id.clone(), code, message)
        })
}
