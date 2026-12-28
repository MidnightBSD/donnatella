//! Indicated HTML fragments and their positions in a rendered page.

use std::collections::HashMap;

use donnatella_dom::{DOCUMENT_NODE, Document, IndicatedPart, NodeId};
use donnatella_layout::{BoxKind, BoxNode};
use donnatella_net::Url;

pub(crate) fn same_document(current: &str, destination: &str) -> bool {
    let without_fragment = |input: &str| {
        let mut url = Url::parse(input).ok()?;
        url.fragment = None;
        Some(url)
    };
    without_fragment(current).is_some_and(|url| without_fragment(destination) == Some(url))
}

pub(crate) fn declared_object(doc: &Document, url: &str) -> Option<NodeId> {
    let (_, fragment) = url.split_once('#')?;
    let IndicatedPart::Element(node) = doc.indicated_part(fragment)? else { return None };
    (doc.is_legacy_object_declaration(node) && doc.is_connected(node)
        && doc.content_attribute(node, "id").is_some_and(|id| !id.is_empty())).then_some(node)
}

pub(crate) fn activate_declared_object(doc: &mut Document, url: &str) -> Option<NodeId> {
    let node = declared_object(doc, url)?;
    doc.activate_object_declaration(node).then_some(node)
}

pub(crate) fn scroll_y(doc: &Document, root: &BoxNode, fragment: &str) -> Option<f64> {
    let IndicatedPart::Element(id) = doc.indicated_part(fragment)? else {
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
        let id = |name| Some(IndicatedPart::Element(doc.get_element_by_id(name).unwrap()));
        assert_eq!(doc.indicated_part("example"), id("example"));
        assert_eq!(doc.indicated_part("legacy"), id("legacy"));
        assert_eq!(
            doc.indicated_part("r%C3%A9sum%C3%A9"),
            id("r%C3%A9sum%C3%A9")
        );
        assert_eq!(doc.indicated_part("r%c3%a9sum%c3%a9"), id("résumé"));
        assert_eq!(doc.indicated_part("bad%FF"), id("bad�"));
        assert_eq!(doc.indicated_part("LEGACY"), None);
        assert_eq!(doc.indicated_part("%54op"), Some(IndicatedPart::Top));
        assert_eq!(doc.indicated_part(""), Some(IndicatedPart::Top));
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
