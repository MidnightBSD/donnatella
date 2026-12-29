//! Border shorthand parsing and expansion before cascade ranking.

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
const LOGICAL_SIDES: [&str; 4] = [
    "border-block-start", "border-block-end", "border-inline-start", "border-inline-end",
];
const LOGICAL_LONGHANDS: [[&str; 3]; 4] = [
    ["border-block-start-width", "border-block-start-style", "border-block-start-color"],
    ["border-block-end-width", "border-block-end-style", "border-block-end-color"],
    ["border-inline-start-width", "border-inline-start-style", "border-inline-start-color"],
    ["border-inline-end-width", "border-inline-end-style", "border-inline-end-color"],
];
const LOGICAL_FAMILIES: [[&str; 3]; 2] = [
    ["border-block-width", "border-block-style", "border-block-color"],
    ["border-inline-width", "border-inline-style", "border-inline-color"],
];
const INITIAL: [&str; 3] = ["3px", "none", "currentcolor"];
const OUTLINE: [&str; 3] = ["outline-width", "outline-style", "outline-color"];

pub(crate) fn logical_longhand(name: &str) -> Option<(usize, usize)> {
    if !name.starts_with("border-block-") && !name.starts_with("border-inline-") {
        return None;
    }
    LOGICAL_LONGHANDS.iter().enumerate().find_map(|(side, names)| {
        names.iter().position(|property| *property == name).map(|kind| (side, kind))
    })
}

pub(crate) fn physical_longhand(side: usize, kind: usize) -> &'static str {
    SIDE_LONGHANDS[side][kind]
}

pub(crate) fn is_shorthand(name: &str) -> bool {
    name == "border" || SIDES.contains(&name) || FAMILIES.contains(&name)
        || is_logical_shorthand(name)
}

pub(crate) fn is_logical_shorthand(name: &str) -> bool {
    LOGICAL_SIDES.contains(&name) || LOGICAL_FAMILIES.iter().any(|family| family.contains(&name))
        || matches!(name, "border-inline" | "border-block")
}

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
        [Token::Function(name), ..]
            if crate::math::is_math_function(name) && parse_length_raw(value).is_some() =>
        {
            Some(value.to_vec())
        }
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

fn stroke_value(parts: &[&[Token]], outline: bool) -> Option<[Vec<Token>; 3]> {
    let mut values = [None, None, None];
    for part in parts {
        let (index, value) = if let Some(value) = width(part) {
            (0, value)
        } else if let Some(value) = if outline { outline_style(part) } else { style(part) } {
            (1, value)
        } else {
            (2, if outline { outline_color(part)? } else { color(part)? })
        };
        if values[index].replace(value).is_some() {
            return None;
        }
    }
    let [width, style, color] = values;
    Some([
        width.unwrap_or_else(|| vec![Token::Dimension(3.0, "px".into())]),
        style.unwrap_or_else(|| vec![Token::Ident(INITIAL[1].into())]),
        color.unwrap_or_else(|| vec![Token::Ident(if outline { "auto" } else { INITIAL[2] }.into())]),
    ])
}

pub(crate) fn outline_initial(name: &str) -> Option<&'static str> {
    match name {
        "outline-color" => Some("auto"),
        "outline-offset" => Some("0px"),
        _ => OUTLINE.iter().position(|part| *part == name).map(|part| INITIAL[part]),
    }
}

fn outline_style(value: &[Token]) -> Option<Vec<Token>> {
    match value {
        [Token::Ident(value)] if value.eq_ignore_ascii_case("auto") => Some(vec![Token::Ident("auto".into())]),
        [Token::Ident(value)] if value.eq_ignore_ascii_case("hidden") => None,
        _ => style(value),
    }
}

fn outline_color(value: &[Token]) -> Option<Vec<Token>> {
    if matches!(value, [Token::Ident(value)] if value.eq_ignore_ascii_case("auto") || value.eq_ignore_ascii_case("invert")) {
        return Some(value.to_vec());
    }
    color(value)
}

pub(crate) fn outline_declarations(decl: Declaration) -> Vec<Declaration> {
    let Some(ranges) = top_level_components(&decl.value) else { return Vec::new() };
    let parts: Vec<_> = ranges.into_iter().map(|range| &decl.value[range]).collect();
    let wide = matches!(parts.as_slice(), [[Token::Ident(value)]] if css_wide(&value.to_ascii_lowercase()));
    let make = |name: &str, value: Vec<Token>| Declaration { name: name.into(), value, important: decl.important };
    if decl.name == "outline" {
        if parts.is_empty() {
            return Vec::new();
        }
        let values = if wide {
            std::array::from_fn(|_| parts[0].to_vec())
        } else {
            let Some(values) = stroke_value(&parts, true) else { return Vec::new() };
            values
        };
        return std::iter::once(decl.clone())
            .chain(OUTLINE.into_iter().zip(values).map(|(name, value)| make(name, value)))
            .collect();
    }
    let [value] = parts.as_slice() else { return Vec::new() };
    if wide {
        return vec![decl];
    }
    let value = match decl.name.as_str() {
        "outline-width" => width(value),
        "outline-style" => outline_style(value),
        "outline-color" => outline_color(value),
        "outline-offset" => {
            if matches!(value, [Token::Ident(value)] if value.eq_ignore_ascii_case("inset")) {
                Some(vec![Token::Ident("inset".into())])
            } else {
                parse_length_raw(value)
                    .filter(|length| *length != crate::Length::Auto && !length.has_percent())
                    .map(|_| value.to_vec())
            }
        }
        _ => return vec![decl],
    };
    value.map(|value| make(&decl.name, value)).into_iter().collect()
}

fn expand(decl: &Declaration) -> Option<Vec<Declaration>> {
    let name = decl.name.as_str();
    let side = SIDES.iter().position(|shorthand| *shorthand == name);
    let family = FAMILIES.iter().position(|shorthand| *shorthand == name);
    let longhand = SIDE_LONGHANDS.iter().chain(&LOGICAL_LONGHANDS)
        .find_map(|side| side.iter().position(|key| *key == name));
    if !is_shorthand(name) && longhand.is_none() {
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
    } else if let Some((axis, kind)) = LOGICAL_FAMILIES.iter().enumerate().find_map(|(axis, keys)| {
        keys.iter().position(|key| *key == name).map(|kind| (axis, kind))
    }) {
        if parts.len() > 2 {
            return None;
        }
        for (side, part) in [parts[0], parts[parts.len() - 1]].into_iter().enumerate() {
            declarations.push(make(LOGICAL_LONGHANDS[axis * 2 + side][kind], parse(kind, part)?));
        }
    } else {
        let values = if wide {
            std::array::from_fn(|_| parts[0].to_vec())
        } else {
            stroke_value(&parts, false)?
        };
        let longhands = match name {
            "border" => &SIDE_LONGHANDS[..],
            "border-block" => &LOGICAL_LONGHANDS[..2],
            "border-inline" => &LOGICAL_LONGHANDS[2..],
            _ => match side {
                Some(index) => &SIDE_LONGHANDS[index..index + 1],
                None => {
                    let index = LOGICAL_SIDES.iter().position(|side| *side == name)?;
                    &LOGICAL_LONGHANDS[index..index + 1]
                }
            },
        };
        for side in longhands {
            for (&longhand, value) in side.iter().zip(&values) {
                declarations.push(make(longhand, value.clone()));
            }
        }
    }
    Some(declarations)
}

pub(crate) fn cascade_declarations(decl: Declaration) -> Vec<Declaration> {
    expand(&decl).unwrap_or_default()
}
