//! Static validation is shared by persistence and composition checks.
use super::{catalog::validate_structure, trade, Access, Action, WorkbenchError};
use aleph_client::local_ipc::{MAX_JSON_CONTAINER_ITEMS, MAX_STRING_BYTES};
use aleph_protocol::workbench::catalog::{can_present_catalog, EmbedRole, SourceKind, Surface};
use aleph_protocol::workbench::trade::{Amount, Simulation, Units};
use aleph_protocol::workbench::Grid;
use aleph_protocol::workbench::{Body, Document};
use serde_json::{json, Value};

pub(crate) fn check_cells_request<'a>(
    rows: &'a [String],
    column: &str,
) -> Result<std::collections::HashSet<&'a str>, WorkbenchError> {
    if rows.len() > MAX_JSON_CONTAINER_ITEMS
        || column.len() > MAX_STRING_BYTES
        || rows.iter().any(|id| id.len() > MAX_STRING_BYTES)
    {
        return Err(WorkbenchError::TooLarge);
    }
    if rows.is_empty() || column.trim().is_empty() {
        return Err(WorkbenchError::Invalid);
    }
    super::office::axis(rows)
}

// Count escaped JSON bytes without allocating a second buffer.
pub(crate) fn check_wire_budget(value: &impl serde::Serialize) -> Result<(), WorkbenchError> {
    use std::io::{self, Write};
    struct Budget(usize);
    impl Write for Budget {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| io::Error::other("wire budget exceeded"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let budget = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize;
    serde_json::to_writer(Budget(budget), value).map_err(|_| WorkbenchError::TooLarge)
}

pub(crate) fn surface_editor(
    document: &Document,
    instance: &str,
    access: &Access,
    sources: Vec<Value>,
) -> Value {
    let can_edit = access.actions.contains(&Action::Edit)
        && !sources.iter().any(|source| source["available"] == false);
    let mut editor = json!({
        "document": document, "session_instance": instance, "can_edit": can_edit
    });
    editor["sources"] = Value::Array(sources);
    editor
}

pub(crate) fn source_preview(
    reference: &aleph_protocol::workbench::catalog::Reference,
    source: Document,
) -> Result<Value, WorkbenchError> {
    let key = source.key;
    let rows: Vec<Vec<String>> = match source.body {
        Body::Sheet(grid) => grid
            .rows
            .iter()
            .take(50)
            .map(|row| {
                grid.columns
                    .iter()
                    .take(8)
                    .map(|column| {
                        grid.cells
                            .get(row)
                            .and_then(|r| r.get(column))
                            .map(|s| s.chars().take(128).collect())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect(),
        Body::Document(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                aleph_protocol::workbench::Block::Paragraph { text, .. } => {
                    Some(vec![text.chars().take(128).collect()])
                }
                _ => None,
            })
            .take(50)
            .collect(),
        Body::Simulation(sim) => sim
            .bars
            .iter()
            .skip(sim.bars.len().saturating_sub(50))
            .map(|bar| {
                vec![
                    bar.symbol.clone(),
                    bar.timestamp.to_string(),
                    json!(bar.close).as_str().unwrap_or_default().to_owned(),
                ]
            })
            .collect(),
        _ => return Err(WorkbenchError::Invalid),
    };
    Ok(json!({"id":reference.id,"key":key,"revision":source.revision,"rows":rows}))
}

pub(crate) fn selected_column<'a>(
    grid: &'a Grid,
    rows: &[String],
    column: &str,
) -> Result<(Vec<&'a str>, Vec<&'a str>), WorkbenchError> {
    let selected = check_cells_request(rows, column)?;
    if !super::office::axis(&grid.columns)?.contains(column) {
        return Err(WorkbenchError::Invalid);
    }
    let mut seen = std::collections::HashSet::with_capacity(rows.len());
    let mut ids = Vec::with_capacity(rows.len());
    let mut values = Vec::with_capacity(rows.len());
    for row in &grid.rows {
        if selected.contains(row.as_str()) {
            if !seen.insert(row.as_str()) {
                return Err(WorkbenchError::Invalid);
            }
            let value = grid
                .cells
                .get(row)
                .and_then(|cells| cells.get(column))
                .map(String::as_str)
                .unwrap_or_default();
            if value.len() > MAX_STRING_BYTES {
                return Err(WorkbenchError::TooLarge);
            }
            ids.push(row.as_str());
            values.push(value);
        }
    }
    if seen.len() != selected.len() {
        return Err(WorkbenchError::Invalid);
    }
    check_wire_budget(&(&ids, column, &values))?;
    Ok((ids, values))
}

pub fn selected_cells(
    grid: &Grid,
    rows: &[String],
    column: &str,
) -> Result<Vec<String>, WorkbenchError> {
    let (_, values) = selected_column(grid, rows, column)?;
    Ok(values.into_iter().map(str::to_owned).collect())
}

pub fn supports_catalog(version: u32) -> bool {
    can_present_catalog(version, true, true)
}

pub fn validate_composition(surface: &Surface) -> Result<(), WorkbenchError> {
    validate_structure(surface)
}

pub(super) fn source_kind(role: EmbedRole) -> SourceKind {
    use EmbedRole::*;
    match role {
        Grid | Trend => SourceKind::Sheet,
        PriceChart | RiskTable => SourceKind::Simulation,
        Paragraph => SourceKind::Document,
        Diagnostic | Diff | Verification => SourceKind::Evidence,
        Design => SourceKind::DesignDraft,
    }
}

pub struct RiskWindow {
    pub symbol: String,
    pub start: u64,
    pub end: u64,
    pub quantity: Units,
}

pub struct RiskResult {
    pub count: usize,
    /// Simulated loss from the first close to the lowest low, excluding fees.
    pub downside: Amount,
}

pub fn risk_window(sim: &Simulation, query: &RiskWindow) -> Result<RiskResult, WorkbenchError> {
    use WorkbenchError::Invalid;
    if query.quantity.units() == 0 || query.start > query.end {
        return Err(Invalid);
    }
    let visible = sim
        .bars
        .get(..usize::try_from(sim.cursor).map_err(|_| Invalid)?)
        .ok_or(Invalid)?;
    let mut bars = visible.iter().filter(|bar| {
        bar.symbol == query.symbol && (query.start..=query.end).contains(&bar.timestamp)
    });
    let first = bars.next().ok_or(Invalid)?;
    let (count, low) = bars.fold((1, first.low), |(n, low), bar| (n + 1, low.min(bar.low)));
    let loss = trade::subtract(first.close, low).map_err(|_| Invalid)?;
    let downside = trade::product(loss, query.quantity).map_err(|_| Invalid)?;
    Ok(RiskResult { count, downside })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::trade::simulation;

    #[test]
    fn composition_risk_hides_future() {
        let bars = b"symbol,timestamp,open,high,low,close,volume\n\
            A,10,10,11,9,10,5\n\
            B,10,1,2,1,1,5\n\
            A,20,10,10,8,9,5\n\
            A,30,8,8,1,2,5";
        let mut sim = simulation("local", bars, "100".parse().unwrap()).unwrap();
        sim.cursor = 3;
        let before = serde_json::to_value(&sim).unwrap();
        let mut q = RiskWindow {
            symbol: "A".into(),
            start: 10,
            end: 30,
            quantity: "3".parse().unwrap(),
        };
        let result = risk_window(&sim, &q).unwrap();
        assert_eq!(result.count, 2);
        assert_eq!(result.downside, "6".parse::<Amount>().unwrap());
        q.quantity = "2".parse().unwrap();
        assert_eq!(
            risk_window(&sim, &q).unwrap().downside,
            "4".parse::<Amount>().unwrap()
        );
        q.quantity = "0.00000001".parse().unwrap();
        q.start = 20;
        q.end = 20;
        assert_eq!(
            risk_window(&sim, &q).unwrap().downside,
            "0.00000001".parse::<Amount>().unwrap()
        );
        for (start, end) in [(11, 19), (21, 30), (20, 10)] {
            q.start = start;
            q.end = end;
            assert!(risk_window(&sim, &q).is_err());
        }
        q.start = 10;
        q.end = 20;
        for quantity in [Units::default(), Units::from_units(i128::MAX).unwrap()] {
            q.quantity = quantity;
            assert!(risk_window(&sim, &q).is_err());
        }
        assert_eq!(before, serde_json::to_value(&sim).unwrap());
    }
}

#[cfg(test)]
mod grid_tests {
    use super::*;
    use aleph_protocol::workbench::Grid;

    #[test]
    fn composition_grid_beyond_preview() {
        let mut grid = Grid {
            rows: (1..=51).map(|n| format!("r{n}")).collect(),
            columns: (1..=9).map(|n| format!("c{n}")).collect(),
            cells: Default::default(),
            sources: Default::default(),
            styles: Default::default(),
        };
        grid.cells
            .entry("r51".into())
            .or_default()
            .insert("c9".into(), "999".into());
        assert_eq!(
            selected_cells(&grid, &["r51".into()], "c9").unwrap(),
            ["999"]
        );
        for rows in [
            vec![],
            vec!["deleted".into()],
            vec!["r1".into(), "r1".into()],
        ] {
            assert!(selected_cells(&grid, &rows, "c9").is_err());
        }
        assert!(selected_cells(&grid, &["r51".into()], "missing").is_err());
        grid.cells.get_mut("r51").unwrap().insert(
            "c9".into(),
            "x".repeat(aleph_client::local_ipc::MAX_STRING_BYTES + 1),
        );
        assert!(matches!(
            selected_cells(&grid, &["r51".into()], "c9"),
            Err(WorkbenchError::TooLarge)
        ));
    }

    #[test]
    fn composition_grid_checks_escaped_bytes_before_copying() {
        let mut grid = Grid {
            rows: (0..3).map(|n| format!("row-{n}")).collect(),
            columns: vec!["value".into()],
            cells: Default::default(),
            sources: Default::default(),
            styles: Default::default(),
        };
        for row in &grid.rows {
            grid.cells
                .entry(row.clone())
                .or_default()
                .insert("value".into(), "\0".repeat(MAX_STRING_BYTES));
        }
        assert!(selected_cells(&grid, &grid.rows[..2], "value").is_ok());
        assert!(matches!(
            selected_cells(&grid, &grid.rows, "value"),
            Err(WorkbenchError::TooLarge)
        ));
        assert!(matches!(
            selected_cells(
                &grid,
                &vec!["id".into(); MAX_JSON_CONTAINER_ITEMS + 1],
                "value"
            ),
            Err(WorkbenchError::TooLarge)
        ));
    }
}
