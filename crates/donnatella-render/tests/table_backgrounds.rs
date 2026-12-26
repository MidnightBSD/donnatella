use cairo::ImageSurface;
use donnatella_dom::{Document, NodeId};
use donnatella_layout::{BoxNode, BoxTree, Layout, MockMetrics};

fn element(node: &BoxNode, id: NodeId) -> Option<&BoxNode> {
    if node.element == Some(id) {
        Some(node)
    } else {
        node.children.iter().find_map(|child| element(child, id))
    }
}

fn cell<'a>(doc: &Document, tree: &'a BoxTree, id: &str) -> &'a BoxNode {
    element(&tree.root, doc.get_element_by_id(id).unwrap()).unwrap()
}

fn image(tree: &BoxTree) -> ImageSurface {
    donnatella_render::render_to_surface(280, 240, tree).unwrap()
}

fn pixel(surface: &mut ImageSurface, x: f64, y: f64) -> [u8; 3] {
    let stride = surface.stride() as usize;
    let data = surface.data().unwrap();
    let index = y as usize * stride + x as usize * 4;
    [data[index + 2], data[index + 1], data[index]]
}

fn center(surface: &mut ImageSurface, node: &BoxNode) -> [u8; 3] {
    pixel(
        surface,
        node.x + node.width / 2.0,
        node.y + node.height / 2.0,
    )
}

#[test]
fn table_color_layers_stack_through_transparent_cells_and_leave_gaps() {
    let doc = donnatella_html::parse(
        "<table><colgroup class=group><col class=column><col></colgroup><colgroup><col></colgroup>
         <tbody><tr><td id=column></td><td id=group></td><td id=table></td></tr></tbody>
         <tbody class=rowgroup><tr><td id=rowgroup></td><td></td><td></td></tr>
         <tr class=row><td id=row></td><td class=cell id=cell></td><td></td></tr></tbody></table>",
    );
    let css = "
        table { table-layout: fixed; width: 136px; background: yellow; border-spacing: 4px }
        td { height: 18px; padding: 0 }
        .group { background: red }
        .column { background: blue }
        .rowgroup { background: lime }
        .row { background: orange }
        .cell { background: purple }
    ";
    let tree = donnatella_layout::build_and_layout(&doc, css, 280.0, &MockMetrics);
    let mut surface = image(&tree);
    let colors = [
        ("column", [0, 0, 255]),
        ("group", [255, 0, 0]),
        ("table", [255, 255, 0]),
        ("rowgroup", [0, 255, 0]),
        ("row", [255, 165, 0]),
        ("cell", [128, 0, 128]),
    ];
    for (id, expected) in colors {
        assert_eq!(
            center(&mut surface, cell(&doc, &tree, id)),
            expected,
            "{id}"
        );
    }
    let row_cell = cell(&doc, &tree, "row");
    assert_eq!(
        pixel(
            &mut surface,
            row_cell.x + row_cell.width + 2.0,
            row_cell.y + 5.0
        ),
        [255, 255, 0],
        "separated border spacing shows the table background",
    );
}

#[test]
fn spanned_cells_keep_the_colors_of_their_originating_tracks_after_relayout() {
    let doc = donnatella_html::parse(
        "<table><colgroup><col class=first><col></colgroup>
         <tbody class=top><tr class=origin><td id=span rowspan=2></td><td></td></tr>
         <tr class=other><td id=other></td></tr></tbody><tbody class=bottom><tr><td id=bottom colspan=2></td></tr></tbody></table>",
    );
    let css = "
        table { position: relative; left: 3px; border-collapse: collapse; width: 100px; table-layout: fixed }
        td { height: 18px; padding: 0 }
        .first { background: yellow }
        .top { background: lime }
        .origin { background: red }
        .other { background: blue }
        .bottom { background: orange }
    ";
    let mut tree = donnatella_layout::build_and_layout(&doc, css, 280.0, &MockMetrics);
    let check = |tree: &BoxTree| {
        let mut surface = image(tree);
        let span = cell(&doc, tree, "span");
        assert_eq!(
            pixel(&mut surface, span.x + 4.0, span.y + span.height - 2.0),
            [255, 0, 0]
        );
        assert_eq!(center(&mut surface, cell(&doc, tree, "other")), [0, 0, 255]);
        assert_eq!(
            center(&mut surface, cell(&doc, tree, "bottom")),
            [255, 165, 0]
        );
    };
    check(&tree);
    Layout::new(&MockMetrics).run(&mut tree, 280.0);
    check(&tree);
}

#[test]
fn css_column_boxes_can_supply_backgrounds_without_paint_boxes() {
    let doc = donnatella_html::parse(
        "<div class=table><div class=group><div class=column></div></div>
         <div class=row><span class=cell id=cell></span></div></div>",
    );
    let css = "
        .table { display: table; width: 100px; background: white }
        .group { display: table-column-group; background: lime }
        .column { display: table-column; background: blue }
        .row { display: table-row }
        .cell { display: table-cell; height: 16px; background-color: rgba(255, 0, 0, .5) }
    ";
    let tree = donnatella_layout::build_and_layout(&doc, css, 280.0, &MockMetrics);
    let mut surface = image(&tree);
    let [red, green, blue] = center(&mut surface, cell(&doc, &tree, "cell"));
    assert!(
        red.abs_diff(128) <= 1 && green == 0 && blue.abs_diff(127) <= 1,
        "{:?}",
        [red, green, blue]
    );
}
