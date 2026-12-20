//! A tool's recovery footer is untrusted model text. Store only a digest in
//! the event and reconstruct the address from the registered child and call.
use super::*;
use crate::tools::result_store::{global_tool_result_store, ToolResultStore};
use sha2::{Digest, Sha256};

fn digest(info: &store::Lineage, call: &str, body: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(json!([info.generation, info.child, info.turn, call]).to_string());
    hash.update(body.as_bytes());
    hex::encode(hash.finalize())
}

pub(super) fn persist(
    store: &Arc<ToolResultStore>,
    info: &store::Lineage,
    call: &str,
    text: &str,
) -> Option<String> {
    persist_redacted(store, info, call, &super::redact_tool_text(text))
}

fn persist_redacted(
    store: &Arc<ToolResultStore>,
    info: &store::Lineage,
    call: &str,
    body: &str,
) -> Option<String> {
    let reference = digest(info, call, body);
    let scoped = ToolResultStore::for_session(store, info.child.clone());
    // Do not index this archive-only copy or publish its path to the model.
    scoped.persist(&reference, "workflow", body)?;
    Some(reference)
}

pub(super) fn read(
    store: &Arc<ToolResultStore>,
    info: &store::Lineage,
    call: &str,
    reference: &str,
) -> Result<String> {
    if reference.len() != 64 || !reference.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AlephError::other("invalid workflow result reference"));
    }
    let scoped = ToolResultStore::for_session(store, info.child.clone());
    let body = scoped
        .read_call_blob(&scoped.blob_path(reference, "workflow"), reference)
        .map_err(|_| AlephError::other("workflow result unavailable"))?;
    if digest(info, call, &body) != reference {
        return Err(AlephError::other("workflow result verification failed"));
    }
    Ok(body)
}

pub(crate) async fn retain(
    service: &dyn SessionService,
    child: &SessionId,
    turn: uuid::Uuid,
    call: &str,
    text: &str,
) -> Option<String> {
    retain_with(service, child, turn, |store, info| {
        persist(store, info, call, text)
    })
    .await
}

/// A memo hit keeps the model preview, but its archive copy must verify under
/// its own call ID. Only copy the verified, already redacted source body.
pub(crate) async fn rebind(
    service: &dyn SessionService,
    child: &SessionId,
    turn: uuid::Uuid,
    source: &str,
    call: &str,
    reference: Option<&str>,
) -> Option<String> {
    let reference = reference?;
    retain_with(service, child, turn, |store, info| {
        let body = read(store, info, source, reference).ok()?;
        persist_redacted(store, info, call, &body)
    })
    .await
}

/// Only the host session can authorize a receipt. A storage failure must not
/// look like an inline result, or replay would mark a truncated event saved.
async fn retain_with(
    service: &dyn SessionService,
    child: &SessionId,
    turn: uuid::Uuid,
    write: impl FnOnce(&Arc<ToolResultStore>, &store::Lineage) -> Option<String>,
) -> Option<String> {
    let archive = WorkflowArchive::get(service)?;
    if !archive.contains(child) || !(archive.enabled)().await {
        return None;
    }
    let Ok(db) = archive.database() else {
        return Some("unavailable".into());
    };
    let info = match store::lineage(&*db.lock().await, &child.to_key_string()) {
        Ok(Some(info)) => info,
        _ => return Some("unavailable".into()),
    };
    if !info.enabled || info.deleted || info.turn != turn.to_string() {
        return None;
    }
    let Some(writer) = service.raw_memory_writer() else {
        return Some("unavailable".into());
    };
    match writer.workflow_deleted(&info.generation).await {
        Ok(false) => {}
        Ok(true) => return None,
        Err(_) => return Some("unavailable".into()),
    }
    let reference = global_tool_result_store().and_then(|store| write(&store, &info));
    Some(reference.unwrap_or_else(|| "unavailable".into()))
}
