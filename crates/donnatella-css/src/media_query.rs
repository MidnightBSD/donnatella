//! Parsing and serialization of media query lists for CSSOM.

use crate::{Token, Tokenizer, tokens_to_string, values::top_level_components};

/// Parse each top-level item, retaining invalid queries as `not all`.
pub fn serialize_media_queries(text: &str) -> Vec<String> {
    let mut tokens = Tokenizer::tokenize(text);
    if matches!(tokens.last(), Some(Token::Eof)) {
        tokens.pop();
    }
    if tokens
        .iter()
        .all(|token| matches!(token, Token::WhiteSpace))
    {
        return Vec::new();
    }

    let mut items = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Function(_) | Token::Delim('(' | '[' | '{') => depth += 1,
            Token::Delim(')' | ']' | '}') => depth = depth.saturating_sub(1),
            Token::Delim(',') if depth == 0 => {
                items.push(serialize_item(&tokens[start..index]));
                start = index + 1;
            }
            _ => {}
        }
    }
    items.push(serialize_item(&tokens[start..]));
    items
}

fn serialize_item(tokens: &[Token]) -> String {
    serialize_query(tokens).unwrap_or_else(|| "not all".to_owned())
}

fn serialize_query(tokens: &[Token]) -> Option<String> {
    let parts = top_level_components(tokens)?;
    let parts: Vec<_> = parts.into_iter().map(|part| &tokens[part]).collect();
    let (modifier, rest) = match parts.split_first()? {
        ([Token::Ident(value)], rest) if value.eq_ignore_ascii_case("not") => ("not", rest),
        ([Token::Ident(value)], rest) if value.eq_ignore_ascii_case("only") => ("only", rest),
        _ => ("", parts.as_slice()),
    };
    let (first, tail) = rest.split_first()?;

    if let [Token::Ident(media_type)] = first {
        let media_type = media_type.to_ascii_lowercase();
        if matches!(media_type.as_str(), "not" | "only" | "and" | "or" | "layer") {
            return None;
        }
        let mut result = if modifier == "not" {
            format!("not {media_type}")
        } else {
            media_type.clone()
        };
        if let Some((operator, conditions)) = tail.split_first() {
            if !ident_is(operator, "and") {
                return None;
            }
            let conditions = serialize_conditions(conditions, false)?;
            if media_type == "all" && modifier != "not" {
                result = conditions;
            } else {
                result.push_str(" and ");
                result.push_str(&conditions);
            }
        }
        return Some(result);
    }

    match modifier {
        "only" => None,
        "not" if !tail.is_empty() => None,
        "not" => Some(format!("not {}", serialize_feature(first)?)),
        _ => serialize_conditions(rest, true),
    }
}

fn ident_is(tokens: &[Token], name: &str) -> bool {
    matches!(tokens, [Token::Ident(value)] if value.eq_ignore_ascii_case(name))
}

fn serialize_conditions(parts: &[&[Token]], allow_or: bool) -> Option<String> {
    let (first, rest) = parts.split_first()?;
    if rest.len() % 2 != 0 {
        return None;
    }
    let mut result = serialize_feature(first)?;
    let mut operator = None;
    for pair in rest.chunks_exact(2) {
        let next = if ident_is(pair[0], "and") {
            "and"
        } else if allow_or && ident_is(pair[0], "or") {
            "or"
        } else {
            return None;
        };
        if operator.is_some_and(|previous| previous != next) {
            return None;
        }
        operator = Some(next);
        result.push(' ');
        result.push_str(next);
        result.push(' ');
        result.push_str(&serialize_feature(pair[1])?);
    }
    Some(result)
}

fn serialize_feature(tokens: &[Token]) -> Option<String> {
    match tokens {
        [Token::Delim('('), inner @ .., Token::Delim(')')] => {
            let parts = top_level_components(inner)?;
            let first = parts.first().map(|part| &inner[part.clone()])?;
            if let ([Token::Ident(name)], Some(separator)) = (first, parts.get(1)) {
                if matches!(inner[separator.clone()], [Token::Delim(':')]) {
                    let value = &inner[separator.end..];
                    let value = serialize_feature_value(value);
                    if value.is_empty() {
                        return None;
                    }
                    let name = if name.starts_with("--") {
                        name.clone()
                    } else {
                        name.to_ascii_lowercase()
                    };
                    return Some(format!("({name}: {value})"));
                }
            }
            Some(format!("({})", serialize_feature_value(inner)))
        }
        [Token::Function(_), .., Token::Delim(')')] => Some(tokens_to_string(tokens)),
        _ => None,
    }
}

fn serialize_feature_value(tokens: &[Token]) -> String {
    let mut normalized = Vec::new();
    for token in tokens {
        match token {
            Token::Ident(name) if !name.starts_with("--") => {
                normalized.push(Token::Ident(name.to_ascii_lowercase()));
            }
            Token::Dimension(number, unit) => {
                normalized.push(Token::Dimension(*number, unit.to_ascii_lowercase()));
            }
            Token::WhiteSpace if matches!(normalized.last(), Some(Token::WhiteSpace)) => {}
            token => normalized.push(token.clone()),
        }
    }
    tokens_to_string(&normalized)
}
