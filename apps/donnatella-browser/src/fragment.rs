//! Indicated HTML fragments and their positions in a rendered page.

use std::collections::HashMap;

use donnatella_dom::{DOCUMENT_NODE, Document, NodeId};
use donnatella_layout::{BoxKind, BoxNode};
use donnatella_net::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Top,
    Element(NodeId),
}

pub(crate) fn same_document(current: &str, destination: &str) -> bool {
    let without_fragment = |input: &str| {
        let mut url = Url::parse(input).ok()?;
        url.fragment = None;
        Some(url)
    };
    without_fragment(current).is_some_and(|url| without_fragment(destination) == Some(url))
}

fn target(doc: &Document, fragment: &str) -> Option<Target> {
    if fragment.is_empty() {
        return Some(Target::Top);
    }
    let find = |value: &str| {
        doc.get_element_by_id(value).or_else(|| {
            doc.get_elements_by_tag_name("a").into_iter().find(|&node| {
                doc.is_html_element(node, "a") && doc.get_attribute(node, "name") == Some(value)
            })
        })
    };
    if let Some(node) = find(fragment) {
        return Some(Target::Element(node));
    }
    let decoded = percent_decode(fragment);
    find(&decoded)
        .map(Target::Element)
        .or_else(|| decoded.eq_ignore_ascii_case("top").then_some(Target::Top))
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

pub(crate) fn scroll_y(doc: &Document, root: &BoxNode, fragment: &str) -> Option<f64> {
    let Target::Element(id) = target(doc, fragment)? else {
        return Some(0.0);
    };
    fn collect(node: &BoxNode, positions: &mut HashMap<NodeId, f64>) {
        if node.table_cell_fully_collapsed {
            return;
        }
        if !matches!(
            node.kind,
            BoxKind::Inline | BoxKind::Line | BoxKind::AnonymousBlock
        ) {
            if let Some(element) = node.element {
                positions.entry(element).or_insert(node.y);
            }
        }
        for child in &node.children {
            collect(child, positions);
        }
    }
    let mut positions = HashMap::new();
    collect(root, &mut positions);
    if let Some(&y) = positions.get(&id) {
        return Some(y);
    }
    // An empty inline landmark can disappear when the box tree flattens
    // inline elements. Use the next rendered node in document order.
    if doc.has_attribute(id, "hidden") {
        return None;
    }
    let mut pending = vec![DOCUMENT_NODE];
    let mut reached = false;
    while let Some(node) = pending.pop() {
        if reached {
            if let Some(&y) = positions.get(&node) {
                return Some(y);
            }
        }
        reached |= node == id;
        pending.extend(doc.children(node).iter().rev().copied());
    }
    std::iter::successors(doc.parent(id), |&node| doc.parent(node))
        .find_map(|node| positions.get(&node).copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicated_fragment_prioritizes_exact_ids_and_supports_legacy_names() {
        let doc = donnatella_html::parse(
            "<a name=example></a><p id=example>chosen</p><a id=legacy name=legacy></a>
             <p id='résumé'>accented</p><p id='r%C3%A9sum%C3%A9'>literal</p><p id='bad�'>bytes</p>",
        );
        let id = |name| Some(Target::Element(doc.get_element_by_id(name).unwrap()));
        assert_eq!(target(&doc, "example"), id("example"));
        assert_eq!(target(&doc, "legacy"), id("legacy"));
        assert_eq!(target(&doc, "r%C3%A9sum%C3%A9"), id("r%C3%A9sum%C3%A9"));
        assert_eq!(target(&doc, "r%c3%a9sum%c3%a9"), id("résumé"));
        assert_eq!(target(&doc, "bad%FF"), id("bad�"));
        assert_eq!(target(&doc, "LEGACY"), None);
        assert_eq!(target(&doc, "%54op"), Some(Target::Top));
        assert_eq!(target(&doc, ""), Some(Target::Top));
    }

    #[test]
    fn empty_named_inline_anchor_scrolls_to_its_layout_position() {
        let doc = donnatella_html::parse(
            "<div style='height:600px'>Before</div><a name='legacy'></a><p>After</p>",
        );
        let tree =
            donnatella_layout::build_and_layout(&doc, "", 600.0, &donnatella_layout::MockMetrics);
        assert!(scroll_y(&doc, &tree.root, "legacy").unwrap() >= 600.0);
        assert_eq!(scroll_y(&doc, &tree.root, "missing"), None);
    }
}
