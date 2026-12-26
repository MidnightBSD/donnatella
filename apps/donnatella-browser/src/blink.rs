//! Paint-only off phase for legacy HTML blink elements.

use donnatella_dom::{Document, Namespace, NodeId};
use donnatella_layout::{BoxNode, BoxTree, Visibility};
use std::collections::HashSet;

/// Build an independent paint tree for the off phase. The live DOM, layout,
/// and hit-test tree retain the same nodes and geometry in both phases.
pub(crate) fn hidden_phase(doc: &Document, tree: &BoxTree) -> Option<BoxTree> {
    let mut pending = doc.get_elements_by_tag_name("blink");
    pending.retain(|&node| {
        doc.element_name(node) == Some("blink")
            && doc.element_namespace(node) == Some(&Namespace::Html)
    });
    if pending.is_empty() {
        return None;
    }

    let mut blinking = HashSet::new();
    while let Some(node) = pending.pop() {
        if blinking.insert(node) {
            pending.extend_from_slice(doc.children(node));
        }
    }

    let mut root = tree.root.clone();
    hide_subtrees(&mut root, &blinking, false).then_some(BoxTree { root })
}

fn hide_subtrees(node: &mut BoxNode, blinking: &HashSet<NodeId>, hidden_parent: bool) -> bool {
    let hidden = hidden_parent || node.element.is_some_and(|id| blinking.contains(&id));
    let mut changed = hidden && node.props.visibility != Visibility::Hidden;
    if hidden {
        node.props.visibility = Visibility::Hidden;
    }
    for child in &mut node.children {
        changed |= hide_subtrees(child, blinking, hidden);
    }
    if let Some(marker) = &mut node.outside_marker {
        changed |= hide_subtrees(marker, blinking, hidden);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use donnatella_layout::BoxKind;

    #[test]
    fn hiding_a_blink_subtree_preserves_adjacent_text_and_geometry() {
        let doc = donnatella_html::parse(
            r#"<p><span style="color:green">Before</span><blink style="color:red">Hide <em style="visibility:visible">this</em></blink><span style="color:blue">After</span></p>"#,
        );
        let metrics = donnatella_render::PangoMetrics::new();
        let visible = donnatella_render::layout_with_pango(&doc, "", 320.0, &metrics);
        let hidden = hidden_phase(&doc, &visible).unwrap();

        fn check_boxes(before: &BoxNode, after: &BoxNode) {
            assert_eq!(before.kind, after.kind);
            assert_eq!(before.element, after.element);
            assert_eq!(before.text, after.text);
            assert_eq!(
                (before.x, before.y, before.width, before.height),
                (after.x, after.y, after.width, after.height),
            );
            assert_eq!(before.children.len(), after.children.len());
            for (before, after) in before.children.iter().zip(&after.children) {
                check_boxes(before, after);
            }
        }
        check_boxes(&visible.root, &hidden.root);

        fn text_run<'a>(node: &'a BoxNode, text: &str) -> Option<&'a BoxNode> {
            if node.kind == BoxKind::TextRun && node.text == text {
                Some(node)
            } else {
                node.children.iter().find_map(|child| text_run(child, text))
            }
        }
        for (text, state) in [
            ("Before", Visibility::Visible),
            ("Hide", Visibility::Hidden),
            ("this", Visibility::Hidden),
            ("After", Visibility::Visible),
        ] {
            assert_eq!(
                text_run(&visible.root, text).unwrap().props.visibility,
                Visibility::Visible
            );
            assert_eq!(
                text_run(&hidden.root, text).unwrap().props.visibility,
                state
            );
        }

        fn color_counts(tree: &BoxTree) -> [usize; 3] {
            let mut surface = donnatella_render::render_to_surface(320, 120, tree).unwrap();
            let data = surface.data().unwrap();
            let mut counts = [0, 0, 0];
            for pixel in data.chunks_exact(4) {
                let (b, g, r) = (pixel[0], pixel[1], pixel[2]);
                counts[0] += usize::from(r > g.saturating_add(30) && r > b.saturating_add(30));
                counts[1] += usize::from(g > r.saturating_add(30) && g > b.saturating_add(30));
                counts[2] += usize::from(b > r.saturating_add(30) && b > g.saturating_add(30));
            }
            counts
        }
        let [red, green, blue] = color_counts(&visible);
        assert!(red > 0 && green > 0 && blue > 0);
        assert_eq!(color_counts(&hidden), [0, green, blue]);
    }

    #[test]
    fn only_the_html_blink_tag_creates_an_off_phase() {
        let doc = donnatella_xml::parse(
            r#"<html xmlns="http://www.w3.org/1999/xhtml"><body><span class="blink">Plain</span><BLINK>Case-sensitive</BLINK><blink xmlns="urn:foreign">Foreign</blink></body></html>"#,
        ).unwrap();
        let tree =
            donnatella_layout::build_and_layout(&doc, "", 320.0, &donnatella_layout::MockMetrics);
        assert!(hidden_phase(&doc, &tree).is_none());
    }
}
