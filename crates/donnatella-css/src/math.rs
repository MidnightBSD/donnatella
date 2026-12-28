//! `calc()`, `min()`, `max()` and `clamp()`.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use crate::{Length, Token};

/// A sum of terms in units that are only known at layout time. Absolute
/// lengths are part of `px`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Linear {
    pub px: f64,
    pub em: f64,
    pub rem: f64,
    pub percent: f64,
}

impl Linear {
    fn scale(self, by: f64) -> Linear {
        Linear { px: self.px * by, em: self.em * by, rem: self.rem * by, percent: self.percent * by }
    }

    fn add(self, other: Linear) -> Linear {
        Linear {
            px: self.px + other.px,
            em: self.em + other.em,
            rem: self.rem + other.rem,
            percent: self.percent + other.percent,
        }
    }

    pub(crate) fn to_px(self, em: f64, rem: f64, percent: f64) -> f64 {
        self.px + self.em * em + self.rem * rem + self.percent * percent / 100.0
    }

    fn is_absolute(&self) -> bool {
        [self.em, self.rem, self.percent] == [0.0; 3]
    }
}

/// An expression that needs layout-time units to compare its parts.
#[derive(Clone, Debug, PartialEq)]
pub enum Math {
    Linear(Linear),
    Min(Vec<Math>),
    Max(Vec<Math>),
    /// Terms with their factors.
    Sum(Vec<(f64, Math)>),
}

impl Math {
    pub(crate) fn to_px(&self, em: f64, rem: f64, percent: f64) -> f64 {
        match self {
            Math::Linear(linear) => linear.to_px(em, rem, percent),
            Math::Min(parts) => parts.iter().map(|part| part.to_px(em, rem, percent)).fold(f64::INFINITY, f64::min),
            Math::Max(parts) => parts.iter().map(|part| part.to_px(em, rem, percent)).fold(f64::NEG_INFINITY, f64::max),
            Math::Sum(terms) => terms.iter().map(|(factor, term)| factor * term.to_px(em, rem, percent)).sum(),
        }
    }

    pub(crate) fn has_percent(&self) -> bool {
        match self {
            Math::Linear(linear) => linear.percent != 0.0,
            Math::Min(parts) | Math::Max(parts) => parts.iter().any(Math::has_percent),
            Math::Sum(terms) => terms.iter().any(|(_, term)| term.has_percent()),
        }
    }

    fn scale(self, by: f64) -> Math {
        match self {
            Math::Linear(linear) => Math::Linear(linear.scale(by)),
            other => Math::Sum(vec![(by, other)]),
        }
    }

    fn add(self, other: Math) -> Math {
        match (self, other) {
            (Math::Linear(a), Math::Linear(b)) => Math::Linear(a.add(b)),
            (Math::Sum(mut terms), other) => {
                terms.push((1.0, other));
                Math::Sum(terms)
            }
            (first, other) => Math::Sum(vec![(1.0, first), (1.0, other)]),
        }
    }
}

/// `Length` is `Copy`, so expressions that do not reduce to a [`Linear`] are
/// kept for the life of the process, once each. Viewport units are resolved
/// earlier, so what remains is limited by what stylesheets write.
fn intern(math: Math) -> &'static Math {
    static KNOWN: LazyLock<Mutex<HashMap<String, &'static Math>>> = LazyLock::new(Mutex::default);
    let key = format!("{math:?}");
    let mut known = KNOWN.lock().unwrap_or_else(|error| error.into_inner());
    known.entry(key).or_insert_with(|| Box::leak(Box::new(math)))
}

enum Value {
    Number(f64),
    Length(Math),
}

pub(crate) fn is_math_function(name: &str) -> bool {
    ["calc", "min", "max", "clamp"].iter().any(|known| name.eq_ignore_ascii_case(known))
}

fn parse_value(tokens: &[Token]) -> Option<Value> {
    let tokens: Vec<&Token> = tokens.iter()
        .filter(|token| !matches!(token, Token::WhiteSpace | Token::Eof))
        .collect();
    let mut parser = Parser { tokens: &tokens, depth: 0 };
    let value = parser.factor()?;
    parser.tokens.is_empty().then_some(value)
}

/// Parse a number or a math function that results in one.
pub fn parse_number(tokens: &[Token]) -> Option<f64> {
    match parse_value(tokens)? {
        Value::Number(number) if number.is_finite() => Some(number),
        _ => None,
    }
}

/// Parse a whole math function that results in a length.
pub(crate) fn parse(tokens: &[Token]) -> Option<Length> {
    let Value::Length(math) = parse_value(tokens)? else { return None };
    Some(match math {
        Math::Linear(linear) if linear.is_absolute() => Length::Px(linear.px),
        Math::Linear(linear) => Length::Linear(linear),
        math => Length::Math(intern(math)),
    }).filter(|length| length.to_px(1.0, 1.0, Some(1.0)).is_finite())
}

struct Parser<'a> {
    tokens: &'a [&'a Token],
    depth: usize,
}

impl Parser<'_> {
    fn next(&mut self) -> Option<&Token> {
        let (first, rest) = self.tokens.split_first()?;
        self.tokens = rest;
        Some(first)
    }

    fn eat(&mut self, delimiter: char) -> bool {
        let found = matches!(self.tokens.first(), Some(Token::Delim(next)) if *next == delimiter);
        if found {
            self.tokens = &self.tokens[1..];
        }
        found
    }

    fn sum(&mut self) -> Option<Value> {
        let mut result = self.product()?;
        loop {
            let sign = if self.eat('+') { 1.0 } else if self.eat('-') { -1.0 } else { return Some(result) };
            result = match (result, self.product()?) {
                (Value::Number(a), Value::Number(b)) => Value::Number(a + sign * b),
                (Value::Length(a), Value::Length(b)) => Value::Length(a.add(b.scale(sign))),
                _ => return None,
            };
        }
    }

    fn product(&mut self) -> Option<Value> {
        let mut result = self.factor()?;
        loop {
            result = if self.eat('*') {
                match (result, self.factor()?) {
                    (Value::Number(a), Value::Number(b)) => Value::Number(a * b),
                    (Value::Length(length), Value::Number(by)) | (Value::Number(by), Value::Length(length)) =>
                        Value::Length(length.scale(by)),
                    _ => return None,
                }
            } else if self.eat('/') {
                match (result, self.factor()?) {
                    (Value::Number(a), Value::Number(b)) => Value::Number(a / b),
                    (Value::Length(length), Value::Number(by)) => Value::Length(length.scale(1.0 / by)),
                    _ => return None,
                }
            } else {
                return Some(result);
            };
        }
    }

    fn factor(&mut self) -> Option<Value> {
        let name = match self.next()? {
            Token::Number(number) => return Some(Value::Number(*number)),
            Token::Delim('(') => "calc".to_owned(),
            Token::Function(name) => name.to_ascii_lowercase(),
            token => {
                let linear = match crate::parse_length_raw(std::slice::from_ref(token))? {
                    Length::Auto => return None,
                    Length::Percent(percent) => Linear { percent, ..Linear::default() },
                    Length::Em(em) => Linear { em, ..Linear::default() },
                    Length::Ex(ex) => Linear { em: ex * 0.5, ..Linear::default() },
                    Length::Rem(rem) => Linear { rem, ..Linear::default() },
                    absolute => Linear { px: absolute.to_px(0.0, 0.0, None), ..Linear::default() },
                };
                return Some(Value::Length(Math::Linear(linear)));
            }
        };
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let mut arguments = vec![self.sum()?];
        while self.eat(',') {
            arguments.push(self.sum()?);
        }
        if !self.eat(')') {
            return None;
        }
        self.depth -= 1;
        match (name.as_str(), arguments.len()) {
            ("calc", 1) => arguments.pop(),
            ("min", _) => choose(arguments, false),
            ("max", _) => choose(arguments, true),
            ("clamp", 3) => {
                let maximum = arguments.pop()?;
                let value = arguments.pop()?;
                // The minimum wins when the limits cross.
                choose(vec![arguments.pop()?, choose(vec![value, maximum], false)?], true)
            }
            _ => None,
        }
    }
}

/// The smallest or largest of several values of the same type.
fn choose(values: Vec<Value>, largest: bool) -> Option<Value> {
    let pick = |numbers: &mut dyn Iterator<Item = f64>| numbers.reduce(if largest { f64::max } else { f64::min });
    let mut numbers = Vec::new();
    let mut lengths = Vec::new();
    for value in values {
        match value {
            Value::Number(number) => numbers.push(number),
            Value::Length(length) => lengths.push(length),
        }
    }
    if lengths.is_empty() {
        return pick(&mut numbers.into_iter()).map(Value::Number);
    }
    if !numbers.is_empty() {
        return None;
    }
    let absolute: Option<Vec<f64>> = lengths.iter().map(|length| match length {
        Math::Linear(linear) if linear.is_absolute() => Some(linear.px),
        _ => None,
    }).collect();
    Some(Value::Length(match absolute {
        Some(pixels) => Math::Linear(Linear { px: pick(&mut pixels.into_iter())?, ..Linear::default() }),
        None if lengths.len() == 1 => lengths.pop()?,
        None if largest => Math::Max(lengths),
        None => Math::Min(lengths),
    }))
}

#[cfg(test)]
mod tests {
    use crate::{Length, Tokenizer, parse_length_raw};

    fn length(text: &str) -> Option<Length> {
        parse_length_raw(&Tokenizer::tokenize(text))
    }

    #[test]
    fn mixed_units_resolve_at_use() {
        for (text, expected) in [
            ("calc(100% - 24px)", 176.0),
            ("max(340px,calc(33.33% - (24px/2)))", 340.0),
            ("min(100%, 50px + 1em)", 60.0),
            ("clamp(10px, 50%, 90px)", 90.0),
            ("clamp(100px, 50%, 90px)", 100.0),
            ("calc(-1*min(100%,300px)*9/16 - 20px)", -132.5),
            ("calc((100% - 24px*7)/8*3 + 24px*2)", 60.0),
            ("calc(2 * (1rem + 1em))", 40.0),
        ] {
            let value = length(text).unwrap_or_else(|| panic!("{text}")).to_px(10.0, 10.0, Some(200.0));
            assert!((value - expected).abs() < 0.01, "{text}: {value}");
        }
    }

    #[test]
    fn absolute_expressions_are_plain_lengths() {
        assert_eq!(length("max(1in, 10px)"), Some(Length::Px(96.0)));
        assert!(length("calc(100% - 1px)").unwrap().has_percent());
        assert_eq!(length("min(100%, 3px)"), length("min(100%,3px)"));
    }

    #[test]
    fn invalid_expressions() {
        for text in ["calc(1 + 2px)", "calc(2px * 2px)", "calc(3)", "calc(1px 2px)", "clamp(1px, 2px)", "calc(1px / 0)", "min()", "calc(auto)"] {
            assert_eq!(length(text), None, "{text}");
        }
    }
}
