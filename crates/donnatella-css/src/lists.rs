//! Parsing and shorthand expansion for the CSS list-style properties.

use crate::counters::{parse_counter_values, CounterProperty};
use crate::{Declaration, Token};
use std::ops::Range;

pub(crate) const LONGHANDS: [(&str, &str); 3] = [
    ("list-style-type", "disc"),
    ("list-style-position", "outside"),
    ("list-style-image", "none"),
];

fn ident(token: &Token) -> Option<String> {
    match token {
        Token::Ident(value) => Some(value.to_ascii_lowercase()),
        _ => None,
    }
}

fn css_wide(value: &str) -> bool {
    matches!(
        value,
        "initial" | "inherit" | "unset" | "revert" | "revert-layer"
    )
}

// Split a flat token run into top-level components. Function arguments
// (including spaces between gradient stops) belong to the same component.
fn components(tokens: &[Token]) -> Option<Vec<Range<usize>>> {
    let mut values = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if depth == 0 {
            if matches!(token, Token::WhiteSpace) {
                continue;
            }
            start = index;
        }
        match token {
            Token::Function(_) | Token::Delim('(') => depth += 1,
            Token::Delim(')') => depth = depth.checked_sub(1)?,
            Token::BadString | Token::BadUrl => return None,
            _ => {}
        }
        if depth == 0 {
            values.push(start..index + 1);
        }
    }
    (depth == 0).then_some(values)
}

fn valid_type(value: &[Token]) -> bool {
    match value {
        [Token::Ident(name)] => {
            !css_wide(&name.to_ascii_lowercase()) && !name.eq_ignore_ascii_case("default")
        }
        [Token::Str(_)] => true,
        [Token::Function(name), rest @ .., Token::Delim(')')]
            if name.eq_ignore_ascii_case("symbols") =>
        {
            let mut args = rest
                .iter()
                .filter(|t| !matches!(t, Token::WhiteSpace))
                .peekable();
            let mut minimum = 1;
            if let Some(system) = args.peek().and_then(|token| ident(token)) {
                match system.as_str() {
                    "alphabetic" | "numeric" => minimum = 2,
                    "cyclic" | "fixed" | "symbolic" => {}
                    _ => return false,
                }
                args.next();
            }
            let symbols: Vec<_> = args.collect();
            symbols.len() >= minimum && symbols.iter().all(|t| matches!(t, Token::Str(_)))
        }
        _ => false,
    }
}

fn valid_position(value: &[Token]) -> bool {
    matches!(value, [Token::Ident(name)] if name.eq_ignore_ascii_case("inside") || name.eq_ignore_ascii_case("outside"))
}

fn valid_image(value: &[Token]) -> bool {
    match value {
        [Token::Url(_)] => true,
        [Token::Ident(name)] => name.eq_ignore_ascii_case("none"),
        [Token::Function(name), rest @ .., Token::Delim(')')] => {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "linear-gradient"
                    | "radial-gradient"
                    | "conic-gradient"
                    | "repeating-linear-gradient"
                    | "repeating-radial-gradient"
                    | "repeating-conic-gradient"
                    | "image"
                    | "image-set"
                    | "cross-fade"
                    | "element"
            ) && rest.iter().any(|token| !matches!(token, Token::WhiteSpace))
        }
        _ => false,
    }
}

fn expanded(decl: &Declaration, values: [Vec<Token>; 3]) -> Vec<Declaration> {
    LONGHANDS
        .into_iter()
        .zip(values)
        .map(|((name, _), value)| Declaration {
            name: name.into(),
            value,
            important: decl.important,
        })
        .collect()
}

fn shorthand(decl: &Declaration) -> Option<Vec<Declaration>> {
    if let [Token::Ident(value)] = decl.value.as_slice() {
        if css_wide(&value.to_ascii_lowercase()) {
            return Some(expanded(decl, std::array::from_fn(|_| decl.value.clone())));
        }
    }
    let mut values = [None, None, None];
    let mut none = 0;
    for part in components(&decl.value)? {
        let value = &decl.value[part];
        let slot = if matches!(value, [Token::Ident(v)] if v.eq_ignore_ascii_case("none")) {
            none += 1;
            continue;
        } else if valid_position(value) && values[1].is_none() {
            1
        } else if valid_image(value) {
            2
        } else if valid_type(value) {
            0
        } else {
            return None;
        };
        if values[slot].replace(value.to_vec()).is_some() {
            return None;
        }
    }
    // A standalone 'none' resets both type and image. Otherwise the
    // occurrences of 'none' fill the slots left by the explicit values.
    let empty = usize::from(values[0].is_none()) + usize::from(values[2].is_none());
    if none > empty {
        return None;
    }
    if none != 0 {
        for slot in [0, 2] {
            values[slot].get_or_insert_with(|| vec![Token::Ident("none".into())]);
        }
    }
    Some(expanded(
        decl,
        std::array::from_fn(|i| {
            values[i]
                .take()
                .unwrap_or_else(|| vec![Token::Ident(LONGHANDS[i].1.into())])
        }),
    ))
}

pub(crate) fn cascade_declarations(decl: Declaration) -> Vec<Declaration> {
    if decl.name == "list-style" {
        return shorthand(&decl).unwrap_or_default();
    }
    if let Some(property) = CounterProperty::from_name(&decl.name) {
        let wide_keyword = matches!(
            decl.value.as_slice(),
            [Token::Ident(keyword)] if css_wide(&keyword.to_ascii_lowercase())
        );
        return if wide_keyword || parse_counter_values(&decl.value, property).is_some() {
            vec![decl]
        } else {
            Vec::new()
        };
    }
    let validator = match decl.name.as_str() {
        "list-style-type" => valid_type,
        "list-style-position" => valid_position,
        "list-style-image" => valid_image,
        _ => return vec![decl],
    };
    if let [Token::Ident(value)] = decl.value.as_slice() {
        if css_wide(&value.to_ascii_lowercase()) {
            return vec![decl];
        }
    }
    if components(&decl.value).is_some_and(|parts| parts.len() == 1) && validator(&decl.value) {
        vec![decl]
    } else {
        Vec::new()
    }
}
