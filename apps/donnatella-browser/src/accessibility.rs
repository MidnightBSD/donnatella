//! Shared geometry and naming for document accessibility proxies.

use donnatella_dom::{Document, Namespace, NodeId, NodeKind};
use donnatella_layout::BoxNode;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bounds {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) width: f64,
    pub(crate) height: f64,
}

impl From<&BoxNode> for Bounds {
    fn from(node: &BoxNode) -> Self {
        Self {
            x: node.x,
            y: node.y,
            width: node.width,
            height: node.height,
        }
    }
}

pub(crate) fn html_name(doc: &Document, node: NodeId) -> Option<&str> {
    if doc.element_namespace(node) == Some(&Namespace::Html) {
        doc.element_name(node)
    } else {
        None
    }
}

pub(crate) fn aria_hidden(doc: &Document, mut node: NodeId) -> bool {
    loop {
        if is_aria_hidden(doc, node) {
            return true;
        }
        let Some(parent) = doc.flat_parent(node).or_else(|| doc.parent(node)) else {
            return false;
        };
        node = parent;
    }
}

pub(crate) fn clean_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('\0', "\u{fffd}")
}

pub(crate) fn label_text(doc: &Document, node: NodeId) -> String {
    text_equivalent(doc, node, None, false)
}

fn text_equivalent(
    doc: &Document,
    node: NodeId,
    skip: Option<NodeId>,
    include_hidden: bool,
) -> String {
    fn collect(
        doc: &Document,
        node: NodeId,
        skip: Option<NodeId>,
        include_hidden: bool,
        output: &mut String,
    ) {
        if Some(node) == skip
            || matches!(
                html_name(doc, node),
                Some("table" | "script" | "style" | "template")
            )
        {
            return;
        }
        if !include_hidden && (doc.has_attribute(node, "hidden") || is_aria_hidden(doc, node)) {
            return;
        }
        if let NodeKind::Text { data } | NodeKind::Cdata { data } = doc.kind(node) {
            output.push_str(data);
        } else {
            for &child in doc.children(node) {
                collect(doc, child, skip, include_hidden, output);
            }
        }
    }
    let mut text = String::new();
    collect(doc, node, skip, include_hidden, &mut text);
    clean_text(&text)
}

fn is_aria_hidden(doc: &Document, node: NodeId) -> bool {
    doc.get_attribute(node, "aria-hidden")
        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

pub(crate) fn referenced_text(doc: &Document, reference: NodeId, control: NodeId) -> String {
    text_equivalent(
        doc,
        reference,
        Some(control),
        doc.has_attribute(reference, "hidden") || aria_hidden(doc, reference),
    )
}

pub(crate) fn aria_reference_text(doc: &Document, node: NodeId, attribute: &str) -> Option<String> {
    let root = doc.tree_root(node);
    let text = doc
        .get_attribute(node, attribute)?
        .split_ascii_whitespace()
        .filter_map(|id| doc.get_element_by_id_in_tree(root, id))
        .map(|id| referenced_text(doc, id, node))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

pub(crate) fn aria_name(doc: &Document, node: NodeId) -> Option<String> {
    aria_reference_text(doc, node, "aria-labelledby").or_else(|| {
        doc.get_attribute(node, "aria-label")
            .map(clean_text)
            .filter(|text| !text.is_empty())
    })
}
