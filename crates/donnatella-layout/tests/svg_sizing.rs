use donnatella_layout::{build_and_layout_vh, BoxKind, BoxNode, MockMetrics};

fn replaced(node: &BoxNode, out: &mut Vec<(f64, f64)>) {
    if node.kind == BoxKind::Replaced {
        out.push((node.width, node.height));
    }
    for child in &node.children {
        replaced(child, out);
    }
}

#[test]
fn an_svg_with_only_a_view_box_fills_its_containing_block() {
    let doc = donnatella_html::parse(
        "<div style='width:96px'><svg viewBox='0 0 98 49'></svg></div>
         <div style='width:400px'><svg viewBox='0 0 10 5'></svg></div>
         <div style='width:400px'><svg viewBox='0 0 10 5' width='20'></svg></div>",
    );
    let tree = build_and_layout_vh(&doc, "body { margin: 0 }", 800.0, Some(600.0), &MockMetrics);
    let mut sizes = Vec::new();
    replaced(&tree.root, &mut sizes);
    assert_eq!(sizes, [(96.0, 48.0), (400.0, 200.0), (20.0, 10.0)]);
}
