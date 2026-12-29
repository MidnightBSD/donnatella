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
fn separate_table_borders_shade_outset_edges_and_inset_cells() {
    let markup = "<table id='table' border='8' cellpadding='0' cellspacing='4'><tr><td id='cell'></td></tr></table>";
    let html = donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4);
    let xhtml = donnatella_xml::parse(&format!(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>"
    )).unwrap();
    for doc in [html, xhtml] {
        let tree = donnatella_layout::build_and_layout(
            &doc, "body { margin: 0 } td { width: 50px; height: 25px }", 280.0, &MockMetrics,
        );
        let table = cell(&doc, &tree, "table");
        let td = cell(&doc, &tree, "cell");
        let mut surface = image(&tree);
        let (light, dark) = ([178; 3], [76; 3]);
        assert_eq!(pixel(&mut surface, table.x + table.width / 2.0, table.y + 1.0), light);
        assert_eq!(pixel(&mut surface, table.x + table.width - 2.0, table.y + table.height / 2.0), dark);
        assert_eq!(pixel(&mut surface, td.x + td.width / 2.0, td.y), dark);
        assert_eq!(pixel(&mut surface, td.x + td.width - 1.0, td.y + td.height / 2.0), light);
    }
}

#[test]
fn rectangular_ridge_borders_reverse_shading_across_each_side() {
    let doc = donnatella_html::parse("<div id='ridge'></div>");
    let tree = donnatella_layout::build_and_layout(
        &doc, "body { margin: 0 } div { width: 20px; height: 20px; border: 8px ridge #80a0c0 }",
        280.0, &MockMetrics,
    );
    let node = cell(&doc, &tree, "ridge");
    let mut surface = image(&tree);
    let x = node.x + node.width / 2.0;
    let (light, dark) = ([128, 160, 192], [85, 106, 128]);
    assert_eq!(pixel(&mut surface, x, node.y + 1.0), light);
    assert_eq!(pixel(&mut surface, x, node.y + 6.0), dark);
    assert_eq!(pixel(&mut surface, x, node.y + node.height - 6.0), light);
    assert_eq!(pixel(&mut surface, x, node.y + node.height - 1.0), dark);
}

#[test]
fn table_row_group_outline_uses_visible_tracks_without_changing_layout() {
    let doc = donnatella_html::parse("<table id=t><tbody><tr class=first><td></td></tr><tr><td id=c></td></tr></tbody></table>");
    for axis in [
        ".first { visibility: collapse }",
        "table { writing-mode: vertical-rl } .first { display: none }",
    ] {
        let css = format!("body {{ margin: 20px }} table {{ border-spacing: 10px; background: red }} td {{ padding: 0; width: 40px; height: 50px; background: lime }} {axis}");
        let baseline = donnatella_layout::build_and_layout(&doc, &css, 280.0, &MockMetrics);
        let tree = donnatella_layout::build_and_layout(
            &doc, &(css + "tbody { outline: 6px solid lime }"), 280.0, &MockMetrics,
        );
        let table_rect = |tree: &BoxTree| {
            let b = cell(&doc, tree, "t");
            [b.x, b.y, b.width, b.height]
        };
        assert_eq!(table_rect(&baseline), table_rect(&tree));
        let td = cell(&doc, &tree, "c");
        let mid = td.x + td.width / 2.0;
        let mut surface = image(&tree);
        assert_eq!(pixel(&mut surface, mid, td.y - 2.0), [0, 255, 0]);
        assert_eq!(pixel(&mut surface, mid, td.y - 8.0), [255, 0, 0]);
    }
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

#[test]
fn separated_empty_cells_hide_the_own_and_track_paint() {
    let doc = donnatella_html::parse(
        "<table><colgroup span=4></colgroup><tr>
          <td id=hidden>   </td><td id=shown></td><td id=content><span></span></td>
          <td id=track></td></tr></table>",
    );
    let css = "
        table { table-layout: fixed; width: 168px; background: lime; empty-cells: hide }
        colgroup { background: blue }
        td { height: 18px; border: 2px solid red; background: orange; padding: 0 }
        #shown { empty-cells: initial; empty-cells: invalid }
        #track { border: 0; background: transparent }
    ";
    for collapse in [false, true] {
        let css = if collapse {
            format!("{css} table {{ border-collapse: collapse }}")
        } else {
            css.into()
        };
        let tree = donnatella_layout::build_and_layout(&doc, &css, 280.0, &MockMetrics);
        let mut surface = image(&tree);
        let hidden = cell(&doc, &tree, "hidden");
        let track = cell(&doc, &tree, "track");
        let orange = [255, 165, 0];
        let green = [0, 255, 0];
        assert_eq!(center(&mut surface, hidden), if collapse { orange } else { green });
        assert_eq!(center(&mut surface, track), if collapse { [0, 0, 255] } else { green });
        for id in ["shown", "content"] {
            assert_eq!(center(&mut surface, cell(&doc, &tree, id)), orange);
        }
        if !collapse {
            assert_eq!(pixel(&mut surface, hidden.x + 1.0, hidden.y + 4.0), green);
        }
    }
}

#[test]
fn unoccupied_table_slots_show_the_table_background() {
    let doc = donnatella_html::parse(
        "<table><colgroup span=2></colgroup><tr><td></td><td></td></tr>
         <tr><td id=second_row></td></tr></table>",
    );
    let css = "
        table { table-layout: fixed; width: 96px; background: lime; border-spacing: 4px }
        colgroup { background: blue }
        td { height: 16px; padding: 0 }
    ";
    let tree = donnatella_layout::build_and_layout(&doc, css, 280.0, &MockMetrics);
    let second_row = cell(&doc, &tree, "second_row");
    let mut surface = image(&tree);
    assert_eq!(center(&mut surface, second_row), [0, 0, 255]);
    assert_eq!(
        pixel(&mut surface, second_row.x + second_row.width * 1.5 + 4.0, second_row.y + 8.0),
        [0, 255, 0],
    );
}

#[test]
fn table_bitmap_backgrounds_keep_track_position_across_separated_cells() {
    let doc = donnatella_html::parse(
        "<table><colgroup><col class=first><col></colgroup>
         <tbody><tr class=first><td id=tl></td><td id=tr></td></tr>
         <tr><td id=bl></td><td></td></tr></tbody></table>",
    );
    let mut png = std::io::Cursor::new(Vec::new());
    ::image::write_buffer_with_format(
        &mut png, &[255, 0, 0, 255], 1, 1, ::image::ColorType::Rgba8, ::image::ImageFormat::Png,
    ).unwrap();
    for (selector, check_across_columns, check_across_rows) in [
        ("colgroup", true, true),
        ("col.first", false, true),
        ("tbody", true, true),
        ("tr.first", true, false),
    ] {
        let css = format!("
            table {{ position: relative; left: 5px; width: 86px; border-spacing: 2px; table-layout: fixed; background: yellow }}
            td {{ height: 20px; padding: 0 }}
            {selector} {{ background-image: url(tile.png); background-position: center;
                background-size: 20px 12px; background-repeat: no-repeat }}
        ");
        let mut tree = donnatella_layout::build_and_layout(&doc, &css, 280.0, &MockMetrics);
        let images = donnatella_render::collect_background_images(&doc, &css, 280.0, &|src| {
            assert_eq!(src, "tile.png");
            Some(png.get_ref().clone())
        });
        assert_eq!(images.len(), 1);
        for _ in 0..2 {
            let mut surface = donnatella_render::render_to_surface_with(280, 240, &tree, &images).unwrap();
            let tl = cell(&doc, &tree, "tl");
            let tr = cell(&doc, &tree, "tr");
            let bl = cell(&doc, &tree, "bl");
            let x = if check_across_columns { tl.x + tl.width - 3.0 } else { tl.x + tl.width / 2.0 };
            let y = if check_across_rows { tl.y + tl.height - 3.0 } else { tl.y + tl.height / 2.0 };
            let red = [255, 0, 0];
            let yellow = [255, 255, 0];
            assert_eq!(pixel(&mut surface, x, y), red, "{selector}");
            assert_eq!(pixel(&mut surface, tl.x + 1.0, tl.y + 1.0), yellow, "{selector}");
            if check_across_columns {
                assert_eq!(pixel(&mut surface, tr.x + 2.0, y), red, "{selector}");
                assert_eq!(pixel(&mut surface, tr.x - 1.0, y), yellow, "{selector}");
            }
            if check_across_rows {
                assert_eq!(pixel(&mut surface, x, bl.y + 2.0), red, "{selector}");
                assert_eq!(pixel(&mut surface, x, bl.y - 1.0), yellow, "{selector}");
            }
            Layout::new(&MockMetrics).run(&mut tree, 280.0);
        }
    }
}

#[test]
fn html_table_background_hints_load_and_paint_the_winning_image() {
    let mut png = std::io::Cursor::new(Vec::new());
    ::image::write_buffer_with_format(
        &mut png, &[255, 0, 0, 255], 1, 1, ::image::ColorType::Rgba8, ::image::ImageFormat::Png,
    ).unwrap();
    let base_css = "body { margin: 0 } table { width: 80px; border-spacing: 4px } td, th { height: 18px }";
    let hint_url = "https://example.test/assets/tile.png?flavor=caf%E9";
    for (part, first_cell) in [
        ("table", "th"), ("thead", "th"), ("tbody", "td"), ("tfoot", "foot"),
        ("tr", "td"), ("td", "td"), ("th", "th"),
    ] {
        let mut doc = donnatella_html::parse(
            "<!doctype html><base href='/assets/'><table id=table>
             <thead id=thead><tr><th id=th></th></tr></thead>
             <tbody id=tbody><tr id=tr><td id=td></td></tr></tbody>
             <tfoot id=tfoot><tr><td id=foot></td></tr></tfoot></table>",
        );
        doc.set_url(Some("https://example.test/page/index.html".into()));
        doc.character_encoding = "windows-1252";
        let node = doc.get_element_by_id(part).unwrap();
        doc.set_attribute(node, "background", "tile.png?flavor=café");
        for (extra, expected_url, expected_pixel) in [
            ("", Some(hint_url), [255, 0, 0]),
            (" { background-image: none }", None, [255, 255, 255]),
            (" { background: white }", None, [255, 255, 255]),
            (" { background: var(--bg); --bg: url(author.png) }",
             Some("https://example.test/assets/author.png"), [255, 0, 0]),
        ] {
            let css = if extra.is_empty() { base_css.into() } else { format!("{base_css} #{part}{extra}") };
            let styles = donnatella_layout::style_document(&doc, &css);
            let computed = donnatella_render::computed_background_image(&doc, styles.get(&node));
            assert_eq!(computed, expected_url.map_or_else(|| "none".into(), |url| format!("url(\"{url}\")")), "{part}{extra}");
            let images = donnatella_render::collect_styled_background_images(&doc, &styles, &|url| {
                assert_eq!(Some(url), expected_url, "{part}{extra}");
                Some(png.get_ref().clone())
            });
            assert_eq!(images.len(), usize::from(expected_url.is_some()), "{part}{extra}");
            let tree = donnatella_layout::build_and_layout(&doc, &css, 240.0, &MockMetrics);
            let mut surface = donnatella_render::render_to_surface_with(240, 100, &tree, &images).unwrap();
            assert_eq!(center(&mut surface, cell(&doc, &tree, first_cell)), expected_pixel, "{part}{extra}");
        }
    }
}

#[test]
fn table_gradients_repeat_from_the_track_origin_and_clip_to_cells() {
    let doc = donnatella_html::parse(
        "<table><tr><td id=first></td><td id=second></td></tr></table>",
    );
    let css = "
        table { width: 86px; border-spacing: 2px; table-layout: fixed; background: yellow }
        td { height: 20px; padding: 0 }
        tr { background: linear-gradient(to right, red, red 50%, blue 50%, blue) left top / 12px 8px repeat-x }
    ";
    let tree = donnatella_layout::build_and_layout(&doc, css, 280.0, &MockMetrics);
    let mut surface = image(&tree);
    let first = cell(&doc, &tree, "first");
    let second = cell(&doc, &tree, "second");
    let y = first.y + 4.0;
    let red = [255, 0, 0];
    let blue = [0, 0, 255];
    let yellow = [255, 255, 0];
    assert_eq!(pixel(&mut surface, first.x + 2.0, y), red);
    assert_eq!(pixel(&mut surface, first.x + 8.0, y), blue);
    assert_eq!(pixel(&mut surface, first.x + 14.0, y), red);
    assert_eq!(pixel(&mut surface, second.x + 2.0, y), blue);
    assert_eq!(pixel(&mut surface, second.x - 1.0, y), yellow);
    assert_eq!(pixel(&mut surface, second.x + 2.0, first.y + 12.0), yellow);
}

#[test]
fn collapsed_table_tracks_clip_spanning_content_and_exclude_removed_cells() {
    let doc = donnatella_html::parse(
        "<table><tr><td id=span rowspan=2><div id=overflow></div></td><td></td></tr>
         <tr class=closed><td id=gone><div></div></td></tr>
         <tr><td id=below colspan=2></td></tr></table>",
    );
    let css = "
        body { margin: 0 }
        table { background: yellow; width: 100px; table-layout: fixed; border-spacing: 0 }
        td { height: 20px; padding: 0; vertical-align: top }
        .closed { visibility: collapse }
        #gone div { visibility: visible; width: 500px; height: 60px; background: red }
        #overflow { width: 45px; height: 60px; background: blue }
        #below { background: lime }
    ";
    let tree = donnatella_layout::build_and_layout(&doc, css, 280.0, &MockMetrics);
    let span = cell(&doc, &tree, "span");
    let below = cell(&doc, &tree, "below");
    let mut surface = image(&tree);
    assert!(span.table_cell_clip);
    assert_eq!(span.height, 20.0);
    assert_eq!(below.y, 20.0);
    assert_eq!(pixel(&mut surface, 5.0, 10.0), [0, 0, 255]);
    assert_eq!(pixel(&mut surface, 5.0, 25.0), [0, 255, 0]);
    assert_eq!(pixel(&mut surface, 60.0, 10.0), [255, 255, 0]);
    assert_eq!(donnatella_render::content_height(&tree), 40.0);
    assert_eq!(donnatella_render::content_width(&tree), 280.0);
    assert_eq!(donnatella_layout::hit_test(&tree.root, 5.0, 25.0), below.element);
}
