//! Effective marquee attributes and the element's on/off state.

use crate::{Document, NodeId, parse_html_integer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarqueeBehavior {
    Scroll,
    Slide,
    Alternate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarqueeDirection {
    Left,
    Right,
    Up,
    Down,
}

impl MarqueeDirection {
    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Up | Self::Down)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarqueeSettings {
    pub behavior: MarqueeBehavior,
    pub direction: MarqueeDirection,
    pub delay_ms: u32,
    pub distance_px: u32,
    pub loop_count: i32,
}

impl Document {
    pub fn marquee_loop_count(&self, node: NodeId) -> i32 {
        self.content_attribute(node, "loop")
            .and_then(parse_html_integer)
            .filter(|&count| count >= 1)
            .unwrap_or(-1)
    }

    pub fn marquee(&self, node: NodeId) -> Option<MarqueeSettings> {
        if !self.is_html_element(node, "marquee") {
            return None;
        }
        let behavior = self.content_attribute(node, "behavior").unwrap_or_default();
        let direction = self.content_attribute(node, "direction").unwrap_or_default();
        let number = |name| self.content_attribute(node, name)
            .and_then(parse_html_integer)
            .and_then(|number| u32::try_from(number).ok());
        let mut delay_ms = number("scrolldelay").unwrap_or(85);
        if self.content_attribute(node, "truespeed").is_none() {
            delay_ms = delay_ms.max(60);
        }
        Some(MarqueeSettings {
            behavior: if behavior.eq_ignore_ascii_case("slide") {
                MarqueeBehavior::Slide
            } else if behavior.eq_ignore_ascii_case("alternate") {
                MarqueeBehavior::Alternate
            } else {
                MarqueeBehavior::Scroll
            },
            direction: if direction.eq_ignore_ascii_case("up") {
                MarqueeDirection::Up
            } else if direction.eq_ignore_ascii_case("down") {
                MarqueeDirection::Down
            } else if direction.eq_ignore_ascii_case("right") {
                MarqueeDirection::Right
            } else {
                MarqueeDirection::Left
            },
            delay_ms,
            distance_px: number("scrollamount").unwrap_or(6),
            loop_count: self.marquee_loop_count(node),
        })
    }

    pub fn marquee_is_running(&self, node: NodeId) -> bool {
        self.is_html_element(node, "marquee") && !self.stopped_marquees.contains(&node)
    }

    /// Return whether the running state changed.
    pub fn set_marquee_running(&mut self, node: NodeId, running: bool) -> bool {
        if !self.is_html_element(node, "marquee") {
            return false;
        }
        if running {
            self.stopped_marquees.remove(&node)
        } else {
            self.stopped_marquees.insert(node)
        }
    }
}
