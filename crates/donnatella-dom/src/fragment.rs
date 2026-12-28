//! Identify the element named by a document's URL fragment.

use crate::{Document, NodeId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndicatedPart {
    Top,
    Element(NodeId),
}

impl Document {
    /// Set the current document address and the element matched by `:target`.
    pub fn set_url(&mut self, url: Option<String>) {
        self.url = url;
        self.refresh_fragment_target();
    }

    pub fn refresh_fragment_target(&mut self) {
        self.fragment_target = self
            .url
            .as_deref()
            .and_then(|url| url.split_once('#'))
            .and_then(|(_, fragment)| match self.indicated_part(fragment)? {
                IndicatedPart::Element(node) => Some(node),
                IndicatedPart::Top => None,
            });
    }

    pub fn fragment_target(&self) -> Option<NodeId> {
        self.fragment_target
    }

    /// Reveal the disclosure ancestors of the currently indicated fragment.
    pub fn reveal_fragment_details(&mut self) -> Option<NodeId> {
        let target = self.fragment_target?;
        self.reveal_details_ancestors(target).then_some(target)
    }

    /// Select an HTML fragment's indicated part, preferring exact IDs to names.
    pub fn indicated_part(&self, fragment: &str) -> Option<IndicatedPart> {
        if fragment.is_empty() {
            return Some(IndicatedPart::Top);
        }
        let find = |value: &str| {
            self.get_element_by_id(value).or_else(|| {
                self.get_elements_by_tag_name("a")
                    .into_iter()
                    .find(|&node| {
                        self.is_html_element(node, "a")
                            && self.get_attribute(node, "name") == Some(value)
                    })
            })
        };
        if let Some(node) = find(fragment) {
            return Some(IndicatedPart::Element(node));
        }
        let decoded = percent_decode(fragment);
        find(&decoded).map(IndicatedPart::Element).or_else(|| {
            decoded
                .eq_ignore_ascii_case("top")
                .then_some(IndicatedPart::Top)
        })
    }
}

fn percent_decode(fragment: &str) -> String {
    let mut decoded = Vec::with_capacity(fragment.len());
    let mut bytes = fragment.as_bytes();
    while let Some((&byte, rest)) = bytes.split_first() {
        if let (b'%', [high, low, tail @ ..]) = (byte, rest) {
            if let (Some(high), Some(low)) =
                ((*high as char).to_digit(16), (*low as char).to_digit(16))
            {
                decoded.push(((high << 4) | low) as u8);
                bytes = tail;
                continue;
            }
        }
        decoded.push(byte);
        bytes = rest;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}
