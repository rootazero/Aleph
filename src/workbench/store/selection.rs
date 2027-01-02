use super::{
    apply_market_visibility, evidence, load, Access, Action, Body, ResourceKind, Result, Store,
    WorkbenchError,
};
use crate::workbench::office::axis;
use aleph_protocol::workbench::selection::{Selection, SelectionItem, SelectionRange};
use aleph_protocol::workbench::{trade::Units, Block};
use serde::ser::{SerializeSeq, Serializer};
use WorkbenchError::{Denied, Invalid, TooLarge};

const MAX_ITEMS: usize = 8;
const MAX_UNITS: usize = 256;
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

// A fixed slice bounds the entire JSON payload, including escaped markup.
struct SelectionBuffer(std::io::Cursor<Box<[u8]>>);

impl SelectionBuffer {
    fn new() -> Self {
        Self(std::io::Cursor::new(vec![0; MAX_BYTES].into_boxed_slice()))
    }

    fn serializer(
        &mut self,
    ) -> serde_json::Serializer<&mut std::io::Cursor<Box<[u8]>>, SelectionFormatter> {
        serde_json::Serializer::with_formatter(&mut self.0, SelectionFormatter)
    }

    fn finish(self) -> Result<String> {
        let used = self.0.position() as usize;
        let mut bytes = self.0.into_inner().into_vec();
        bytes.truncate(used);
        String::from_utf8(bytes).map_err(|_| Invalid)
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
struct SelectedValues<'a, T> {
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a SelectionItem>,
    values: T,
}

#[derive(serde::Serialize)]
struct ModelLines<'a> {
    side: &'a aleph_protocol::workbench::selection::Side,
    path: &'a str,
    version: &'a str,
    start: u32,
    end: u32,
    values: Vec<String>,
}

#[derive(serde::Serialize)]
struct VisibleClose {
    timestamp: String,
    close: Units,
}

enum Audience {
    Workbench,
    Model,
}

impl Store {
    pub(crate) fn open_selection(
        path: &std::path::Path,
        source_access: super::SourceAccess,
    ) -> Result<Self> {
        if !source_access.sheets && !source_access.documents && !source_access.trade {
            return Err(Denied);
        }
        Self::open_selection_reader(path, source_access)
    }

    pub(crate) fn open_evidence_selection(
        path: &std::path::Path,
        catalog: super::CatalogAccess,
    ) -> Result<Self> {
        if !catalog.v2 {
            return Err(Denied);
        }
        Ok(Self::open_selection_reader(path, Default::default())?.with_catalog_access(catalog))
    }

    fn open_selection_reader(
        path: &std::path::Path,
        source_access: super::SourceAccess,
    ) -> Result<Self> {
        Ok(Self {
            db: crate::utils::sqlite_open::open_sqlite_readonly(path)?,
            catalog: None,
            evidence: None,
            source_access,
        })
    }

    pub(crate) const MAX_SELECTION_BYTES: usize = MAX_BYTES;

    // History validates the submitted coordinates without resolving current values.
    pub(crate) fn validate_selection_locators(
        session: &str,
        instance: &str,
        selection: &Selection,
    ) -> Result<()> {
        if !selection.valid_shape()
            || instance.trim().is_empty()
            || selection.items.is_empty()
            || selection.items.len() > MAX_ITEMS
        {
            return Err(Invalid);
        }
        let mut remaining = MAX_UNITS;
        for item in &selection.items {
            if item.key.session != session || item.session_instance != instance {
                return Err(Denied);
            }
            let cells = match &item.range {
                SelectionRange::Paragraph { .. }
                | SelectionRange::Time { .. }
                | SelectionRange::Evidence { .. } => {
                    // A time range costs at least one bar. Only the live snapshot knows its size.
                    remaining = remaining.checked_sub(1).ok_or(TooLarge)?;
                    continue;
                }
                SelectionRange::Lines(lines) => {
                    remaining = remaining
                        .checked_sub((lines.end - lines.start + 1) as usize)
                        .ok_or(TooLarge)?;
                    continue;
                }
                SelectionRange::Cells(cells) if item.key.kind == ResourceKind::Sheet => cells,
                _ => return Err(Denied),
            };
            let rows = &cells.rows;
            let columns = &cells.columns;
            if item.key.id.trim().is_empty() || rows.is_empty() || columns.is_empty() {
                return Err(Invalid);
            }
            remaining = remaining
                .checked_sub(rows.len().checked_mul(columns.len()).ok_or(TooLarge)?)
                .ok_or(TooLarge)?;
            axis(rows)?;
            axis(columns)?;
        }
        if matches!(selection.version, 2..=4) {
            // History has no values to render, but locators still pay the escaped byte cost.
            let mut bytes = vec![0; MAX_BYTES];
            let mut serializer =
                serde_json::Serializer::with_formatter(bytes.as_mut_slice(), SelectionFormatter);
            serde::Serialize::serialize(selection, &mut serializer).map_err(|_| TooLarge)?;
        }
        Ok(())
    }

    pub(crate) fn plan_selection(
        &self,
        access: &Access,
        instance: &str,
        selection: &Selection,
    ) -> Result<Vec<evidence::Plan>> {
        Self::validate_selection_locators(&access.session, instance, selection)?;
        if selection.version == 4 {
            return Err(Denied);
        }
        let mut plans = Vec::new();
        if selection.version == 2 {
            for (index, item) in selection.items.iter().enumerate() {
                if !selection.items[..index]
                    .iter()
                    .any(|prior| prior.key == item.key)
                {
                    plans.push(self.plan_evidence(access, &item.key, instance, None)?);
                }
            }
        }
        Ok(plans)
    }

    // A store without a resolved history snapshot cannot supply evidence lines.
    pub(crate) fn read_selection(
        &self,
        access: &Access,
        instance: &str,
        selection: &Selection,
    ) -> Result<String> {
        self.read_selection_with_evidence(access, instance, selection, self.evidence.as_slice())
    }

    // Resolve the whole group in one read transaction, with one snapshot per surface.
    pub(crate) fn read_selection_with_evidence(
        &self,
        access: &Access,
        instance: &str,
        selection: &Selection,
        snapshots: &[evidence::Snapshot],
    ) -> Result<String> {
        self.render_selection(access, instance, selection, snapshots, Audience::Workbench)
    }

    pub(crate) fn render_research_excerpt(excerpt: &str) -> Result<String> {
        let mut buffer = SelectionBuffer::new();
        let data = [SelectedValues {
            source: None,
            values: excerpt,
        }];
        serde::Serialize::serialize(&data, &mut buffer.serializer()).map_err(|_| TooLarge)?;
        buffer.finish()
    }

    pub(crate) fn read_model_selection(
        &self,
        access: &Access,
        instance: &str,
        selection: &Selection,
        snapshots: &[evidence::Snapshot],
    ) -> Result<String> {
        if selection.version == 1 {
            return self.read_selection(access, instance, selection);
        }
        self.render_selection(access, instance, selection, snapshots, Audience::Model)
    }

    fn render_selection(
        &self,
        access: &Access,
        instance: &str,
        selection: &Selection,
        snapshots: &[evidence::Snapshot],
        audience: Audience,
    ) -> Result<String> {
        if selection.version == 4
            || (selection.version == 1 && !self.source_access.sheets)
            || (selection.version == 2
                && (snapshots.is_empty() || !self.catalog.is_some_and(|c| c.v2)))
        {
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
        let mut buffer = SelectionBuffer::new();
        let mut serializer = buffer.serializer();
        let mut output = serializer
            .serialize_seq(Some(selection.items.len()))
            .map_err(|_| TooLarge)?;
        let mut remaining_bars = MAX_UNITS;
        for item in &selection.items {
            match &item.range {
                SelectionRange::Paragraph { .. } if !self.source_access.documents => {
                    return Err(Denied)
                }
                SelectionRange::Time { .. } if !self.source_access.trade => return Err(Denied),
                _ => {}
            }
            let scope = access.authorize(Action::Read, &item.key)?;
            let mut doc = load(
                &snapshot,
                &scope,
                &item.key,
                &serde_json::to_string(&item.key)?,
            )?
            .ok_or(Denied)?;
            if doc.key != item.key || doc.revision != item.revision {
                return Err(Denied);
            }
            let source = matches!(audience, Audience::Workbench).then_some(item);
            let cells = match &item.range {
                SelectionRange::Paragraph { block } => {
                    let Body::Document(blocks) = &doc.body else {
                        return Err(Invalid);
                    };
                    let Some(Block::Paragraph { text, .. }) =
                        blocks.iter().find(|b| b.id() == block)
                    else {
                        return Err(Invalid);
                    };
                    output
                        .serialize_element(&SelectedValues {
                            source,
                            values: text,
                        })
                        .map_err(|_| TooLarge)?;
                    continue;
                }
                SelectionRange::Time { symbol, start, end } => {
                    apply_market_visibility(&mut doc);
                    let Body::Simulation(sim) = &doc.body else {
                        return Err(Invalid);
                    };
                    let mut values = Vec::new();
                    let mut last = None;
                    for bar in sim.bars.iter().filter(|bar| {
                        &bar.symbol == symbol && (*start..=*end).contains(&bar.timestamp)
                    }) {
                        if last.is_none() && bar.timestamp != *start {
                            return Err(Invalid);
                        }
                        last = Some(bar.timestamp);
                        remaining_bars = remaining_bars.checked_sub(1).ok_or(TooLarge)?;
                        values.push(VisibleClose {
                            timestamp: bar.timestamp.to_string(),
                            close: bar.close,
                        });
                    }
                    if last != Some(*end) {
                        return Err(Invalid);
                    }
                    output
                        .serialize_element(&SelectedValues { source, values })
                        .map_err(|_| TooLarge)?;
                    continue;
                }
                SelectionRange::Lines(range) => {
                    self.catalog.ok_or(Denied)?.check(&doc)?;
                    let values = evidence::selected_lines(
                        snapshots, &snapshot, &scope, &doc, instance, range,
                    )?;
                    match audience {
                        Audience::Workbench => output.serialize_element(&SelectedValues {
                            source: Some(item),
                            values,
                        }),
                        Audience::Model => output.serialize_element(&ModelLines {
                            side: &range.side,
                            path: &range.path,
                            version: &range.version,
                            start: range.start,
                            end: range.end,
                            values,
                        }),
                    }
                    .map_err(|_| TooLarge)?;
                    continue;
                }
                SelectionRange::Evidence { .. } => return Err(Denied),
                SelectionRange::Cells(cells) => cells,
            };
            let rows = &cells.rows;
            let columns = &cells.columns;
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
                .serialize_element(&SelectedValues {
                    source: Some(item),
                    values,
                })
                .map_err(|_| TooLarge)?;
        }
        output.end().map_err(|_| TooLarge)?;
        buffer.finish()
    }
}

#[cfg(test)]
mod tests;
