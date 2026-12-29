//! Shared grid template area parsing and validation.

use crate::Token;

/// Parse `grid-template-areas` into rows of named cells. Null cells are
/// represented by `None`; invalid or non-rectangular areas produce no areas.
pub fn parse_grid_template_areas(tokens: &[Token]) -> Vec<Vec<Option<String>>> {
    let parse_row = |row: &str| {
        let mut cells = Vec::new();
        let mut chars = row.chars().peekable();
        while let Some(c) = chars.next() {
            if c.is_whitespace() {
                continue;
            }
            if c == '.' {
                // A run of dots is one null cell. Whitespace separates runs,
                // so ". ." remains two cells while ".." is one.
                while chars.peek() == Some(&'.') {
                    chars.next();
                }
                cells.push(None);
            } else {
                let mut name = String::new();
                name.push(c);
                while let Some(&next) = chars.peek() {
                    if next.is_whitespace() || next == '.' {
                        break;
                    }
                    name.push(next);
                    chars.next();
                }
                cells.push(Some(name));
            }
        }
        cells
    };

    let mut rows = Vec::new();
    for token in tokens {
        match token {
            Token::WhiteSpace | Token::Eof => {},
            Token::Str(row) => rows.push(parse_row(row)),
            _ => return Vec::new(),
        }
    }
    let Some(columns) = rows.first().map(Vec::len) else {
        return Vec::new();
    };
    if columns == 0 || rows.iter().any(|row| row.len() != columns) {
        return Vec::new();
    }

    // Every named area must occupy one rectangle, not an L-shape or a
    // diagonal. The cell count check also proves that no other name occurs
    // inside the rectangle.
    let mut bounds: std::collections::BTreeMap<String, (usize, usize, usize, usize, usize)> =
        std::collections::BTreeMap::new();
    for (row_index, row) in rows.iter().enumerate() {
        for (col_index, cell) in row.iter().enumerate() {
            if let Some(name) = cell {
                let entry = bounds.entry(name.clone()).or_insert((row_index, col_index, row_index, col_index, 0));
                entry.0 = entry.0.min(row_index);
                entry.1 = entry.1.min(col_index);
                entry.2 = entry.2.max(row_index);
                entry.3 = entry.3.max(col_index);
                entry.4 += 1;
            }
        }
    }
    if bounds.values().any(|(r0, c0, r1, c1, count)| {
        *count != (r1 - r0 + 1) * (c1 - c0 + 1)
    }) {
        return Vec::new();
    }
    rows
}
