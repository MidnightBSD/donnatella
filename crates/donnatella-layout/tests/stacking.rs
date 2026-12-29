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

#[test]
fn flex_and_grid_item_stack_levels_apply_without_positioning() {
    let doc = donnatella_html::parse("<!doctype html><div id=host>
        <div id=first><div id=child></div></div><div id=second></div></div>");
    for display in ["flex", "grid"] {
        for (first, second, want) in [
            ("", "", "second"),
            ("z-index:1", "", "first"),
            ("z-index:0", "", "first"),
            ("", "z-index:-1", "first"),
            ("z-index:0;order:1", "z-index:0;order:-1", "first"),
            ("position:relative", "", "first"),
            ("z-index:0", "z-index:1", "second"),
            ("position:absolute;inset:0;z-index:0;order:1", "position:relative;z-index:0", "second"),
            ("position:relative;z-index:0;order:1", "position:absolute;inset:0;z-index:0", "first"),
            ("position:absolute;inset:0;z-index:0", "position:relative;z-index:0;order:-1", "first"),
        ] {
            let css = format!(
                "body {{ margin:0 }} #host {{ display:{display}; position:relative; width:80px; height:40px }}
                 #first, #second {{ flex:none; grid-area:1/1; width:40px; height:40px; margin-right:-40px }}
                 #first {{ {first} }} #second {{ {second} }}"
            );
            let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
            assert_eq!(
                hit_test_visible_overflow(&tree.root, 1.0, 1.0),
                doc.get_element_by_id(want), "{display}, {first:?}, {second:?}",
            );
        }
        for (first, want) in [("z-index:0", "second"), ("", "child")] {
            let css = format!(
                "body {{ margin:0 }} #host {{ display:{display}; width:80px; height:40px }}
                 #first, #second {{ flex:none; grid-area:1/1; width:40px; height:40px; margin-right:-40px }}
                 #first {{ {first} }} #second {{ z-index:1 }}
                 #child {{ position:relative; z-index:99; width:40px; height:40px }}"
            );
            let tree = build_and_layout(&doc, &css, 400.0, &MockMetrics);
            assert_eq!(
                hit_test_visible_overflow(&tree.root, 1.0, 1.0),
                doc.get_element_by_id(want), "{display}, {first:?}",
            );
        }
    }
}
