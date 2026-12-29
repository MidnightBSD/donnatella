use donnatella_layout::{build_and_layout_vh, hit_test, MockMetrics};

/// The id of the element on top at a point.
fn on_top(html: &str, x: f64, y: f64) -> String {
    let doc = donnatella_html::parse(html);
    let css = "body { margin: 0 } div { position: fixed; width: 50px; height: 50px }";
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let node = hit_test(&tree.root, x, y).unwrap();
    doc.get_attribute(node, "id").unwrap_or("").to_string()
}

#[test]
fn a_stacked_descendant_does_not_raise_the_box_around_it() {
    let html = "<div id=outer style='position:static; width:200px; height:200px'>\
                  <div id=child style='z-index:3; left:0; top:0'></div></div>\
                <div id=later style='left:100px; top:100px'></div>";
    assert_eq!(on_top(html, 10.0, 10.0), "child");
    assert_eq!(on_top(html, 120.0, 120.0), "later");
}

#[test]
fn a_stacking_context_holds_its_descendants() {
    let html = "<div id=low style='z-index:1; left:0; top:0'>\
                  <div id=inner style='z-index:99; left:0; top:0'></div></div>\
                <div id=high style='z-index:2; left:0; top:0'></div>";
    assert_eq!(on_top(html, 10.0, 10.0), "high");
}
