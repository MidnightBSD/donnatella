use donnatella_layout::{build_and_layout_vh, BoxKind, BoxNode, FontMetrics, MockMetrics};

fn element_box<'a>(
    root: &'a BoxNode,
    doc: &donnatella_dom::Document,
    node: &str,
) -> &'a BoxNode {
    fn find(box_node: &BoxNode, id: donnatella_dom::NodeId) -> Option<&BoxNode> {
        if box_node.element == Some(id) {
            return Some(box_node);
        }
        box_node.children.iter().find_map(|child| find(child, id))
    }

    find(root, doc.get_element_by_id(node).unwrap()).unwrap()
}

fn geometry(html: &str, css: &str, node: &str) -> (f64, f64) {
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let box_node = element_box(&tree.root, &doc, node);
    (box_node.width, box_node.height)
}

#[test]
fn empty_table_accounts_for_border_and_padding_in_both_axes() {
    let html = "<!doctype html><div id=table></div>";
    let css = "#table { display: table; border: 1px solid; padding: 155px }";
    assert_eq!(geometry(html, css, "table"), (312.0, 312.0));
}

#[test]
fn table_minimum_height_is_distributed_to_auto_rows() {
    let html = "<!doctype html><table id=table><tr id=fixed><td>A</td></tr><tr id=auto><td>B</td></tr></table>";
    let css = "table { min-height: 100px; border-spacing: 0; padding: 5px; border: 1px solid }
               #fixed { height: 30px }";
    assert_eq!(geometry(html, css, "table").1, 100.0);
    assert_eq!(geometry(html, css, "fixed").1, 30.0);
    assert_eq!(geometry(html, css, "auto").1, 58.0);
}

#[test]
fn row_and_cell_percentages_use_the_definite_table_height() {
    let html = "<table id=table><tr id=row-height><td></td></tr>
                <tr id=cell-height><td></td></tr><tr id=auto><td></td></tr></table>";
    let css = "table { height: 200px; border-spacing: 0 10px }
               td { padding: 0 } #row-height { height: 25% }
               #cell-height td { height: 50% }";
    assert_eq!(geometry(html, css, "table").1, 200.0);
    assert_eq!(geometry(html, css, "row-height").1, 40.0);
    assert_eq!(geometry(html, css, "cell-height").1, 80.0);
    assert_eq!(geometry(html, css, "auto").1, 40.0);
}

#[test]
fn percentages_in_auto_table_do_not_use_the_viewport() {
    let html = "<table id=table><tr id=fixed height=50><td></td></tr>
                <tr id=other><td></td></tr></table>";
    let css = "table { border-spacing: 0 } td { padding: 0; height: 100% }
               #other { height: 100% }";
    assert_eq!(geometry(html, css, "table").1, 50.0);
    assert_eq!(geometry(html, css, "fixed").1, 50.0);
    assert_eq!(geometry(html, css, "other").1, 0.0);
}

#[test]
fn competing_percentages_respect_fixed_row_minimums() {
    let html = "<table id=table><tr id=fixed><td></td></tr>
                <tr id=first><td></td></tr><tr id=second><td></td></tr></table>";
    let css = "table { height: 100px; border-spacing: 0 }
               td { padding: 0 } #fixed { height: 50px } #first, #second { height: 75% }";
    assert_eq!(geometry(html, css, "table").1, 100.0);
    assert_eq!(geometry(html, css, "fixed").1, 50.0);
    assert_eq!(geometry(html, css, "first").1, 25.0);
    assert_eq!(geometry(html, css, "second").1, 25.0);
}

#[test]
fn baseline_cells_align_their_first_in_flow_lines() {
    let html = "<table><tr id=row>
                  <td id=large><div>Large</div></td>
                  <td id=small><div></div><div>Small</div></td>
                  <td id=empty></td>
                </tr></table>";
    let css = "table { border-spacing: 0 }
               tr { vertical-align: baseline }
               td { padding: 0 }
               #large { font-size: 24px }
               #small { font-size: 12px }
               #small div:first-child { height: 30px }
               #empty { height: 100px }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    fn first_text(node: &BoxNode) -> Option<&BoxNode> {
        if node.kind == BoxKind::TextRun {
            Some(node)
        } else {
            node.children.iter().find_map(first_text)
        }
    }
    let row = element_box(&tree.root, &doc, "row");
    let baseline = |id| {
        let cell = element_box(&tree.root, &doc, id);
        let run = first_text(cell).unwrap();
        run.y + MockMetrics.text_baseline(&run.text, &run.props.font)
    };
    assert!((baseline("large") - baseline("small")).abs() < 0.001);
    assert!(baseline("large") < row.y + 50.0);
    assert_eq!(row.height, 100.0);
}

#[test]
fn explicit_cell_height_keeps_natural_content_for_middle_alignment() {
    let html = "<table><tr><td id=cell>Middle</td></tr></table>";
    let css = "table { border-spacing: 0 } td { height: 100px; padding: 0; vertical-align: middle }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let cell = element_box(&tree.root, &doc, "cell");
    let content = cell.children.first().unwrap();
    assert_eq!(cell.height, 100.0);
    assert!((content.y - cell.y - (100.0 - content.height) / 2.0).abs() < 0.001);
}
