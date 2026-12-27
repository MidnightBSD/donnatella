//! HTML progress and meter state shared by the DOM bindings and rendering.

use crate::{Document, NodeId, microsyntax::parse_float};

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
