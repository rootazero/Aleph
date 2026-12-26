//! Exit-journal methods for `SqliteCoordTaskStore` (R3 ClawTeam parity).
//! Free functions delegated to by the thin `impl CoordTaskStore` in `mod.rs`.

use rusqlite::params;

use super::helpers::{db_err, now_epoch};
use super::SqliteCoordTaskStore;

/// Decode a JSON-encoded journal array column. A corrupt payload would
/// otherwise look like a legitimately empty list — log a warning so the
/// operator can spot disk/encoding drift instead of silently losing history.
fn decode_journal_field(task_id: &str, field: &str, raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_else(|e| {
        tracing::warn!(
            task_id,
            field,
            error = %e,
            "coord_task_journals: corrupt JSON, treating as empty list"
        );
        Vec::new()
    })
}

pub(super) async fn upsert_task_journal(
    store: &SqliteCoordTaskStore,
    input: crate::tasks::coordination::NewTaskExitJournal,
) -> crate::error::Result<crate::tasks::coordination::TaskExitJournal> {
    let decisions_json = serde_json::to_string(&input.decisions)
        .map_err(|e| db_err(format!("decisions serialize failed: {e}")))?;
    let artifacts_json = serde_json::to_string(&input.artifacts_ref)
        .map_err(|e| db_err(format!("artifacts_ref serialize failed: {e}")))?;
    let next_steps_json = serde_json::to_string(&input.next_steps)
        .map_err(|e| db_err(format!("next_steps serialize failed: {e}")))?;
    let now = now_epoch();
    let confidence_i: Option<i64> = input.confidence.map(|v| i64::from(v.min(100)));
    let conn = store.conn.lock().await;
    // `created_at` is the INSERT time and stays that way: it is deliberately
    // NOT part of the DO UPDATE SET list, so rewriting a journal keeps the
    // original creation timestamp and the age of a long-running task's
    // journal can be told from the age of a fresh one. `updated_at` records
    // the LAST WRITE.
    //
    // The PUBLIC `TaskExitJournal::created_at` field is documented as "the
    // wall-clock when this journal was last written", so the read paths
    // return `COALESCE(updated_at, created_at)`: the public field keeps its
    // documented meaning while the column keeps the insert-time meaning.
    // Renaming either side belongs to the `CoordTaskStore` trait owner, not
    // to this module.
    conn.execute(
        r#"
        INSERT INTO coord_task_journals
          (task_id, agent_id, summary, decisions, artifacts_ref, next_steps, confidence, created_at, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
        ON CONFLICT(task_id) DO UPDATE SET
          agent_id      = excluded.agent_id,
          summary       = excluded.summary,
          decisions     = excluded.decisions,
          artifacts_ref = excluded.artifacts_ref,
          next_steps    = excluded.next_steps,
          confidence    = excluded.confidence,
          updated_at    = excluded.updated_at
        "#,
        params![
            input.task_id,
            input.agent_id,
            input.summary,
            decisions_json,
            artifacts_json,
            next_steps_json,
            confidence_i,
            now,
        ],
    )
    .map_err(db_err)?;
    Ok(crate::tasks::coordination::TaskExitJournal {
        task_id: input.task_id,
        agent_id: input.agent_id,
        summary: input.summary,
        decisions: input.decisions,
        artifacts_ref: input.artifacts_ref,
        next_steps: input.next_steps,
        confidence: input.confidence,
        created_at: now,
    })
}

pub(super) async fn get_task_journal(
    store: &SqliteCoordTaskStore,
    task_id: &str,
) -> crate::error::Result<Option<crate::tasks::coordination::TaskExitJournal>> {
    let conn = store.conn.lock().await;
    let mut stmt = conn
        .prepare_cached(
            "SELECT task_id, agent_id, summary, decisions, artifacts_ref, next_steps, \
                    confidence, COALESCE(updated_at, created_at) \
             FROM coord_task_journals WHERE task_id = ?1",
        )
        .map_err(db_err)?;
    let mut rows = stmt
        .query_map(params![task_id], |row| {
            let decisions_raw: String = row.get(3)?;
            let artifacts_raw: String = row.get(4)?;
            let next_raw: String = row.get(5)?;
            let confidence_i: Option<i64> = row.get(6)?;
            let decisions = decode_journal_field(task_id, "decisions", &decisions_raw);
            let artifacts_ref = decode_journal_field(task_id, "artifacts_ref", &artifacts_raw);
            let next_steps = decode_journal_field(task_id, "next_steps", &next_raw);
            Ok(crate::tasks::coordination::TaskExitJournal {
                task_id: row.get(0)?,
                agent_id: row.get(1)?,
                summary: row.get(2)?,
                decisions,
                artifacts_ref,
                next_steps,
                confidence: confidence_i.map(|v| v.clamp(0, 100) as u8),
                created_at: row.get::<_, i64>(7)? as u64,
            })
        })
        .map_err(db_err)?;
    match rows.next() {
        Some(r) => Ok(Some(r.map_err(db_err)?)),
        None => Ok(None),
    }
}

pub(super) async fn list_team_journals(
    store: &SqliteCoordTaskStore,
    team_id: &str,
) -> crate::error::Result<Vec<crate::tasks::coordination::TaskExitJournal>> {
    let conn = store.conn.lock().await;
    let mut stmt = conn
        .prepare_cached(
            "SELECT j.task_id, j.agent_id, j.summary, j.decisions, j.artifacts_ref, \
                    j.next_steps, j.confidence, COALESCE(j.updated_at, j.created_at) \
             FROM coord_task_journals j \
             JOIN coord_tasks t ON t.id = j.task_id \
             WHERE t.team_id = ?1 \
             ORDER BY COALESCE(j.updated_at, j.created_at) DESC",
        )
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![team_id], |row| {
            let decisions_raw: String = row.get(3)?;
            let artifacts_raw: String = row.get(4)?;
            let next_raw: String = row.get(5)?;
            let confidence_i: Option<i64> = row.get(6)?;
            let row_task_id: String = row.get(0)?;
            let decisions = decode_journal_field(&row_task_id, "decisions", &decisions_raw);
            let artifacts_ref = decode_journal_field(&row_task_id, "artifacts_ref", &artifacts_raw);
            let next_steps = decode_journal_field(&row_task_id, "next_steps", &next_raw);
            Ok(crate::tasks::coordination::TaskExitJournal {
                task_id: row_task_id,
                agent_id: row.get(1)?,
                summary: row.get(2)?,
                decisions,
                artifacts_ref,
                next_steps,
                confidence: confidence_i.map(|v| v.clamp(0, 100) as u8),
                created_at: row.get::<_, i64>(7)? as u64,
            })
        })
        .map_err(db_err)?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(db_err)?);
    }
    Ok(out)
}

use crate::session::continuity::{
    Position, PublicFact, RecoveryRecord, RecoverySource, ScopeKey, Source,
};
use crate::session::SessionError;

// The journal's primary key is the task ID. Its artifact list is free text,
// with no verifiable binding to the separate artifact store. Preserve only
// the original slot positions, including when reading an older projection.
pub(super) fn unavailable_artifacts(raw: &str) -> Vec<String> {
    let count =
        serde_json::from_str::<Vec<serde::de::IgnoredAny>>(raw).map_or(1, |slots| slots.len());
    (0..count)
        .map(|slot| format!("unavailable:{slot}"))
        .collect()
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum TaskChange {
    #[serde(rename = "tasks")]
    State {
        status: String,
        owner: Option<String>,
        run: Option<String>,
        step: Option<String>,
        deleted: bool,
    },
    #[serde(rename = "task_dependencies")]
    Dependency { parent: String, deleted: bool },
    #[serde(rename = "task_journals")]
    Journal { artifacts: String, deleted: bool },
    #[serde(rename = "task_runs")]
    Run {
        run: String,
        status: String,
        deleted: bool,
    },
    #[serde(rename = "task_comments")]
    Comment { comment: String, deleted: bool },
    #[serde(rename = "run_pauses")]
    Pause { run: String, deleted: bool },
}

impl TaskChange {
    fn fact(self, revision: u64) -> Result<PublicFact, SessionError> {
        use crate::session::continuity::export::invalid;
        Ok(match self {
            Self::State {
                status,
                owner,
                run,
                step,
                deleted,
            } => {
                if crate::tasks::coordination::CoordTaskStatus::from_stored(&status).is_none()
                    || run.is_some() != step.is_some()
                {
                    return Err(invalid());
                }
                PublicFact::Task {
                    revision,
                    status,
                    owner,
                    run,
                    step,
                    deleted,
                }
            }
            Self::Dependency { parent, deleted } => PublicFact::Dependency {
                revision,
                parent,
                deleted,
            },
            Self::Journal { artifacts, deleted } => PublicFact::Artifacts {
                revision,
                references: unavailable_artifacts(&artifacts),
                deleted,
            },
            Self::Run {
                run,
                status,
                deleted,
            } => PublicFact::TaskRun {
                revision,
                run,
                status,
                deleted,
            },
            Self::Comment { comment, deleted } => PublicFact::Comment {
                revision,
                comment,
                deleted,
            },
            Self::Pause { run, deleted } => PublicFact::Pause {
                revision,
                run,
                deleted,
            },
        })
    }
}

#[async_trait::async_trait]
impl RecoverySource for super::SqliteCoordTaskStore {
    async fn read_page(
        &self,
        scope: &ScopeKey,
        after: Position,
        limit: u32,
    ) -> Result<Vec<RecoveryRecord>, SessionError> {
        use crate::session::continuity::export::{check_start, invalid, storage};
        check_start(Source::Task, after, limit)?;
        let key = crate::session::continuity::export::source_key(scope, after.visibility)?;
        let mut conn = self.conn.lock().await;
        let tx = conn.transaction().map_err(storage)?;
        if after.commit!=0 && !tx.query_row("SELECT EXISTS(SELECT 1 FROM coord_recovery_batches WHERE scope=?1 AND commit_id=?2)", rusqlite::params![key,after.commit],|r|r.get::<_,bool>(0)).map_err(storage)? {return Err(invalid());}
        let mut batches=tx.prepare("SELECT commit_id,records FROM coord_recovery_batches WHERE scope=?1 AND commit_id>?2 ORDER BY commit_id LIMIT ?3").map_err(storage)?;
        let mut changes=tx.prepare("SELECT ordinal,version,revision,task_id,payload FROM coord_recovery_changes WHERE scope=?1 AND commit_id=?2 ORDER BY ordinal").map_err(storage)?;
        let mut rows = batches
            .query(rusqlite::params![key, after.commit, limit])
            .map_err(storage)?;
        let mut commit = after.commit;
        let mut page = Vec::new();
        let mut previous = 0;
        while let Some(row) = rows.next().map_err(storage)? {
            commit += 1;
            let expected: u64 = row.get(1).map_err(storage)?;
            if row.get::<_, u64>(0).map_err(storage)? != commit || expected == 0 {
                return Err(invalid());
            }
            let mut entries = changes
                .query(rusqlite::params![key, commit])
                .map_err(storage)?;
            let mut count = 0;
            while let Some(entry) = entries.next().map_err(storage)? {
                count += 1;
                let revision = entry.get(2).map_err(storage)?;
                if revision <= previous
                    || entry.get::<_, u64>(0).map_err(storage)? != count
                    || entry.get::<_, u16>(1).map_err(storage)? != 1
                {
                    return Err(invalid());
                }
                previous = revision;
                let payload = serde_json::from_str::<TaskChange>(
                    &entry.get::<_, String>(4).map_err(storage)?,
                )?
                .fact(revision)?;
                page.push(RecoveryRecord::new(
                    scope,
                    Position { commit, ..after },
                    entry.get(3).map_err(storage)?,
                    payload,
                )?);
            }
            if count != expected {
                return Err(invalid());
            }
        }
        Ok(page)
    }
}
