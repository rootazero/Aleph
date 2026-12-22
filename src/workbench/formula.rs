//! Bounded arithmetic compiled to a flat stack program. References are bound
//! before each structural edit and re-encoded against the new axes afterwards.
use super::WorkbenchError;
use aleph_protocol::workbench::{CellValue, Grid};
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CellRef {
    row: String,
    column: String,
}
impl CellRef {
    fn at(grid: &Grid, r: usize, c: usize) -> Result<Self, FormulaError> {
        Ok(Self {
            row: grid.rows.get(r).ok_or(FormulaError)?.clone(),
            column: grid.columns.get(c).ok_or(FormulaError)?.clone(),
        })
    }
}
#[derive(Debug)]
struct FormulaError;
impl From<FormulaError> for WorkbenchError {
    fn from(_: FormulaError) -> Self {
        Self::Invalid
    }
}

enum Token {
    Number(f64),
    Ref(usize),
    Sum(usize, usize),
    Binary(u8),
    Missing,
}
struct Coordinate {
    source: std::ops::Range<usize>,
    row: usize,
    column: usize,
}
struct ReferenceSpan {
    source: std::ops::Range<usize>,
    cells: std::ops::Range<usize>,
    first: Coordinate,
    last: Option<Coordinate>,
}
#[derive(Default)]
struct Expr {
    code: Vec<Token>,
    refs: Vec<CellRef>,
    positions: Vec<ReferenceSpan>,
}
struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    grid: &'a Grid,
    expr: Expr,
}
fn parse_formula(text: &str, grid: &Grid) -> Result<Expr, FormulaError> {
    if !text.starts_with('=') || text.len() > 2048 || !text.is_ascii() {
        return Err(FormulaError);
    }
    let mut p = Parser {
        bytes: text.as_bytes(),
        pos: 1,
        grid,
        expr: Expr::default(),
    };
    p.expression(0, 0)?;
    p.space();
    if p.pos != text.len() || p.expr.code.len() > 256 {
        return Err(FormulaError);
    }
    Ok(p.expr)
}
impl Parser<'_> {
    fn peek(&self) -> u8 {
        self.bytes.get(self.pos).copied().unwrap_or(0)
    }
    fn space(&mut self) {
        while self.peek().is_ascii_whitespace() {
            self.pos += 1
        }
    }
    fn take(&mut self, s: &[u8]) -> bool {
        self.space();
        if self.bytes[self.pos..]
            .get(..s.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(s))
        {
            self.pos += s.len();
            true
        } else {
            false
        }
    }
    fn coordinate(&mut self) -> Result<Coordinate, FormulaError> {
        self.space();
        let begin = self.pos;
        let mut c = 0usize;
        while self.peek().is_ascii_alphabetic() {
            c = c
                .checked_mul(26)
                .and_then(|x| x.checked_add((self.peek().to_ascii_uppercase() - b'A' + 1) as usize))
                .ok_or(FormulaError)?;
            self.pos += 1;
        }
        let digits = self.pos;
        while self.peek().is_ascii_digit() {
            self.pos += 1
        }
        let r = std::str::from_utf8(&self.bytes[digits..self.pos])
            .unwrap()
            .parse::<usize>()
            .map_err(|_| FormulaError)?;
        if c == 0 || r == 0 || r > self.grid.rows.len() || c > self.grid.columns.len() {
            return Err(FormulaError);
        }
        Ok(Coordinate {
            source: begin..self.pos,
            row: r - 1,
            column: c - 1,
        })
    }
    fn expression(&mut self, min: u8, depth: u8) -> Result<(), FormulaError> {
        if depth > 32 {
            return Err(FormulaError);
        }
        if self.take(b"(") {
            self.expression(0, depth + 1)?;
            if !self.take(b")") {
                return Err(FormulaError);
            }
        } else if self.take(b"-") {
            self.expr.code.push(Token::Number(0.));
            self.expression(3, depth + 1)?;
            self.expr.code.push(Token::Binary(b'-'));
        } else if self.take(b"#REF!") {
            self.expr.code.push(Token::Missing)
        } else if self.take(b"SUM") {
            let begin = self.pos - 3;
            if !self.take(b"(") {
                return Err(FormulaError);
            }
            let first = self.coordinate()?;
            let (r, c) = (first.row, first.column);
            if !self.take(b":") {
                return Err(FormulaError);
            }
            let last = self.coordinate()?;
            let (end, col) = (last.row, last.column);
            if !self.take(b")") || end < r || col < c {
                return Err(FormulaError);
            }
            let start = self.expr.refs.len();
            if start + (end - r + 1) * (col - c + 1) > 1024 {
                return Err(FormulaError);
            }
            for i in r..=end {
                for j in c..=col {
                    self.expr.refs.push(CellRef::at(self.grid, i, j)?);
                }
            }
            self.expr.positions.push(ReferenceSpan {
                source: begin..self.pos,
                cells: start..self.expr.refs.len(),
                first,
                last: Some(last),
            });
            self.expr.code.push(Token::Sum(start, self.expr.refs.len()));
        } else if self.peek().is_ascii_alphabetic() {
            let begin = self.pos;
            let first = self.coordinate()?;
            let (r, c) = (first.row, first.column);
            let start = self.expr.refs.len();
            self.expr.positions.push(ReferenceSpan {
                source: begin..self.pos,
                cells: start..start + 1,
                first,
                last: None,
            });
            self.expr.code.push(Token::Ref(start));
            self.expr.refs.push(CellRef::at(self.grid, r, c)?);
        } else {
            let start = self.pos;
            while self.peek().is_ascii_digit() || self.peek() == b'.' {
                self.pos += 1
            }
            if matches!(self.peek(), b'e' | b'E') {
                self.pos += 1;
                if matches!(self.peek(), b'+' | b'-') {
                    self.pos += 1
                }
                while self.peek().is_ascii_digit() {
                    self.pos += 1
                }
            }
            let n = number(std::str::from_utf8(&self.bytes[start..self.pos]).unwrap())?;
            self.expr.code.push(Token::Number(n));
        }
        loop {
            self.space();
            let op = self.peek();
            let precedence = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 2,
                _ => break,
            };
            if precedence < min {
                break;
            }
            self.pos += 1;
            self.expression(precedence + 1, depth + 1)?;
            self.expr.code.push(Token::Binary(op));
        }
        Ok(())
    }
}
fn number(text: &str) -> Result<f64, FormulaError> {
    text.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or(FormulaError)
}

type Value = Result<f64, &'static str>;
fn finite(n: f64) -> Value {
    if n.is_finite() {
        Ok(n)
    } else {
        Err("#NUM!")
    }
}
impl Expr {
    fn evaluate(&self, values: &HashMap<CellRef, Value>) -> Value {
        let mut stack = Vec::new();
        for token in &self.code {
            let n = match *token {
                Token::Missing => return Err("#REF!"),
                Token::Number(n) => n,
                Token::Ref(i) => values.get(&self.refs[i]).copied().unwrap_or(Ok(0.))?,
                Token::Sum(a, b) => {
                    let mut sum = 0.;
                    for cell in &self.refs[a..b] {
                        if let Some(value) = values.get(cell) {
                            sum = finite(sum + (*value)?)?
                        }
                    }
                    sum
                }
                Token::Binary(op) => {
                    let b = stack.pop().ok_or("#VALUE!")?;
                    let a = stack.pop().ok_or("#VALUE!")?;
                    match op {
                        b'+' => a + b,
                        b'-' => a - b,
                        b'*' => a * b,
                        _ if b == 0. => return Err("#DIV/0!"),
                        _ => a / b,
                    }
                }
            };
            stack.push(finite(n)?);
        }
        stack.pop().ok_or("#VALUE!")
    }
}

fn bind(grid: &Grid, budget: &mut usize) -> Result<HashMap<CellRef, Expr>, WorkbenchError> {
    let mut formulas = HashMap::new();
    for (row, cells) in &grid.sources {
        for (col, source) in cells {
            if let CellValue::Formula { formula } = source {
                let expr = parse_formula(formula, grid)?;
                *budget = budget
                    .checked_sub(expr.refs.len() + expr.code.len())
                    .ok_or(WorkbenchError::TooLarge)?;
                formulas.insert(
                    CellRef {
                        row: row.clone(),
                        column: col.clone(),
                    },
                    expr,
                );
            }
        }
    }
    Ok(formulas)
}
fn address(row: usize, mut col: usize) -> String {
    let mut label = String::new();
    loop {
        label.insert(0, (b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    format!("{label}{}", row + 1)
}

pub(super) fn restructure(
    grid: &mut Grid,
    budget: &mut usize,
    edit: impl FnOnce(&mut Grid) -> Result<(), WorkbenchError>,
) -> Result<(), WorkbenchError> {
    let bound = bind(grid, budget)?;
    edit(grid)?;
    let rows: HashMap<_, _> = grid
        .rows
        .iter()
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    let cols: HashMap<_, _> = grid
        .columns
        .iter()
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    for (cell, expr) in bound {
        let Some(CellValue::Formula { formula }) = grid
            .sources
            .get_mut(&cell.row)
            .and_then(|row| row.get_mut(&cell.column))
        else {
            continue;
        };
        // Invalidate even when an interior range member is removed. A later
        // insertion (including one reusing the ID) cannot revive the reference.
        let rewrite = |formula: &mut String, coordinate: Coordinate, target: &CellRef| {
            let row = rows[&target.row];
            let column = cols[&target.column];
            if (row, column) != (coordinate.row, coordinate.column) {
                formula.replace_range(coordinate.source, &address(row, column));
            }
        };
        for span in expr.positions.into_iter().rev() {
            let targets = &expr.refs[span.cells];
            if targets
                .iter()
                .any(|r| !rows.contains_key(&r.row) || !cols.contains_key(&r.column))
            {
                formula.replace_range(span.source, "#REF!");
                continue;
            }
            // Rewrite right to left so a longer address cannot shift a pending span.
            if let Some(last) = span.last {
                rewrite(formula, last, &targets[targets.len() - 1]);
            }
            rewrite(formula, span.first, &targets[0]);
        }
    }
    Ok(())
}

pub(super) fn recalculate(grid: &mut Grid) -> Result<(), WorkbenchError> {
    let formulas = bind(grid, &mut 65536)?;
    let mut values = HashMap::new();
    for (row, cells) in &grid.sources {
        for (col, source) in cells {
            match source {
                CellValue::Number { number: n } => {
                    values.insert(
                        CellRef {
                            row: row.clone(),
                            column: col.clone(),
                        },
                        Ok(number(n)?),
                    );
                }
                CellValue::Text(_) => return Err(WorkbenchError::Invalid),
                CellValue::Formula { .. } => {}
            }
        }
    }
    let mut remaining = HashMap::new();
    let mut dependents: HashMap<&CellRef, Vec<&CellRef>> = HashMap::new();
    let mut ready = VecDeque::new();
    for (cell, expr) in &formulas {
        let mut count = 0;
        for target in &expr.refs {
            if formulas.contains_key(target) {
                count += 1;
                dependents.entry(target).or_default().push(cell);
            }
        }
        remaining.insert(cell, count);
        if count == 0 {
            ready.push_back(cell);
        }
    }
    while let Some(cell) = ready.pop_front() {
        values.insert(cell.clone(), formulas[cell].evaluate(&values));
        if let Some(next) = dependents.get(cell) {
            for child in next {
                let n = remaining.get_mut(child).unwrap();
                *n -= 1;
                if *n == 0 {
                    ready.push_back(child);
                }
            }
        }
    }
    // The residual graph is precisely cycles and their downstream dependents.
    for cell in formulas.keys() {
        values.entry(cell.clone()).or_insert(Err("#CYCLE!"));
    }
    for (cell, value) in values {
        grid.cells.entry(cell.row).or_default().insert(
            cell.column,
            value.map(|n| n.to_string()).unwrap_or_else(str::to_owned),
        );
    }
    Ok(())
}
pub(super) fn validate_input(
    value: &CellValue,
    grid: &Grid,
    budget: &mut usize,
) -> Result<(), WorkbenchError> {
    let cost = match value {
        CellValue::Text(_) => 1,
        CellValue::Number { number: n } => {
            number(n)?;
            1
        }
        CellValue::Formula { formula } => {
            let e = parse_formula(formula, grid)?;
            e.refs.len() + e.code.len()
        }
    };
    *budget = budget.checked_sub(cost).ok_or(WorkbenchError::TooLarge)?;
    Ok(())
}
