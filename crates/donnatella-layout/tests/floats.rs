use donnatella_layout::{build_and_layout, BoxKind, BoxNode, BoxTree, MockMetrics};

/// Lay out `body` with no built-in body margin in a viewport 600px wide.
fn layout(css: &str, body: &str) -> (donnatella_dom::Document, BoxTree) {
    let doc = donnatella_html::parse(body);
    let css = format!("body {{ margin: 0 }} {css}");
    let tree = build_and_layout(&doc, &css, 600.0, &MockMetrics);
    (doc, tree)
}

/// (x, y, width, height) of every element box with the given class.
fn boxes(css: &str, body: &str) -> Vec<(f64, f64, f64, f64)> {
    fn walk(b: &BoxNode, doc: &donnatella_dom::Document, out: &mut Vec<(f64, f64, f64, f64)>) {
        let marked = b.element.is_some_and(|e| doc.get_attribute(e, "class") == Some("m"));
        if marked && !matches!(b.kind, BoxKind::TextRun | BoxKind::Line | BoxKind::AnonymousBlock) {
            out.push((b.x, b.y, b.width, b.height));
        }
        for child in &b.children {
            walk(child, doc, out);
        }
    }
    let (doc, tree) = layout(css, body);
    let mut out = Vec::new();
    walk(&tree.root, &doc, &mut out);
    out
}

fn xs(boxes: &[(f64, f64, f64, f64)]) -> Vec<f64> {
    boxes.iter().map(|b| b.0).collect()
}

#[test]
fn line_break_clearance_respects_float_side_and_author_css() {
    let css = "body { line-height: 0 } .left { float: left; width: 30px; height: 25px }
        .right { float: right; width: 30px; height: 45px }
        .m { height: 10px } :where(br.override) { clear: none }";
    for (attributes, expected_y) in [
        ("clear=LEFT", 25.0),
        ("clear=right", 45.0),
        ("clear=all", 45.0),
        ("clear=both", 45.0),
        ("clear=invalid", 0.0),
        ("clear=all class=override", 0.0),
        ("style='clear:RIGHT'", 45.0),
    ] {
        let html = format!(
            "<div class=left></div><div class=right></div><br {attributes}><div class=m></div>"
        );
        assert_eq!(boxes(css, &html)[0].1, expected_y, "{attributes}");
    }
}

#[test]
fn auto_width_floats_shrink_to_fit_across_sibling_lists() {
    let found = boxes(
        "ul { margin: 0; padding: 0 } li { float: left; margin-left: 43px } a { float: left }",
        "<ul><li class=m><a>Home</a></li></ul><ul><li class=m><a>About</a></li></ul>",
    );
    assert_eq!(found.iter().map(|b| b.2).collect::<Vec<_>>(), [32.0, 40.0]);
    assert_eq!(xs(&found), [43.0, 43.0 + 32.0 + 43.0]);
    assert!(found[0].3 > 0.0, "a float contains its floated children");
}

#[test]
fn nested_floats_are_counted_once_and_margins_separate_floats() {
    let found = boxes(
        "div { float: left; width: 100px; height: 20px; margin: 0 10px } p { float: left; width: 100px; height: 20px; margin: 0 }",
        "<div class=m><p></p></div><div class=m><p></p></div><div class=m><p></p></div>",
    );
    assert_eq!(xs(&found), [10.0, 130.0, 250.0]);
}

#[test]
fn floats_wrap_when_the_row_is_full() {
    let found = boxes(
        "div { float: left; width: 250px; height: 20px }",
        "<div class=m></div><div class=m></div><div class=m></div>",
    );
    assert_eq!(
        found.iter().map(|b| (b.0, b.1)).collect::<Vec<_>>(),
        [(0.0, 0.0), (250.0, 0.0), (0.0, 20.0)]
    );
}

#[test]
fn right_floats_and_long_text_stay_inside_the_container() {
    let found = boxes(
        "div { float: right }",
        &format!("<div class=m>Right</div><div class=m>{}</div>", "word ".repeat(200)),
    );
    assert_eq!((found[0].0, found[0].2), (560.0, 40.0));
    assert_eq!((found[1].0, found[1].2), (0.0, 600.0));
    assert!(found[1].1 >= found[0].1 + found[0].3);
}

#[test]
fn floats_fit_tables_and_flex_rows() {
    let found = boxes(
        ".m { float: left } .row { display: flex }",
        "<div class=m><table cellspacing=0 cellpadding=0><tr><td>aaaa</td><td>bbbb</td></tr></table></div>\
         <div class=m><div class=row><span>cc</span><span>dd</span></div></div>",
    );
    assert!(found[0].2 >= 64.0 && found[0].2 < 100.0, "{found:?}");
    assert_eq!(found[1].2, 32.0);
}

#[test]
fn author_box_shorthands_override_built_in_longhands() {
    for css in ["ul { padding: 0; margin: 0 }", "* { padding: 0; margin: 0 }"] {
        let found = boxes(css, "<ul><li class=m>x</li></ul>");
        assert_eq!((found[0].0, found[0].1), (0.0, 0.0), "{css}");
    }
}

#[test]
fn deeply_nested_floated_tables_lay_out_in_linear_time() {
    fn run() {
        // Doubling the work per level would take minutes at this depth.
        for (open, close) in [
            ("<table style='float:left'><tr><td>", "</td></tr></table>"),
            ("<div style='float:left'><table><tr><td>", "</td></tr></table></div>"),
        ] {
            let body = format!("{}x{}", open.repeat(20), close.repeat(20));
            layout("", &body);
        }
    }
    // table recursion needs more than a test thread's stack in debug builds
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn explicit_auto_sizes_like_an_unset_size() {
    let found = boxes(
        "div { width: auto; height: auto } .f { float: left }",
        "<div class=m>abcd</div><div class=f><div class=m>abcd</div></div>",
    );
    assert_eq!((found[0].2, found[0].3 > 0.0), (600.0, true));
    assert_eq!(found[1].2, 32.0);
}

#[test]
fn percentage_width_children_do_not_collapse_a_float() {
    let found = boxes(
        ".f { float: left } .p { width: 100% }",
        "<div class=f><div class=m><div class=p>abcd</div></div></div>",
    );
    assert_eq!(found[0].2, 32.0);
}

#[test]
fn a_table_flex_item_is_as_wide_as_its_columns() {
    let found = boxes(
        ".row { display: flex } td { width: 100% }",
        "<div class=row><table class=m cellspacing=0 cellpadding=0><tr><td>aaaa</td><td>bbbb</td></tr></table></div>",
    );
    assert!(found[0].2 >= 64.0, "{found:?}");
}

#[test]
fn an_absolute_box_stretches_between_left_and_right() {
    let found = boxes(
        "div { position: absolute; left: 10px; right: 30px; margin: 0 5px }",
        "<div class=m>ab</div>",
    );
    assert_eq!((found[0].0, found[0].2), (15.0, 550.0));
}

#[test]
fn inline_buttons_fit_their_label_and_keep_their_style() {
    let (_, tree) = layout(
        "button { padding: 6px 12px; border: 1px solid red; background: blue }",
        "<div><button>Go</button></div>",
    );
    fn find(node: &BoxNode) -> Option<&BoxNode> {
        if node.control_label.is_some() {
            return Some(node);
        }
        node.children.iter().find_map(find)
    }
    let button = find(&tree.root).expect("button box");
    assert_eq!(button.width, 2.0 * 8.0 + 26.0);
    assert!(button.props.background.is_some(), "style lost on the line");
}

#[test]
fn a_linked_block_image_is_centred_by_auto_margins() {
    let found = boxes(
        "img { display: block; margin-left: auto; margin-right: auto }",
        "<div><a href=/><img class=m width=100 height=20></a></div>",
    );
    assert_eq!((found[0].0, found[0].2), (250.0, 100.0));
}
