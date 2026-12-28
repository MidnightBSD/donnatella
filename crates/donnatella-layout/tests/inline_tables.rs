use donnatella_dom::{Document, NodeId};
use donnatella_layout::{build_and_layout, BoxKind, BoxNode, Display, FontMetrics, MockMetrics};

fn find<'a>(node: &'a BoxNode, predicate: &impl Fn(&BoxNode) -> bool) -> Option<&'a BoxNode> {
    if predicate(node) {
        Some(node)
    } else {
        node.children
            .iter()
            .find_map(|child| find(child, predicate))
    }
}

fn element(root: &BoxNode, id: NodeId) -> &BoxNode {
    find(root, &|node| node.element == Some(id)).unwrap()
}

fn first_tag(doc: &Document, tag: &str) -> NodeId {
    doc.get_elements_by_tag_name(tag)[0]
}

#[test]
fn inline_table_uses_its_cell_widths_beside_text() {
    let doc = donnatella_html::parse(
        "<div>Before<table><tr><td>left</td><td>right</td></tr></table>After</div>",
    );
    let tree = build_and_layout(
        &doc,
        "table { display: inline-table; border-spacing: 0; margin: 0 4px } td { padding: 0 }",
        400.0,
        &MockMetrics,
    );
    let table = element(&tree.root, first_tag(&doc, "table"));
    let cells = doc.get_elements_by_tag_name("td");
    let left_cell = element(&tree.root, cells[0]);
    let right_cell = element(&tree.root, cells[1]);
    let before = find(&tree.root, &|box_node| box_node.text == "Before").unwrap();
    let after = find(&tree.root, &|box_node| box_node.text == "After").unwrap();

    assert_eq!(table.props.display, Display::InlineTable);
    assert_eq!(table.kind, BoxKind::InlineBlock);
    assert_eq!(table.width, 72.0);
    assert_eq!((left_cell.width, right_cell.width), (32.0, 40.0));
    assert_eq!(right_cell.x, left_cell.x + left_cell.width);
    assert_eq!(before.x + before.width + 4.0, table.x);
    assert_eq!(after.x, table.x + table.width + 4.0);
    assert_eq!(before.y, after.y);
    // With no baseline-aligned cells, the row baseline is the bottom
    // content edge of its lowest cell.
    let baseline = before.y + MockMetrics.text_baseline(&before.text, &before.props.font);
    assert!((baseline - left_cell.y - left_cell.height).abs() < 0.01);
}

#[test]
fn inline_table_with_auto_width_keeps_its_minimum_content_width() {
    let doc =
        donnatella_html::parse("<div>Before<table><tr><td>longword</td></tr></table>After</div>");
    let css = "div { width: 52px }
        table { display: inline table; table-layout: fixed; width: auto; border-spacing: 0 }
        td { padding: 0 }";
    let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
    let table = element(&tree.root, first_tag(&doc, "table"));
    let cell = element(&tree.root, first_tag(&doc, "td"));
    let before = find(&tree.root, &|box_node| box_node.text == "Before").unwrap();
    let after = find(&tree.root, &|box_node| box_node.text == "After").unwrap();
    assert_eq!(table.props.display, Display::InlineTable);
    assert_eq!(table.width, 64.0);
    assert_eq!(cell.width, table.width);
    assert!(table.y > before.y);
    assert!(after.y >= table.y + table.height);
}

#[test]
fn legacy_caption_bottom_yields_to_css_caption_side() {
    let doc = donnatella_html::parse(
        "<table><caption align=BoTtOm>Caption</caption><tr><td>Content</td></tr></table>",
    );
    let caption = first_tag(&doc, "caption");
    let row = first_tag(&doc, "tr");
    for (css, bottom) in [("", true), ("caption { caption-side: top }", false)] {
        let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
        let caption = element(&tree.root, caption);
        let row = element(&tree.root, row);
        if bottom {
            assert!(caption.y >= row.y + row.height);
        } else {
            assert!(row.y >= caption.y + caption.height);
        }
    }
}
