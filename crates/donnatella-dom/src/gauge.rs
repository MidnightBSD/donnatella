//! HTML progress and meter state shared by the DOM bindings and rendering.

use crate::{Document, NodeId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    pub max: f64,
    pub value: Option<f64>,
}

impl Progress {
    pub fn position(self) -> Option<f64> {
        self.value.map(|value| value / self.max)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeterRegion {
    Optimum,
    Suboptimal,
    LeastGood,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Meter {
    pub min: f64,
    pub max: f64,
    pub value: f64,
    pub low: f64,
    pub high: f64,
    pub optimum: f64,
}

impl Meter {
    pub fn position(self) -> f64 {
        let range = self.max - self.min;
        if range == 0.0 {
            0.0
        } else if range.is_finite() {
            (self.value - self.min) / range
        } else {
            // Each endpoint is finite but their difference overflowed.
            (self.value * 0.5 - self.min * 0.5) / (self.max * 0.5 - self.min * 0.5)
        }
    }

    pub fn region(self) -> MeterRegion {
        use MeterRegion::{LeastGood, Optimum, Suboptimal};
        if self.optimum < self.low {
            if self.value <= self.low {
                Optimum
            } else if self.value <= self.high {
                Suboptimal
            } else {
                LeastGood
            }
        } else if self.optimum > self.high {
            if self.value >= self.high {
                Optimum
            } else if self.value >= self.low {
                Suboptimal
            } else {
                LeastGood
            }
        } else if (self.low..=self.high).contains(&self.value) {
            Optimum
        } else {
            Suboptimal
        }
    }
}

impl Document {
    pub fn progress(&self, node: NodeId) -> Option<Progress> {
        if !self.is_html_element(node, "progress") {
            return None;
        }
        let max = self
            .get_attribute(node, "max")
            .and_then(parse_float)
            .filter(|max| *max > 0.0)
            .unwrap_or(1.0);
        let value = self
            .get_attribute(node, "value")
            .map(|value| parse_float(value).unwrap_or(0.0).clamp(0.0, max));
        Some(Progress { max, value })
    }

    pub fn meter(&self, node: NodeId) -> Option<Meter> {
        if !self.is_html_element(node, "meter") {
            return None;
        }
        let attr = |name| self.get_attribute(node, name).and_then(parse_float);
        let min = attr("min").unwrap_or(0.0);
        let max = attr("max").unwrap_or(1.0).max(min);
        let value = attr("value").unwrap_or(0.0).clamp(min, max);
        let low = attr("low").unwrap_or(min).clamp(min, max);
        let high = attr("high").unwrap_or(max).clamp(low, max);
        let optimum = attr("optimum")
            .unwrap_or_else(|| min.midpoint(max))
            .clamp(min, max);
        Some(Meter {
            min,
            max,
            value,
            low,
            high,
            optimum,
        })
    }
}

impl Document {
    /// Snapshot of labels associated with an HTML progress or meter element.
    pub fn gauge_labels(&self, node: NodeId) -> Vec<NodeId> {
        let root = std::iter::successors(Some(node), |node| self.parent(*node))
            .last()
            .unwrap_or(node);
        let mut nodes = vec![root];
        let mut labels = Vec::new();
        let first_id_match = self
            .get_attribute(node, "id")
            .and_then(|id| (!id.is_empty()).then_some(id));
        let mut first_match = None;
        while let Some(current) = nodes.pop() {
            if first_match.is_none()
                && first_id_match.is_some_and(|id| self.get_attribute(current, "id") == Some(id))
            {
                first_match = Some(current);
            }
            if self.is_html_element(current, "label") {
                labels.push(current);
            }
            nodes.extend(self.children(current).iter().rev());
        }
        labels.retain(|&label| {
            if let Some(target) = self.get_attribute(label, "for") {
                return first_match == Some(node) && first_id_match == Some(target);
            }
            let mut descendants: Vec<_> = self.children(label).iter().rev().copied().collect();
            while let Some(child) = descendants.pop() {
                if [
                    "button", "meter", "output", "progress", "select", "textarea",
                ]
                .iter()
                .any(|name| self.is_html_element(child, name))
                    || (self.is_html_element(child, "input")
                        && !self
                            .get_attribute(child, "type")
                            .is_some_and(|value| value.eq_ignore_ascii_case("hidden")))
                {
                    return child == node;
                }
                descendants.extend(self.children(child).iter().rev());
            }
            false
        });
        labels
    }
}

/// Parse the numeric prefix used by HTML's floating-point microsyntax.
fn parse_float(input: &str) -> Option<f64> {
    let input = input.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let bytes = input.as_bytes();
    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let integer_start = end;
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    let has_integer = end != integer_start;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let fraction_start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if !has_integer && end == fraction_start {
            return None;
        }
    } else if !has_integer {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exponent = end + 1;
        exponent += usize::from(matches!(bytes.get(exponent), Some(b'+' | b'-')));
        let exponent_start = exponent;
        while bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
            exponent += 1;
        }
        if exponent != exponent_start {
            end = exponent;
        }
    }
    input[..end]
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}
