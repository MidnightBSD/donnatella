//! Shared grid template area parsing and validation.

use crate::{Token, Tokenizer};
use crate::values::{canonical_value, css_wide};

/// Parse `grid-template-areas` into rows of named cells. Null cells are
/// represented by `None`; invalid or non-rectangular areas produce no areas.
pub fn parse_grid_template_areas(tokens: &[Token]) -> Vec<Vec<Option<String>>> {
    let whitespace = |c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c');
    let name_character = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii();
    let parse_row = |row: &str| {
        let mut cells = Vec::new();
        let mut chars = row.chars().peekable();
        while let Some(c) = chars.next() {
            if whitespace(c) {
                continue;
            }
            if c == '.' {
                // A run of dots is one null cell. Whitespace separates runs,
                // so ". ." remains two cells while ".." is one.
                while chars.peek() == Some(&'.') {
                    chars.next();
                }
                cells.push(None);
            } else if name_character(c) {
                let mut name = String::new();
                name.push(c);
                while let Some(&next) = chars.peek() {
                    if !name_character(next) {
                        break;
                    }
                    name.push(next);
                    chars.next();
                }
                cells.push(Some(name));
            } else {
                return None;
            }
        }
        Some(cells)
    };

    let mut rows = Vec::new();
    for token in tokens {
        match token {
            Token::WhiteSpace | Token::Eof => {},
            Token::Str(row) => {
                let Some(cells) = parse_row(row) else { return Vec::new() };
                rows.push(cells);
            }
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

pub(crate) fn grid_single_ident(tokens: &[Token]) -> Option<&str> {
    let filtered: Vec<&Token> = tokens.iter()
        .filter(|token| !matches!(**token, Token::WhiteSpace | Token::Eof))
        .collect();
    match filtered.as_slice() {
        [Token::Ident(value)] => Some(value),
        _ => None,
    }
}

pub(crate) fn grid_custom_ident(tokens: &[Token]) -> bool {
    grid_single_ident(tokens).is_some_and(|value| {
        let value = value.to_ascii_lowercase();
        value != "auto" && value != "span" && !crate::values::css_wide(&value)
    })
}

pub(crate) fn grid_parts(tokens: &[Token]) -> Vec<Vec<Token>> {
    let mut parts = vec![Vec::new()];
    let mut depth = 0usize;
    for token in tokens {
        match token {
            Token::Function(_) => {
                depth += 1;
                parts.last_mut().unwrap().push(token.clone());
            }
            Token::Delim(')') => {
                depth = depth.saturating_sub(1);
                parts.last_mut().unwrap().push(token.clone());
            }
            Token::Delim('/') if depth == 0 => parts.push(Vec::new()),
            _ => parts.last_mut().unwrap().push(token.clone()),
        }
    }
    parts
}

pub(crate) fn grid_ident(value: &str) -> Vec<Token> {
    vec![Token::Ident(value.into())]
}

// Split a track list without losing spaces inside calc() or line names.
fn grid_track_parts(mut tokens: &[Token]) -> Option<Vec<&[Token]>> {
    let mut parts = Vec::new();
    while let Some(first) = tokens.first() {
        let count = match first {
            Token::WhiteSpace | Token::Eof => {
                tokens = &tokens[1..];
                continue;
            }
            Token::Function(_) => {
                let mut depth = 1;
                tokens[1..].iter().position(|token| {
                    match token {
                        Token::Function(_) | Token::Delim('(') => depth += 1,
                        Token::Delim(')') => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                })? + 2
            }
            Token::Delim('[') => {
                let count = tokens[1..].iter().position(|token| *token == Token::Delim(']'))? + 2;
                if !tokens[1..count - 1].iter().all(|token| {
                    *token == Token::WhiteSpace || grid_custom_ident(std::slice::from_ref(token))
                }) {
                    return None;
                }
                count
            }
            _ => 1,
        };
        let (part, rest) = tokens.split_at(count);
        parts.push(part);
        tokens = rest;
    }
    Some(parts)
}

fn grid_line_names(tokens: &[Token]) -> bool {
    matches!(tokens.first(), Some(Token::Delim('[')))
}

fn grid_track_size(tokens: &[Token]) -> bool {
    match tokens {
        [Token::Ident(value)] => matches!(value.to_ascii_lowercase().as_str(), "auto" | "min-content" | "max-content"),
        [Token::Number(value)] => *value == 0.0,
        [Token::Percentage(value)] => *value >= 0.0,
        [Token::Dimension(value, unit)] => *value >= 0.0 && matches!(unit.to_ascii_lowercase().as_str(),
            "fr" | "px" | "cm" | "mm" | "q" | "in" | "pc" | "pt"
                | "em" | "rem" | "ex" | "rex" | "cap" | "rcap" | "ch" | "rch" | "ic" | "ric" | "lh" | "rlh"
                | "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax"
                | "svw" | "svh" | "svi" | "svb" | "svmin" | "svmax"
                | "lvw" | "lvh" | "lvi" | "lvb" | "lvmin" | "lvmax"
                | "dvw" | "dvh" | "dvi" | "dvb" | "dvmin" | "dvmax"
                | "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax"
        ),
        [Token::Function(name), ..] => {
            matches!(name.to_ascii_lowercase().as_str(), "minmax" | "fit-content" | "var")
                || crate::math::is_math_function(name)
        }
        _ => false,
    }
}

fn valid_subgrid_names(parts: &[&[Token]]) -> bool {
    let mut auto_fill = false;
    for part in parts.iter().filter(|part| !grid_line_names(part)) {
        let [Token::Function(name), arguments @ .., Token::Delim(')')] = part else {
            return false;
        };
        if !name.eq_ignore_ascii_case("repeat") {
            return false;
        }
        let Some(comma) = arguments.iter().position(|token| *token == Token::Delim(',')) else {
            return false;
        };
        let mut count = arguments[..comma].iter().filter(|token| **token != Token::WhiteSpace);
        match (count.next(), count.next()) {
            (Some(Token::Number(n)), None) if *n > 0.0 && n.fract() == 0.0 => (),
            (Some(Token::Ident(word)), None) if word.eq_ignore_ascii_case("auto-fill") && !auto_fill => {
                auto_fill = true;
            }
            _ => return false,
        }
        let names = grid_track_parts(&arguments[comma + 1..]);
        if !names.is_some_and(|names| !names.is_empty() && names.into_iter().all(grid_line_names)) {
            return false;
        }
    }
    true
}

fn grid_track_list(tokens: &[Token], named_areas: bool) -> bool {
    if !named_areas && grid_single_ident(tokens).is_some_and(|word| word.eq_ignore_ascii_case("none")) {
        return true;
    }
    let Some(parts) = grid_track_parts(tokens) else { return false };
    let repeat = |part: &[Token]| matches!(part.first(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("repeat"));
    if !named_areas && matches!(parts.first(), Some([Token::Ident(name)]) if name.eq_ignore_ascii_case("subgrid")) {
        return valid_subgrid_names(&parts[1..]);
    }
    let tracks = parts.iter().filter(|part| !grid_line_names(part));
    tracks.clone().next().is_some() && tracks.into_iter().all(|part| grid_track_size(part) || !named_areas && repeat(part))
}

fn append_grid_part(out: &mut Vec<Token>, part: &[Token]) {
    if grid_line_names(part) {
        let names = part[1..part.len() - 1].iter().filter(|token| **token != Token::WhiteSpace);
        if names.clone().next().is_none() {
            return;
        }
        if matches!(out.last(), Some(Token::Delim(']'))) {
            out.pop();
        } else {
            if !out.is_empty() {
                out.push(Token::WhiteSpace);
            }
            out.push(Token::Delim('['));
        }
        for name in names {
            if !matches!(out.last(), Some(Token::Delim('['))) {
                out.push(Token::WhiteSpace);
            }
            out.push(name.clone());
        }
        out.push(Token::Delim(']'));
        return;
    }
    append_component(out, part);
}

fn append_component(out: &mut Vec<Token>, part: &[Token]) {
    if !out.is_empty() {
        out.push(Token::WhiteSpace);
    }
    if matches!(part, [Token::Number(0.0)]) {
        out.push(Token::Dimension(0.0, "px".into()));
    } else {
        out.extend_from_slice(part);
    }
}

fn grid_named_template(tokens: &[Token]) -> Option<(Vec<Token>, Vec<Token>)> {
    let mut parts = grid_track_parts(tokens)?.into_iter().peekable();
    let mut rows = Vec::new();
    let mut areas = Vec::new();
    while parts.peek().is_some() {
        if let Some(names) = parts.next_if(|part| grid_line_names(part)) {
            append_grid_part(&mut rows, names);
        }
        let row = parts.next()?;
        if !matches!(row, [Token::Str(_)]) {
            return None;
        }
        append_grid_part(&mut areas, row);
        if let Some(size) = parts.next_if(|part| grid_track_size(part)) {
            append_grid_part(&mut rows, size);
        } else {
            append_grid_part(&mut rows, &grid_ident("auto"));
        }
        if let Some(names) = parts.next_if(|part| grid_line_names(part)) {
            append_grid_part(&mut rows, names);
        }
    }
    Some((rows, areas))
}

fn serialize_grid_tracks(tokens: &[Token]) -> Option<Vec<Token>> {
    let mut result = Vec::new();
    let parts = grid_track_parts(tokens)?;
    let subgrid = matches!(parts.first(), Some([Token::Ident(name)]) if name.eq_ignore_ascii_case("subgrid"));
    for part in parts {
        if subgrid { append_component(&mut result, part); }
        else { append_grid_part(&mut result, part); }
    }
    Some(result)
}

pub(crate) fn expand_grid_template(tokens: &[Token]) -> Option<[Vec<Token>; 3]> {
    if let Some(keyword) = grid_single_ident(tokens) {
        let keyword = keyword.to_ascii_lowercase();
        if crate::values::css_wide(&keyword) || keyword == "none" {
            return Some(std::array::from_fn(|_| grid_ident(&keyword)));
        }
    }
    let parts = grid_parts(tokens);
    if parts.len() > 2 {
        return None;
    }
    let named_areas = parts[0].iter().any(|t| matches!(t, Token::Str(_)));
    if named_areas {
        let (rows, areas) = grid_named_template(&parts[0])?;
        let areas = canonical_grid_areas(&areas)?;
        let columns = match parts.get(1) {
            Some(columns) if grid_track_list(columns, true) => serialize_grid_tracks(columns)?,
            Some(_) => return None,
            None => grid_ident("none"),
        };
        return Some([rows, columns, areas]);
    }
    let [rows, columns] = parts.as_slice() else { return None };
    if !grid_track_list(rows, false) || !grid_track_list(columns, false) {
        return None;
    }
    Some([serialize_grid_tracks(rows)?, serialize_grid_tracks(columns)?, grid_ident("none")])
}

pub const GRID_TEMPLATE_LONGHANDS: [&str; 3] =
    ["grid-template-rows", "grid-template-columns", "grid-template-areas"];

fn canonical_grid_areas(tokens: &[Token]) -> Option<Vec<Token>> {
    let rows = parse_grid_template_areas(tokens);
    if rows.is_empty() {
        return None;
    }
    let mut value = Vec::new();
    for row in rows {
        let names = row.iter().map(|name| name.as_deref().unwrap_or(".")).collect::<Vec<_>>();
        append_component(&mut value, &[Token::Str(names.join(" "))]);
    }
    Some(value)
}

/// Return a specified template containing a custom property substitution.
pub fn grid_template_pending(tokens: &[Token]) -> Option<String> {
    let mut significant = tokens.iter().filter(|token| **token != Token::WhiteSpace).peekable();
    while let Some(token) = significant.next() {
        if matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var"))
            && matches!(significant.peek(), Some(Token::Ident(name)) if name.starts_with("--") && name.len() > 2)
        {
            return grid_track_parts(tokens).map(|_| canonical_value(tokens));
        }
    }
    None
}

/// Parse a grid-template shorthand into canonical specified longhands.
pub fn grid_template_longhands(value: &[Token]) -> Option<[String; 3]> {
    Some(expand_grid_template(value)?.map(|tokens| canonical_value(&tokens)))
}

/// Validate and serialize a specified grid-template longhand.
pub fn grid_template_longhand(name: &str, tokens: &[Token]) -> Option<String> {
    if let Some(pending) = grid_template_pending(tokens) {
        return Some(pending);
    }
    if let Some(keyword) = grid_single_ident(tokens) {
        let keyword = keyword.to_ascii_lowercase();
        if keyword == "none" || css_wide(&keyword) {
            return Some(keyword);
        }
    }
    let tokens = if name == "grid-template-areas" {
        canonical_grid_areas(tokens)?
    } else if grid_track_list(tokens, false) {
        serialize_grid_tracks(tokens)?
    } else {
        return None;
    };
    Some(canonical_value(&tokens))
}

/// Compose the shorthand only when the explicit longhands can be represented.
pub fn serialize_grid_template([rows, columns, areas]: [&str; 3]) -> Option<String> {
    if rows == columns && columns == areas && (areas == "none" || css_wide(areas)) {
        return Some(areas.into());
    }
    if [rows, columns, areas].into_iter().any(css_wide) {
        return None;
    }
    if areas == "none" {
        return Some(format!("{rows} / {columns}"));
    }
    let parsed_areas = Tokenizer::tokenize(areas);
    let parsed_rows = Tokenizer::tokenize(rows);
    if columns != "none" && !grid_track_list(&Tokenizer::tokenize(columns), true) {
        return None;
    }
    let mut areas = parsed_areas.iter().filter(|token| matches!(token, Token::Str(_)));
    let mut value = Vec::new();
    for part in grid_track_parts(&parsed_rows)? {
        if grid_line_names(part) {
            append_grid_part(&mut value, part);
        } else {
            if !grid_track_size(part) {
                return None;
            }
            append_component(&mut value, std::slice::from_ref(areas.next()?));
            if !grid_single_ident(part).is_some_and(|word| word.eq_ignore_ascii_case("auto")) {
                append_component(&mut value, part);
            }
        }
    }
    if areas.next().is_some() {
        return None;
    }
    let value = canonical_value(&value);
    Some(if columns == "none" { value } else { format!("{value} / {columns}") })
}
