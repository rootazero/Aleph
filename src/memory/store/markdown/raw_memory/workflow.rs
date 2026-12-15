//! Generation tombstones share the same SQLite transaction as raw writes and deletions.
use rusqlite::Connection;

pub(super) fn migrate(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS raw_workflow_deletions(generation TEXT PRIMARY KEY)",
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

#[cfg(test)]
mod tests;
