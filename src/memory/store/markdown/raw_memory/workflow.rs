//! Publish a complete filtered event in one transaction. Chunk IDs remain after
//! deletion as a metadata-only fence, including against delayed single-row writes.
use super::{
    compute_sha256, read_memory, storage_error, write_memory, AlephError, MarkdownSessionStore,
    RawInsert, RawMemory, RawMemorySource,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;

pub(super) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS raw_workflow_deletions(generation TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS raw_workflow_chunks(id TEXT PRIMARY KEY, event_id TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS raw_workflow_event ON raw_workflow_chunks(event_id);",
    )
}

pub(super) fn generation_of(id: &str) -> Option<&str> {
    let (generation, _) = id.strip_prefix("wf:")?.split_once(':')?;
    uuid::Uuid::parse_str(generation).ok()?;
    Some(generation)
}

pub(super) fn deleted(db: &Connection, generation: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM raw_workflow_deletions WHERE generation=?)",
        [generation],
        |r| r.get(0),
    )
}

pub(super) fn mark_deleted(db: &Connection, id: &str) -> rusqlite::Result<()> {
    if let Some(generation) = generation_of(id) {
        db.execute(
            "INSERT OR IGNORE INTO raw_workflow_deletions(generation) VALUES(?)",
            [generation],
        )?;
    }
    Ok(())
}

pub(super) fn recorded(db: &Connection, id: &str) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM raw_workflow_chunks WHERE id=?)",
        [id],
        |r| r.get(0),
    )
}

fn link(db: &Connection, id: &str, event: &str) -> Result<(), AlephError> {
    db.execute(
        "INSERT INTO raw_workflow_chunks(id,event_id) VALUES(?,?)",
        [id, event],
    )
    .map_err(storage_error)?;
    Ok(())
}

pub(super) fn publish(
    db: &mut Connection,
    base: &Path,
    chunks: &[RawMemory],
) -> Result<(), AlephError> {
    let first = chunks
        .first()
        .ok_or_else(|| storage_error("empty workflow event"))?;
    let generation =
        generation_of(&first.id).ok_or_else(|| storage_error("invalid workflow event"))?;
    if !matches!(first.source, RawMemorySource::Delegation { .. })
        || chunks.iter().any(|row| {
            generation_of(&row.id) != Some(generation)
                || row.agent_id != first.agent_id
                || row.session_id != first.session_id
                || row.source != first.source
        })
    {
        return Err(storage_error("inconsistent workflow event"));
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    if deleted(&tx, generation).map_err(storage_error)?
        || recorded(&tx, &first.id).map_err(storage_error)?
    {
        return Ok(());
    }
    // A pre-batch writer may have crashed after publishing only a prefix.
    // Adopt it only when every chunk (including the last marker) matches.
    let mut paths = Vec::new();
    for row in chunks {
        if let Some(path) =
            MarkdownSessionStore::stage_raw(&tx, base, row, RawInsert::Live { ignore: true })?
        {
            paths.push(path);
        } else {
            let file: String = tx
                .query_row(
                    "SELECT file_id FROM raw_memory_index WHERE id=? AND agent_id=?",
                    params![row.id, row.agent_id],
                    |r| r.get(0),
                )
                .map_err(storage_error)?;
            let old = read_memory(base, &row.id, &row.agent_id, &file, false)?;
            if old.session_id != row.session_id
                || old.source != row.source
                || old.content != row.content
            {
                return Err(storage_error("conflicting legacy workflow chunk"));
            }
        }
        link(&tx, &row.id, &first.id)?;
    }
    if !paths.is_empty() && paths.len() != chunks.len() {
        return Err(storage_error("incomplete legacy workflow event"));
    }
    if paths.is_empty() {
        let data: serde_json::Value =
            serde_json::from_str(&first.content).map_err(storage_error)?;
        let tail = legacy_id(first, generation, &data, chunks.len() as u64);
        if indexed(&tx, &tail, &first.agent_id)? {
            return Err(storage_error("unexpected legacy workflow tail"));
        }
    }
    for (i, (path, row)) in paths.iter().zip(chunks).enumerate() {
        if let Err(error) = write_memory(path, row) {
            for published in &paths[..i] {
                let _ = std::fs::remove_file(published);
            }
            return Err(error);
        }
    }
    tx.commit().map_err(storage_error)
}

/// Old IDs hash the part number along with the lineage. Derive sibling IDs
/// from the authenticated owner's record only when deleting a pre-batch event.
pub(super) fn deletion_group(
    db: &Connection,
    base: &Path,
    id: &str,
    agent: &str,
    file: &str,
) -> Result<Option<String>, AlephError> {
    let Some(generation) = generation_of(id) else {
        return Ok(None);
    };
    let event = db
        .query_row(
            "SELECT event_id FROM raw_workflow_chunks WHERE id=?",
            [id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(storage_error)?;
    if event.is_some() || deleted(db, generation).map_err(storage_error)? {
        // A generation erased by an old build may already lack arbitrary
        // siblings. Its surviving unlinked rows must still be removable.
        return Ok(event);
    }
    let raw = read_memory(base, id, agent, file, false)?;
    if !matches!(raw.source, RawMemorySource::Delegation { .. }) {
        // Preserve the existing generation fence for non-event records.
        return Ok(None);
    }
    let data: serde_json::Value = serde_json::from_str(&raw.content).map_err(storage_error)?;
    let part = data["part"]
        .as_u64()
        .ok_or_else(|| storage_error("missing workflow part"))?;
    let chunk_id = |n| legacy_id(&raw, generation, &data, n);
    if chunk_id(part) != id {
        return Err(storage_error("inconsistent legacy workflow identity"));
    }
    let event = chunk_id(0);
    for n in 0.. {
        let member = chunk_id(n);
        if !indexed(db, &member, agent)? {
            if n <= part {
                return Err(storage_error("missing legacy workflow chunk"));
            }
            break;
        }
        link(db, &member, &event)?;
    }
    Ok(Some(event))
}

fn indexed(db: &Connection, id: &str, agent: &str) -> Result<bool, AlephError> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM raw_memory_index WHERE id=? AND agent_id=?)",
        params![id, agent],
        |r| r.get(0),
    )
    .map_err(storage_error)
}

// Match the original Lineage::chunk_id key exactly, including the scoped owner.
fn legacy_id(raw: &RawMemory, generation: &str, data: &serde_json::Value, n: u64) -> String {
    let key = serde_json::json!([
        raw.session_id,
        raw.agent_id,
        data["run"],
        data["dispatch"],
        data["step"],
        data["attempt"],
        data["parent"],
        data["child"],
        data["seq"],
        n
    ]);
    format!(
        "wf:{generation}:{}",
        compute_sha256(key.to_string().as_bytes())
    )
}

#[cfg(test)]
mod tests;
