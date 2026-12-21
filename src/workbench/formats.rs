use super::{office, WorkbenchError as Error};
use crate::export::MAX_EXPORTED_DOCUMENT_BYTES;
use aleph_protocol::workbench::{Block, Body, CellValue, Document, Grid, OfficeFormat, Revision};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use Error::{Invalid, TooLarge};

pub(super) fn import_text(bytes: &[u8]) -> Result<&str, Error> {
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(TooLarge);
    }
    std::str::from_utf8(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).map_err(|_| Invalid)
}

pub(super) fn import_office(format: OfficeFormat, bytes: &[u8]) -> Result<Body, Error> {
    let text = import_text(bytes)?;
    match format {
        OfficeFormat::Html => Err(Invalid),
        OfficeFormat::Markdown => markdown(text),
        OfficeFormat::Csv => csv(text),
    }
}
fn markdown(input: &str) -> Result<Body, Error> {
    let mut blocks = Vec::new();
    let mut text = String::new();
    let mut list = None;
    let mut table = empty_grid();
    let mut cells = Vec::new();
    for event in Parser::new_ext(input, Options::ENABLE_TABLES) {
        let id = || format!("b{}", blocks.len());
        match event {
            Event::Start(Tag::Table(columns)) if columns.len() > 256 => return Err(TooLarge),
            Event::End(TagEnd::TableCell) => cells.push(CellValue::Text(std::mem::take(&mut text))),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                append_row(&mut table, std::mem::take(&mut cells))?
            }
            Event::End(TagEnd::Table) => {
                office::apply(&mut table, vec![])?;
                blocks.push(Block::Grid {
                    id: id(),
                    grid: std::mem::replace(&mut table, empty_grid()),
                });
            }
            Event::Start(Tag::List(_)) if list.is_none() => list = Some(Vec::new()),
            Event::Start(Tag::List(_)) => return Err(Invalid),
            Event::Text(s) | Event::Code(s) | Event::InlineHtml(s) | Event::Html(s) => {
                text.push_str(&s)
            }
            Event::SoftBreak | Event::HardBreak => text.push('\n'),
            Event::End(TagEnd::Heading(_)) => blocks.push(Block::Title {
                id: id(),
                text: std::mem::take(&mut text),
            }),
            Event::End(TagEnd::Paragraph | TagEnd::CodeBlock | TagEnd::HtmlBlock)
                if list.is_none() =>
            {
                blocks.push(Block::Paragraph {
                    id: id(),
                    text: std::mem::take(&mut text),
                })
            }
            Event::End(TagEnd::Item) => list
                .as_mut()
                .ok_or(Invalid)?
                .push(std::mem::take(&mut text)),
            Event::End(TagEnd::List(_)) => blocks.push(Block::List {
                id: id(),
                items: list.take().ok_or(Invalid)?,
            }),
            _ => {}
        }
        if blocks.len() > 4096 {
            return Err(TooLarge);
        }
    }
    Ok(Body::Document(blocks))
}
fn dangerous(s: &str) -> bool {
    s.trim_start_matches(|c: char| {
        c.is_whitespace() || c.is_control() || matches!(c, '\u{feff}' | '\u{200b}')
    })
    .starts_with(['=', '+', '-', '@'])
}
fn empty_grid() -> Grid {
    Grid {
        rows: Vec::new(),
        columns: Vec::new(),
        cells: Default::default(),
        sources: Default::default(),
        styles: Default::default(),
    }
}

fn append_row(grid: &mut Grid, cells: Vec<CellValue>) -> Result<(), Error> {
    if grid.rows.len() >= 4096 || cells.len() > 256 || (grid.rows.len() + 1) * cells.len() > 16384 {
        return Err(TooLarge);
    }
    if grid.rows.is_empty() {
        grid.columns = (0..cells.len()).map(|col| format!("c{col}")).collect();
    }
    if cells.len() != grid.columns.len() {
        return Err(Invalid);
    }
    let row = format!("r{}", grid.rows.len());
    for (column, value) in grid.columns.iter().zip(cells) {
        match value {
            CellValue::Text(text) => {
                if !text.is_empty() {
                    grid.cells
                        .entry(row.clone())
                        .or_default()
                        .insert(column.clone(), text);
                }
            }
            typed => {
                grid.sources
                    .entry(row.clone())
                    .or_default()
                    .insert(column.clone(), typed);
            }
        }
    }
    grid.rows.push(row);
    Ok(())
}

// Accept fixed-scale amounts without stripping any significant digits or identifier prefixes.
fn csv_number_literal(value: &str) -> &str {
    if let Some((_, fraction)) = value.split_once('.') {
        if fraction.ends_with('0') && fraction.bytes().all(|byte| byte.is_ascii_digit()) {
            return value.trim_end_matches('0').trim_end_matches('.');
        }
    }
    value
}

fn csv(input: &str) -> Result<Body, Error> {
    let mut grid = empty_grid();
    let mut chars = input.chars().peekable();
    while chars.peek().is_some() {
        let mut cells = Vec::new();
        loop {
            if cells.len() >= 256 {
                return Err(TooLarge);
            }
            let mut value = String::new();
            if chars.next_if_eq(&'"').is_some() {
                loop {
                    match chars.next().ok_or(Invalid)? {
                        '"' if chars.next_if_eq(&'"').is_none() => break,
                        c => value.push(c),
                    }
                }
            } else {
                while let Some(c) = chars.next_if(|c| !matches!(c, ',' | '\r' | '\n')) {
                    if c == '"' {
                        return Err(Invalid);
                    }
                    value.push(c)
                }
            }
            let cell = if value
                .strip_prefix('\'')
                .is_some_and(|s| dangerous(s) || s.starts_with('\''))
            {
                CellValue::Text(value[1..].into())
            } else if value
                .parse::<f64>()
                .is_ok_and(|n| n.is_finite() && n.to_string() == csv_number_literal(&value))
            {
                CellValue::Number { number: value }
            } else {
                CellValue::Text(value)
            };
            cells.push(cell);
            match chars.next() {
                Some(',') => continue,
                Some('\r') => {
                    chars.next_if_eq(&'\n');
                }
                Some('\n') | None => {}
                _ => return Err(Invalid),
            }
            break;
        }
        append_row(&mut grid, cells)?;
    }
    if grid.rows.is_empty() {
        return Err(Invalid);
    }
    office::apply(&mut grid, vec![])?;
    Ok(Body::Sheet(grid))
}
fn write_csv(grid: &Grid) -> Result<String, Error> {
    let mut out = String::new();
    for row in &grid.rows {
        for (i, column) in grid.columns.iter().enumerate() {
            if i != 0 {
                out.push(',')
            }
            let value = grid
                .cells
                .get(row)
                .and_then(|line| line.get(column))
                .map(String::as_str)
                .unwrap_or_default();
            let text = matches!(
                grid.sources.get(row).and_then(|line| line.get(column)),
                None | Some(CellValue::Text(_))
            );
            let quoted = value.contains([',', '"', '\n', '\r']);
            if quoted {
                out.push('"')
            }
            if text && (dangerous(value) || value.starts_with('\'')) {
                out.push('\'')
            }
            out.push_str(&value.replace('"', "\"\""));
            if quoted {
                out.push('"')
            }
            if out.len() as u64 > MAX_EXPORTED_DOCUMENT_BYTES {
                return Err(TooLarge);
            }
        }
        out.push_str("\r\n");
    }
    Ok(out)
}
fn write_markdown(blocks: &[Block]) -> Result<String, Error> {
    fn literal(s: &str) -> String {
        let mut out = String::new();
        for c in s.chars() {
            if c.is_ascii_punctuation() {
                out.push('\\')
            }
            out.push(c)
        }
        out
    }
    let mut out = String::new();
    for b in blocks {
        match b {
            Block::Title { text, .. } => out.push_str(&format!("# {}\n", literal(text))),
            Block::Paragraph { text, .. } => out.push_str(&format!("{}\n", literal(text))),
            Block::List { items, .. } => {
                for item in items {
                    out.push_str(&format!("- {}\n", literal(item)))
                }
            }
            Block::Grid { grid, .. } => {
                for (index, row) in grid.rows.iter().enumerate() {
                    out.push('|');
                    for col in &grid.columns {
                        if let Some(value) = grid.cells.get(row).and_then(|line| line.get(col)) {
                            // Character references survive the table lexer, including literal
                            // pipes, backslashes, line breaks and edge whitespace.
                            use std::fmt::Write;
                            for ch in value.chars() {
                                if matches!(ch, '\n' | '\r' | '\t' | ' ' | '|' | '\\' | '&') {
                                    write!(out, "&#{};", ch as u32).unwrap();
                                } else {
                                    if ch.is_ascii_punctuation() {
                                        out.push('\\');
                                    }
                                    out.push(ch);
                                }
                            }
                        }
                        out.push('|')
                    }
                    out.push('\n');
                    if out.len() as u64 > MAX_EXPORTED_DOCUMENT_BYTES {
                        return Err(TooLarge);
                    }
                    if index == 0 {
                        out.push_str(&"|---".repeat(grid.columns.len()));
                        out.push_str("|\n")
                    }
                }
            }
        }
        out.push('\n')
    }
    Ok(out)
}
pub(super) fn snapshot(
    doc: &Document,
    revision: Revision,
    format: OfficeFormat,
) -> Result<(Revision, Vec<u8>), Error> {
    if doc.revision != revision {
        return Err(Error::Conflict {
            current: doc.revision,
        });
    }
    Ok((doc.revision, export_office(doc, format)?))
}
fn export_office(doc: &Document, format: OfficeFormat) -> Result<Vec<u8>, Error> {
    let out = match (format, &doc.body) {
        (OfficeFormat::Csv, Body::Sheet(grid)) => write_csv(grid)?,
        (OfficeFormat::Markdown, Body::Document(blocks)) => write_markdown(blocks)?,
        (OfficeFormat::Html, _) => crate::export::render_office_html(
            match &doc.body {
                Body::Document(blocks) => blocks
                    .iter()
                    .find_map(|block| match block {
                        Block::Title { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
                        _ => None,
                    })
                    .unwrap_or(&doc.key.id),
                Body::Sheet(_) => &doc.key.id,
                Body::Simulation(_) | Body::Surface(_) | Body::UnsupportedSurface { .. } => {
                    return Err(Invalid)
                }
            },
            doc.revision.0,
            &render_body(doc, MAX_EXPORTED_DOCUMENT_BYTES as usize)?,
        ),
        _ => return Err(Invalid),
    };
    if out.len() as u64 > MAX_EXPORTED_DOCUMENT_BYTES {
        return Err(TooLarge);
    }
    Ok(out.into_bytes())
}
pub(crate) fn render_body(document: &Document, max: usize) -> Result<String, Error> {
    fn text(html: &mut String, value: &str, max: usize) -> Result<(), Error> {
        for ch in value.chars() {
            if html.len() >= max {
                return Err(Error::TooLarge);
            }
            match ch {
                '&' => html.push_str("&amp;"),
                '<' => html.push_str("&lt;"),
                '>' => html.push_str("&gt;"),
                _ => html.push(ch),
            }
        }
        Ok(())
    }
    fn table(html: &mut String, grid: &Grid, max: usize) -> Result<(), Error> {
        html.push_str("<table>");
        for row in &grid.rows {
            html.push_str("<tr>");
            for column in &grid.columns {
                html.push_str("<td>");
                let style = grid
                    .styles
                    .get(row)
                    .and_then(|line| line.get(column))
                    .copied()
                    .unwrap_or_default();
                if style.bold {
                    html.push_str("<strong>")
                }
                if style.italic {
                    html.push_str("<em>")
                }
                if let Some(value) = grid.cells.get(row).and_then(|line| line.get(column)) {
                    text(html, value, max)?;
                }
                if style.italic {
                    html.push_str("</em>")
                }
                if style.bold {
                    html.push_str("</strong>")
                }
                html.push_str("</td>");
                if html.len() > max {
                    return Err(Error::TooLarge);
                }
            }
            html.push_str("</tr>");
            if html.len() > max {
                return Err(Error::TooLarge);
            }
        }
        html.push_str("</table>");
        Ok(())
    }
    let mut html = String::new();
    match &document.body {
        Body::Simulation(_) | Body::Surface(_) | Body::UnsupportedSurface { .. } => {
            return Err(Invalid)
        }
        Body::Sheet(grid) => table(&mut html, grid, max)?,
        Body::Document(blocks) => {
            for block in blocks {
                match block {
                    Block::Grid { grid, .. } => table(&mut html, grid, max)?,
                    Block::Title { text: value, .. } => {
                        html.push_str("<h1>");
                        text(&mut html, value, max)?;
                        html.push_str("</h1>");
                    }
                    Block::Paragraph { text: value, .. } => {
                        html.push_str("<p>");
                        text(&mut html, value, max)?;
                        html.push_str("</p>");
                    }
                    Block::List { items, .. } => {
                        html.push_str("<ul>");
                        for item in items {
                            html.push_str("<li>");
                            text(&mut html, item, max)?;
                            html.push_str("</li>");
                            if html.len() > max {
                                return Err(Error::TooLarge);
                            }
                        }
                        html.push_str("</ul>");
                    }
                }
                if html.len() > max {
                    return Err(Error::TooLarge);
                }
            }
        }
    }
    if html.len() > max {
        return Err(Error::TooLarge);
    }
    Ok(html)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::workbench::{ResourceKey, ResourceKind};
    use OfficeFormat::*;
    fn doc(body: Body) -> Document {
        Document {
            key: ResourceKey {
                session: "s".into(),
                id: "report".into(),
                kind: if matches!(body, Body::Sheet(_)) {
                    ResourceKind::Sheet
                } else {
                    ResourceKind::Document
                },
            },
            revision: Revision(1),
            body,
        }
    }
    #[test]
    fn csv_fixed_decimals_are_numeric_in_products_and_sums() {
        let mut d = doc(import_office(Csv, b"12.50,-2.50,0,0,0,2.00,00123.00,9007199254740993.00,1.2345678901234567890,=2,-2+3,2.,2.0e0").unwrap());
        let Body::Sheet(grid) = &mut d.body else {
            panic!()
        };
        let op = serde_json::from_value(serde_json::json!({
            "op":"paste", "row_id":"r0", "column_id":"c2",
            "values":[[{"formula":"=A1*2"},{"formula":"=B1*2"},{"formula":"=SUM(A1:B1)"}]]
        }))
        .unwrap();
        office::apply(grid, vec![op]).unwrap();
        assert_eq!(grid.cells["r0"]["c2"], "25");
        assert_eq!(grid.cells["r0"]["c3"], "-5");
        assert_eq!(grid.cells["r0"]["c4"], "10");
        assert_eq!(export_office(&d,Csv).unwrap(), b"12.5,-2.5,25,-5,10,2,00123.00,9007199254740993.00,1.2345678901234567890,'=2,'-2+3,2.,2.0e0\r\n");
    }
    #[test]
    fn csv_preserves_identifiers_and_precision() {
        let input = "00123,9007199254740993,1.234567890123456789,-2, =X,000,-0012";
        let d = doc(import_office(Csv, input.as_bytes()).unwrap());
        let Body::Sheet(grid) = &d.body else { panic!() };
        assert_eq!(grid.cells["r0"]["c0"], "00123");
        assert_eq!(grid.cells["r0"]["c1"], "9007199254740993");
        assert_eq!(
            export_office(&d, Csv).unwrap(),
            b"00123,9007199254740993,1.234567890123456789,-2,' =X,000,'-0012\r\n"
        );
    }
    #[test]
    fn multiline_markdown_table_preserves_literal_escapes() {
        let mut d = doc(import_office(Markdown, b"|X|Y|\n|---|---|\n|a|b|\n").unwrap());
        let Body::Document(blocks) = &mut d.body else {
            panic!()
        };
        let Block::Grid { grid, .. } = &mut blocks[0] else {
            panic!()
        };
        grid.cells
            .get_mut("r0")
            .unwrap()
            .insert("c0".into(), "第一行\n第二行\\|\\n\r\n<br>&#10;".into());
        grid.cells
            .get_mut("r1")
            .unwrap()
            .insert("c1".into(), "\\\\| \n \r".into());
        assert_eq!(
            import_office(Markdown, &export_office(&d, Markdown).unwrap()).unwrap(),
            d.body
        );
    }
    #[test]
    fn html_uses_first_title() {
        let d = doc(import_office(Markdown, b"paragraph\n\n# Weekly report\n\n# Next").unwrap());
        assert!(String::from_utf8(export_office(&d, Html).unwrap())
            .unwrap()
            .contains("<title>Weekly report</title>"));
    }
    #[test]
    fn csv_quotes_and_formula_text() {
        let data = "\u{feff}-2, =1,\t+2, -3, @a,\"中,\"\"文\n行\"\r\n";
        let d = doc(import_office(Csv, data.as_bytes()).unwrap());
        let out = String::from_utf8(export_office(&d, Csv).unwrap()).unwrap();
        let mut fields = out.split(',');
        let csv_number = fields.next().unwrap();
        assert_eq!(csv_number, "-2");
        for escaped_text in fields.take(4) {
            assert!(escaped_text.starts_with('\''));
        }
        assert_eq!(import_office(Csv, out.as_bytes()).unwrap(), d.body);
        for bad in ["a,b\nc", "\"a", "a\"b", "\"a\"b"] {
            assert!(import_office(Csv, bad.as_bytes()).is_err());
        }
        assert!(import_office(Csv, &vec![b'x'; 8 * 1024 * 1024 + 1]).is_err());
    }
    #[test]
    fn markdown_supported_blocks() {
        let d = doc(
            import_office(Markdown, "# 标题\n\n正文 & <script>\n\n- A\n- B".as_bytes()).unwrap(),
        );
        assert!(
            matches!(&d.body,Body::Document(b) if matches!(&b[..],[Block::Title{..},Block::Paragraph{..},Block::List{items,..}] if items.len()==2))
        );
        assert_eq!(
            import_office(Markdown, &export_office(&d, Markdown).unwrap()).unwrap(),
            d.body
        );
        let html = String::from_utf8(export_office(&d, Html).unwrap()).unwrap();
        assert!(html.contains("&lt;script&gt;") && html.contains("&amp;"));
        assert!(import_office(Html, b"test").is_err());
    }
    #[test]
    fn markdown_table_keeps_editable_values_without_evaluating_text() {
        let d = doc(import_office(Markdown, b"|X|Y|\n|---|---|\n|2|=A1*2|\n").unwrap());
        let Body::Document(blocks) = &d.body else {
            panic!()
        };
        let [Block::Grid { grid, .. }] = blocks.as_slice() else {
            panic!()
        };
        assert_eq!(grid.cells["r1"]["c1"], "=A1*2");
        assert_eq!(
            import_office(Markdown, &export_office(&d, Markdown).unwrap()).unwrap(),
            d.body
        );
    }
    #[test]
    fn export_pins_single_revision() {
        let d = doc(import_office(Markdown, b"# title").unwrap());
        let requested_revision = d.revision;
        let (exported_revision, _) = snapshot(&d, requested_revision, Html).unwrap();
        assert_eq!(exported_revision, requested_revision);
        assert!(snapshot(&d, Revision(2), Html).is_err());
    }
}
