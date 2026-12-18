use super::WorkbenchError;
use aleph_protocol::workbench::{Grid, Op};
use std::collections::HashSet;

fn axis(ids: &[String]) -> Result<HashSet<&str>, WorkbenchError> {
    let unique: HashSet<_> = ids.iter().map(String::as_str).collect();
    if unique.len() != ids.len() || ids.iter().any(|id| id.trim().is_empty()) {
        return Err(WorkbenchError::Invalid);
    }
    Ok(unique)
}

pub(super) fn apply(grid: &mut Grid, ops: Vec<Op>) -> Result<(), WorkbenchError> {
    let rows = axis(&grid.rows)?;
    let columns = axis(&grid.columns)?;
    for (row, cells) in &grid.cells {
        if !rows.contains(row.as_str())
            || cells.is_empty()
            || cells
                .iter()
                .any(|(col, text)| !columns.contains(col.as_str()) || text.is_empty())
        {
            return Err(WorkbenchError::Invalid);
        }
    }
    for op in ops {
        match op {
            Op::SetCell {
                row_id,
                column_id,
                text,
            } => {
                if !rows.contains(row_id.as_str()) || !columns.contains(column_id.as_str()) {
                    return Err(WorkbenchError::Invalid);
                }
                if text.is_empty() {
                    if let Some(row) = grid.cells.get_mut(&row_id) {
                        row.remove(&column_id);
                        if row.is_empty() {
                            grid.cells.remove(&row_id);
                        }
                    }
                } else {
                    grid.cells
                        .entry(row_id)
                        .or_default()
                        .insert(column_id, text);
                }
            }
        }
    }
    Ok(())
}
