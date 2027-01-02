use super::{formula, WorkbenchError};
use aleph_protocol::workbench::{Block, CellMap, CellValue, Grid, Op, ResourceKey, Revision};
use std::collections::HashSet;
use WorkbenchError::{Invalid, TooLarge};

pub(super) fn axis(ids: &[String]) -> Result<HashSet<&str>, WorkbenchError> {
    let unique: HashSet<_> = ids.iter().map(String::as_str).collect();
    if unique.len() != ids.len() || ids.iter().any(|id| id.trim().is_empty()) {
        return Err(Invalid);
    }
    Ok(unique)
}
fn bounds(grid: &Grid) -> Result<(), WorkbenchError> {
    if grid.rows.len() > 4096
        || grid.columns.len() > 256
        || grid.rows.len() * grid.columns.len() > 16384
    {
        return Err(TooLarge);
    }
    Ok(())
}
fn validate<T>(
    map: &CellMap<T>,
    rows: &HashSet<&str>,
    cols: &HashSet<&str>,
) -> Result<(), WorkbenchError> {
    if map.iter().any(|(r, row)| {
        !rows.contains(r.as_str())
            || row.is_empty()
            || row.keys().any(|c| !cols.contains(c.as_str()))
    }) {
        return Err(Invalid);
    }
    Ok(())
}
fn write<T>(map: &mut CellMap<T>, r: &str, c: &str, value: Option<T>) {
    if let Some(v) = value {
        map.entry(r.into()).or_default().insert(c.into(), v);
    } else if let Some(row) = map.get_mut(r) {
        row.remove(c);
        if row.is_empty() {
            map.remove(r);
        }
    }
}
fn set(
    grid: &mut Grid,
    r: &str,
    c: &str,
    value: CellValue,
    budget: &mut usize,
) -> Result<(), WorkbenchError> {
    formula::validate_input(&value, grid, budget)?;
    match value {
        CellValue::Text(text) => {
            write(&mut grid.sources, r, c, None);
            write(&mut grid.cells, r, c, (!text.is_empty()).then_some(text));
        }
        typed => write(&mut grid.sources, r, c, Some(typed)),
    }
    Ok(())
}
fn remove<T>(map: &mut CellMap<T>, row: bool, id: &str) {
    if row {
        map.remove(id);
    } else {
        map.retain(|_, cells| {
            cells.remove(id);
            !cells.is_empty()
        });
    }
}
fn position(axis: &[String], id: &str) -> Result<usize, WorkbenchError> {
    axis.iter().position(|x| x == id).ok_or(Invalid)
}
fn structure(grid: &mut Grid, op: Op) -> Result<(), WorkbenchError> {
    let (row, index, id) = match op {
        Op::InsertRow { index, id } => (true, Some(index), id),
        Op::InsertColumn { index, id } => (false, Some(index), id),
        Op::DeleteRow { id } => (true, None, id),
        Op::DeleteColumn { id } => (false, None, id),
        _ => return Err(Invalid),
    };
    let ids = if row {
        &mut grid.rows
    } else {
        &mut grid.columns
    };
    if let Some(i) = index {
        if i > ids.len() || id.trim().is_empty() || id.len() > 128 || ids.contains(&id) {
            return Err(Invalid);
        }
        ids.insert(i, id);
        bounds(grid)?;
    } else {
        let i = position(ids, &id)?;
        ids.remove(i);
        remove(&mut grid.cells, row, &id);
        remove(&mut grid.sources, row, &id);
        remove(&mut grid.styles, row, &id);
    }
    Ok(())
}

pub(super) fn apply(grid: &mut Grid, ops: Vec<Op>) -> Result<(), WorkbenchError> {
    // Empty operations are creation. Existing legacy text grids may exceed
    // today's limits, but must remain editable and shrinkable without growth.
    let legacy = bounds(grid).is_err()
        || grid
            .rows
            .iter()
            .chain(&grid.columns)
            .any(|id| id.len() > 128);
    if legacy
        && (ops.is_empty()
            || !grid.sources.is_empty()
            || !grid.styles.is_empty()
            || ops.iter().any(|op| {
                !matches!(
                    op,
                    Op::SetCell { .. } | Op::DeleteRow { .. } | Op::DeleteColumn { .. }
                )
            }))
    {
        return Err(TooLarge);
    }
    let rows = axis(&grid.rows)?;
    let cols = axis(&grid.columns)?;
    validate(&grid.cells, &rows, &cols)?;
    validate(&grid.sources, &rows, &cols)?;
    validate(&grid.styles, &rows, &cols)?;
    if grid
        .cells
        .values()
        .flatten()
        .any(|(_, text)| text.is_empty())
    {
        return Err(Invalid);
    }
    if ops.len() > 16384 {
        return Err(TooLarge);
    }
    if legacy
        && ops.len() > 1
        && ops
            .len()
            .saturating_mul(grid.rows.len() + grid.columns.len())
            > 262144
    {
        return Err(TooLarge);
    }
    let mut budget = 262144usize;
    for op in ops {
        match op {
            Op::SetCell {
                row_id,
                column_id,
                text,
            } => {
                position(&grid.rows, &row_id)?;
                position(&grid.columns, &column_id)?;
                set(
                    grid,
                    &row_id,
                    &column_id,
                    CellValue::Text(text),
                    &mut budget,
                )?;
            }
            Op::SetStyle {
                row_id,
                column_id,
                style,
            } => {
                position(&grid.rows, &row_id)?;
                position(&grid.columns, &column_id)?;
                write(
                    &mut grid.styles,
                    &row_id,
                    &column_id,
                    (style.bold || style.italic).then_some(style),
                );
            }
            Op::Paste {
                row_id,
                column_id,
                values,
            } => {
                let r = position(&grid.rows, &row_id)?;
                let c = position(&grid.columns, &column_id)?;
                if values.is_empty()
                    || r + values.len() > grid.rows.len()
                    || values
                        .iter()
                        .any(|row| row.is_empty() || c + row.len() > grid.columns.len())
                {
                    return Err(Invalid);
                }
                for (i, row) in values.into_iter().enumerate() {
                    let rid = grid.rows[r + i].clone();
                    for (j, value) in row.into_iter().enumerate() {
                        let cid = grid.columns[c + j].clone();
                        set(grid, &rid, &cid, value, &mut budget)?;
                    }
                }
            }
            op if legacy => structure(grid, op)?,
            op => {
                budget = budget
                    .checked_sub(
                        1 + grid.rows.len()
                            + grid.columns.len()
                            + grid.rows.len() * grid.columns.len(),
                    )
                    .ok_or(TooLarge)?;
                formula::restructure(grid, &mut budget, |g| structure(g, op))?;
            }
        }
    }
    formula::recalculate(grid)
}
fn remap<T: Clone>(
    map: &CellMap<T>,
    rows: &std::collections::HashMap<&str, String>,
    cols: &std::collections::HashMap<&str, String>,
) -> CellMap<T> {
    map.iter()
        .map(|(r, line)| {
            (
                rows[r.as_str()].clone(),
                line.iter()
                    .map(|(c, v)| (cols[c.as_str()].clone(), v.clone()))
                    .collect(),
            )
        })
        .collect()
}

pub(super) fn copy_grid(source: &Grid) -> Result<Grid, WorkbenchError> {
    bounds(source)?;
    let mut validated = source.clone();
    apply(&mut validated, vec![])?;
    let rows: std::collections::HashMap<_, _> = source
        .rows
        .iter()
        .map(|id| (id.as_str(), uuid::Uuid::new_v4().to_string()))
        .collect();
    let cols: std::collections::HashMap<_, _> = source
        .columns
        .iter()
        .map(|id| (id.as_str(), uuid::Uuid::new_v4().to_string()))
        .collect();
    // Formula sources use coordinates. Rebinding against the new axes preserves only local references.
    let mut grid = Grid {
        rows: source
            .rows
            .iter()
            .map(|id| rows[id.as_str()].clone())
            .collect(),
        columns: source
            .columns
            .iter()
            .map(|id| cols[id.as_str()].clone())
            .collect(),
        cells: remap(&validated.cells, &rows, &cols),
        sources: remap(&validated.sources, &rows, &cols),
        styles: remap(&validated.styles, &rows, &cols),
    };
    apply(&mut grid, vec![])?;
    Ok(grid)
}

pub(super) fn apply_blocks(
    blocks: &mut Vec<Block>,
    ops: Vec<Op>,
    mut copy: impl FnMut(&ResourceKey, Revision) -> Result<Grid, WorkbenchError>,
) -> Result<(), WorkbenchError> {
    fn validate_block(block: &mut Block) -> Result<(), WorkbenchError> {
        if block.id().trim().is_empty() || block.id().len() > 128 {
            return Err(Invalid);
        }
        if let Block::Grid { grid, .. } = block {
            apply(grid, vec![])?;
        }
        Ok(())
    }
    if blocks.len() > 4096 || ops.len() > 4096 {
        return Err(TooLarge);
    }
    if ops.is_empty() {
        let mut ids = HashSet::new();
        for block in blocks {
            validate_block(block)?;
            if !ids.insert(block.id()) {
                return Err(Invalid);
            }
        }
        return Ok(());
    }
    let mut remaining = 8 * 1024 * 1024usize;
    for op in ops {
        match op {
            Op::PutBlock { mut block } => {
                validate_block(&mut block)?;
                if let Some(old) = blocks.iter_mut().find(|b| b.id() == block.id()) {
                    *old = block;
                } else {
                    blocks.push(block);
                }
            }
            Op::RemoveBlock { block_id } => {
                let index = blocks
                    .iter()
                    .position(|b| b.id() == block_id)
                    .ok_or(Invalid)?;
                blocks.remove(index);
            }
            Op::CopyGrid {
                source,
                revision,
                block_id,
            } => {
                if block_id.trim().is_empty()
                    || block_id.len() > 128
                    || blocks.iter().any(|b| b.id() == block_id)
                {
                    return Err(Invalid);
                }
                let grid = copy(&source, revision)?;
                remaining = remaining
                    .checked_sub(serde_json::to_vec(&grid)?.len())
                    .ok_or(TooLarge)?;
                blocks.push(Block::Grid { id: block_id, grid });
            }
            Op::EditGrid { block_id, edits } => {
                let Some(Block::Grid { grid, .. }) = blocks.iter_mut().find(|b| b.id() == block_id)
                else {
                    return Err(Invalid);
                };
                if edits.is_empty() {
                    return Err(Invalid);
                }
                apply(grid, edits)?;
            }
            _ => return Err(Invalid),
        }
        if blocks.len() > 4096 {
            return Err(TooLarge);
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests;
