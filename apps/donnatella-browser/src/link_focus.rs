//! Visible layout fragments belonging to keyboard-focusable hyperlinks.

use std::collections::HashMap;

use donnatella_dom::{Document, NodeId};
use donnatella_layout::{BoxKind, BoxNode, Visibility};

pub(crate) type Rect = (f64, f64, f64, f64);

pub(crate) fn is_link(doc: &Document, node: NodeId) -> bool {
    doc.is_html_element(node, "a") && doc.has_attribute(node, "href")
        || doc.is_html_element(node, "area")
            && doc.get_elements_by_tag_name("*").into_iter().any(|image| {
                crate::image_map::area_href(doc, image, node).is_some()
            })
}

pub(crate) fn fragments(doc: &Document, root: &BoxNode) -> HashMap<NodeId, Vec<Rect>> {
    let mut links = HashMap::new();
    collect(doc, root, &mut links);
    for rects in links.values_mut() {
        rects.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.total_cmp(&b.0)));
        let mut count: usize = 0;
        for index in 0..rects.len() {
            let (x, y, w, h) = rects[index];
            if let Some(last) = count.checked_sub(1).and_then(|last| rects.get_mut(last)) {
                let (left, top, width, height) = *last;
                // Join adjacent runs on each visual line, including runs
                // split by an inline style change.
                if (top - y).abs() < 0.01 && (height - h).abs() < 0.01 && x <= left + width + 0.5 {
                    last.2 = width.max(x + w - left);
                    continue;
                }
            }
            rects[count] = (x, y, w, h);
            count += 1;
        }
        rects.truncate(count);
    }
    links
}

fn collect(doc: &Document, node: &BoxNode, links: &mut HashMap<NodeId, Vec<Rect>>) {
    if node.table_cell_fully_collapsed {
        return;
    }
    if node.props.visibility == Visibility::Visible && node.width > 0.0 && node.height > 0.0 {
        if let Some(element) = node.element {
            let link = std::iter::successors(Some(element), |&node| doc.parent(node))
                .find(|&node| doc.is_html_element(node, "a") && is_link(doc, node));
            if let Some(link) = link {
                let own_box = element == link
                    && matches!(
                        node.kind,
                        BoxKind::Block | BoxKind::InlineBlock | BoxKind::Table
                    );
                if own_box || matches!(node.kind, BoxKind::TextRun | BoxKind::Replaced) {
                    links
                        .entry(link)
                        .or_default()
                        .push((node.x, node.y, node.width, node.height));
                }
                if own_box {
                    return;
                }
            }
        }
    }
    for child in &node.children {
        collect(doc, child, links);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn area_box_does_not_create_an_unassociated_link_fragment() {
        let doc = donnatella_html::parse("<map><area id=area href='/next'></map>");
        let tree = donnatella_layout::build_and_layout(
            &doc, "area { display: block; width: 30px; height: 30px }", 125.0,
            &donnatella_layout::MockMetrics,
        );
        let area = doc.get_element_by_id("area").unwrap();
        assert!(!fragments(&doc, &tree.root).contains_key(&area));
    }

    #[test]
    fn link_bounds_join_inline_fragments_and_skip_hidden_links() {
        let doc = donnatella_html::parse(
            "<a id='wrapped' href='#'><span>First</span> <strong>second</strong> third fourth</a>
             <a id='invisible' href='#'>hidden</a>
             <a id='placeholder'>placeholder</a>",
        );
        let tree = donnatella_layout::build_and_layout(
            &doc,
            "#invisible { visibility: hidden }",
            125.0,
            &donnatella_layout::MockMetrics,
        );
        let bounds = fragments(&doc, &tree.root);
        let link = doc.get_element_by_id("wrapped").unwrap();
        assert_eq!(bounds.len(), 1);
        let rects = &bounds[&link];
        assert_eq!(rects.len(), 2);
        assert!(rects[1].1 > rects[0].1);
        assert!(rects[0].2 > 80.0, "first line includes nested text runs");
    }
}
