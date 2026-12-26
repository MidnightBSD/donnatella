use donnatella_layout::{build_and_layout, BoxNode, MockMetrics};

fn geometry(html: &str, css: &str, node: &str) -> (f64, f64) {
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout(&doc, css, 640.0, &MockMetrics);
    let id = doc.get_element_by_id(node).unwrap();
    fn find(box_node: &BoxNode, id: donnatella_dom::NodeId) -> Option<&BoxNode> {
        if box_node.element == Some(id) {
            return Some(box_node);
        }
        box_node.children.iter().find_map(|child| find(child, id))
    }
    let box_node = find(&tree.root, id).unwrap();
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
