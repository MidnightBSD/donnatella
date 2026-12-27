//! Numeric input values, allowed steps, and range sanitization.

use std::borrow::Cow;

use num_bigint::{BigInt, Sign};

use crate::{Document, NodeId};

use super::value::{trim_html_space, NumericType};

// A decimal representation of the parsed number, with bounded precision and
// exponent from the shortest round-trippable f64 spelling. Arithmetic in this
// representation avoids rounding a very large step quotient to an integer.
struct Decimal {
    coefficient: BigInt,
    exponent: i32,
}

impl Decimal {
    fn number(number: f64) -> Self {
        let scientific = format!("{number:e}");
        let (mantissa, exponent) = scientific.split_once('e').expect("scientific notation");
        let fractional = mantissa
            .split_once('.')
            .map_or(0, |(_, digits)| digits.len());
        Self {
            coefficient: mantissa
                .replace('.', "")
                .parse()
                .expect("decimal coefficient"),
            exponent: exponent.parse::<i32>().expect("decimal exponent") - fractional as i32,
        }
    }

    fn integer(value: i64) -> Self {
        Self {
            coefficient: value.into(),
            exponent: 0,
        }
    }

    fn at_exponent(&self, exponent: i32) -> BigInt {
        &self.coefficient * BigInt::from(10).pow((self.exponent - exponent) as u32)
    }
}

// The HTML algorithm for parsing a floating-point attribute permits leading
// space, a plus sign, and a numeric prefix. A user-entered value is stricter.
fn parse_number_prefix(input: &str) -> Option<f64> {
    let input = trim_html_space(input);
    let mut bytes = input.bytes().peekable();
    let prefix = usize::from(bytes.next_if(|byte| matches!(byte, b'+' | b'-')).is_some());
    let mut end = prefix;
    while bytes.next_if(u8::is_ascii_digit).is_some() {
        end += 1;
    }
    let integer_digits = end - prefix;
    let mut fractional_digits = 0;
    if bytes.next_if_eq(&b'.').is_some() {
        end += 1;
        while bytes.next_if(u8::is_ascii_digit).is_some() {
            fractional_digits += 1;
            end += 1;
        }
    }
    if integer_digits + fractional_digits == 0 {
        return None;
    }
    if bytes.next_if(|byte| matches!(byte, b'e' | b'E')).is_some() {
        let sign = usize::from(bytes.next_if(|byte| matches!(byte, b'+' | b'-')).is_some());
        let exponent_digits = bytes.take_while(u8::is_ascii_digit).count();
        if exponent_digits > 0 {
            end += 1 + sign + exponent_digits;
        }
    }
    input[..end]
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

impl NumericType {
    pub(super) fn attribute_number(self, value: &str) -> Option<f64> {
        match self {
            Self::Number | Self::Range => parse_number_prefix(value),
            _ => self.parse(value),
        }
    }

    fn step_value(self, value: &str) -> Option<Decimal> {
        match self {
            Self::Number | Self::Range => parse_number_prefix(value).map(Decimal::number),
            _ => self.temporal_value(value).map(Decimal::integer),
        }
    }

    fn allowed_step(self, attribute: &str) -> Option<Decimal> {
        if attribute.eq_ignore_ascii_case("any") {
            return None;
        }
        let (default, scale) = match self {
            Self::Time | Self::DateTime => (60.0, 1000),
            Self::Week => (1.0, 7),
            _ => (1.0, 1),
        };
        let size = parse_number_prefix(attribute)
            .filter(|&n| n > 0.0)
            .unwrap_or(default);
        let mut step = Decimal::number(size);
        step.coefficient *= scale;
        Some(step)
    }

    fn step_base(self, doc: &Document, node: NodeId) -> Decimal {
        ["min", "value"]
            .into_iter()
            .find_map(|attr| self.step_value(doc.get_attribute(node, attr)?))
            .unwrap_or_else(|| Decimal::integer(if self == Self::Week { -3 } else { 0 }))
    }
}

impl Document {
    pub(super) fn numeric_input_type(&self, node: NodeId) -> Option<NumericType> {
        if !self.is_html_element(node, "input") {
            return None;
        }
        NumericType::for_kind(self.get_attribute(node, "type")?)
    }

    pub fn has_numeric_input_value(&self, node: NodeId) -> bool {
        self.numeric_input_type(node).is_some()
    }

    fn raw_numeric_input_value(&self, node: NodeId) -> &str {
        self.numeric_input_values
            .get(&node)
            .map(String::as_str)
            .or_else(|| self.get_attribute(node, "value"))
            .unwrap_or_default()
    }

    pub fn numeric_input_value(&self, node: NodeId) -> Option<Cow<'_, str>> {
        let kind = self.numeric_input_type(node)?;
        let raw = self.raw_numeric_input_value(node);
        if kind == NumericType::Range {
            return Some(Cow::Owned(range_value(self, node, raw)));
        }
        if kind.parse(raw).is_none() {
            return Some(Cow::Borrowed(""));
        }
        Some(Cow::Borrowed(raw))
    }

    pub fn numeric_input_edit_text(&self, node: NodeId) -> Option<Cow<'_, str>> {
        if self.numeric_input_type(node)? != NumericType::Range {
            if let Some(raw) = self.numeric_input_values.get(&node) {
                return Some(Cow::Borrowed(raw));
            }
        }
        self.numeric_input_value(node)
    }

    /// Script assignment sanitizes the current value without changing the
    /// markup value that can serve as the step base.
    pub fn set_numeric_input_value(&mut self, node: NodeId, raw: &str) -> bool {
        let Some(kind) = self.numeric_input_type(node) else {
            return false;
        };
        let value = if kind == NumericType::Range {
            range_value(self, node, raw)
        } else if kind.parse(raw).is_some() {
            raw.to_owned()
        } else {
            String::new()
        };
        self.numeric_input_values.insert(node, value);
        true
    }

    pub(crate) fn refresh_numeric_range_value(&mut self, node: NodeId) {
        if self.numeric_input_type(node) == Some(NumericType::Range) {
            if let Some(current) = self.numeric_input_values.get(&node) {
                let value = range_value(self, node, current);
                self.numeric_input_values.insert(node, value);
            }
        }
    }

    /// Native editing retains the buffer while a number is incomplete.
    pub fn edit_numeric_input_value(&mut self, node: NodeId, raw: &str) -> bool {
        if !self.has_numeric_input_value(node) {
            return false;
        }
        self.numeric_input_values.insert(node, raw.to_owned());
        true
    }

    pub fn reset_numeric_input_value(&mut self, node: NodeId) {
        self.numeric_input_values.remove(&node);
    }

    pub fn reset_form_numeric_inputs(&mut self, form: NodeId) {
        let inputs: Vec<_> = self
            .numeric_input_values
            .keys()
            .copied()
            .filter(|&node| self.form_owner(node) == Some(form))
            .collect();
        for node in inputs {
            self.reset_numeric_input_value(node);
        }
    }

    pub fn input_bad_numeric_value(&self, node: NodeId) -> bool {
        self.numeric_input_type(node).is_some_and(|kind| {
            kind != NumericType::Range
                && self
                    .numeric_input_values
                    .get(&node)
                    .is_some_and(|raw| !raw.is_empty() && kind.parse(raw).is_none())
        })
    }

    pub fn input_step_mismatch(&self, node: NodeId) -> bool {
        let Some(kind) = self.numeric_input_type(node) else {
            return false;
        };
        let Some(step) = kind.allowed_step(self.get_attribute(node, "step").unwrap_or_default())
        else {
            return false;
        };
        let Some(value) = self
            .numeric_input_value(node)
            .and_then(|value| kind.step_value(&value))
        else {
            return false;
        };
        let base = kind.step_base(self, node);
        let exponent = value.exponent.min(base.exponent).min(step.exponent);
        let delta = value.at_exponent(exponent) - base.at_exponent(exponent);
        (delta % step.at_exponent(exponent)).sign() != Sign::NoSign
    }
}

fn range_value(doc: &Document, node: NodeId, raw: &str) -> String {
    let min = doc
        .get_attribute(node, "min")
        .and_then(parse_number_prefix)
        .unwrap_or(0.0);
    let max = doc
        .get_attribute(node, "max")
        .and_then(parse_number_prefix)
        .unwrap_or(100.0)
        .max(min);
    let value = NumericType::Range
        .parse(raw)
        .unwrap_or_else(|| min.midpoint(max))
        .clamp(min, max);
    let Some(step) =
        NumericType::Range.allowed_step(doc.get_attribute(node, "step").unwrap_or_default())
    else {
        return value.to_string();
    };
    let base = NumericType::Range.step_base(doc, node);
    let min = Decimal::number(min);
    let max = Decimal::number(max);
    let original = Decimal::number(value);
    let exponent = [
        step.exponent,
        base.exponent,
        min.exponent,
        max.exponent,
        original.exponent,
    ]
    .into_iter()
    .min()
    .unwrap_or(0);
    let min = min.at_exponent(exponent);
    let max = max.at_exponent(exponent);
    let current = original.at_exponent(exponent);
    let step = step.at_exponent(exponent);
    let remainder = (&current - base.at_exponent(exponent)) % &step;
    if remainder.sign() == Sign::NoSign {
        return value.to_string();
    }
    let remainder = if remainder.sign() == Sign::Minus {
        remainder + &step
    } else {
        remainder
    };
    let lower = &current - &remainder;
    let upper = &lower + &step;
    let rounded = if upper <= max && (lower < min || &remainder * 2 >= step) {
        upper
    } else if lower >= min {
        lower
    } else {
        return value.to_string();
    };
    format!("{rounded}e{exponent}")
        .parse::<f64>()
        .unwrap_or(value)
        .to_string()
}
