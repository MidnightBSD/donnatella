//! Physical and flow-relative inset declarations.

use crate::{Length, Token, parse_length_raw, split_shorthand};
use crate::values::{css_wide, Declaration, tokens_to_string};

pub const PHYSICAL: [&str; 4] = ["top", "right", "bottom", "left"];
pub const BLOCK: [&str; 2] = ["inset-block-start", "inset-block-end"];
pub const INLINE: [&str; 2] = ["inset-inline-start", "inset-inline-end"];

pub fn properties(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "inset" => Some(&PHYSICAL),
        "inset-block" => Some(&BLOCK),
        "inset-inline" => Some(&INLINE),
        _ => PHYSICAL.iter().chain(&BLOCK).chain(&INLINE)
            .find(|&&property| property == name).map(std::slice::from_ref),
    }
}

pub fn pending(tokens: &[Token]) -> bool {
    tokens.iter().any(|token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("var")))
}

fn valid_component(tokens: &[Token], unitless: bool) -> bool {
    if !unitless && matches!(tokens, [Token::Number(n)] if *n != 0.0) {
        return false;
    }
    if parse_length_raw(tokens).is_some() {
        return true;
    }
    // Viewport units become pixels after the cascade. Check their grammar
    // without resolving them to a viewport at declaration time.
    let normalized: Vec<_> = tokens.iter().map(|token| match token {
        Token::Dimension(value, unit)
            if crate::parse::viewport_length(*value, unit, Some(100.0), Some(100.0)).is_some()
                => Token::Dimension(*value, "px".into()),
        token => token.clone(),
    }).collect();
    parse_length_raw(&normalized).is_some()
}

/// Detect a physical length whose validity depends on the parsing document.
pub(crate) fn requires_quirks(declaration: &Declaration) -> bool {
    PHYSICAL.contains(&declaration.name.as_str())
        && matches!(declaration.value.as_slice(), [Token::Number(n)] if *n != 0.0)
}

pub fn expand(declaration: &Declaration, quirks: bool) -> Option<Vec<Declaration>> {
    let unitless = quirks && PHYSICAL.contains(&declaration.name.as_str());
    let properties = properties(&declaration.name)?;
    let values = split_shorthand(&declaration.value);
    let wide = matches!(values.as_slice(), [one] if matches!(one.as_slice(), [Token::Ident(keyword)] if
        css_wide(&keyword.to_ascii_lowercase())));
    if values.is_empty() || values.len() > properties.len()
        || !wide && !values.iter().all(|tokens| valid_component(tokens, unitless))
    {
        return None;
    }
    let mut expanded = Vec::with_capacity(properties.len());
    for (index, property) in properties.iter().enumerate() {
        let component = match (values.len(), index) {
            (1, _) => 0,
            (2, side) => side % 2,
            (3, 3) => 1,
            (_, side) => side,
        };
        let value = match values[component].as_slice() {
            [Token::Number(0.0)] => vec![Token::Dimension(0.0, "px".into())],
            [Token::Ident(keyword)] => vec![Token::Ident(keyword.to_ascii_lowercase())],
            value => value.to_vec(),
        };
        expanded.push(Declaration { name: (*property).into(), value, important: declaration.important });
    }
    Some(expanded)
}

/// Serialize four physical values or two logical values with redundant edges removed.
pub fn serialize(values: &[&str]) -> Option<String> {
    if values.iter().any(|value| css_wide(value)) && values.iter().any(|value| *value != values[0]) {
        return None;
    }
    let count = match values {
        [top, right, bottom, left] => {
            if left != right { 4 }
            else if bottom != top { 3 }
            else if right != top { 2 }
            else { 1 }
        }
        [start, end] if start == end => 1,
        values => values.len(),
    };
    Some(values[..count].join(" "))
}

pub fn specified(tokens: &[Token]) -> String {
    // Canonicalize simple sums while preserving the units of specified
    // values. The layout parser combines the font-relative coefficients.
    if let Some(value) = ordered_calc_sum(tokens) {
        return value;
    }
    let text = tokens_to_string(tokens);
    match tokens {
        [Token::Number(value)] => format!("{value}px"),
        [Token::Dimension(_, _)] | [Token::Ident(_)] => text.to_ascii_lowercase(),
        _ => text,
    }
}

fn ordered_calc_sum(tokens: &[Token]) -> Option<String> {
    let tokens: Vec<_> = tokens.iter().filter(|token| **token != Token::WhiteSpace).collect();
    let [Token::Function(name), first, terms @ .., Token::Delim(')')] = tokens.as_slice() else { return None };
    if !name.eq_ignore_ascii_case("calc") || terms.is_empty() || terms.len() % 2 != 0 {
        return None;
    }
    let part = |token: &Token| match token {
        Token::Dimension(value, unit) => Some((*value, unit.to_ascii_lowercase())),
        Token::Percentage(value) => Some((*value, "%".into())),
        _ => None,
    };
    let mut values = vec![part(first)?];
    for pair in terms.chunks_exact(2) {
        let sign = match pair[0] {
            Token::Delim('+') => 1.0,
            Token::Delim('-') => -1.0,
            _ => return None,
        };
        let (value, unit) = part(&pair[1])?;
        values.push((sign * value, unit));
    }
    values.sort_by(|a, b| a.1.cmp(&b.1));
    let mut text = String::from("calc(");
    for (index, (value, unit)) in values.into_iter().enumerate() {
        if index == 0 {
            text.push_str(&format!("{value}{unit}"));
        } else {
            let sign = if value < 0.0 { '-' } else { '+' };
            text.push_str(&format!(" {sign} {}{unit}", value.abs()));
        }
    }
    text.push(')');
    Some(text)
}

pub fn computed(tokens: &[Token], em: f64, rem: f64) -> String {
    let Some(length) = parse_length_raw(tokens) else { return tokens_to_string(tokens) };
    match length {
        Length::Auto => "auto".into(),
        Length::Percent(value) => format!("{value}%"),
        Length::Linear(linear) if linear.percent != 0.0 => {
            let pixels = length.to_px(em, rem, None);
            if pixels == 0.0 {
                format!("{}%", linear.percent)
            } else {
                let sign = if pixels < 0.0 { '-' } else { '+' };
                format!("calc({}% {sign} {}px)", linear.percent, pixels.abs())
            }
        }
        length if !length.has_percent() => format!("{}px", length.to_px(em, rem, None)),
        _ => tokens_to_string(tokens),
    }
}
