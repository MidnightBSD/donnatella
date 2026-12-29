use donnatella_css::Color;
use donnatella_layout::{BoxKind, BoxNode, BoxTree, MockMetrics, build_and_layout};

fn layout(html: &str, css: &str) -> BoxTree {
    build_and_layout(&donnatella_html::parse(html), css, 400.0, &MockMetrics)
}

fn table(node: &BoxNode) -> &BoxNode {
    fn find(node: &BoxNode) -> Option<&BoxNode> {
        if node.kind == BoxKind::Table {
            Some(node)
        } else {
            node.children.iter().find_map(find)
        }
    }
    find(node).expect("table")
}

#[test]
fn collapsed_winners_vary_along_a_grid_line_and_use_inline_start_ties() {
    let html = "<table><tr><td class=red></td><td class=orange></td></tr>
       
         <tr><td class=blue></td><td class=orange></td></tr></table>";
    for (direction, winning_side, losing_side) in
        [("ltr", "right", "left"), ("rtl", "left", "right")]
    {
        let css = format!(
            "table {{border-collapse:collapse; direction:{direction}}}
             td {{width:40px; height:25px}}
             .red, .blue {{border-{winning_side}-width:6px; border-{winning_side}-style:solid}}
             .red {{border-{winning_side}-color:red}}
             .blue {{border-{winning_side}-color:blue}}
             .orange {{border-{losing_side}-width:6px; border-{losing_side}-style:solid;
                       border-{losing_side}-color:orange}}"
        );
        let tree = layout(html, &css);
        let table = table(&tree.root);
        let edges: Vec<_> = table
            .collapsed_borders
            .iter()
            .filter(|s| !s.horizontal)
            .collect();
        assert_eq!(edges.len(), 2);
        assert_eq!(
            edges[0].color,
            Color {
                r: 255,
                g: 0,
                b: 0,
                a: 1.0
            }
        );
        assert_eq!(
            edges[1].color,
            Color {
                r: 0,
                g: 0,
                b: 255,
                a: 1.0
            }
        );
        assert_eq!(edges[0].center, edges[1].center);
        assert_eq!(edges[0].end, edges[1].start);
    }
}

#[test]
fn collapsed_span_interiors_suppress_row_and_column_borders() {
    let tree = layout(
        "<table><colgroup><col><col></colgroup>
         <tr><td rowspan=2></td><td></td></tr><tr><td></td></tr>
         <tr><td colspan=2></td></tr></table>",
        "table {border-collapse:collapse} td {width:50px;height:20px}
         tr:first-child {border-bottom-width:8px;border-bottom-style:solid;border-bottom-color:green}
         col:first-child {border-right-width:6px;border-right-style:solid;border-right-color:blue}",
    );
    let table = table(&tree.root);
    let first = &table.children[0];
    let second = &table.children[1];
    let green: Vec<_> = table
        .collapsed_borders
        .iter()
        .filter(|s| s.horizontal)
        .collect();
    assert_eq!(green.len(), 1);
    // The interior stays suppressed up to the far edge of the 6px
    // through border, underneath the wider 8px stem at the junction.
    assert_eq!(green[0].start, first.children[1].x - table.x - 3.0);
    assert_eq!(green[0].center, second.y - table.y);
    let blue: Vec<_> = table
        .collapsed_borders
        .iter()
        .filter(|s| !s.horizontal)
        .collect();
    assert_eq!(blue.len(), 1);
    assert_eq!(blue[0].end, table.children[2].y - table.y);
}

#[test]
fn collapsed_row_group_beats_column_group_and_hidden_suppresses_a_segment() {
    let tree = layout(
        "<table><colgroup><col span=2></colgroup><tbody><tr>
         <td class=hide></td><td></td></tr></tbody></table>",
        "table {border-collapse:collapse;border-top-width:4px;border-top-style:solid;border-top-color:orange}
         td {width:50px;height:20px}
         colgroup {border-top-width:4px;border-top-style:solid;border-top-color:blue}
         tbody {border-top-width:4px;border-top-style:solid;border-top-color:green}
         .hide {border-top-style:hidden}",
    );
    let table = table(&tree.root);
    assert_eq!(table.collapsed_borders.len(), 1);
    let segment = &table.collapsed_borders[0];
    assert!(segment.horizontal);
    assert_eq!(
        segment.color,
        Color {
            r: 0,
            g: 128,
            b: 0,
            a: 1.0
        }
    );
    assert_eq!(segment.start, table.children[0].children[1].x - table.x);
}

#[test]
fn legacy_group_rules_follow_row_and_column_groups_and_the_author_cascade() {
    let html = concat!(
        "<table rules='GrOuPs'><colgroup span='2'></colgroup><colgroup></colgroup>",
        "<tbody><tr><td></td><td></td><td></td></tr><tr><td></td><td colspan='2'></td></tr></tbody>",
        "<tbody><tr><td></td><td></td><td></td></tr></tbody></table>",
    );
    let css = concat!(
        "td { width: 40px; height: 20px; padding: 0 }",
        "tbody { border-block-start: none; border-block-end: 5px solid blue }",
    );
    let xhtml = format!("<html xmlns='http://www.w3.org/1999/xhtml'><body>{html}</body></html>");
    for doc in [
        donnatella_html::parse(html),
        donnatella_html::parse_with_mode(html, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&xhtml).unwrap(),
    ] {
        let tree = build_and_layout(&doc, css, 400.0, &MockMetrics);
        let table = table(&tree.root);
        let borders = &table.collapsed_borders;
        let horizontal: Vec<_> = borders.iter().filter(|border| border.horizontal).collect();
        assert_eq!(horizontal.len(), 1);
        assert_eq!(horizontal[0].color, Color { r: 0, g: 0, b: 255, a: 1.0 });
        assert_eq!(horizontal[0].width, 5.0);
        let vertical: Vec<_> = borders.iter().filter(|border| !border.horizontal).collect();
        assert_eq!(vertical.len(), 2);
        assert_eq!(vertical[0].center, vertical[1].center);
        assert!(vertical[0].end < vertical[1].start);
        assert!(vertical.iter().all(|border| border.width == 1.0));
    }
    let separate = layout(html, "table { border-collapse: separate }");
    let table = table(&separate.root);
    assert!(!table.props.border_collapse);
    assert!(table.collapsed_borders.is_empty());
}

#[test]
fn collapsed_table_side_shorthand_overrides_only_its_html_frame_edge() {
    let tree = layout(
        "<table border=6><tr><td></td></tr></table>",
        "table {border-collapse:collapse; color:navy; border-top:4px solid; border-right:none}
         td {width:40px; height:20px}",
    );
    let table = table(&tree.root);
    let [top, right, bottom, left] = table.props.border_width;
    use donnatella_css::Length::Px;
    assert_eq!(
        [top, right, bottom, left],
        // The table's right edge is none, so the cell's 1px inset hint wins.
        [Px(2.0), Px(0.5), Px(3.0), Px(3.0)]
    );
    assert_eq!(
        table.props.border_color[0],
        Color {
            r: 0,
            g: 0,
            b: 128,
            a: 1.0
        }
    );
}
