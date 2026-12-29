//! Numeric input values, allowed steps, and range sanitization.

use std::borrow::Cow;

use num_bigint::{BigInt, Sign};

use crate::{Document, NodeId};

use super::TemporalInputKind;
use super::value::{NumericType, trim_html_space};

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

    fn raw_input_value(&self, node: NodeId) -> &str {
        self.live_input_values
            .get(&node)
            .map(String::as_str)
            .or_else(|| self.get_attribute(node, "value"))
            .unwrap_or_default()
    }

    /// The current color source, before parsing and CSS color serialization.
    pub fn raw_color_input_value(&self, node: NodeId) -> Option<&str> {
        self.is_input_type(node, "color").then(|| self.raw_input_value(node))
    }

    pub fn dirty_color_input_value(&self, node: NodeId) -> Option<&str> {
        self.raw_color_input_value(node)?;
        self.live_input_values.get(&node).map(String::as_str)
    }

    pub fn set_color_input_value(&mut self, node: NodeId, value: &str) -> bool {
        if !self.is_input_type(node, "color") {
            return false;
        }
        self.live_input_values.insert(node, value.to_owned());
        true
    }

    pub fn numeric_input_value(&self, node: NodeId) -> Option<Cow<'_, str>> {
        let kind = self.numeric_input_type(node)?;
        let raw = self.raw_input_value(node);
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
            if let Some(raw) = self.live_input_values.get(&node) {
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
        self.live_input_values.insert(node, value);
        true
    }

    pub(crate) fn refresh_numeric_range_value(&mut self, node: NodeId) {
        if self.numeric_input_type(node) == Some(NumericType::Range) {
            if let Some(current) = self.live_input_values.get(&node) {
                let value = range_value(self, node, current);
                self.live_input_values.insert(node, value);
            }
        }
    }

    /// Native editing retains the buffer while a number is incomplete.
    pub fn edit_numeric_input_value(&mut self, node: NodeId, raw: &str) -> bool {
        if !self.has_numeric_input_value(node) {
            return false;
        }
        self.live_input_values.insert(node, raw.to_owned());
        true
    }

    pub fn reset_live_input_value(&mut self, node: NodeId) {
        self.user_edited_text_controls.remove(&node);
        if self.live_input_values.remove(&node).is_some() {
            self.clamp_text_selection(node);
        }
    }

    pub fn reset_form_live_inputs(&mut self, form: NodeId) {
        let inputs: Vec<_> = self
            .live_input_values
            .keys()
            .copied()
            .filter(|&node| self.form_owner(node) == Some(form))
            .collect();
        for node in inputs {
            self.reset_live_input_value(node);
        }
    }

    pub fn input_bad_numeric_value(&self, node: NodeId) -> bool {
        self.numeric_input_type(node).is_some_and(|kind| {
            kind != NumericType::Range
                && self
                    .live_input_values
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
        !matches_step(&value, &kind.step_base(self, node), &step)
    }

    pub fn numeric_input_as_number(&self, node: NodeId) -> Option<f64> {
        let kind = self.numeric_input_type(node)?;
        Some(kind.parse(&self.numeric_input_value(node)?)? * kind.number_scale())
    }

    pub fn set_numeric_input_as_number(&mut self, node: NodeId, number: f64) -> bool {
        let Some(kind) = self.numeric_input_type(node) else {
            return false;
        };
        let value = kind.format_number(number).unwrap_or_default();
        self.set_numeric_input_value(node, &value)
    }

    pub fn has_date_input_value(&self, node: NodeId) -> bool {
        self.numeric_input_type(node)
            .is_some_and(NumericType::supports_date)
    }

    pub fn temporal_input_kind(&self, node: NodeId) -> Option<TemporalInputKind> {
        Some(match self.numeric_input_type(node)? {
            NumericType::Date => TemporalInputKind::Date,
            NumericType::Month => TemporalInputKind::Month,
            NumericType::Week => TemporalInputKind::Week,
            NumericType::Time => TemporalInputKind::Time,
            NumericType::DateTime => TemporalInputKind::DateTimeLocal,
            NumericType::Number | NumericType::Range => return None,
        })
    }

    pub fn normalize_temporal_input_value<'a>(&self, node: NodeId, value: &'a str) -> Option<Cow<'a, str>> {
        let kind = self.numeric_input_type(node)?;
        if matches!(kind, NumericType::Number | NumericType::Range) {
            return None;
        }
        if value.is_empty() {
            return Some(Cow::Borrowed(value));
        }
        let parsed = kind.temporal_value(value)?;
        if kind == NumericType::DateTime {
            return NumericType::format_datetime_millis(parsed).map(Cow::Owned);
        }
        Some(Cow::Borrowed(value))
    }

    pub fn input_date_millis(&self, node: NodeId) -> Option<i64> {
        self.numeric_input_type(node)?
            .parse_date_millis(self.raw_input_value(node))
    }

    pub fn set_input_date_millis(&mut self, node: NodeId, millis: Option<i64>) -> bool {
        let Some(kind) = self
            .numeric_input_type(node)
            .filter(|kind| kind.supports_date())
        else {
            return false;
        };
        let value = millis.and_then(|millis| kind.format_date_millis(millis));
        self.set_numeric_input_value(node, value.as_deref().unwrap_or_default())
    }

    /// Position along a range control's track, from its minimum to its maximum.
    pub fn input_range_fraction(&self, node: NodeId) -> Option<f64> {
        if self.numeric_input_type(node)? != NumericType::Range {
            return None;
        }
        let value = self.numeric_input_as_number(node)?;
        let (min, max) = range_bounds(self, node);
        Some(range_fraction(value, min, max))
    }

    /// Distinct, allowed datalist values as positions along a range track.
    pub fn input_range_tick_fractions(&self, node: NodeId) -> Vec<f64> {
        let kind = NumericType::Range;
        if self.numeric_input_type(node) != Some(kind) {
            return Vec::new();
        }
        let Some(list) = self.input_datalist(node) else { return Vec::new() };
        let (min, max) = range_bounds(self, node);
        let step = kind.allowed_step(self.get_attribute(node, "step").unwrap_or_default())
            .map(|step| (kind.step_base(self, node), step));
        let mut fractions: Vec<_> = self.datalist_options(list).into_iter()
            .filter(|&option| !self.form_control_disabled(option))
            .filter_map(|option| {
                let text = self.content_attribute(option, "value")
                    .map_or_else(|| Cow::Owned(self.option_text(option)), Cow::Borrowed);
                let value = kind.parse(&text)?;
                if value < min || value > max
                    || step.as_ref().is_some_and(|(base, step)| !matches_step(&Decimal::number(value), base, step))
                {
                    return None;
                }
                Some(range_fraction(value, min, max))
            }).collect();
        fractions.sort_unstable_by(f64::total_cmp);
        fractions.dedup();
        fractions
    }

    pub fn set_input_range_fraction(&mut self, node: NodeId, fraction: f64) -> bool {
        if self.numeric_input_type(node) != Some(NumericType::Range) || !fraction.is_finite() {
            return false;
        }
        let (min, max) = range_bounds(self, node);
        let fraction = fraction.clamp(0.0, 1.0);
        let value = if fraction == 0.0 {
            min
        } else if fraction == 1.0 {
            max
        } else if (max - min).is_finite() {
            (max - min).mul_add(fraction, min).clamp(min, max)
        } else {
            (min * (1.0 - fraction) + max * fraction).clamp(min, max)
        };
        self.set_numeric_input_as_number(node, value)
    }

    /// Returns None if stepping is unavailable, or whether the value was set.
    pub fn step_numeric_input(&mut self, node: NodeId, down: bool, count: i32) -> Option<bool> {
        let kind = self.numeric_input_type(node)?;
        let step = kind.allowed_step(self.get_attribute(node, "step").unwrap_or_default())?;
        let value = self
            .numeric_input_value(node)
            .and_then(|value| kind.step_value(&value));
        let had_value = value.is_some();
        let value = value.unwrap_or_else(|| Decimal::integer(0));
        let base = kind.step_base(self, node);
        let bound = |attribute| {
            self.get_attribute(node, attribute)
                .and_then(|raw| kind.step_value(raw))
        };
        let (min, max) = if kind == NumericType::Range {
            (
                bound("min").or_else(|| Some(Decimal::integer(0))),
                bound("max").or_else(|| Some(Decimal::integer(100))),
            )
        } else {
            (bound("min"), bound("max"))
        };
        let exponent = [&value, &base, &step]
            .into_iter()
            .chain(min.iter())
            .chain(max.iter())
            .map(|decimal| decimal.exponent)
            .min()?;
        let base = base.at_exponent(exponent);
        let step = step.at_exponent(exponent);
        let min = min.map(|bound| {
            let bound = bound.at_exponent(exponent);
            let remainder = step_remainder(&bound - &base, &step);
            if remainder.sign() == Sign::NoSign {
                bound
            } else {
                bound + &step - remainder
            }
        });
        let max = max.map(|bound| {
            let bound = bound.at_exponent(exponent);
            let remainder = step_remainder(&bound - &base, &step);
            bound - remainder
        });
        if min
            .as_ref()
            .zip(max.as_ref())
            .is_some_and(|(min, max)| min > max)
        {
            return Some(false);
        }
        let current = value.at_exponent(exponent);
        let remainder = step_remainder(&current - base, &step);
        let mut next = if remainder.sign() == Sign::NoSign {
            let count = i64::from(count);
            &current + &step * if down { -count } else { count }
        } else if down {
            &current - remainder
        } else {
            &current + &step - remainder
        };
        if let Some(min) = min {
            next = next.max(min);
        }
        if let Some(max) = max {
            next = next.min(max);
        }
        if had_value && ((down && next > current) || (!down && next < current)) {
            return Some(false);
        }
        let number = format!("{next}e{exponent}").parse::<f64>().ok();
        let Some(value) =
            number.and_then(|number| kind.format_number(number * kind.number_scale()))
        else {
            return Some(false);
        };
        Some(self.set_numeric_input_value(node, &value))
    }
}

fn matches_step(value: &Decimal, base: &Decimal, step: &Decimal) -> bool {
    let exponent = value.exponent.min(base.exponent).min(step.exponent);
    let delta = value.at_exponent(exponent) - base.at_exponent(exponent);
    (delta % step.at_exponent(exponent)).sign() == Sign::NoSign
}

fn range_fraction(value: f64, min: f64, max: f64) -> f64 {
    if min == max {
        0.0
    } else if (max - min).is_finite() {
        (value - min) / (max - min)
    } else {
        // Scale wide intervals before subtracting their endpoints.
        (value / 2.0 - min / 2.0) / (max / 2.0 - min / 2.0)
    }
}

fn step_remainder(delta: BigInt, step: &BigInt) -> BigInt {
    let remainder = delta % step;
    if remainder.sign() == Sign::Minus {
        remainder + step
    } else {
        remainder
    }
}

fn range_bounds(doc: &Document, node: NodeId) -> (f64, f64) {
    let min = doc
        .get_attribute(node, "min")
        .and_then(parse_number_prefix)
        .unwrap_or(0.0);
    let max = doc
        .get_attribute(node, "max")
        .and_then(parse_number_prefix)
        .unwrap_or(100.0)
        .max(min);
    (min, max)
}

fn range_value(doc: &Document, node: NodeId, raw: &str) -> String {
    let (min, max) = range_bounds(doc, node);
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
    let remainder = step_remainder(&current - base.at_exponent(exponent), &step);
    if remainder.sign() == Sign::NoSign {
        return value.to_string();
    }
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
