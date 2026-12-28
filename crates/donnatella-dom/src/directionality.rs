//! HTML directionality (HTML Standard, the `dir` attribute).

use crate::{Document, Namespace, NodeId, NodeKind};
use icu_properties::{CodePointMapData, props::BidiClass};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Directionality {
    Ltr,
    Rtl,
}

impl Directionality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }
}

/// The Unicode bidirectional class of a strong directional character.
pub fn strong_direction(ch: char) -> Option<Directionality> {
    match CodePointMapData::<BidiClass>::new().get(ch) {
        BidiClass::LeftToRight => Some(Directionality::Ltr),
        BidiClass::RightToLeft | BidiClass::ArabicLetter => Some(Directionality::Rtl),
        _ => None,
    }
}

fn first_strong(text: &str) -> Option<Directionality> {
    text.chars().find_map(strong_direction)
}

impl Document {
    fn valid_direction(&self, node: NodeId) -> Option<&str> {
        if self.element_namespace(node) != Some(&Namespace::Html) {
            return None;
        }
        self.attributes(node)?
            .iter()
            .find(|attribute| {
                attribute.namespace.is_none()
                    && attribute.name == "dir"
                    && ["ltr", "rtl", "auto"]
                        .iter()
                        .any(|kind| attribute.value.eq_ignore_ascii_case(kind))
            })
            .map(|attribute| attribute.value.as_str())
    }

    /// The text-derived direction, excluding nested directionality boundaries.
    pub fn auto_directionality(&self, node: NodeId) -> Option<Directionality> {
        let name = self.element_name(node).unwrap_or("");
        if self.element_namespace(node) == Some(&Namespace::Html) {
            let input_type = self
                .get_attribute(node, "type")
                .unwrap_or("text")
                .to_ascii_lowercase();
            // Unknown input types are in the Text state.
            let non_text = matches!(
                input_type.as_str(),
                "checkbox"
                    | "radio"
                    | "file"
                    | "image"
                    | "date"
                    | "month"
                    | "week"
                    | "time"
                    | "datetime-local"
                    | "number"
                    | "range"
                    | "color"
            );
            if name.eq_ignore_ascii_case("textarea")
                || (name.eq_ignore_ascii_case("input") && !non_text)
            {
                let value = self.text_control_value(node)
                    .unwrap_or_else(|| self.get_attribute(node, "value").unwrap_or("").to_owned());
                return if value.is_empty() {
                    None
                } else {
                    Some(first_strong(&value).unwrap_or(Directionality::Ltr))
                };
            }
        }
        let mut pending: Vec<_> = self.children(node).iter().rev().copied().collect();
        while let Some(child) = pending.pop() {
            match self.kind(child) {
                NodeKind::Text { data } | NodeKind::Cdata { data } => {
                    if let Some(direction) = first_strong(data) {
                        return Some(direction);
                    }
                }
                NodeKind::Element {
                    name, namespace, ..
                } => {
                    if *namespace == Namespace::Html
                        && (matches!(name.as_str(), "bdi" | "script" | "style" | "textarea")
                            || self.valid_direction(child).is_some())
                    {
                        continue;
                    }
                    pending.extend(self.children(child).iter().rev().copied());
                }
                _ => {}
            }
        }
        None
    }

    /// A presentational direction hint on this element, before CSS inheritance.
    pub fn directionality_hint(&self, node: NodeId) -> Option<Directionality> {
        if self.valid_direction(node).is_some()
            || self.is_html_element(node, "bdi")
            || (self.is_html_element(node, "input")
                && self
                    .get_attribute(node, "type")
                    .is_some_and(|value| value.eq_ignore_ascii_case("tel")))
        {
            Some(self.directionality(node))
        } else {
            None
        }
    }

    /// HTML's element directionality, independent of the CSS `direction` property.
    pub fn directionality(&self, node: NodeId) -> Directionality {
        if let Some(value) = self.valid_direction(node) {
            if value.eq_ignore_ascii_case("ltr") {
                return Directionality::Ltr;
            }
            if value.eq_ignore_ascii_case("rtl") {
                return Directionality::Rtl;
            }
            return self
                .auto_directionality(node)
                .unwrap_or(Directionality::Ltr);
        }
        if self.is_html_element(node, "bdi") {
            return self
                .auto_directionality(node)
                .unwrap_or(Directionality::Ltr);
        }
        if self.is_html_element(node, "input")
            && self
                .get_attribute(node, "type")
                .is_some_and(|value| value.eq_ignore_ascii_case("tel"))
        {
            return Directionality::Ltr;
        }
        self.parent(node)
            .filter(|&parent| self.is_element(parent))
            .map_or(Directionality::Ltr, |parent| self.directionality(parent))
    }
}
