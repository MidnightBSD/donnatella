use donnatella_layout::{build_and_layout, BoxNode, MockMetrics};

#[test]
fn percentage_and_em_line_heights_are_inherited_as_lengths() {
    let doc = donnatella_html::parse("<div id=w><p>one two</p></div>");
    for (value, expected) in [("150%", 30.0), ("1.5em", 30.0), ("1.5", 15.0)] {
        let css = format!("#w {{ font-size: 20px; line-height: {value} }} p {{ font-size: 10px }}");
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        assert_eq!(height_of(&doc, &tree.root, "p"), Some(expected), "{value}");
    }
}

#[test]
fn line_height_uses_each_declaring_elements_own_font_size() {
    let doc = donnatella_html::parse("<div id=w><p>one two</p></div>");
    for (parent, child, expected) in [
        ("2em", "150%", 15.0),
        ("150%", "2em", 20.0),
        ("150%", "150%", 15.0),
    ] {
        let css = format!(
            "#w {{ font-size: 20px; line-height: {parent} }} \
             p {{ font-size: 10px; line-height: {child} }}"
        );
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        assert_eq!(height_of(&doc, &tree.root, "p"), Some(expected), "parent {parent}, child {child}");
    }
}

fn height_of(doc: &donnatella_dom::Document, b: &BoxNode, tag: &str) -> Option<f64> {
    if b.element.and_then(|node| doc.element_name(node)) == Some(tag) {
        return Some(b.height);
    }
    b.children.iter().find_map(|child| height_of(doc, child, tag))
}
