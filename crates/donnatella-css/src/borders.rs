//! Physical border shorthand parsing and expansion before cascade ranking.

use crate::parse::{expand_box, parse_color, parse_length_raw};
use crate::values::{css_wide, top_level_components};
use crate::{Declaration, Token};

const SIDES: [&str; 4] = ["border-top", "border-right", "border-bottom", "border-left"];
const FAMILIES: [&str; 3] = ["border-width", "border-style", "border-color"];
const SIDE_LONGHANDS: [[&str; 3]; 4] = [
    ["border-top-width", "border-top-style", "border-top-color"],
    [
        "border-right-width",
        "border-right-style",
        "border-right-color",
    ],
    [
        "border-bottom-width",
        "border-bottom-style",
        "border-bottom-color",
    ],
    [
        "border-left-width",
        "border-left-style",
        "border-left-color",
    ],
];
const INITIAL: [&str; 3] = ["3px", "none", "currentcolor"];

pub(crate) fn initial(name: &str) -> Option<&'static str> {
    SIDE_LONGHANDS.iter().find_map(|side| {
        side.iter()
            .position(|property| *property == name)
            .map(|index| INITIAL[index])
    })
}

fn width(value: &[Token]) -> Option<Vec<Token>> {
    match value {
        [Token::Ident(keyword)] => {
            let pixels = match keyword.to_ascii_lowercase().as_str() {
                "thin" => 1.0,
                "medium" => 3.0,
                "thick" => 5.0,
                _ => return None,
            };
            Some(vec![Token::Dimension(pixels, "px".into())])
        }
        [Token::Number(0.0)] => Some(value.to_vec()),
        [Token::Dimension(length, _)]
            if length.is_finite() && *length >= 0.0 && parse_length_raw(value).is_some() =>
        {
            Some(value.to_vec())
        }
        _ => None,
    }
}

fn style(value: &[Token]) -> Option<Vec<Token>> {
    let [Token::Ident(keyword)] = value else {
        return None;
    };
    let keyword = keyword.to_ascii_lowercase();
    matches!(
        keyword.as_str(),
        "none"
            | "hidden"
            | "dotted"
            | "dashed"
            | "solid"
            | "double"
            | "groove"
            | "ridge"
            | "inset"
            | "outset"
    )
    .then(|| vec![Token::Ident(keyword)])
}

fn color(value: &[Token]) -> Option<Vec<Token>> {
    (parse_color(value).is_some()
        || matches!(value, [Token::Ident(keyword)] if keyword.eq_ignore_ascii_case("currentcolor")))
    .then(|| value.to_vec())
}

fn border_value(parts: &[&[Token]]) -> Option<[Vec<Token>; 3]> {
    let mut values = [None, None, None];
    for part in parts {
        let (index, value) = if let Some(value) = width(part) {
            (0, value)
        } else if let Some(value) = style(part) {
            (1, value)
        } else {
            (2, color(part)?)
        };
        if values[index].replace(value).is_some() {
            return None;
        }
    }
    let [width, style, color] = values;
    Some([
        width.unwrap_or_else(|| vec![Token::Dimension(3.0, "px".into())]),
        style.unwrap_or_else(|| vec![Token::Ident(INITIAL[1].into())]),
        color.unwrap_or_else(|| vec![Token::Ident(INITIAL[2].into())]),
    ])
}

fn expand(decl: &Declaration) -> Option<Vec<Declaration>> {
    let name = decl.name.as_str();
    let side = SIDES.iter().position(|shorthand| *shorthand == name);
    let family = FAMILIES.iter().position(|shorthand| *shorthand == name);
    let longhand = SIDE_LONGHANDS
        .iter()
        .find_map(|side| side.iter().position(|key| *key == name));
    if name != "border" && side.is_none() && family.is_none() && longhand.is_none() {
        return Some(vec![decl.clone()]);
    }

    let ranges = top_level_components(&decl.value)?;
    let parts: Vec<_> = ranges.into_iter().map(|range| &decl.value[range]).collect();
    if parts.is_empty() {
        return None;
    }
    let wide = matches!(parts.as_slice(), [[Token::Ident(keyword)]] if css_wide(&keyword.to_ascii_lowercase()));
    let parse = |kind: usize, value: &[Token]| {
        if wide {
            return Some(value.to_vec());
        }
        match kind {
            0 => width(value),
            1 => style(value),
            _ => color(value),
        }
    };
    let make = |name: &str, value: Vec<Token>| Declaration {
        name: name.into(),
        value,
        important: decl.important,
    };

    if let Some(kind) = longhand {
        let [value] = parts.as_slice() else {
            return None;
        };
        return Some(vec![make(name, parse(kind, value)?)]);
    }

    // Keep valid shorthand text available to existing style consumers. Its
    // component declarations compete independently in the cascade.
    let mut declarations = vec![decl.clone()];
    if let Some(kind) = family {
        if parts.len() > 4 {
            return None;
        }
        let values = parts
            .into_iter()
            .map(|part| parse(kind, part))
            .collect::<Option<Vec<_>>>()?;
        for (longhands, value) in SIDE_LONGHANDS.iter().zip(expand_box(&values)) {
            declarations.push(make(longhands[kind], value));
        }
    } else {
        let values = if wide {
            std::array::from_fn(|_| parts[0].to_vec())
        } else {
            border_value(&parts)?
        };
        for (index, longhands) in SIDE_LONGHANDS.iter().enumerate() {
            if side.is_none_or(|side| side == index) {
                for (&longhand, value) in longhands.iter().zip(&values) {
                    declarations.push(make(longhand, value.clone()));
                }
            }
        }
    }
    Some(declarations)
}

pub(crate) fn cascade_declarations(decl: Declaration) -> Vec<Declaration> {
    expand(&decl).unwrap_or_default()
}
