//! Markdown-backed raw memories with a metadata-only SQLite work index.
//!
//! Raw bodies are read from Markdown on every lookup, including search.
//! Processing state is authoritative in `raw_memory_index`, not frontmatter.

use std::io::Write;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use rusqlite::{
    params, params_from_iter, types::Value, Connection, OptionalExtension, TransactionBehavior,
};

use crate::error::AlephError;
use crate::memory::store::raw_memory::{
    is_correction_path, CorrectionStatusCursor, RawDashboardPage, RawMemory, RawMemorySource,
    RawMemoryStore, RawSourceKey, SequencedCorrection,
};

use super::utils::compute_sha256;
use super::MarkdownSessionStore;

mod workflow;

fn storage_error(error: impl std::fmt::Display) -> AlephError {
    AlephError::other(format!("Markdown raw memory: {error}"))
}

// A NULL activation sequence means a legacy status read, before activation.
const CORRECTION_IS_PENDING: &str = "seq.seq > ?2 AND COALESCE(NOT seq.legacy_distilled, (?3 IS NULL OR (?4 IS NOT NULL AND seq.seq > ?4) OR raw.created_at > ?3))";

fn correction_fence(
    conn: &Connection,
    corpus: &str,
) -> Result<Option<(i64, Option<i64>)>, AlephError> {
    conn.query_row(
        "SELECT activation_seq, legacy_watermark FROM raw_correction_fences WHERE agent_id = ?1",
        [corpus],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(storage_error)
}

/// Neither caller-controlled agent IDs nor record IDs become path components.
/// A fresh file UUID also prevents failed writes from clobbering earlier bodies.
fn memory_file(base: &Path, agent: &str, file_id: &str) -> Result<PathBuf, AlephError> {
    let file_id = uuid::Uuid::parse_str(file_id).map_err(storage_error)?;
    Ok(base
        .join("raw/memories")
        .join(compute_sha256(agent.as_bytes()))
        .join(format!("{}.md", file_id.simple())))
}

/// Stable tombstones survive process termination and are never dropped as temps.
fn recovery_file(base: &Path, file_id: &str) -> Result<PathBuf, AlephError> {
    let file_id = uuid::Uuid::parse_str(file_id).map_err(storage_error)?;
    Ok(base
        .join("raw/recovery")
        .join(format!("{}.md", file_id.simple())))
}

fn recover_raw_deletions(db: &mut Connection, base: &Path) -> Result<(), AlephError> {
    // Coordinate with deletion/publication in every store instance, not just
    // this connection. SQLite has already rolled back interrupted transactions.
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let entries = match std::fs::read_dir(base.join("raw/recovery")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(storage_error(error)),
    };
    for entry in entries {
        let entry = entry.map_err(storage_error)?;
        let backup = entry.path();
        if !entry.file_type().map_err(storage_error)?.is_file()
            || backup.extension().and_then(|ext| ext.to_str()) != Some("md")
        {
            continue;
        }
        let Some(file_id) = backup
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| uuid::Uuid::parse_str(stem).ok())
        else {
            continue;
        };
        let file_id = file_id.to_string();
        let agent: Option<String> = tx
            .query_row(
                "SELECT agent_id FROM raw_memory_index WHERE file_id = ?1",
                [&file_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)?;
        if let Some(agent) = agent {
            let path = memory_file(base, &agent, &file_id)?;
            // Never replace an existing body; the index's owner determines the
            // destination, not caller-controlled IDs or tombstone metadata.
            if !path.try_exists().map_err(storage_error)? {
                std::fs::create_dir_all(
                    path.parent()
                        .ok_or_else(|| storage_error("missing raw directory"))?,
                )
                .map_err(storage_error)?;
                std::fs::rename(&backup, &path).map_err(storage_error)?;
                continue;
            }
        }
        // The deletion committed, or a previous recovery already restored it.
        std::fs::remove_file(&backup).map_err(storage_error)?;
    }
    tx.commit().map_err(storage_error)?;
    Ok(())
}

fn write_memory(path: &Path, raw: &RawMemory) -> Result<(), AlephError> {
    // Reuse the wire shape without duplicating RawMemory's metadata schema.
    // Content stays exclusively in the body; mutable work state stays in SQLite.
    let mut metadata = serde_json::to_value(raw).map_err(storage_error)?;
    let fields = metadata
        .as_object_mut()
        .ok_or_else(|| storage_error("invalid raw metadata"))?;
    fields.remove("content");
    fields.remove("is_processed");
    let header = crate::yaml::to_string(&metadata).map_err(storage_error)?;
    let parent = path
        .parent()
        .ok_or_else(|| storage_error("missing raw directory"))?;
    std::fs::create_dir_all(parent).map_err(storage_error)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(storage_error)?;
    write!(temp, "---\n{header}---\n{}", raw.content).map_err(storage_error)?;
    temp.as_file().sync_all().map_err(storage_error)?;
    // Atomic publication, including on Windows; never replace another writer.
    temp.persist_noclobber(path).map_err(storage_error)?;
    Ok(())
}

fn read_memory(
    base: &Path,
    id: &str,
    agent: &str,
    file_id: &str,
    processed: bool,
) -> Result<RawMemory, AlephError> {
    let path = memory_file(base, agent, file_id)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| storage_error(format!("read {}: {e}", path.display())))?;
    let (header, body) =
        crate::memory::markdown_frontmatter::split_frontmatter(&text).map_err(|error| {
            storage_error(format!(
                "invalid frontmatter in {}: {error:?}",
                path.display()
            ))
        })?;
    let mut metadata: serde_json::Value = crate::yaml::from_str(header).map_err(storage_error)?;
    let fields = metadata
        .as_object_mut()
        .ok_or_else(|| storage_error("invalid raw metadata"))?;
    fields.insert("content".into(), serde_json::Value::String(body.into()));
    fields.insert("is_processed".into(), serde_json::Value::Bool(processed));
    let raw: RawMemory = serde_json::from_value(metadata).map_err(storage_error)?;
    if raw.id != id || raw.agent_id != agent {
        return Err(storage_error(format!(
            "identity mismatch in {}",
            path.display()
        )));
    }
    Ok(raw)
}

/// Shared dashboard predicate; bodies never enter the derived work index.
fn dashboard_filter(
    agents: Option<&[String]>,
    query: Option<&str>,
) -> (String, Vec<Value>, Option<String>) {
    let mut predicate = "source != 'tool_invocation'".to_string();
    let mut values = Vec::new();
    if let Some(agents) = agents {
        predicate.push_str(" AND agent_id IN (SELECT value FROM json_each(?1))");
        let serialized = serde_json::to_string(agents).unwrap_or_else(|_| "[]".to_string());
        values.push(serialized.into());
    }
    let needle = query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_ascii_lowercase);
    (predicate, values, needle)
}

fn verify_import_target(
    tx: &Connection,
    base: &Path,
    raw: &RawMemory,
    legacy_distilled: Option<bool>,
) -> Result<bool, AlephError> {
    let mut statement = tx
        .prepare(
            "SELECT raw.agent_id, raw.file_id, raw.is_processed, raw.session_id, raw.path,
                    raw.source, raw.created_at, seq.legacy_distilled
             FROM raw_memory_index AS raw
             LEFT JOIN raw_correction_sequence AS seq ON seq.raw_id = raw.id
             WHERE raw.id = ?1",
        )
        .map_err(storage_error)?;
    let mut rows = statement.query([&raw.id]).map_err(storage_error)?;
    let existing = rows.next().map_err(storage_error)?;
    if let Some(row) = existing {
        let agent: String = row.get(0).map_err(storage_error)?;
        let file_id: String = row.get(1).map_err(storage_error)?;
        let processed: bool = row.get(2).map_err(storage_error)?;
        let session: Option<String> = row.get(3).map_err(storage_error)?;
        let path: Option<String> = row.get(4).map_err(storage_error)?;
        let source: String = row.get(5).map_err(storage_error)?;
        let created_at: i64 = row.get(6).map_err(storage_error)?;
        let target_distilled: Option<bool> = row.get(7).map_err(storage_error)?;
        if target_distilled != legacy_distilled {
            return Err(storage_error(
                "existing Raw ID has different historical correction state",
            ));
        }
        let target = read_memory(base, &raw.id, &agent, &file_id, processed).map_err(|_| {
            storage_error("existing Raw document is unreadable or has mismatched identity")
        })?;
        if target.session_id != session
            || target.path != path
            || target.source.as_str() != source
            || target.created_at != created_at
        {
            return Err(storage_error("Raw index and document metadata disagree"));
        }
        if target.agent_id != raw.agent_id
            || target.session_id != raw.session_id
            || target.path != raw.path
            || target.source != raw.source
            || target.created_at != raw.created_at
            || target.content != raw.content
            || target.attachment_text != raw.attachment_text
            || target.source_keys != raw.source_keys
            || target.source_spans != raw.source_spans
            || (raw.is_processed && !processed)
        {
            return Err(storage_error("existing Raw ID has different data"));
        }
    }
    if let Some(path) = &raw.path {
        let path_conflict: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM raw_memory_index WHERE agent_id = ?1 AND path = ?2 AND id != ?3)",
            params![raw.agent_id, path, raw.id],
            |row| row.get(0),
        ).map_err(storage_error)?;
        if path_conflict {
            return Err(storage_error(
                "Raw path already belongs to a different ID in this partition",
            ));
        }
    }
    Ok(existing.is_some())
}

#[derive(Clone, Copy)]
enum RawInsert {
    Live { ignore: bool },
    Legacy { distilled: Option<bool> },
    Filtered,
}

enum InsertOutcome {
    Written,
    Ignored,
    Refilter(Vec<usize>),
}

/// A claim is deliberately not a foreign key to the ephemeral queue. Neither
/// processing nor user deletion should make a previously seen fact new again.
fn claim_sources(
    tx: &rusqlite::Transaction<'_>,
    raw: &RawMemory,
) -> Result<Vec<usize>, AlephError> {
    if !raw.source_spans.is_empty() && !raw.valid_source_spans() {
        return Err(storage_error("invalid capture source spans"));
    }
    if raw.source_keys.is_empty() {
        return Ok(Vec::new());
    }
    let mut insert = tx
        .prepare_cached(
            "INSERT INTO raw_source_claims(digest) VALUES (?1) ON CONFLICT(digest) DO NOTHING",
        )
        .map_err(storage_error)?;
    let mut claimed = Vec::new();
    for (i, key) in raw.source_keys.iter().enumerate() {
        if raw.session_id.as_ref() != Some(&key.session)
            || key.session.is_empty()
            || key.branch.is_empty()
            || key.seq == 0
        {
            return Err(storage_error("invalid capture source identity"));
        }
        let identity = serde_json::to_vec(&(
            "raw-source-v1",
            &raw.agent_id,
            &key.session,
            &key.branch,
            key.seq,
        ))
        .map_err(storage_error)?;
        if insert
            .execute([compute_sha256(&identity)])
            .map_err(storage_error)?
            == 0
        {
            claimed.push(i);
        }
    }
    Ok(claimed)
}

impl MarkdownSessionStore {
    pub(super) async fn recover_raw_deletions(&self) -> Result<(), AlephError> {
        self.with_raw_db(|db, base| {
            workflow::migrate(db).map_err(storage_error)?;
            recover_raw_deletions(db, base)
        })
        .await
    }

    /// Keep synchronous SQLite/filesystem I/O off the async executor. A write's
    /// transaction and file publication finish together even if its caller drops.
    async fn with_raw_db<T, F>(&self, operation: F) -> Result<T, AlephError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection, &Path) -> Result<T, AlephError> + Send + 'static,
    {
        let db = self.db.clone();
        let base = self.base_dir.clone();
        tokio::task::spawn_blocking(move || operation(&mut db.blocking_lock(), &base))
            .await
            .map_err(storage_error)?
    }

    pub async fn import_legacy_raw(
        &self,
        raw: &RawMemory,
        legacy_distilled: Option<bool>,
    ) -> Result<bool, AlephError> {
        let is_correction = raw.path.as_deref().is_some_and(is_correction_path);
        if is_correction != legacy_distilled.is_some() {
            return Err(storage_error(
                "legacy correction status does not match the Raw path",
            ));
        }
        self.insert_markdown_raw(
            raw,
            RawInsert::Legacy {
                distilled: legacy_distilled,
            },
        )
        .await
        .map(|outcome| matches!(outcome, InsertOutcome::Written))
    }

    async fn insert_markdown_raw(
        &self,
        raw: &RawMemory,
        mode: RawInsert,
    ) -> Result<InsertOutcome, AlephError> {
        let mut raw = raw.clone();
        self.with_raw_db(move |db, base| {
            // Serializes first-writer-wins across independent store instances,
            // not just tasks sharing the same in-process mutex.
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_error)?;
            if let Some(generation) = workflow::generation_of(&raw.id) {
                if workflow::deleted(&tx, generation).map_err(storage_error)?
                    || workflow::recorded(&tx, &raw.id).map_err(storage_error)?
                {
                    return Ok(InsertOutcome::Ignored);
                }
            }
            if let RawInsert::Legacy { distilled } = mode {
                if verify_import_target(&tx, base, &raw, distilled)? {
                    return Ok(InsertOutcome::Ignored);
                }
            }
            let claimed = claim_sources(&tx, &raw)?;
            if !claimed.is_empty() {
                match mode {
                    // Dropping the transaction releases even the new claims.
                    // No plugin runs under a database lock.
                    RawInsert::Filtered => return Ok(InsertOutcome::Refilter(claimed)),
                    RawInsert::Legacy { .. } => {
                        return Err(storage_error("import overlaps captured sources"))
                    }
                    RawInsert::Live { .. } => {
                        let Some(unseen) = raw.without_claimed_lines(&claimed)? else {
                            return Ok(InsertOutcome::Ignored);
                        };
                        raw = unseen;
                    }
                }
            }
            let Some(path) = Self::stage_raw(&tx, base, &raw, mode)? else {
                return Ok(InsertOutcome::Ignored);
            };
            if !raw.source_keys.is_empty() {
                tx.execute(
                    "INSERT INTO raw_source_evidence(agent_id, raw_id, source_keys) VALUES (?1, ?2, ?3)",
                    params![raw.agent_id, raw.id, serde_json::to_string(&raw.source_keys).map_err(storage_error)?],
                ).map_err(storage_error)?;
            }
            write_memory(&path, &raw)?;
            // Only publish the index after the complete Markdown file exists.
            // A crash/commit failure can leave an unindexed file, never a
            // committed reference to a partially written body.
            tx.commit().map_err(storage_error)?;
            Ok(InsertOutcome::Written)
        })
        .await
    }

    fn stage_raw(
        tx: &Connection,
        base: &Path,
        raw: &RawMemory,
        mode: RawInsert,
    ) -> Result<Option<PathBuf>, AlephError> {
        let file_id = uuid::Uuid::new_v4().to_string();
        let sql = if matches!(mode, RawInsert::Live { ignore: true }) {
            "INSERT OR IGNORE INTO raw_memory_index
                 (id, file_id, agent_id, session_id, path, source, is_processed, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
        } else {
            "INSERT INTO raw_memory_index
                 (id, file_id, agent_id, session_id, path, source, is_processed, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
        };
        let inserted = tx
            .execute(
                sql,
                params![
                    raw.id,
                    file_id,
                    raw.agent_id,
                    raw.session_id,
                    raw.path,
                    raw.source.as_str(),
                    raw.is_processed,
                    raw.created_at
                ],
            )
            .map_err(storage_error)?;
        if inserted == 0 {
            return Ok(None);
        }
        if let RawInsert::Legacy {
            distilled: Some(distilled),
        } = mode
        {
            let updated = tx
                .execute(
                    "UPDATE raw_correction_sequence SET legacy_distilled = ?1 WHERE raw_id = ?2",
                    params![distilled, raw.id],
                )
                .map_err(storage_error)?;
            if updated != 1 {
                return Err(storage_error("missing sequence for imported correction"));
            }
        }
        memory_file(base, &raw.agent_id, &file_id).map(Some)
    }

    /// Predicates are internal SQL constants; all caller input is bound data.
    /// Search streams newest-first files until enough actual body matches exist,
    /// rather than filtering an oldest-first, already-limited candidate window.
    async fn query_markdown_raw(
        &self,
        predicate: &str,
        mut values: Vec<Value>,
        newest_first: bool,
        limit: usize,
        needle: Option<String>,
    ) -> Result<Vec<RawMemory>, AlephError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let order = if newest_first { "DESC" } else { "ASC" };
        let mut sql = format!(
            "SELECT id, agent_id, file_id, is_processed FROM raw_memory_index WHERE {predicate} ORDER BY created_at {order}, rowid {order}"
        );
        if needle.is_none() {
            sql.push_str(" LIMIT ?");
            values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
        }
        self.with_raw_db(move |db, base| {
            // Serialize indexed file reads against deletion in other store instances.
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_error)?;
            let mut stmt = tx.prepare(&sql).map_err(storage_error)?;
            let mut rows = stmt
                .query(params_from_iter(values))
                .map_err(storage_error)?;
            let mut results = Vec::new();
            while let Some(row) = rows.next().map_err(storage_error)? {
                let id: String = row.get(0).map_err(storage_error)?;
                let agent: String = row.get(1).map_err(storage_error)?;
                let file_id: String = row.get(2).map_err(storage_error)?;
                let processed: bool = row.get(3).map_err(storage_error)?;
                let raw = match read_memory(base, &id, &agent, &file_id, processed) {
                    Ok(raw) => raw,
                    Err(error) if needle.is_some() => {
                        tracing::warn!(raw_id = %id, %error, "Skipping unreadable Raw document in path search");
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                if needle
                    .as_ref()
                    .is_some_and(|needle| !raw.content.to_ascii_lowercase().contains(needle))
                {
                    continue;
                }
                results.push(raw);
                if results.len() == limit {
                    break;
                }
            }
            Ok(results)
        })
        .await
    }
}

// Live documents take precedence. After queue cleanup a bare ID can only
// authorize deletion if the retained evidence has one unambiguous owner.
fn deletion_owner(db: &Connection, id: &str) -> Result<Option<String>, AlephError> {
    db.query_row(
        "SELECT COALESCE(
            (SELECT agent_id FROM raw_memory_index WHERE id = ?1),
            (SELECT MIN(agent_id) FROM raw_source_evidence WHERE raw_id = ?1 HAVING COUNT(*) = 1)
         )",
        [id],
        |r| r.get(0),
    )
    .map_err(storage_error)
}

#[async_trait]
impl RawMemoryStore for MarkdownSessionStore {
    fn workflow_link(&self) -> Option<&crate::memory::store::raw_memory::WorkflowMemoryLink> {
        Some(&self.workflow_link)
    }
    async fn raw_dashboard_page(
        &self,
        agent_ids: Option<&[String]>,
        query: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> Result<RawDashboardPage, AlephError> {
        let (predicate, mut values, needle) = dashboard_filter(agent_ids, query);
        let offset = i64::try_from(offset).unwrap_or(i64::MAX);
        self.with_raw_db(move |db, base| {
            // Hold the writer lock through both the index and Markdown reads.
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_error)?;
            let mut page = RawDashboardPage {
                memories: Vec::new(),
                total: 0,
            };
            let browse = needle.is_none();
            if browse {
                page.total = tx
                    .query_row(
                        &format!("SELECT COUNT(*) FROM raw_memory_index WHERE {predicate}"),
                        params_from_iter(&values),
                        |row| row.get(0),
                    )
                    .map_err(storage_error)?;
                if limit == 0 || offset >= page.total {
                    return Ok(page);
                }
            }

            let mut sql = format!(
                "SELECT id, agent_id, file_id, is_processed FROM raw_memory_index WHERE {predicate}"
            );
            if limit > 0 {
                // Preserve insertion order for equal timestamps.
                sql.push_str(" ORDER BY created_at DESC, rowid ASC");
            }
            if browse {
                sql.push_str(" LIMIT ? OFFSET ?");
                values.extend([
                    Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)),
                    Value::Integer(offset),
                ]);
            }

            let mut statement = tx.prepare(&sql).map_err(storage_error)?;
            let mut rows = statement
                .query(params_from_iter(values))
                .map_err(storage_error)?;
            while let Some(row) = rows.next().map_err(storage_error)? {
                let id: String = row.get(0).map_err(storage_error)?;
                let agent: String = row.get(1).map_err(storage_error)?;
                let file_id: String = row.get(2).map_err(storage_error)?;
                let processed: bool = row.get(3).map_err(storage_error)?;
                let raw = read_memory(base, &id, &agent, &file_id, processed)?;
                if let Some(needle) = &needle {
                    if !raw.content.to_ascii_lowercase().contains(needle) {
                        continue;
                    }
                    let match_index = page.total;
                    page.total += 1;
                    if match_index < offset || page.memories.len() == limit {
                        continue;
                    }
                }
                page.memories.push(raw);
            }
            Ok(page)
        })
        .await
    }

    async fn raw_dashboard_count(
        &self,
        agents: Option<&[String]>,
        query: Option<&str>,
    ) -> Result<i64, AlephError> {
        Ok(self.raw_dashboard_page(agents, query, 0, 0).await?.total)
    }

    async fn raw_owner(&self, id: &str) -> Result<Option<String>, AlephError> {
        let id = id.to_owned();
        self.with_raw_db(move |db, _| deletion_owner(db, &id)).await
    }

    async fn remove_raw(&self, id: &str, agent_id: &str) -> Result<bool, AlephError> {
        let id = id.to_owned();
        let agent = agent_id.to_owned();
        let (removed, generation) = self.with_raw_db(move |db, base| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_error)?;
            let file_id: Option<String> = tx
                .query_row(
                    "SELECT file_id FROM raw_memory_index WHERE id = ?1 AND agent_id = ?2",
                    params![id, agent],
                    |r| r.get(0),
                )
                .optional()
                .map_err(storage_error)?;
            let Some(file_id) = file_id else {
                // Recheck under the same lock as deletion. A replacement in a
                // different partition cannot inherit the previous admission.
                if deletion_owner(&tx, &id)?.as_deref() != Some(agent.as_str()) {
                    return Ok((false, None));
                }
                let removed = tx.execute(
                    "DELETE FROM raw_source_evidence WHERE agent_id = ?1 AND raw_id = ?2",
                    params![agent, id],
                ).map_err(storage_error)?;
                tx.commit().map_err(storage_error)?;
                return Ok((removed == 1, None));
            };
            let event = workflow::deletion_group(&tx, base, &id, &agent, &file_id)?;
            let mut generation = None;
            let files = if let Some(event) = event {
                // Keep the links as tombstones. Only this owner's index rows can be removed.
                let mut stmt = tx.prepare(
                    "DELETE FROM raw_memory_index WHERE agent_id=? AND id IN
                     (SELECT id FROM raw_workflow_chunks WHERE event_id=?) RETURNING file_id"
                ).map_err(storage_error)?;
                let rows = stmt.query_map(params![agent, event], |r| r.get::<_, String>(0))
                    .map_err(storage_error)?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map_err(storage_error)?
            } else {
                workflow::mark_deleted(&tx, &id).map_err(storage_error)?;
                generation = workflow::generation_of(&id).map(str::to_owned);
                tx.execute(
                    "DELETE FROM raw_memory_index WHERE id = ?1 AND agent_id = ?2",
                    params![id, agent],
                ).map_err(storage_error)?;
                vec![file_id]
            };
            std::fs::create_dir_all(base.join("raw/recovery")).map_err(storage_error)?;
            let mut moves = Vec::new();
            for file in files {
                let path = memory_file(base, &agent, &file)?;
                let backup = recovery_file(base, &file)?;
                if backup.try_exists().map_err(storage_error)? {
                    return Err(storage_error("raw deletion recovery pending; reopen store"));
                }
                moves.push((path, backup));
            }
            // Explicit user deletion also forgets the readable identity. The
            // opaque claim remains so replay cannot restore the deleted row.
            tx.execute("DELETE FROM raw_source_evidence WHERE agent_id = ?1 AND raw_id = ?2",
                params![agent, id]).map_err(storage_error)?;
            // Drop or commit the transaction before reacquiring the write lock for
            // recovery. A failure on a later file must restore every earlier move.
            let publish = || -> Result<(), AlephError> {
                for (path, backup) in &moves {
                    std::fs::rename(path, backup).map_err(storage_error)?;
                }
                tx.commit().map_err(storage_error)
            };
            if let Err(error) = publish() {
                recover_raw_deletions(db, base).map_err(|restore| {
                    storage_error(format!(
                        "delete failed: {error}; file restoration failed: {restore}"
                    ))
                })?;
                return Err(error);
            }
            for (_, backup) in moves {
                if let Err(error) = std::fs::remove_file(&backup) {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(path = %backup.display(), %error, "Raw deletion cleanup deferred");
                    }
                }
            }
            Ok((true, generation))
        })
        .await?;
        if removed {
            if let (Some(generation), Some(observer)) = (generation, self.workflow_observer()) {
                // A crash here is safe. Startup replay reads the committed tombstone first.
                if let Err(error) = observer.deleted(&generation).await {
                    tracing::warn!(%error, "Workflow deletion status deferred");
                }
            }
        }
        Ok(removed)
    }

    async fn workflow_deleted(&self, generation: &str) -> Result<bool, AlephError> {
        let generation = generation.to_owned();
        self.with_raw_db(move |db, _| workflow::deleted(db, &generation).map_err(storage_error))
            .await
    }

    async fn workflow_event_recorded(&self, event: &str) -> Result<bool, AlephError> {
        let event = event.to_owned();
        self.with_raw_db(move |db, _| workflow::recorded(db, &event).map_err(storage_error))
            .await
    }

    async fn insert_workflow_event(&self, chunks: Vec<RawMemory>) -> Result<(), AlephError> {
        self.with_raw_db(move |db, base| workflow::publish(db, base, &chunks))
            .await
    }

    async fn insert_raw_memory(&self, raw: &RawMemory) -> Result<(), AlephError> {
        self.insert_markdown_raw(raw, RawInsert::Live { ignore: false })
            .await
            .map(|_| ())
    }

    async fn source_keys_for_raw_ids(
        &self,
        agent_id: &str,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, Vec<RawSourceKey>>, AlephError> {
        if ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let agent = agent_id.to_owned();
        let ids = serde_json::to_string(ids).map_err(storage_error)?;
        self.with_raw_db(move |db, _| {
            let mut stmt = db.prepare_cached(
                "SELECT raw_id, source_keys FROM raw_source_evidence WHERE agent_id = ?1 AND raw_id IN (SELECT value FROM json_each(?2))"
            ).map_err(storage_error)?;
            let mut rows = stmt.query(params![agent, ids]).map_err(storage_error)?;
            let mut keys = std::collections::HashMap::new();
            while let Some(row) = rows.next().map_err(storage_error)? {
                let json: String = row.get(1).map_err(storage_error)?;
                keys.insert(row.get(0).map_err(storage_error)?, serde_json::from_str(&json).map_err(storage_error)?);
            }
            Ok(keys)
        }).await
    }

    async fn try_insert_captured(&self, raw: &RawMemory) -> Result<Vec<usize>, AlephError> {
        match self.insert_markdown_raw(raw, RawInsert::Filtered).await? {
            InsertOutcome::Refilter(claimed) => Ok(claimed),
            InsertOutcome::Written | InsertOutcome::Ignored => Ok(Vec::new()),
        }
    }

    async fn insert_raw_memory_or_ignore(&self, raw: &RawMemory) -> Result<(), AlephError> {
        self.insert_markdown_raw(raw, RawInsert::Live { ignore: true })
            .await
            .map(|_| ())
    }

    async fn get_unprocessed_raw_memories(
        &self,
        agent_id: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        self.query_markdown_raw(
            "agent_id = ?1 AND is_processed = 0",
            vec![agent_id.to_owned().into()],
            false,
            limit,
            None,
        )
        .await
    }

    async fn mark_raw_as_processed(&self, ids: &[String]) -> Result<usize, AlephError> {
        if ids.is_empty() {
            return Ok(0);
        }
        // json_each avoids SQLite's host-parameter cap and deduplicates IDs
        // within one atomic UPDATE, even for large compression batches.
        let ids = serde_json::to_string(ids).map_err(storage_error)?;
        self.with_raw_db(move |db, _| {
            db.execute("UPDATE raw_memory_index SET is_processed = 1 WHERE id IN (SELECT value FROM json_each(?1))", [ids]).map_err(storage_error)
        }).await
    }

    async fn count_unprocessed(&self, agent_id: &str) -> Result<usize, AlephError> {
        let agent = agent_id.to_owned();
        self.with_raw_db(move |db, _| {
            db.query_row(
                "SELECT count(*) FROM raw_memory_index WHERE agent_id = ?1 AND is_processed = 0",
                [agent],
                |row| row.get::<_, i64>(0),
            )
            .map(|n| n as usize)
            .map_err(storage_error)
        })
        .await
    }

    async fn unprocessed_agent_ids(&self) -> Result<Vec<String>, AlephError> {
        self.with_raw_db(|db, _| {
            let mut stmt = db.prepare("SELECT DISTINCT agent_id FROM raw_memory_index WHERE is_processed = 0 ORDER BY agent_id ASC").map_err(storage_error)?;
            let rows = stmt.query_map([], |row| row.get(0)).map_err(storage_error)?;
            rows.collect::<Result<Vec<String>, _>>().map_err(storage_error)
        }).await
    }

    async fn get_raw_by_path_prefix(
        &self,
        path_prefix: &str,
        agent_id: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        // substr + NOCASE matches SQLite LIKE's ASCII folding without giving
        // percent, underscore, or backslash any wildcard meaning.
        self.query_markdown_raw(
            "agent_id = ?1 AND substr(path, 1, length(?2)) = ?2 COLLATE NOCASE",
            vec![agent_id.to_owned().into(), path_prefix.to_owned().into()],
            false,
            limit,
            None,
        )
        .await
    }

    async fn get_raw_by_path_prefix_since(
        &self,
        path_prefix: &str,
        agent_id: &str,
        since_created_at: i64,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        self.query_markdown_raw(
            "agent_id = ?1 AND substr(path, 1, length(?2)) = ?2 COLLATE NOCASE AND created_at > ?3",
            vec![
                agent_id.to_owned().into(),
                path_prefix.to_owned().into(),
                since_created_at.into(),
            ],
            false,
            limit,
            None,
        )
        .await
    }

    async fn activate_correction_feed(
        &self,
        agent_id: &str,
        legacy_watermark: Option<i64>,
    ) -> Result<(), AlephError> {
        let agent_id = agent_id.to_owned();
        self.with_raw_db(move |db, _| {
            // A single SQLite write statement freezes the mark and append
            // boundary together, including when independent stores race.
            db.execute(
                "INSERT OR IGNORE INTO raw_correction_fences (agent_id, activation_seq, legacy_watermark)
                 SELECT ?1, COALESCE(MAX(seq), 0), ?2 FROM raw_correction_sequence",
                params![agent_id, legacy_watermark],
            )
            .map_err(storage_error)?;
            Ok(())
        })
        .await
    }

    async fn correction_page(
        &self,
        agent_id: &str,
        after_seq: i64,
        limit: usize,
    ) -> Result<Option<Vec<SequencedCorrection>>, AlephError> {
        let agent_id = agent_id.to_owned();
        let limit = i64::try_from(limit).map_err(storage_error)?;
        self.with_raw_db(move |db, base| {
            // Use the same locking discipline as other Markdown reads so a
            // concurrent deletion cannot remove the file during this page.
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage_error)?;
            let Some((activation_seq, legacy_watermark)) = correction_fence(&tx, &agent_id)? else {
                return Ok(None);
            };
            let mut statement = tx
                .prepare(&format!(
                    "SELECT seq.seq, raw.id, raw.file_id, raw.is_processed
                     FROM raw_correction_sequence AS seq
                     JOIN raw_memory_index AS raw ON raw.id = seq.raw_id AND raw.agent_id = seq.agent_id
                     WHERE seq.agent_id = ?1 AND ({CORRECTION_IS_PENDING})
                     ORDER BY seq.seq ASC LIMIT ?5",
                ))
                .map_err(storage_error)?;
            let mut rows = statement
                .query(params![agent_id, after_seq, legacy_watermark, activation_seq, limit])
                .map_err(storage_error)?;
            let mut page = Vec::new();
            while let Some(row) = rows.next().map_err(storage_error)? {
                let seq = row.get(0).map_err(storage_error)?;
                let id: String = row.get(1).map_err(storage_error)?;
                let file_id: String = row.get(2).map_err(storage_error)?;
                let processed = row.get(3).map_err(storage_error)?;
                let raw = read_memory(base, &id, &agent_id, &file_id, processed)?;
                page.push(SequencedCorrection { seq, raw });
            }
            Ok(Some(page))
        })
        .await
    }

    async fn corrections_with_status(
        &self,
        agent_id: &str,
        cursor: CorrectionStatusCursor,
        include_distilled: bool,
        limit: usize,
    ) -> Result<Option<Vec<(RawMemory, bool)>>, AlephError> {
        let agent_id = agent_id.to_owned();
        let limit = i64::try_from(limit).map_err(storage_error)?;
        self.with_raw_db(move |db, base| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage_error)?;
            let fence = correction_fence(&tx, &agent_id)?;
            let (committed_seq, activation_seq, legacy_watermark) = match (fence, cursor) {
                (Some((activation, mark)), CorrectionStatusCursor::Committed(committed)) => {
                    (committed, Some(activation), mark)
                }
                (Some((activation, mark)), CorrectionStatusCursor::Legacy(_)) => {
                    (0, Some(activation), mark)
                }
                (None, CorrectionStatusCursor::Legacy(mark)) => (0, None, mark),
                (None, CorrectionStatusCursor::Committed(0)) => return Ok(None),
                (None, CorrectionStatusCursor::Committed(_)) => {
                    return Err(storage_error("correction feed lost its activation fence"));
                }
            };
            let mut statement = tx.prepare(&format!(
                "WITH status AS (
                    SELECT raw.id, raw.file_id, raw.is_processed, raw.created_at, seq.seq,
                           NOT ({CORRECTION_IS_PENDING}) AS distilled
                    FROM raw_correction_sequence AS seq
                    JOIN raw_memory_index AS raw ON raw.id = seq.raw_id AND raw.agent_id = seq.agent_id
                    WHERE seq.agent_id = ?1
                 )
                 SELECT id, file_id, is_processed, distilled FROM status
                 WHERE ?5 OR NOT distilled ORDER BY created_at DESC, seq DESC LIMIT ?6"
            )).map_err(storage_error)?;
            let mut rows = statement.query(params![agent_id, committed_seq, legacy_watermark, activation_seq, include_distilled, limit]).map_err(storage_error)?;
            let mut result = Vec::new();
            while let Some(row) = rows.next().map_err(storage_error)? {
                let id: String = row.get(0).map_err(storage_error)?;
                let file_id: String = row.get(1).map_err(storage_error)?;
                let processed = row.get(2).map_err(storage_error)?;
                let distilled = row.get(3).map_err(storage_error)?;
                let raw = read_memory(base, &id, &agent_id, &file_id, processed)?;
                result.push((raw, distilled));
            }
            Ok(Some(result))
        }).await
    }

    /// Counts rows under the prefix across every agent partition: a
    /// correction recorded in a project-scoped session lives in that
    /// session's partition, and a per-agent count would not see it.
    async fn count_raw_by_path_prefix_since_all_agents(
        &self,
        path_prefix: &str,
        since_created_at: i64,
    ) -> Result<usize, AlephError> {
        // The closure is `'static`, so the prefix is owned by it rather than
        // borrowed from this frame.
        let path_prefix = path_prefix.to_string();
        self.with_raw_db(move |db, _| {
            let mut stmt = db
                .prepare(
                    "SELECT count(*) FROM raw_memory_index \
                     WHERE substr(path, 1, length(?1)) = ?1 COLLATE NOCASE \
                     AND created_at > ?2",
                )
                .map_err(storage_error)?;
            let n: i64 = stmt
                .query_row(params![&path_prefix, since_created_at], |row| row.get(0))
                .map_err(storage_error)?;
            Ok(n.max(0) as usize)
        })
        .await
    }

    async fn search_raw_by_path_prefix(
        &self,
        path_prefix: &str,
        agent_id: &str,
        needle: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        self.query_markdown_raw(
            "agent_id = ?1 AND substr(path, 1, length(?2)) = ?2 COLLATE NOCASE",
            vec![agent_id.to_owned().into(), path_prefix.to_owned().into()],
            true,
            limit,
            Some(needle.to_ascii_lowercase()),
        )
        .await
    }

    async fn find_by_path(
        &self,
        path: &str,
        agent_id: &str,
    ) -> Result<Option<RawMemory>, AlephError> {
        Ok(self
            .query_markdown_raw(
                "agent_id = ?1 AND path = ?2",
                vec![agent_id.to_owned().into(), path.to_owned().into()],
                false,
                1,
                None,
            )
            .await?
            .into_iter()
            .next())
    }

    async fn get_raws_by_ids(
        &self,
        agent_id: &str,
        ids: &[String],
    ) -> Result<Vec<RawMemory>, AlephError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        self.query_markdown_raw(
            "agent_id = ?1 AND id IN (SELECT value FROM json_each(?2))",
            vec![
                agent_id.to_owned().into(),
                serde_json::to_string(ids).map_err(storage_error)?.into(),
            ],
            false,
            usize::MAX,
            None,
        )
        .await
    }

    async fn get_raw_ids_by_session(
        &self,
        agent_id: &str,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<String>, AlephError> {
        let agent = agent_id.to_owned();
        let session = session_id.to_owned();
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_raw_db(move |db, _| {
            let mut stmt = db
                .prepare(
                    "SELECT id FROM raw_memory_index WHERE agent_id = ?1 AND session_id = ?2 \
                 ORDER BY created_at, rowid LIMIT ?3",
                )
                .map_err(storage_error)?;
            let rows = stmt
                .query_map(params![agent, session, limit], |row| row.get(0))
                .map_err(storage_error)?;
            rows.collect::<Result<Vec<String>, _>>()
                .map_err(storage_error)
        })
        .await
    }

    async fn get_raw_by_source(
        &self,
        source: RawMemorySource,
        agent_id: &str,
        limit: usize,
    ) -> Result<Vec<RawMemory>, AlephError> {
        // Source queries historically match the discriminator, not its detail.
        self.query_markdown_raw(
            "agent_id = ?1 AND source = ?2",
            vec![
                agent_id.to_owned().into(),
                source.as_str().to_owned().into(),
            ],
            true,
            limit,
            None,
        )
        .await
    }
}
