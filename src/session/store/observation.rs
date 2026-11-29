use rusqlite::{params, Connection, OptionalExtension, Transaction};

use super::{
    event_type_tag, recovery_record, recovery_sql_error, EventSeq, RetireGeneration, SessionError,
    SessionEventRecord,
};

const SNAPSHOT_MARKERS: i64 = 64;
const MAX_RESUME_SPAN: u64 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RunObservationCut {
    pub head: EventSeq,
    pub retire_generation: RetireGeneration,
}

#[derive(Debug)]
pub enum RunObservation {
    Snapshot {
        cut: RunObservationCut,
        markers: Vec<SessionEventRecord>,
        truncated: bool,
    },
    Changes {
        cut: RunObservationCut,
        markers: Vec<SessionEventRecord>,
    },
    ResyncRequired,
}

pub(super) fn head_seq(conn: &Connection, key: &str) -> Result<EventSeq, SessionError> {
    let head: Option<i64> = conn
        .query_row(
            "SELECT MAX(seq) FROM session_events WHERE session_id = ?1",
            [key],
            |row| row.get(0),
        )
        .map_err(recovery_sql_error)?;
    u64::try_from(head.unwrap_or(0))
        .map_err(|_| SessionError::Storage("stored session head is negative".into()))
}

pub(super) fn retire_generation(
    conn: &Connection,
    key: &str,
) -> Result<RetireGeneration, SessionError> {
    let generation: Option<i64> = conn
        .query_row(
            "SELECT generation FROM session_retire_generations WHERE session_id = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()
        .map_err(recovery_sql_error)?;
    u64::try_from(generation.unwrap_or(0))
        .map_err(|_| SessionError::Storage("stored retire generation is negative".into()))
}

pub(super) fn read(
    tx: &Transaction<'_>,
    key: &str,
    after: Option<RunObservationCut>,
) -> Result<RunObservation, SessionError> {
    let cut = RunObservationCut {
        head: head_seq(tx, key)?,
        retire_generation: retire_generation(tx, key)?,
    };
    let head = cut.head as i64;
    let mut markers = Vec::new();
    match after {
        None => {
            let mut statement = tx
                .prepare_cached(
                    "SELECT seq, created_at, payload_json, event_type FROM session_events
                     WHERE session_id = ?1 AND seq <= ?2 AND retired_at IS NULL
                       AND event_type IN ('run_started', 'run_finished')
                     ORDER BY seq DESC LIMIT ?3",
                )
                .map_err(recovery_sql_error)?;
            let mut rows = statement
                .query(params![key, head, SNAPSHOT_MARKERS + 1])
                .map_err(recovery_sql_error)?;
            let mut truncated = false;
            while let Some(row) = rows.next().map_err(recovery_sql_error)? {
                if markers.len() == SNAPSHOT_MARKERS as usize {
                    truncated = true;
                    break;
                }
                let kind: String = row.get(3).map_err(recovery_sql_error)?;
                let Some(record) = read_marker(row, &kind)? else {
                    return Ok(RunObservation::ResyncRequired);
                };
                markers.push(record);
            }
            markers.reverse();
            Ok(RunObservation::Snapshot {
                cut,
                markers,
                truncated,
            })
        }
        Some(after) => {
            if after.retire_generation != cut.retire_generation
                || after.head > cut.head
                || cut.head - after.head > MAX_RESUME_SPAN
            {
                return Ok(RunObservation::ResyncRequired);
            }
            let mut statement = tx
                .prepare_cached(
                    "SELECT seq, created_at, payload_json, retired_at, event_type
                     FROM session_events WHERE session_id = ?1 AND seq > ?2 AND seq <= ?3
                     ORDER BY seq",
                )
                .map_err(recovery_sql_error)?;
            let mut rows = statement
                .query(params![key, after.head as i64, head])
                .map_err(recovery_sql_error)?;
            let mut seq = after.head;
            while let Some(row) = rows.next().map_err(recovery_sql_error)? {
                seq += 1;
                let stored_seq: i64 = row.get(0).map_err(recovery_sql_error)?;
                if stored_seq != seq as i64 {
                    return Ok(RunObservation::ResyncRequired);
                }
                let retired: Option<i64> = row.get(3).map_err(recovery_sql_error)?;
                let kind: String = row.get(4).map_err(recovery_sql_error)?;
                if retired.is_none() && matches!(kind.as_str(), "run_started" | "run_finished") {
                    let Some(record) = read_marker(row, &kind)? else {
                        return Ok(RunObservation::ResyncRequired);
                    };
                    markers.push(record);
                }
            }
            if seq != cut.head {
                return Ok(RunObservation::ResyncRequired);
            }
            Ok(RunObservation::Changes { cut, markers })
        }
    }
}

fn read_marker(
    row: &rusqlite::Row<'_>,
    kind: &str,
) -> Result<Option<SessionEventRecord>, SessionError> {
    Ok(recovery_record(row)?.filter(|record| event_type_tag(&record.event) == kind))
}
