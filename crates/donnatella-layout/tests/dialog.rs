use donnatella_dom::NodeId;
use donnatella_layout::{BoxNode, MockMetrics, build_and_layout_vh, hit_test};

fn find(root: &BoxNode, node: NodeId) -> Option<&BoxNode> {
    if root.element == Some(node) {
        Some(root)
    } else {
        root.children.iter().find_map(|child| find(child, node))
    }
}

#[test]
fn closed_dialog_has_no_boxes_and_modal_is_detached_from_ancestor_clip() {
    let mut doc = donnatella_html::parse(
        "<div id=ancestor style='height:1px; overflow:hidden'>
           <dialog id=dialog><button>Accept</button></dialog>
         </div><div id=behind style='height:200px'></div>",
    );
    let dialog = doc.get_element_by_id("dialog").unwrap();
    let tree = build_and_layout_vh(&doc, "", 300.0, Some(200.0), &MockMetrics);
    assert!(find(&tree.root, dialog).is_none());
    doc.show_dialog(dialog, true).unwrap();
    let tree = build_and_layout_vh(
        &doc,
        "dialog {width:50px; height:20px; padding:0; border:none}",
        300.0,
        Some(200.0),
        &MockMetrics,
    );
    let shown = find(&tree.root, dialog).unwrap();
    assert_eq!(
        (shown.x, shown.y, shown.width, shown.height),
        (125.0, 90.0, 50.0, 20.0)
    );
    assert!(find(&tree.root.children[0], dialog).is_none());
    let hit = hit_test(&tree.root, 160.0, 95.0).unwrap();
    assert!(doc.is_in_subtree(hit, dialog));
}

#[test]
fn modeless_dialog_is_horizontally_centered_in_its_containing_block() {
    let doc = donnatella_html::parse(
        "<dialog id=dialog open style='width:60px; padding:0; border:none'>Text</dialog>",
    );
    let dialog = doc.get_element_by_id("dialog").unwrap();
    let tree = build_and_layout_vh(&doc, "", 300.0, Some(200.0), &MockMetrics);
    let shown = find(&tree.root, dialog).unwrap();
    assert_eq!((shown.x, shown.width), (120.0, 60.0));
}
