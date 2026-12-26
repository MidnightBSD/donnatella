//! Shared grammar for counter properties and generated counter references.

use crate::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterProperty {
    Reset,
    Increment,
    Set,
}

impl CounterProperty {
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
    pub integer: Option<i32>,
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
                let value = *value as i32;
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
