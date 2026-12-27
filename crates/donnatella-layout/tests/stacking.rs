use donnatella_layout::{build_and_layout, hit_test_visible_overflow, MockMetrics};

#[test]
fn a_nested_z_index_wins_over_a_lower_sibling_of_its_parent() {
    let doc = donnatella_html::parse(
        "<div id=w><div id=form><input id=box></div><div id=drawer>notice</div></div>",
    );
    for z in ["100", "calc(2 * 50 + 1)"] {
        let css = format!(
            "#w {{ position: relative }} #form {{ position: relative }} \
             #box {{ position: relative; z-index: {z}; display: block; width: 100px; height: 40px }} \
             #drawer {{ position: absolute; z-index: 1; top: 0; left: 0; width: 200px; height: 80px }}"
        );
        let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
        let id = |x, y| doc.get_attribute(hit_test_visible_overflow(&tree.root, x, y).unwrap(), "id");
        assert_eq!(id(20.0, 20.0), Some("box"), "{z}");
        assert_eq!(id(150.0, 60.0), Some("drawer"), "{z}");
    }
}
