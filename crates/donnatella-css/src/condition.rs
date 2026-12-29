//! Boolean conditions shared by `@media`, `@supports` and `@container`.
//!
//! Results have three values: `None` means unknown, and stays unknown when
//! negated, so that a feature the engine cannot evaluate never applies.

use crate::{Token, parse::parse_length_raw, values::top_level_components};

type Test<'a> = &'a dyn Fn(&[Token]) -> Option<bool>;

/// Evaluate `not A`, `A and B` or `A or B`, where each operand is a
/// parenthesized condition, a parenthesized feature or a function.
/// `test` receives a feature without its parentheses, or a whole function.
pub(crate) fn evaluate(tokens: &[Token], test: Test) -> Option<bool> {
    let parts: Vec<&[Token]> = top_level_components(tokens)?.into_iter().map(|part| &tokens[part]).collect();
    match parts.as_slice() {
        [not, operand] if is_word(not, "not") => evaluate_operand(operand, test).map(|value| !value),
        [first, rest @ ..] if rest.len() % 2 == 0 => {
            let mut result = evaluate_operand(first, test);
            for pair in rest.chunks_exact(2) {
                if pair[0] != rest[0] {
                    return None; // `and` and `or` cannot be mixed
                }
                let operand = evaluate_operand(pair[1], test);
                result = if is_word(pair[0], "and") {
                    match (result, operand) {
                        (Some(false), _) | (_, Some(false)) => Some(false),
                        (Some(true), Some(true)) => Some(true),
                        _ => None,
                    }
                } else if is_word(pair[0], "or") {
                    match (result, operand) {
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        (Some(false), Some(false)) => Some(false),
                        _ => None,
                    }
                } else {
                    return None;
                };
            }
            result
        }
        _ => None,
    }
}

fn is_word(tokens: &[Token], word: &str) -> bool {
    matches!(tokens, [Token::Ident(value)] if value.eq_ignore_ascii_case(word))
}

fn evaluate_operand(tokens: &[Token], test: Test) -> Option<bool> {
    match tokens {
        [Token::Delim('('), inner @ .., Token::Delim(')')] => {
            let nested = match inner.iter().find(|token| !matches!(token, Token::WhiteSpace)) {
                Some(Token::Delim('(') | Token::Function(_)) => true,
                Some(Token::Ident(word)) => word.eq_ignore_ascii_case("not"),
                _ => false,
            };
            if nested { evaluate(inner, test) } else { test(inner) }
        }
        [Token::Function(_), ..] => test(tokens),
        _ => None,
    }
}

/// Evaluate a size feature written as `width`, `min-width: 1px`,
/// `width >= 1px` or `1px <= width < 2px`. `size` gives the value of a named
/// feature: pixels, or a plain number for a ratio.
pub(crate) fn size_feature(tokens: &[Token], size: &dyn Fn(&str) -> Option<f64>) -> Option<bool> {
    let tokens: Vec<Token> = tokens.iter().filter(|token| !matches!(token, Token::WhiteSpace)).cloned().collect();
    match tokens.as_slice() {
        [Token::Ident(name)] => return size(&name.to_ascii_lowercase()).map(|value| value != 0.0),
        [Token::Ident(name), Token::Delim(':'), value @ ..] => {
            let name = name.to_ascii_lowercase();
            let value = feature_value(value)?;
            return if let Some(name) = name.strip_prefix("min-") {
                size(name).map(|size| size >= value)
            } else if let Some(name) = name.strip_prefix("max-") {
                size(name).map(|size| size <= value)
            } else {
                let tolerance = if name.ends_with("ratio") { 0.001 } else { 0.5 };
                size(&name).map(|size| (size - value).abs() < tolerance)
            };
        }
        _ => {}
    }
    let mut operands = vec![Vec::new()];
    let mut comparisons = Vec::new();
    let mut rest = tokens.into_iter().peekable();
    while let Some(token) = rest.next() {
        match token {
            Token::Delim(sign @ ('<' | '>' | '=')) => {
                let or_equal = sign != '=' && rest.next_if_eq(&Token::Delim('=')).is_some();
                comparisons.push((sign, or_equal));
                operands.push(Vec::new());
            }
            token => operands.last_mut()?.push(token),
        }
    }
    if !(1..=2).contains(&comparisons.len()) {
        return None;
    }
    let values = operands.iter().map(|operand| match operand.as_slice() {
        [Token::Ident(name)] => size(&name.to_ascii_lowercase()),
        value => feature_value(value),
    }).collect::<Option<Vec<_>>>()?;
    Some(comparisons.iter().zip(values.windows(2)).all(|(comparison, pair)| match comparison {
        ('<', false) => pair[0] < pair[1],
        ('<', true) => pair[0] <= pair[1],
        ('>', false) => pair[0] > pair[1],
        ('>', true) => pair[0] >= pair[1],
        _ => (pair[0] - pair[1]).abs() < 0.5,
    }))
}

/// A length in pixels, or a number or ratio. Relative lengths use the
/// initial font size.
fn feature_value(tokens: &[Token]) -> Option<f64> {
    match tokens {
        [Token::Number(width), Token::Delim('/'), Token::Number(height)] => Some(width / height),
        [Token::Percentage(_)] => None,
        _ => parse_length_raw(tokens).map(|length| length.to_px(16.0, 16.0, None)),
    }
}

/// Whether an `@supports` condition holds. Property support is not tracked,
/// so every declaration counts as supported; selectors are checked.
pub(crate) fn supports(prelude: &[Token]) -> bool {
    evaluate(prelude, &|tokens| Some(match tokens {
        [Token::Function(name), selector @ .., Token::Delim(')')] if name.eq_ignore_ascii_case("selector") =>
            crate::parse_selector_list(selector).is_ok_and(|list| !list.is_empty()),
        [Token::Function(_), ..] => false,
        [Token::Ident(name), rest @ ..] => tokens.contains(&Token::Delim(':')) && !known_unsupported(name, rest),
        _ => tokens.contains(&Token::Delim(':')),
    })).unwrap_or(false)
}

/// Features that pages test for and that would change what they do.
fn known_unsupported(property: &str, value: &[Token]) -> bool {
    let property = property.to_ascii_lowercase();
    if crate::inset::properties(&property).is_some() {
        return value.iter().position(|token| *token == Token::Delim(':')).is_none_or(|colon| {
            let value = &value[colon + 1..];
            !crate::inset::pending(value) && crate::inset::expand(&crate::values::Declaration {
                name: property.clone(), value: value.to_vec(), important: false,
            }, false).is_none()
        });
    }
    if crate::is_overscroll_behavior(&property) {
        return value.iter().position(|token| *token == Token::Delim(':')).is_none_or(|colon| {
            let text = crate::values::tokens_to_string(&value[colon + 1..]);
            crate::parse_overscroll_behavior(&property, &text).is_none()
        });
    }
    if crate::table_values::initial(&property).is_some() {
        return value.iter().position(|token| *token == Token::Delim(':')).is_none_or(|colon| {
            let declaration = crate::values::tokens_to_string(&value[colon + 1..]);
            !crate::table_values::valid(&property, &crate::Tokenizer::tokenize(&declaration))
        });
    }
    if crate::parse::accepts_inline_fit_content_limit(&property) {
        if let Some(colon) = value.iter().position(|token| *token == Token::Delim(':')) {
            let value = crate::values::tokens_to_string(&value[colon + 1..]);
            let tokens = crate::Tokenizer::tokenize(&value);
            if matches!(tokens.first(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("fit-content")) {
                return !crate::parse::valid_fit_content_limit(&tokens);
            }
        }
    }
    if property == "grid-template" {
        return value.iter().position(|token| *token == Token::Delim(':')).is_none_or(|colon| {
            let tokens = &value[colon + 1..];
            crate::grid::expand_grid_template(tokens).is_none()
                && crate::grid::grid_template_pending(tokens).is_none()
        });
    }
    ["-moz-", "-ms-", "-o-", "-apple-", "-webkit-touch-callout", "-webkit-hyphens", "animation-timeline",
        "scroll-timeline", "view-timeline", "anchor-name", "position-anchor", "backdrop-filter", "-webkit-backdrop-filter"]
        .iter().any(|prefix| property.starts_with(prefix))
        || value.iter().any(|token| matches!(token, Token::Ident(word)
            if word.eq_ignore_ascii_case("masonry")))
}

/// `CSS.supports(condition)`, where a bare declaration needs no parentheses.
pub fn supports_condition(text: &str) -> bool {
    [text.to_owned(), format!("({text})")].iter().any(|text| {
        let mut tokens = crate::Tokenizer::tokenize(text);
        tokens.retain(|token| *token != Token::Eof);
        supports(&tokens)
    })
}

/// The container name, if any, and the condition of an `@container` prelude.
pub(crate) fn split_container_prelude(prelude: &[Token]) -> (Option<&str>, &[Token]) {
    match prelude.iter().position(|token| !matches!(token, Token::WhiteSpace)) {
        Some(start) => match &prelude[start] {
            Token::Ident(name) if !name.eq_ignore_ascii_case("not") => (Some(name), &prelude[start + 1..]),
            _ => (None, &prelude[start..]),
        },
        None => (None, prelude),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tokenizer;

    fn width_is(width: Option<f64>, condition: &str) -> Option<bool> {
        let mut tokens = Tokenizer::tokenize(condition);
        tokens.retain(|token| *token != Token::Eof);
        evaluate(&tokens, &|feature| size_feature(feature, &|name| width.filter(|_| name == "width")))
    }

    #[test]
    fn range_syntax() {
        for (condition, expected) in [
            ("(width>=960px)", true), ("(width > 960px)", false), ("(960px<=width<961px)", true),
            ("(width<60em)", false), ("(width=960px)", true), ("(min-width:960px) and (max-width: 1000px)", true),
            ("not (width>=960px)", false), ("(not (width<960px))", true), ("(width<1px) or (width>1px)", true),
            ("(width >= calc(10px * 96))", true),
        ] {
            assert_eq!(width_is(Some(960.0), condition), Some(expected), "{condition}");
        }
    }

    #[test]
    fn unknown_features_stay_unknown_when_negated() {
        assert_eq!(width_is(None, "not (width>=1px)"), None);
        assert_eq!(width_is(Some(5.0), "(width>1px) and (height>1px)"), None);
        assert_eq!(width_is(Some(5.0), "(width>1px) or (height>1px)"), Some(true));
        assert_eq!(width_is(Some(5.0), "(width>1px) and (width>2px) or (width>3px)"), None);
    }

    #[test]
    fn supports_checks_selectors() {
        let supports = |text: &str| {
            let mut tokens = Tokenizer::tokenize(text);
            tokens.retain(|token| *token != Token::Eof);
            supports(&tokens)
        };
        assert!(supports("(display: grid)"));
        assert!(!supports("not (display: grid)"));
        assert!(supports("selector(a > b)"));
        assert!(!supports("selector(::no-such-thing)"));
        assert!(!supports("(-webkit-touch-callout: none)"));
        assert!(supports("(grid-template-rows: subgrid)"));
        assert!(supports_condition("display: grid") && supports_condition("(display:grid) and (gap:1px)"));
        assert!(!supports_condition("display") && !supports_condition(""));
    }
}
