//! Shared grammar for counter properties and generated counter references.

use donnatella_dom::{Document, Namespace, NodeId, parse_html_integer};

use crate::{Token, values::serialize_ident};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterProperty {
    Reset,
    Increment,
    Set,
}

impl CounterProperty {
    pub(crate) const ALL: [Self; 3] = [Self::Reset, Self::Increment, Self::Set];

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "counter-reset" => Some(Self::Reset),
            "counter-increment" => Some(Self::Increment),
            "counter-set" => Some(Self::Set),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Reset => "counter-reset",
            Self::Increment => "counter-increment",
            Self::Set => "counter-set",
        }
    }
}

pub struct CounterValue<'a> {
    pub name: &'a str,
    pub reversed: bool,
    pub integer: Option<i64>,
}

pub fn counter_name(token: &Token) -> Option<&str> {
    match token {
        Token::Ident(name)
            if !matches!(
                name.to_ascii_lowercase().as_str(),
                "none" | "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default"
            ) =>
        {
            Some(name)
        }
        _ => None,
    }
}

/// Parse a list of names with optional integer values. CSS-wide keywords
/// are resolved separately. An empty vector represents `none`.
pub fn parse_counter_values(
    tokens: &[Token],
    property: CounterProperty,
) -> Option<Vec<CounterValue<'_>>> {
    let mut tokens = tokens
        .iter()
        .filter(|token| !matches!(token, Token::WhiteSpace))
        .peekable();
    if matches!(tokens.peek(), Some(Token::Ident(name)) if name.eq_ignore_ascii_case("none")) {
        tokens.next();
        return tokens.next().is_none().then(Vec::new);
    }

    let mut values = Vec::new();
    while let Some(token) = tokens.next() {
        let (name, reversed) = match token {
            Token::Function(function)
                if property == CounterProperty::Reset
                    && function.eq_ignore_ascii_case("reversed") =>
            {
                let name = counter_name(tokens.next()?)?;
                if tokens.next()? != &Token::Delim(')') {
                    return None;
                }
                (name, true)
            }
            _ => (counter_name(token)?, false),
        };
        let integer = match tokens.peek() {
            Some(Token::Number(value)) if value.is_finite() && value.fract() == 0.0 => {
                // HTML's start hint offsets the seed by one before the
                // implicit increment. The resulting ordinal still fits i32.
                let allowance = i64::from(property == CounterProperty::Reset && name == "list-item");
                let value = (*value as i64)
                    .clamp(i64::from(i32::MIN) - allowance, i64::from(i32::MAX) + allowance);
                tokens.next();
                Some(value)
            }
            Some(Token::Number(_)) => return None,
            _ => None,
        };
        values.push(CounterValue {
            name,
            reversed,
            integer,
        });
    }
    (!values.is_empty()).then_some(values)
}

/// CSS presentational hint for an ordered list or an explicit item ordinal.
pub fn html_counter_hint(doc: &Document, node: NodeId, property: CounterProperty) -> Option<Vec<Token>> {
    if doc.element_namespace(node) != Some(&Namespace::Html) {
        return None;
    }
    let (reversed, integer) = match (property, doc.element_name(node)) {
        (CounterProperty::Reset, Some("ol")) => {
            let start = doc.content_attribute(node, "start").and_then(parse_html_integer).map(i64::from);
            if doc.has_attribute(node, "reversed") {
                (true, start.map(|value| value + 1))
            } else {
                (false, Some(start? - 1))
            }
        }
        (CounterProperty::Set, Some("li")) => {
            let value = doc.content_attribute(node, "value").and_then(parse_html_integer)?;
            (false, Some(i64::from(value)))
        }
        _ => return None,
    };
    Some(counter_tokens("list-item", reversed, integer))
}

fn counter_tokens(name: &str, reversed: bool, integer: Option<i64>) -> Vec<Token> {
    let mut tokens = Vec::new();
    if reversed {
        tokens.push(Token::Function("reversed".into()));
    }
    tokens.push(Token::Ident(name.into()));
    if reversed {
        tokens.push(Token::Delim(')'));
    }
    if let Some(integer) = integer {
        tokens.push(Token::Number(integer as f64));
    }
    tokens
}

pub(crate) fn serialize_computed(value: &str, property: CounterProperty) -> String {
    let tokens = crate::Tokenizer::tokenize(value);
    let Some(counters) = parse_counter_values(&tokens, property).filter(|counters| !counters.is_empty()) else {
        return "none".into();
    };
    counters.into_iter().map(|counter| {
        let integer = counter.integer.or(match property {
            CounterProperty::Reset if counter.reversed => None,
            CounterProperty::Increment => Some(1),
            CounterProperty::Reset | CounterProperty::Set => Some(0),
        });
        let name = serialize_ident(counter.name);
        let name = if counter.reversed { format!("reversed({name})") } else { name };
        match integer {
            Some(integer) => format!("{name} {integer}"),
            None => name,
        }
    }).collect::<Vec<_>>().join(" ")
}
