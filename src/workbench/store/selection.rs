use super::{load, Access, Action, Body, ResourceKind, Result, Store, WorkbenchError};
use crate::workbench::office::axis;
use aleph_protocol::workbench::selection::{Selection, SelectionItem};
use serde::ser::{SerializeSeq, Serializer};
use WorkbenchError::{Denied, Invalid, TooLarge};

const MAX_ITEMS: usize = 8;
const MAX_CELLS: usize = 256;
const MAX_BYTES: usize = 32 * 1024;

// Escape markup inside the same byte budget as the rest of the model input.
struct SelectionFormatter;

impl serde_json::ser::Formatter for SelectionFormatter {
    fn write_string_fragment<W: ?Sized + std::io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> std::io::Result<()> {
        let mut start = 0;
        for (index, bracket) in fragment.match_indices(['<', '>']) {
            writer.write_all(&fragment.as_bytes()[start..index])?;
            writer.write_all(if bracket == "<" {
                br"\u003c"
            } else {
                br"\u003e"
            })?;
            start = index + 1;
        }
        writer.write_all(&fragment.as_bytes()[start..])
    }
}

fn check_axis(ids: &[String], available: &[String]) -> Result<()> {
    let available = axis(available)?;
    if !ids.iter().all(|id| available.contains(id.as_str())) {
        return Err(Invalid);
    }
    Ok(())
}

#[derive(serde::Serialize)]
struct SelectedCells<'a> {
    source: &'a SelectionItem,
    values: Vec<Vec<Option<&'a String>>>,
}

impl Store {
    pub(crate) fn open_selection(
        path: &std::path::Path,
        source_access: super::SourceAccess,
    ) -> Result<Self> {
        if !source_access.sheets {
            return Err(Denied);
        }
        Ok(Self {
            db: crate::utils::sqlite_open::open_sqlite_readonly(path)?,
            catalog: None,
            evidence: None,
            source_access,
        })
    }

    pub(crate) const MAX_SELECTION_BYTES: usize = MAX_BYTES;

    // History validates the submitted coordinates without resolving today's cells.
    pub(crate) fn validate_selection_locators(
        session: &str,
        instance: &str,
        selection: &Selection,
    ) -> Result<()> {
        if selection.version != 1
            || instance.trim().is_empty()
            || selection.items.is_empty()
            || selection.items.len() > MAX_ITEMS
        {
            return Err(Invalid);
        }
        let mut remaining = MAX_CELLS;
        for item in &selection.items {
            if item.key.session != session
                || item.key.kind != ResourceKind::Sheet
                || item.session_instance != instance
            {
                return Err(Denied);
            }
            let rows = &item.range.rows;
            let columns = &item.range.columns;
            if item.key.id.trim().is_empty() || rows.is_empty() || columns.is_empty() {
                return Err(Invalid);
            }
            remaining = remaining
                .checked_sub(rows.len().checked_mul(columns.len()).ok_or(TooLarge)?)
                .ok_or(TooLarge)?;
            axis(rows)?;
            axis(columns)?;
        }
        Ok(())
    }

    // One read transaction for every locator. Only rendered cells leave this scope,
    // never formula sources, styles or the surrounding sheet.
    pub(crate) fn read_selection(
        &self,
        access: &Access,
        instance: &str,
        selection: &Selection,
    ) -> Result<String> {
        if !self.source_access.sheets {
            return Err(Denied);
        }
        Self::validate_selection_locators(&access.session, instance, selection)?;
        let snapshot = self.db.unchecked_transaction()?;
        if snapshot.query_row(
            "SELECT EXISTS(SELECT 1 FROM pending_deletions WHERE session=?)",
            [&access.session],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Denied);
        }
        // Serialize into a fixed slice so JSON escaping cannot overrun the budget.
        let mut bytes = vec![0; MAX_BYTES];
        let mut cursor = std::io::Cursor::new(bytes.as_mut_slice());
        let mut serializer =
            serde_json::Serializer::with_formatter(&mut cursor, SelectionFormatter);
        let mut output = serializer
            .serialize_seq(Some(selection.items.len()))
            .map_err(|_| TooLarge)?;
        for item in &selection.items {
            let scope = access.authorize(Action::Read, &item.key)?;
            let rows = &item.range.rows;
            let columns = &item.range.columns;
            let doc = load(
                &snapshot,
                &scope,
                &item.key,
                &serde_json::to_string(&item.key)?,
            )?
            .ok_or(Denied)?;
            if doc.key != item.key || doc.revision != item.revision {
                return Err(Denied);
            }
            let Body::Sheet(grid) = doc.body else {
                return Err(Invalid);
            };
            check_axis(rows, &grid.rows)?;
            check_axis(columns, &grid.columns)?;
            let values: Vec<Vec<_>> = rows
                .iter()
                .map(|r| {
                    columns
                        .iter()
                        .map(|c| grid.cells.get(r).and_then(|row| row.get(c)))
                        .collect()
                })
                .collect();
            output
                .serialize_element(&SelectedCells {
                    source: item,
                    values,
                })
                .map_err(|_| TooLarge)?;
        }
        output.end().map_err(|_| TooLarge)?;
        let used = cursor.position() as usize;
        bytes.truncate(used);
        String::from_utf8(bytes).map_err(|_| Invalid)
    }
}

#[cfg(test)]
mod tests;
