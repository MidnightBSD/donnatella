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
    let hidden = hidden_parent || node.paint_origin().is_some_and(|id| blinking.contains(&id));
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
    fn generated_content_blinks_with_its_originating_element() {
        let doc = donnatella_html::parse(
            r#"<p><span id="neighbor"></span><blink id="blink"><span id="contents"></span></blink></p>"#,
        );
        let css = r#"
            #neighbor::before { content: "Neighbor"; }
            #blink { display: contents; }
            #blink::before { content: "Before"; }
            #contents { display: contents; }
            #contents::after { display: block; content: "After"; }
        "#;
        let visible = donnatella_layout::build_and_layout(
            &doc, css, 320.0, &donnatella_layout::MockMetrics,
        );
        let hidden = hidden_phase(&doc, &visible).unwrap();

        fn text_run<'a>(node: &'a BoxNode, text: &str) -> Option<&'a BoxNode> {
            if node.kind == BoxKind::TextRun && node.text == text {
                return Some(node);
            }
            node.children.iter().find_map(|child| text_run(child, text))
        }

        for (text, owner, state) in [
            ("Neighbor", "neighbor", Visibility::Visible),
            ("Before", "blink", Visibility::Hidden),
            ("After", "contents", Visibility::Hidden),
        ] {
            let visible = text_run(&visible.root, text).unwrap();
            let hidden = text_run(&hidden.root, text).unwrap();
            assert_eq!(visible.props.visibility, Visibility::Visible);
            assert_eq!(hidden.props.visibility, state);
            assert_eq!(hidden.paint_origin(), doc.get_element_by_id(owner));
            assert!(hidden.element.is_none());
            assert_eq!(
                (visible.x, visible.y, visible.width, visible.height),
                (hidden.x, hidden.y, hidden.width, hidden.height),
            );
        }
    }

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

        // Compare areas, not colors: subpixel antialiasing gives the edges of
        // green and blue glyphs reddish fringes on some systems.
        let first = text_run(&visible.root, "Hide").unwrap();
        let last = text_run(&visible.root, "this").unwrap();
        // glyph edges of the neighbors may reach a pixel or two inside
        let (left, right) = (first.x as usize + 2, (last.x + last.width) as usize - 2);
        fn pixels(tree: &BoxTree) -> Vec<[u8; 4]> {
            let mut surface = donnatella_render::render_to_surface(320, 120, tree).unwrap();
            let data = surface.data().unwrap();
            data.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).collect()
        }
        let (on, off) = (pixels(&visible), pixels(&hidden));
        let mut painted_when_on = false;
        for (i, (on, off)) in on.iter().zip(&off).enumerate() {
            let x = i % 320;
            if (left..right).contains(&x) {
                painted_when_on |= *on != [255; 4];
                assert_eq!(*off, [255; 4], "blink text still painted at {x},{}", i / 320);
            } else if x + 4 < left || x > right + 4 {
                assert_eq!(on, off, "adjacent text changed at {x},{}", i / 320);
            }
        }
        assert!(painted_when_on);
        assert!(on.iter().enumerate().any(|(i, p)| i % 320 < left - 4 && *p != [255; 4]));
        assert!(on.iter().enumerate().any(|(i, p)| i % 320 > right + 4 && *p != [255; 4]));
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
