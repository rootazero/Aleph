//! Dirty-row tracking and the wire patch.
//!
//! Rows are re-sent whole rather than cell-by-cell. Cell-level diffs save
//! bandwidth but buy a whole class of "one cell never updated" bugs, and a row
//! is only ~200 cells. Whole-row re-send has the property that every frame is
//! self-healing.

use aleph_protocol::pty::PtyAttrs;
pub use aleph_protocol::pty::{
    PtyRowPatch as RowPatch, PtyScreenPatch as ScreenPatch, PtyStyleRun as StyleRun,
};

use super::grid::{Cell, Grid};

/// Fold one row's cells into style runs. Spacer cells (the right half of a
/// wide glyph) carry no character and are dropped: the client re-derives the
/// width from the glyph itself.
pub(crate) fn row_runs(cells: &[Cell]) -> Vec<StyleRun> {
    let mut runs = Vec::new();
    let mut visible = cells.iter().filter(|cell| !cell.is_spacer()).peekable();
    while let Some(first) = visible.next() {
        // Most rows have one style. Start later runs at the usual small String capacity.
        let mut text = String::with_capacity(if runs.is_empty() { cells.len() } else { 8 });
        text.push(first.ch);
        while let Some(cell) = visible
            .next_if(|cell| cell.fg == first.fg && cell.bg == first.bg && cell.attrs == first.attrs)
        {
            text.push(cell.ch);
        }
        runs.push(StyleRun {
            text,
            fg: first.fg,
            bg: first.bg,
            attrs: PtyAttrs(first.attrs.0),
        });
    }
    runs
}

pub(crate) fn patch_rows(grid: &Grid, rows: impl IntoIterator<Item = u16>) -> Vec<RowPatch> {
    rows.into_iter()
        .map(|row| RowPatch {
            row,
            runs: row_runs(grid.row_cells(row)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use aleph_protocol::pty::PtyAttrs;

    use crate::screen::grid::Color;
    use crate::screen::Screen;

    #[test]
    fn only_dirty_rows_are_emitted() {
        let mut s = Screen::new(4, 20);
        s.feed(b"a\r\nb\r\n");
        let p = s.take_patch().expect("first write is dirty");
        let rows: Vec<u16> = p.rows.iter().map(|r| r.row).collect();
        assert_eq!(rows, vec![0, 1], "untouched rows 2 and 3 must not ship");
    }

    /// The whole point of the 16 ms cadence: a quiet terminal costs nothing.
    #[test]
    fn a_second_take_with_no_writes_is_none() {
        let mut s = Screen::new(4, 20);
        s.feed(b"a");
        let _ = s.take_patch();
        assert!(
            s.take_patch().is_none(),
            "a quiet screen must produce no frame"
        );
    }

    #[test]
    fn same_style_cells_collapse_into_one_run() {
        let mut s = Screen::new(2, 20);
        s.feed(b"\x1b[31mRED\x1b[0mplain");
        let p = s.take_patch().expect("dirty");
        let runs = &p.rows[0].runs;
        assert_eq!(runs.len(), 2, "two styles, two runs");
        assert_eq!(runs[0].text, "RED");
        assert_eq!(runs[0].fg, Color::Indexed(1));
        assert_eq!(runs[1].text.trim_end(), "plain");
        assert_eq!(runs[1].fg, Color::Default);
        assert_eq!(runs[1].attrs, PtyAttrs::default());
    }

    #[test]
    fn a_title_change_rides_along_and_is_reported_once() {
        let mut s = Screen::new(2, 20);
        s.feed(b"\x1b]0;t1\x07x");
        assert_eq!(s.take_patch().and_then(|p| p.title), Some("t1".to_string()));
        s.feed(b"y");
        assert_eq!(
            s.take_patch().and_then(|p| p.title),
            None,
            "an unchanged title must not reship"
        );
    }

    /// A full snapshot is what `pty.attach` hands a fresh client, so it must
    /// carry every row — including the ones no write has touched.
    #[test]
    fn a_full_patch_carries_every_row() {
        let mut s = Screen::new(4, 20);
        s.feed(b"only-row-0");
        let full = s.full_patch();
        assert_eq!(full.rows.len(), 4);
        assert_eq!(full.cursor, Some(s.grid.cursor()));
    }

    #[test]
    fn repeated_full_patches_preserve_styled_wide_text_and_pending_diff() {
        let mut s = Screen::new(2, 6);
        s.feed("\x1b[1;38;2;1;2;3;44m界a\x1b[0mb\x07".as_bytes());
        let full = s.full_patch();
        assert_eq!(s.full_patch(), full);
        assert!(!full.bell);
        let runs = &full.rows[0].runs;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].text, "界a");
        assert_eq!(runs[0].fg, Color::Rgb(1, 2, 3));
        assert_eq!(runs[0].bg, Color::Indexed(4));
        assert_eq!(runs[0].attrs, PtyAttrs(PtyAttrs::BOLD));
        assert_eq!(runs[1].text, "b  ");
        let diff = s.take_patch().unwrap();
        assert_eq!(diff.rows, full.rows[..1]);
        assert!(diff.bell);
        assert!(s.take_patch().is_none());
    }

    /// A resize changes what every coordinate on the wire means (new width,
    /// possibly new height). If `take_patch` after a resize did not cover
    /// the new geometry, a client that resized larger would keep stale
    /// blank cells past the old boundary with no way to self-heal.
    #[test]
    fn a_resize_marks_the_new_geometry_dirty() {
        let mut s = Screen::new(2, 20);
        s.feed(b"hi");
        let _ = s.take_patch(); // drain the initial write's dirty state

        s.resize(5, 20);

        let p = s
            .take_patch()
            .expect("a resize must always produce a patch");
        let rows: Vec<u16> = p.rows.iter().map(|r| r.row).collect();
        assert_eq!(
            rows,
            vec![0, 1, 2, 3, 4],
            "every row of the new, larger geometry must ship"
        );
    }

    /// `Screen::resize` marks the current grid dirty unconditionally, even
    /// when the requested dimensions match the current ones -- a case
    /// where `Grid::resize` itself is a genuine no-op and marks nothing
    /// (its early return). That is deliberate: a resize call is the moment
    /// the CLIENT's viewport changed, a `Screen`/wire-level event distinct
    /// from whether the `Grid`'s own dimensions moved. Asserted through
    /// `take_patch`, not `full_patch`: `full_patch` ignores the dirty set
    /// entirely and would pass even if this line were dropped as a
    /// "simplification".
    #[test]
    fn a_same_dimensions_resize_still_forces_a_full_repaint() {
        let mut s = Screen::new(3, 20);
        s.feed(b"hi");
        let _ = s.take_patch(); // drain the initial write's dirty state

        s.resize(3, 20); // same dimensions: a no-op at the Grid level

        let p = s
            .take_patch()
            .expect("a same-dimensions resize must still repaint");
        let rows: Vec<u16> = p.rows.iter().map(|r| r.row).collect();
        assert_eq!(
            rows,
            vec![0, 1, 2],
            "every row must still be reported dirty"
        );
    }

    /// A row dirtied by a write keeps its index in the dirty set. If a
    /// resize then shrinks the grid, that index can be >= the new row
    /// count -- `patch_rows` does not filter it, so an unfiltered stale
    /// index would ship a `RowPatch` labelled with a row number the
    /// client's now-smaller grid does not have.
    #[test]
    fn a_shrinking_resize_drops_dirty_rows_that_no_longer_exist() {
        let mut s = Screen::new(5, 20);
        s.feed(b"a\r\nb\r\nc\r\nd\r\ne"); // dirties rows 0..=4; left undrained on purpose

        s.resize(3, 20); // shrink to 3 rows -- rows 3 and 4 no longer exist

        let p = s
            .take_patch()
            .expect("a resize must always produce a patch");
        let rows: Vec<u16> = p.rows.iter().map(|r| r.row).collect();
        assert_eq!(
            rows,
            vec![0, 1, 2],
            "no row index past the new geometry may ship"
        );
    }
}
