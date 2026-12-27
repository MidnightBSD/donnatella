use donnatella_layout::{build_and_layout, BoxNode, MockMetrics};

#[test]
fn border_box_min_and_max_height_include_padding() {
    let doc = donnatella_html::parse("<div id=q><div style='height:32px'></div></div>");
    for display in ["block", "flex", "grid"] {
        for (rule, expected) in [("min-height: 48px", 48.0), ("max-height: 40px", 40.0)] {
            let css = format!("#q {{ display: {display}; box-sizing: border-box; padding: 8px; {rule} }}");
            let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
            assert_eq!(height_of(&doc, &tree.root, "q"), Some(expected), "{display} {rule}");
        }
    }
}

fn height_of(doc: &donnatella_dom::Document, b: &BoxNode, id: &str) -> Option<f64> {
    if b.element.and_then(|node| doc.get_attribute(node, "id")) == Some(id) {
        return Some(b.height);
    }
    b.children.iter().find_map(|child| height_of(doc, child, id))
}
