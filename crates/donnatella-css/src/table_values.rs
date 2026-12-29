//! CSS table property values shared by the cascade and inline CSSOM.

use crate::values::{css_wide, tokens_to_string};
use crate::{Length, Token, inset, parse_length_raw, split_shorthand};

pub const INITIAL: [(&str, &str); 5] = [
    ("border-collapse", "separate"),
    ("border-spacing", "0px"),
    ("caption-side", "top"),
    ("empty-cells", "show"),
    ("table-layout", "auto"),
];

pub fn initial(name: &str) -> Option<&'static str> {
    INITIAL.iter().find(|(property, _)| *property == name).map(|(_, value)| *value)
}

fn keywords(name: &str) -> &'static [&'static str] {
    match name {
        "border-collapse" => &["separate", "collapse"],
        "caption-side" => &["top", "bottom"],
        "empty-cells" => &["show", "hide"],
        "table-layout" => &["auto", "fixed"],
        _ => &[],
    }
}

fn spacing_component(part: &[Token]) -> Option<Length> {
    if matches!(part, [Token::Number(value)] if *value != 0.0)
        || matches!(part, [Token::Dimension(value, _)] if *value < 0.0)
    {
        return None;
    }
    let length = parse_length_raw(part)?;
    (length != Length::Auto && !length.has_percent()).then_some(length)
}

pub(crate) fn spacing_lengths(tokens: &[Token]) -> Option<[Length; 2]> {
    match split_shorthand(tokens).as_slice() {
        [part] => Some([spacing_component(part)?; 2]),
        [first, second] => Some([spacing_component(first)?, spacing_component(second)?]),
        _ => None,
    }
}

pub(crate) fn valid(name: &str, tokens: &[Token]) -> bool {
    if initial(name).is_none() {
        return false;
    }
    if let [Token::Ident(value)] = tokens {
        let value = value.to_ascii_lowercase();
        return css_wide(&value) || keywords(name).contains(&value.as_str());
    }
    if inset::pending(tokens) {
        return true;
    }
    if name != "border-spacing" {
        return false;
    }
    if spacing_lengths(tokens).is_some() {
        return true;
    }
    // Viewport units are resolved after the declaration wins the cascade.
    let normalized: Vec<_> = tokens.iter().map(|token| match token {
        Token::Dimension(value, unit)
            if crate::parse::viewport_length(*value, unit, Some(100.0), Some(100.0)).is_some() =>
                Token::Dimension(*value, "px".into()),
        token => token.clone(),
    }).collect();
    spacing_lengths(&normalized).is_some()
}

pub fn specified(name: &str, tokens: &[Token]) -> Option<String> {
    if !valid(name, tokens) {
        return None;
    }
    if let [Token::Ident(value)] = tokens {
        return Some(value.to_ascii_lowercase());
    }
    if inset::pending(tokens) {
        return Some(tokens_to_string(tokens));
    }
    let parts = split_shorthand(tokens);
    let first = inset::specified(&parts[0]);
    let Some(second) = parts.get(1).map(|part| inset::specified(part)) else {
        return Some(first);
    };
    Some(if first == second { first } else { format!("{first} {second}") })
}
