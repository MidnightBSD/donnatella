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
fn table_bordercolor_hint_yields_to_author_border_colors() {
    let doc = donnatella_html::parse(
        "<!doctype html><table id=table border=2 bordercolor=red><tr><td>cell</td></tr></table>",
    );
    for (css, expected) in [
        ("", ["red"; 4]),
        ("table { border-left-color:blue }", ["red", "red", "red", "blue"]),
        ("table { border:2px solid blue }", ["blue"; 4]),
        ("table { --stroke:blue; border-color:var(--stroke) }", ["blue"; 4]),
    ] {
        let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        let expected = expected.map(|value| {
            donnatella_css::parse_color(&donnatella_css::Tokenizer::tokenize(value)).unwrap()
        });
        assert_eq!(table.props.border_color, expected, "{css}");
    }
}

#[test]
fn functional_fit_content_limits_horizontal_table_width() {
    let auto = "<!doctype html><div><table id=table><tr><td><span></span> <span></span></td></tr></table></div>";
    for (limit, width) in [("20px", 60.0), ("100px", 100.0), ("50%", 100.0), ("300px", 120.0)] {
        let css = format!("div {{ width:200px }} table {{ width:fit-content({limit}); border-spacing:0;
            font-size:0 }} td {{ padding:0 }} span {{ display:inline-block; width:60px }}");
        assert_eq!(geometry(auto, &css, "table").0, width, "{limit}");
    }

    let fixed = "<!doctype html><table id=table><tr><td id=first></td><td id=last></td></tr></table>";
    for limit in ["20px", "200px"] {
        let css = format!("table {{ table-layout:fixed; width:fit-content({limit}); border-spacing:0 }}
            td {{ padding:0 }} #first {{ width:50px }}");
        assert_eq!(geometry(fixed, &css, "table").0, 50.0, "{limit}");
    }
}

#[test]
fn auto_table_sizing_includes_the_content_of_spanning_cells() {
    let html = "<!doctype html><table id=table><tr>
        <td id=span colspan=2><div></div></td><td id=single><div></div></td>
        </tr></table>";
    for width in ["auto", "min-content", "max-content", "1px"] {
        let css = format!("table {{ width:{width}; border-spacing:4px 0 }}
            td {{ padding:0 }} #span div {{ width:48px }} #single div {{ width:24px }}");
        assert_eq!(geometry(html, &css, "table").0, 84.0, "{width}");
        assert_eq!(geometry(html, &css, "span").0, 48.0, "{width}");
        assert_eq!(geometry(html, &css, "single").0, 24.0, "{width}");
    }
}

#[test]
fn collapsed_columns_do_not_leave_space_before_visible_cells() {
    let html = "<!doctype html><table>
        <col><col class=collapsed><col>
        <tr><td id=first></td><td></td><td id=last></td></tr>
        <tr><td colspan=3><div></div></td></tr></table>";
    for direction in ["ltr", "rtl"] {
        let doc = donnatella_html::parse(html);
        let css = format!("table {{ direction:{direction}; border-spacing:4px 0 }}
            col.collapsed {{ visibility:collapse }}
            #first, #last {{ width:40px; padding:0 }}
            td div {{ width:200px }}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let first = element_box(&tree.root, &doc, "first");
        let last = element_box(&tree.root, &doc, "last");
        assert_eq!((first.x - last.x).abs(), 44.0, "{direction}");
    }
}

#[test]
fn empty_table_accounts_for_border_and_padding_in_both_axes() {
    let html = "<!doctype html><div id=table></div>";
    let css = "#table { display: table; border: 1px solid; padding: 155px }";
    assert_eq!(geometry(html, css, "table"), (312.0, 312.0));
}

#[test]
fn min_content_wrapper_includes_anonymous_table_cells_and_margins() {
    let html = "<!doctype html><div id=outer><div id=table><div id=content></div></div></div>";
    for limit in ["inline-size", "max-inline-size"] {
        let css = format!("#outer {{ width:min-content }}
            #table {{ display:table; {limit}:30px; block-size:100px;
                     border-inline:10px solid; margin-inline:10px }}
            #content {{ inline-size:60px; block-size:100px }}");
        assert_eq!(geometry(html, &css, "outer"), (100.0, 100.0), "{limit}");
        assert_eq!(geometry(html, &css, "table"), (80.0, 100.0), "{limit}");
    }
}

#[test]
fn vertical_table_inline_size_cannot_clip_anonymous_cell_content() {
    let html = "<!doctype html><div id=outer><div id=table><div id=content></div></div></div>";
    for mode in ["vertical-rl", "vertical-lr"] {
        for limit in ["inline-size", "max-inline-size"] {
            let css = format!("#outer {{ width:min-content }}
                #table {{ display:table; writing-mode:{mode}; {limit}:30px;
                         block-size:100px; border-inline:10px solid }}
                #content {{ inline-size:80px; block-size:100px }}");
            assert_eq!(geometry(html, &css, "outer"), (100.0, 100.0), "{mode} {limit}");
            assert_eq!(geometry(html, &css, "table"), (100.0, 100.0), "{mode} {limit}");
        }
    }
}

#[test]
fn percent_width_replaced_content_does_not_inflate_an_explicit_table_width() {
    let html = "<!doctype html><table id=table><tr><td><img width=400 height=200></td></tr></table>";
    let css = "table { width:100px; border-spacing:0 } img { width:100%; height:100% }";
    assert_eq!(geometry(html, css, "table").0, 100.0);
}

#[test]
fn replaced_content_resolves_width_after_table_cell_padding_and_borders() {
    let html = "<!doctype html><table id=table><tr><td id=cell><img id=image></td></tr></table>";
    for display in ["inline", "block"] {
        let css = format!("table {{ width:100px; height:100px; border-spacing:0 }}
            td {{ padding:8px; border:2px solid; line-height:0 }}
            img {{ display:{display}; vertical-align:top; width:100%; height:100% }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let cell = element_box(&tree.root, &doc, "cell");
        let image = element_box(&tree.root, &doc, "image");
        assert_eq!((cell.width, cell.height), (100.0, 100.0), "{display}");
        assert_eq!((image.x - cell.x, image.y - cell.y), (10.0, 10.0), "{display}");
        assert_eq!((image.width, image.height), (80.0, 80.0), "{display}");
    }
}

#[test]
fn table_cell_align_content_overrides_vertical_align() {
    let doc = donnatella_html::parse("<!doctype html><table><tr><td id=cell><div id=child></div></td></tr></table>");
    for (align_content, expected) in [("normal", 0.0), ("center", 40.0), ("end", 80.0)] {
        let css = format!("table {{ border-spacing:0 }} td {{ padding:0; height:100px;
            vertical-align:top; align-content:{align_content} }} #child {{ height:20px }}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let cell = element_box(&tree.root, &doc, "cell");
        let child = element_box(&tree.root, &doc, "child");
        assert_eq!(child.y - cell.y, expected, "{align_content}");
    }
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
fn table_content_box_height_excludes_outer_borders_and_padding_from_row_budget() {
    let html = "<!doctype html><div id=table><div id=row><div id=cell><div id=child></div></div></div></div>";
    for (sizing, collapse, table_height, row_height, child_height) in [
        ("content-box", "separate", 120.0, 88.0, 88.0),
        ("border-box", "separate", 100.0, 68.0, 68.0),
        ("content-box", "collapse", 105.0, 100.0, 95.0),
        ("border-box", "collapse", 100.0, 95.0, 90.0),
    ] {
        let css = format!("#table {{ display:table; height:100px; box-sizing:{sizing};
                                    border-collapse:{collapse}; border-spacing:4px 6px;
                                    border:5px solid; padding:8px 0 2px }}
            #row {{ display:table-row }} #cell {{ display:table-cell }}
            #child {{ width:100px; height:100% }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let height = |id| element_box(&tree.root, &doc, id).height;
        assert_eq!(height("table"), table_height, "{sizing}, {collapse}");
        assert_eq!(height("row"), row_height, "{sizing}, {collapse}");
        assert_eq!(height("cell"), row_height, "{sizing}, {collapse}");
        assert_eq!(height("child"), child_height, "{sizing}, {collapse}");
    }
}

#[test]
fn empty_separate_table_height_respects_box_sizing() {
    let html = "<!doctype html><div id=table></div>";
    let css = "#table { display:table; height:100px; border:5px solid; padding:8px 0 2px; border-spacing:4px 6px }";
    assert_eq!(geometry(html, css, "table").1, 120.0);
    assert_eq!(geometry(html, &format!("{css} #table {{ box-sizing:border-box }}"), "table").1, 100.0);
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

#[test]
fn cell_children_resolve_against_the_final_content_height() {
    let html = "<table id=table><tr><td id=cell><div id=half><div id=nested></div></div></td></tr></table>";
    let css = "table { height: 120px; border-spacing: 0 } td { padding: 10px }
               #half, #nested { height: 50% }";
    assert_eq!(geometry(html, css, "table").1, 120.0);
    assert_eq!(geometry(html, css, "cell").1, 120.0);
    assert_eq!(geometry(html, css, "half").1, 50.0);
    assert_eq!(geometry(html, css, "nested").1, 25.0);
}

#[test]
fn auto_cell_children_do_not_size_against_the_viewport_or_a_sibling() {
    let html = "<table id=table><tr><td><div id=child></div></td><td id=sibling></td></tr></table>";
    let css = "table { border-spacing: 0 } td { padding: 0 }
               #child { height: 100%; min-height: 20px } #sibling { height: 90px }";
    assert_eq!(geometry(html, css, "table").1, 90.0);
    assert_eq!(geometry(html, css, "child").1, 20.0);
    let explicit_cell = format!("{css} td:first-child {{ height: 45px }}");
    assert_eq!(geometry(html, &explicit_cell, "child").1, 90.0);
}

#[test]
fn percent_table_height_uses_its_containing_block() {
    let html = "<main><table id=table><tr><td><div id=child><div></div></div></td></tr></table></main>";
    let css = "table { height: 100%; border-spacing: 0 } td { padding: 0 }
               #child { height: 100% } #child div { height: 32px }";
    assert_eq!(geometry(html, css, "table").1, 32.0);
    assert_eq!(geometry(html, css, "child").1, 32.0);
    let definite_parent = format!("{css} main {{ height: 120px }}");
    assert_eq!(geometry(html, &definite_parent, "table").1, 120.0);
    assert_eq!(geometry(html, &definite_parent, "child").1, 120.0);
}

#[test]
fn table_row_group_heights_reserve_space_before_auto_groups() {
    let html = "<table id=table>
        <thead><tr id=head><td></td></tr></thead>
        <tbody id=measured><tr id=first><td></td></tr><tr id=second><td></td></tr></tbody>
        <tbody><tr id=auto><td></td></tr></tbody></table>";
    let css = "table { height: 120px; border-spacing: 0 } td { padding: 0 }
               thead { height: 20px } #measured { height: 50% }";
    assert_eq!(geometry(html, css, "table").1, 120.0);
    assert_eq!(geometry(html, css, "head").1, 20.0);
    assert_eq!(geometry(html, css, "first").1, 30.0);
    assert_eq!(geometry(html, css, "second").1, 30.0);
    assert_eq!(geometry(html, css, "auto").1, 40.0);
}

#[test]
fn baseline_alignment_does_not_move_a_positioned_cells_static_origin() {
    let html = "<p>Before</p><table><tr>
        <td><div class=baseline></div></td><td id=cell><div id=abs></div></td>
        </tr></table>";
    let css = "table { position: relative; width: 100px; height: 100px; border-spacing: 0 }
               td { vertical-align: baseline; width: 50px; padding: 0 }
               .baseline, #abs { width: 50px; height: 100px }
               .baseline { display: inline-block } #abs { position: absolute }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let cell = element_box(&tree.root, &doc, "cell");
    let abs = element_box(&tree.root, &doc, "abs");
    assert_eq!((abs.x, abs.y), (cell.x, cell.y));
}

#[test]
fn an_unresolvable_table_percentage_keeps_an_anonymous_cell_child_intrinsic() {
    let html = "<div id=table><div id=child><div></div></div></div>";
    let css = "#table { display: table; height: 100% } #child { height: 50% }
               #child div { width: 100px; height: 100px }";
    assert_eq!(geometry(html, css, "table").1, 100.0);
    assert_eq!(geometry(html, css, "child").1, 100.0);
}

#[test]
fn replaced_cell_descendants_keep_percentages_when_grid_remeasures_the_table() {
    let doc = donnatella_html::parse(
        "<div class=grid><table><tr><td><img id=image></td></tr></table></div>",
    );
    let css = ".grid { display: grid; grid-template-columns: 240px }
               table { height: 100px; width: 200px; border-spacing: 0 }
               td { padding: 0 } img { height: 50%; max-height: 25% }";
    let id = doc.get_element_by_id("image").unwrap();
    let sizes = std::collections::HashMap::from([(id, (20, 10))]);
    let tree = donnatella_layout::build_and_layout_with_images_vh(
        &doc, css, 640.0, Some(480.0), &MockMetrics, &sizes,
    );
    let node = element_box(&tree.root, &doc, "image");
    assert_eq!((node.width, node.height), (50.0, 25.0));
}

#[test]
fn definite_spanning_cell_width_includes_internal_gutters() {
    let html = "<table><tr><td id=cell colspan=3><div id=child></div></td></tr></table>";
    let css = "table { border-spacing: 20px } td { width: 100px; padding: 0 }
               div { height: 100px }";
    assert_eq!(geometry(html, css, "cell"), (100.0, 100.0));
    assert_eq!(geometry(html, css, "child"), (100.0, 100.0));
}

#[test]
fn html_tables_default_to_two_pixel_gutters_at_ua_origin() {
    let markup = "<table id='table'><tr><td id='first'></td><td id='next'></td></tr></table>";
    let css = "td { width:30px; height:20px; padding:0 }";
    for doc in [
        donnatella_html::parse(&format!("<!doctype html>{markup}")),
        donnatella_html::parse(markup),
        donnatella_html::parse_with_mode(markup, donnatella_html::ParserMode::Html4),
        donnatella_xml::parse(&format!(
            "<html xmlns='http://www.w3.org/1999/xhtml'><body>{markup}</body></html>"
        )).unwrap(),
    ] {
        let cell = doc.get_element_by_id("first").unwrap();
        for (override_css, spacing, width, height, gutter) in [
            ("", "2px", 66.0, 24.0, 2.0),
            ("table { border-spacing: 5px 3px }", "5px 3px", 75.0, 26.0, 5.0),
            ("table { border-spacing: initial }", "0px", 60.0, 20.0, 0.0),
            ("table { border-spacing: revert }", "2px", 66.0, 24.0, 2.0),
            ("table { border-collapse: collapse }", "2px", 60.0, 20.0, 0.0),
        ] {
            let css = format!("{css} {override_css}");
            let styles = donnatella_layout::style_document(&doc, &css);
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let table = element_box(&tree.root, &doc, "table");
            let first = element_box(&tree.root, &doc, "first");
            let next = element_box(&tree.root, &doc, "next");
            assert_eq!(styles[&cell].get("border-spacing"), Some(spacing), "{override_css}");
            assert_eq!((table.width, table.height), (width, height), "{override_css}");
            assert_eq!(first.x - table.x, gutter, "{override_css}");
            assert_eq!(next.x - (first.x + first.width), gutter, "{override_css}");
        }
    }
}

#[test]
fn table_spacing_defaults_are_scoped_to_html_elements() {
    let doc = donnatella_xml::parse(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body>
            <table id='html'><tr><td><table id='nested' cellspacing='-5'/></td></tr></table>
            <table xmlns='urn:example' id='foreign'/>
            <div id='css-table'/>
        </body></html>",
    ).unwrap();
    let css = "#html { border-collapse:collapse; border-spacing:8px }
               #css-table, #foreign { display:table }";
    let style = donnatella_layout::style_document(&doc, css);
    let style_of = |id| &style[&doc.get_element_by_id(id).unwrap()];
    assert_eq!(style_of("nested").get("border-spacing"), Some("2px"));
    assert_eq!(style_of("nested").get("border-collapse"), Some("separate"));
    for id in ["css-table", "foreign"] {
        assert_ne!(style_of(id).get("border-spacing"), Some("2px"), "{id}");
    }
}

#[test]
fn cellspacing_participates_in_the_cascade_and_inheritance() {
    let html = "<!doctype html><table id=table cellspacing=' 10.5px'><tr><td id=cell></td></tr></table>";
    let css = "td { width:30px; height:20px; padding:0; font-size:30px }";
    let doc = donnatella_html::parse(html);
    let cell = doc.get_element_by_id("cell").unwrap();
    assert_eq!(geometry(html, css, "table"), (50.0, 40.0));
    assert_eq!(donnatella_layout::style_document(&doc, css)[&cell].get("border-spacing"), Some("10px"));

    let authored = format!("{css} table {{ border-spacing: .5em 3px; font-size:20px }}");
    assert_eq!(geometry(html, &authored, "table"), (50.0, 26.0));
    assert_eq!(donnatella_layout::style_document(&doc, &authored)[&cell].get("border-spacing"), Some("10px 3px"));
}

#[test]
fn collapsed_row_group_keeps_intrinsic_width_and_removes_its_row_gutters() {
    let html = "<table id=table><tbody class=closed><tr id=removed><td class=wide></td></tr></tbody>
                <tbody><tr id=kept><td></td></tr></tbody></table>";
    let css = "table { border-spacing: 10px 5px } td { height: 20px; padding: 0 }
               .wide { width: 80px } .closed { visibility: COLLAPSE; visibility: bogus }
               tr { visibility: visible }";
    assert_eq!(geometry(html, css, "table"), (100.0, 30.0));
    assert_eq!(geometry(html, css, "removed").1, 0.0);
    assert_eq!(geometry(html, css, "kept").1, 20.0);
}

#[test]
fn collapsed_column_group_removes_width_and_gutter_without_resizing_other_tracks() {
    let html = "<table id=table><colgroup class=closed><col></colgroup><colgroup><col></colgroup>
                <tr><td id=gone></td><td id=kept></td></tr>
                <tr><td id=span colspan=2></td></tr></table>";
    let css = "table { border-spacing: 5px 0; direction: rtl }
               .closed { visibility: collapse } .closed col { visibility: visible }
               td { width: 35px; height: 20px; padding: 0 } #span { width: auto }";
    assert_eq!(geometry(html, css, "table"), (45.0, 40.0));
    assert_eq!(geometry(html, css, "gone").0, 0.0);
    assert_eq!(geometry(html, css, "kept").0, 35.0);
    assert_eq!(geometry(html, css, "span").0, 35.0);
}

#[test]
fn hidden_table_parts_collapse_their_tracks_and_retain_their_roles() {
    let html = "<!doctype html><table id=table>
        <col id=column hidden><col>
        <tbody id=group hidden><tr><td class=wide></td><td></td></tr></tbody>
        <tbody>
            <tr id=row hidden><td></td><td></td></tr>
            <tr><td id=collapsed></td><td id=visible></td></tr>
        </tbody></table>";
    let css = "table { border-spacing: 0 }
               td { width: 30px; height: 20px; padding: 0 }
               .wide { width: 60px }";
    let doc = donnatella_html::parse(html);
    let styles = donnatella_layout::style_document(&doc, css);
    for (id, display) in [("column", "table-column"), ("group", "table-row-group"), ("row", "table-row")] {
        let node = doc.get_element_by_id(id).unwrap();
        assert_eq!(styles[&node].get("display"), Some(display));
        assert_eq!(styles[&node].get("visibility"), Some("collapse"));
    }
    assert_eq!(geometry(html, css, "table"), (30.0, 20.0));
    assert_eq!(geometry(html, css, "collapsed").0, 0.0);
    assert_eq!(geometry(html, css, "visible"), (30.0, 20.0));

    let shown = format!("{css} [hidden] {{ visibility: visible }}");
    assert_eq!(geometry(html, &shown, "table"), (90.0, 60.0));
}

#[test]
fn collapsed_cell_and_non_table_box_retain_their_geometry() {
    let html = "<table><tr><td id=cell></td></tr></table><div id=block></div>";
    let css = "#cell, #block { visibility: collapse; width: 40px; height: 20px; padding: 0 }";
    assert_eq!(geometry(html, css, "cell"), (40.0, 20.0));
    assert_eq!(geometry(html, css, "block"), (40.0, 20.0));
}

#[test]
fn auto_table_assigns_definite_cell_width_before_auto_column() {
    let css = "table { width: 400px; border-collapse: collapse } td, th { padding: 0 }";
    for tag in ["td", "th"] {
        for width in ["width=100", "style='width:100px'"] {
            let html = format!("<!doctype html><table><tr><{tag} id=a {width}>a</{tag}><{tag} id=b>a</{tag}></tr></table>");
            assert_eq!(geometry(&html, css, "a").0, 100.0, "{tag} {width}");
            assert_eq!(geometry(&html, css, "b").0, 300.0, "{tag} {width}");
        }
        let html = format!("<!doctype html><table><tr><{tag} id=a width=0>a</{tag}><{tag} id=b>a</{tag}></tr></table>");
        assert_eq!(geometry(&html, css, "a").0, 200.0, "{tag} zero hint");
        assert_eq!(geometry(&html, css, "b").0, 200.0, "{tag} zero hint");
    }
}

#[test]
fn automatic_table_includes_cell_edges_in_definite_content_width() {
    let html = "<!doctype html><table id=table><tr><td id=cell></td></tr></table>";
    for (sizing, width) in [("content-box", 138.0), ("border-box", 120.0)] {
        let css = format!("table {{ border-spacing:0 }} td {{ box-sizing:{sizing};
            width:120px; height:37.4px; padding:0 8px; border:1px solid blue }}");
        let (cell_width, cell_height) = geometry(html, &css, "cell");
        let (table_width, table_height) = geometry(html, &css, "table");
        assert_eq!((table_width, cell_width), (width, width), "{sizing}");
        let height = if sizing == "content-box" { 39.4 } else { 37.4 };
        assert!((table_height - height).abs() < 0.001, "{sizing}: {table_height}");
        assert!((cell_height - height).abs() < 0.001, "{sizing}: {cell_height}");
    }
}

#[test]
fn auto_table_cell_hints_account_for_edges_and_column_precedence() {
    let html = "<!doctype html><table><col style='width:80px'><col><col><tr><td id=a style='width:120px'>a</td><td id=b style='width:100px'>b</td><td id=c>c</td></tr></table>";
    let css = "table { width:400px; border-spacing:0 } td { padding: 0 10px; border: 5px solid }";
    assert_eq!(geometry(html, css, "a").0, 80.0);
    assert_eq!(geometry(html, css, "b").0, 130.0);
    assert_eq!(geometry(html, css, "c").0, 190.0);
}

#[test]
fn table_cell_percentage_scroll_height_measures_its_minimum_before_resolving() {
    let html = "<!doctype html><section><table id=table><tr id=row><td id=cell>
        <div id=scrollport><div id=content></div></div></td></tr></table></section>";
    for (table_height, cell_height, overflow, expected) in [
        ("100%", "auto", "scroll", 100.0),
        ("150px", "auto", "auto", 150.0),
        ("auto", "50px", "auto", 100.0),
        ("100%", "auto", "hidden", 200.0),
        ("100%", "auto", "visible", 200.0),
        ("auto", "100%", "auto", 200.0),
    ] {
        let css = format!("table {{ height:{table_height}; border-spacing:0 }}
            td {{ height:{cell_height}; padding:0; vertical-align:top }}
            #scrollport {{ width:100px; height:100%; min-height:100px; overflow:{overflow} }}
            #content {{ height:200px }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let height = |id| element_box(&tree.root, &doc, id).height;
        for id in ["table", "row", "cell", "scrollport"] {
            assert_eq!(height(id), expected, "{id}: {table_height}, {cell_height}, {overflow}");
        }
        assert_eq!(height("content"), 200.0);
    }
}

#[test]
fn vertical_table_plain_text_sizes_tracks_on_logical_axes() {
    let html = "<!doctype html><table id=table><tr><td id=a>AAAA</td><td id=b>B</td></tr>
        <tr><td id=c>CCCC</td><td id=d>D</td></tr></table>";
    let doc = donnatella_html::parse(html);
    for mode in ["vertical-lr", "vertical-rl"] {
        let css = format!("table {{writing-mode:{mode};font-size:20px;line-height:20px;border-spacing:0}} td {{padding:0}}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let node = |id| element_box(&tree.root, &doc, id);
        assert_eq!((node("table").width, node("table").height), (40.0, 50.0), "{mode}");
        assert_eq!(node("b").y - node("a").y, 40.0, "{mode}");
        assert_eq!(node("a").x > node("c").x, mode == "vertical-rl");
        let run = &node("a").children[0].children[0].children[0];
        assert_eq!(run.text, "AAAA");
        assert!(run.vertical_text);
        assert_eq!(node("a").children[0].width, 20.0);
        assert_eq!(run.height, 40.0);
    }
}

#[test]
fn vertical_table_wraps_on_assigned_inline_size_without_breaking_nbsp() {
    let doc = donnatella_html::parse("<!doctype html><div id=parent>
        <table id=table><tr><td id=cell>A&nbsp;B C</td></tr></table></div>");
    for mode in ["vertical-lr", "vertical-rl"] {
        for (constraint, white_space, expected) in [
            ("#table { height:30px }", "normal", (40.0, 30.0)),
            ("#parent { height:30px }", "normal", (40.0, 30.0)),
            ("#table { height:20px }", "normal", (40.0, 30.0)),
            ("#parent { height:30px }", "nowrap", (20.0, 50.0)),
        ] {
            let css = format!("#table {{writing-mode:{mode};font-size:20px;line-height:20px;border-spacing:0}}
                td {{padding:0;white-space:{white_space}}} {constraint}");
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let table = element_box(&tree.root, &doc, "table");
            let cell = element_box(&tree.root, &doc, "cell");
            assert_eq!((table.width, table.height), expected, "{mode};{constraint};{white_space}");
            let lines = &cell.children[0].children;
            if white_space == "normal" {
                assert_eq!(lines.len(), 2);
                assert_eq!(lines[0].children.iter().map(|run| run.text.as_str()).collect::<String>(), "A\u{a0}B");
                assert_eq!(lines[1].children[0].text, "C");
                assert_eq!(lines[0].x > lines[1].x, mode == "vertical-rl");
            } else {
                assert_eq!(lines.len(), 1);
            }
        }
    }
}

#[test]
fn sideways_table_axes_follow_writing_mode_and_direction() {
    use donnatella_layout::WritingMode;
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <tr><td id=a>AAA</td><td id=b>B</td></tr><tr><td id=c>CCC</td><td>D</td></tr></table>");
    for (mode, writing_mode) in [("sideways-rl", WritingMode::SidewaysRl), ("sideways-lr", WritingMode::SidewaysLr)] {
        for direction in ["ltr", "rtl"] {
            let css = format!("table {{writing-mode:{mode}; direction:{direction}; border-spacing:0;
                font-size:20px; line-height:20px; text-orientation:upright}} td {{padding:0}}");
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let node = |id| element_box(&tree.root, &doc, id);
            let a = node("a");
            let run = &a.children[0].children[0].children[0];
            assert_eq!((node("table").width, node("table").height), (40.0, 40.0), "{mode} {direction}");
            assert_eq!(a.x > node("c").x, mode == "sideways-rl");
            assert_eq!(a.y > node("b").y, (mode == "sideways-lr") != (direction == "rtl"));
            assert!(run.vertical_text);
            assert_eq!(run.props.writing_mode, writing_mode);
        }
    }
}

#[test]
fn sideways_table_text_uses_the_alphabetic_baseline() {
    let doc = donnatella_html::parse("<!doctype html><table id=table><tr><td id=a>X</td><td>Y</td></tr></table>");
    for mode in ["sideways-lr", "sideways-rl"] {
        let css = format!("table {{writing-mode:{mode};border-spacing:0}}
            td {{padding:0;vertical-align:baseline;font-size:40px;line-height:40px}}
            #a {{font-size:20px;line-height:20px;padding-block-start:14px}}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        assert!((table.width - 40.0).abs() < 0.001, "{mode}: {}", table.width);
        assert_eq!(table.height, 30.0);
    }
}

#[test]
fn formatted_vertical_cells_preserve_runs_and_wrap_between_words() {
    let doc = donnatella_html::parse("<!doctype html><table id=table><tr>
        <td id=cell>A<mark>B</mark><strong>C</strong> D<br><em>E</em></td></tr></table>");
    for mode in ["vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        let css = format!("table {{ writing-mode:{mode};height:30px;border-spacing:0;
                font-size:20px;line-height:20px }}
            td {{padding:0}} mark {{color:red}} strong {{font-size:40px;line-height:40px}}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        let cell = element_box(&tree.root, &doc, "cell");
        let lines = &cell.children[0].children;
        assert_eq!((table.width, table.height), (80.0, 40.0), "{mode}");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].children.iter().map(|run| run.text.as_str()).collect::<String>(), "ABC");
        assert_eq!(lines[1].children[0].text, "D");
        assert_eq!(lines[2].children[0].text, "E");
        let (mark, strong) = (&lines[0].children[1], &lines[0].children[2]);
        assert_eq!((mark.width, strong.width), (20.0, 40.0));
        assert_eq!(strong.props.font.weight, 700);
        assert!(mark.props.background.is_some());
        assert_eq!((mark.props.color.r, mark.props.color.g, mark.props.color.b), (255, 0, 0));
        assert_eq!(lines[0].x > lines[1].x, matches!(mode, "vertical-rl" | "sideways-rl"));
        assert_eq!(mark.y > strong.y, mode == "sideways-lr");
        if mode.starts_with("vertical") {
            assert_eq!(mark.x + mark.width / 2.0, strong.x + strong.width / 2.0);
        }
    }
}

#[test]
fn vertical_cells_wrap_around_atomic_inlines_with_physical_dimensions() {
    let doc = donnatella_html::parse("<!doctype html><table id=table><tr><td id=cell>
        A<img id=image src=marker.png><i id=block></i>B</td></tr></table>");
    let image_id = doc.get_element_by_id("image").unwrap();
    let images = [(image_id, (30, 12))].into_iter().collect();
    for mode in ["vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        for direction in ["ltr", "rtl"] {
            let css = format!("table {{ writing-mode:{mode}; direction:{direction};
                    height:40px; border-spacing:0; font-size:20px; line-height:20px }}
                td {{padding:0}}
                i {{display:inline-block; width:34px; height:20px; box-sizing:border-box; border:2px solid}}");
            let tree = donnatella_layout::build_and_layout_with_images_vh(
                &doc, &css, 640.0, Some(480.0), &MockMetrics, &images,
            );
            let node = |id| element_box(&tree.root, &doc, id);
            let lines = &node("cell").children[0].children;
            assert_eq!(node("table").height, 40.0, "{mode} {direction}");
            assert_eq!(lines.len(), 2, "{mode} {direction}");
            let (image, block) = (node("image"), node("block"));
            assert_eq!((image.width, image.height, block.width, block.height), (30.0, 12.0, 34.0, 20.0));
            assert_eq!(image.x > block.x, matches!(mode, "vertical-rl" | "sideways-rl"));
            assert!(!image.vertical_text && !block.vertical_text);
            let line_ink = lines[0].children.iter().find(|run| run.kind == BoxKind::TextRun).unwrap();
            if direction == "ltr" {
                assert_eq!(line_ink.y > image.y, mode == "sideways-lr");
            }
            let ink_x = line_ink.x - lines[0].x;
            let img_x = image.x - lines[0].x;
            if mode.starts_with("vertical") {
                assert_eq!(ink_x + line_ink.width / 2.0, img_x + image.width / 2.0);
            }
            assert_eq!(
                donnatella_layout::hit_test(&tree.root, image.x + 15.0, image.y + 6.0),
                Some(image_id),
            );
        }
    }
}

#[test]
fn vertical_cell_keeps_orthogonal_inline_block_contents_unrotated() {
    let doc = donnatella_html::parse("<!doctype html><table><tr><td id=cell>
        A<span id=block>B C</span>D</td></tr></table>");
    for mode in ["vertical-rl", "sideways-lr"] {
        let css = format!("table {{writing-mode:{mode};border-spacing:0;font:20px/20px sans-serif}}
            td {{padding:0}} span {{display:inline-block;writing-mode:horizontal-tb;
                width:44px;height:24px;padding:2px;border:1px solid;line-height:normal}}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let block = element_box(&tree.root, &doc, "block");
        assert_eq!((block.width, block.height), (50.0, 30.0));
        fn first_text(box_node: &BoxNode) -> Option<&BoxNode> {
            if box_node.kind == BoxKind::TextRun {
                Some(box_node)
            } else {
                box_node.children.iter().find_map(first_text)
            }
        }
        let child = first_text(block).unwrap();
        assert_eq!(child.text, "B");
        assert_eq!((child.x - block.x, child.y - block.y), (3.0, 3.0));
        assert!(!child.vertical_text);
    }
}

#[test]
fn vertical_column_groups_supply_auto_track_sizes_and_repeat_spans() {
    for mode in ["vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        for direction in ["ltr", "rtl"] {
            let doc = donnatella_html::parse("<!doctype html><table id=table dir=ltr>
                <colgroup id=group><col span=2 id=default><col id=explicit></colgroup>
                <colgroup span=2 id=empty><tr><td id=a><td id=b><td id=c><td id=d><td id=e>
                </table>");
            let css = format!("table {{writing-mode:{mode};direction:{direction};width:40px;border-spacing:0}}
                td {{padding:0}}
                #group {{height:28px;background-color:green}}
                #default {{height:auto;direction:rtl}}
                #explicit {{inline-size:40px;width:90px;background-color:red}}
                #empty {{height:12px;background-color:blue}}");
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let node = |id| element_box(&tree.root, &doc, id);
            let table = node("table");
            let reverse = (mode == "sideways-lr") != (direction == "rtl");
            assert_eq!((table.width, table.height), (40.0, 120.0));
            let expected = [("a", 28.0), ("b", 28.0), ("c", 40.0), ("d", 12.0), ("e", 12.0)];
            let mut offset = 0.0;
            for (id, height) in expected {
                let cell = node(id);
                let y = if reverse { table.height - offset - height } else { offset };
                assert_eq!((cell.y - table.y, cell.height), (y, height), "{mode}, {direction}, {id}");
                offset += height;
            }
            let layers = &table.table_cell_backgrounds;
            assert_eq!(layers.len(), 5);
            assert!(layers[0].layers[0].color.is_some());
            assert!(layers[0].layers[1].color.is_none());
            assert_eq!(layers[2].layers[1].color.unwrap().r, 255);
            assert_eq!(layers[4].layers[0].color.unwrap().b, 255);
        }
    }
}

#[test]
fn vertical_fixed_tracks_use_explicit_columns_before_first_row_cells() {
    let doc = donnatella_html::parse("<!doctype html><table id=table dir=rtl>
        <colgroup style='height:25px'><col span=2><col id=explicit></colgroup><col>
        <tr><td id=a style='height:100px'><td id=b><td id=c style='height:90px'><td id=d>
        <tr><td style='height:400px'><td><td><td>
        </table>");
    let css = "table {writing-mode:vertical-rl;table-layout:fixed;height:160px;border-spacing:0}
        td {width:1.25em;padding:0} #explicit {height:30px}";
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let node = |id| element_box(&tree.root, &doc, id);
    assert_eq!((node("table").width, node("table").height), (40.0, 160.0));
    for (id, offset, height) in [("a", 60.0, 100.0), ("b", 45.0, 15.0), ("c", 15.0, 30.0), ("d", 0.0, 15.0)] {
        let cell = node(id);
        assert_eq!((cell.y - node("table").y, cell.height), (offset, height));
    }
}

#[test]
fn vertical_auto_columns_resolve_percentages_against_used_inline_extent() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <col width=80 style='height:25%'><col style='height:60px'><col style='width:44px'>
        <tr><td id=a><td id=b><td id=c></table>");
    for (inline, heights) in [
        ("", [20.0, 60.0, 0.0]),
        ("height:200px", [50.0, 60.0, 90.0]),
    ] {
        let css = format!("table {{writing-mode:sideways-lr;width:40px;border-spacing:0;{inline}}}
            td {{padding:0}}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        assert_eq!(table.height, heights.iter().sum::<f64>());
        for (id, height) in ["a", "b", "c"].into_iter().zip(heights) {
            assert_eq!(element_box(&tree.root, &doc, id).height, height, "{inline} {id}");
        }
    }
}

#[test]
fn relative_captions_move_without_changing_table_flow() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <caption id=caption>AB</caption><tr><td id=cell><div></div></td></tr>
        </table><div id=next></div>");
    for mode in ["horizontal-tb", "vertical-lr", "vertical-rl", "sideways-lr", "sideways-rl"] {
        for side in ["top", "bottom"] {
            let css = format!("body {{margin:0}}
                table {{writing-mode:{mode};border-spacing:0}}
                caption {{caption-side:{side};width:45px;height:25px}}
                td {{padding:0}} td div {{width:90px;height:45px}}");
            let initial = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let bounds = |tree: &donnatella_layout::BoxTree, id| {
                let node = element_box(&tree.root, &doc, id);
                [node.x, node.y, node.width, node.height]
            };
            let caption = bounds(&initial, "caption");
            let logical_offset = if mode == "horizontal-tb" { (32.5, 0.0) } else { (0.0, 14.0) };
            for (insets, (dx, dy)) in [
                ("left:-25px;top:11px", (-25.0, 11.0)),
                ("left:calc(25% + 10px);top:calc(20% + 5px)", logical_offset),
            ] {
                let moved_css = format!("{css} caption {{position:relative;{insets}}}");
                let moved = build_and_layout_vh(&doc, &moved_css, 640.0, Some(480.0), &MockMetrics);
                for id in ["table", "cell", "next"] {
                    assert_eq!(bounds(&moved, id), bounds(&initial, id), "{mode} {side} {id}");
                }
                assert_eq!(bounds(&moved, "caption"),
                    [caption[0] + dx, caption[1] + dy, caption[2], caption[3]],
                    "{mode} {side} {insets}");
            }
        }
    }
}

#[test]
fn relative_caption_on_empty_table_uses_the_caption_sized_wrapper() {
    let doc = donnatella_html::parse("<!doctype html><table id=table><caption id=caption></caption></table>");
    let css = "body {margin:0} caption {position:relative;width:100px;height:50px;margin-left:200px;left:-50%}";
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let table = element_box(&tree.root, &doc, "table");
    let caption = element_box(&tree.root, &doc, "caption");
    assert_eq!((table.width, table.height), (300.0, 50.0));
    assert_eq!(caption.x - table.x, 50.0);
}

#[test]
fn vertical_table_captions_follow_block_order_and_grow_the_grid_inline_size() {
    let doc = donnatella_html::parse("<!doctype html><div id=container>
        <table id=table><caption id=top>ABCD EF</caption><caption id=bottom>G</caption>
        <tr><td id=cell>H</td></tr></table><div id=next></div></div>");
    for mode in ["vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        for direction in ["ltr", "rtl"] {
            let css = format!("table {{writing-mode:{mode};direction:{direction};font-size:20px;line-height:20px;
                    table-layout:fixed;width:30px;height:28px;border-spacing:0}}
                td {{padding:0}}
                #bottom {{caption-side:bottom; width:12px;height:24px;margin:2px 3px 4px 5px}}
                #next {{height:3px}}");
            let mut tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let bounds = |tree: &donnatella_layout::BoxTree| {
                ["table", "top", "bottom", "cell", "next"].map(|id| {
                    let b = element_box(&tree.root, &doc, id);
                    [b.x, b.y, b.width, b.height]
                })
            };
            let before = bounds(&tree);
            let [[x, y, width, height], top, bottom, cell, next] = before;
            let reverse_block = matches!(mode, "vertical-rl" | "sideways-rl");
            let reverse_inline = (direction == "rtl") != (mode == "sideways-lr");
            assert_eq!([width, height], [90.0, 40.0], "{mode} {direction}");
            assert_eq!(top, [x + if reverse_block { 50.0 } else { 0.0 }, y, 40.0, 40.0]);
            assert_eq!(cell, [x + if reverse_block { 20.0 } else { 40.0 }, y, 30.0, 40.0]);
            assert_eq!(bottom, [
                x + if reverse_block { 5.0 } else { 75.0 },
                y + if reverse_inline { 12.0 } else { 2.0 },
                12.0, 24.0,
            ]);
            assert_eq!(next[1], y + height, "{mode} {direction}");
            assert_eq!(
                element_box(&tree.root, &doc, "table").table_grid_rect,
                Some([cell[0] - x, 0.0, 30.0, 40.0]),
            );
            donnatella_layout::Layout::new(&MockMetrics).run_with_viewport(&mut tree, 600.0, Some(480.0));
            let after = bounds(&tree);
            assert_eq!(after[..4], before[..4], "{mode} {direction}: relayout");
            assert_eq!(after[4][1], next[1], "{mode} {direction}: following flow");
            let caption = doc.get_element_by_id("top");
            let hit = donnatella_layout::hit_test(&tree.root, top[0] + 1.0, top[1] + 1.0);
            assert!(hit == caption || hit.and_then(|id| doc.parent(id)) == caption, "{mode} {direction}");
        }
    }
}

#[test]
fn vertical_caption_only_and_orthogonal_caption_sizes() {
    let doc = donnatella_html::parse("<!doctype html>
        <table id=empty><caption id=only>ABCD</caption></table>
        <table id=filled><caption id=orthogonal>AB CD</caption><tr><td>E</td></tr></table>");
    let css = "table {writing-mode:vertical-lr;border-spacing:0;font-size:20px;line-height:20px}
        td {padding:0} #filled {height:35px}
        #orthogonal {writing-mode:horizontal-tb}";
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let node = |id| element_box(&tree.root, &doc, id);
    assert_eq!((node("empty").width, node("empty").height), (20.0, 40.0));
    assert_eq!((node("only").width, node("only").height), (20.0, 40.0));
    assert_eq!((node("orthogonal").width, node("orthogonal").height), (50.0, 35.0));
    assert_eq!((node("filled").width, node("filled").height), (70.0, 35.0));
}

#[test]
fn vertical_table_baseline_aligns_plain_text_line_centers() {
    for mode in ["vertical-lr", "vertical-rl"] {
        for (text, table_size, second_font, lines, expected) in [
            ("X", "", "font-size:40px", 1, (44.0, 30.0)),
            ("A B C", "height:40px", "", 2,
                (if mode == "vertical-lr" { 54.0 } else { 64.0 }, 40.0)),
        ] {
            let html = format!("<!doctype html><table id=table><tr><td id=a>{text}</td><td id=b>Y</td></tr></table>");
            let doc = donnatella_html::parse(&html);
            let css = format!("table {{writing-mode:{mode};border-spacing:0;{table_size}}}
                td {{padding:0;vertical-align:baseline;font-size:20px;line-height:20px}}
                #a {{padding-left:14px}} #b {{line-height:40px;{second_font}}}");
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let node = |id| element_box(&tree.root, &doc, id);
            let first_line_center = |id| {
                let line = &node(id).children[0].children[0];
                line.x + line.width / 2.0
            };
            assert_eq!((node("table").width, node("table").height), expected, "{mode}: {text}");
            assert_eq!(node("a").children[0].children.len(), lines);
            assert_eq!(first_line_center("a"), first_line_center("b"), "{mode}: {text}");
        }
    }
}

#[test]
fn vertical_table_uses_the_first_in_flow_text_line_inside_cell_blocks() {
    for mode in ["vertical-lr", "vertical-rl", "sideways-lr", "sideways-rl"] {
        for direction in ["ltr", "rtl"] {
            for property in ["vertical-align", "align-content"] {
                let html = "<!doctype html><table id=table><tr>
                    <td id=direct>AAA<br>YYY</td>
                    <td><div id=before></div><div id=wrapped>BBB<br>ZZZ</div><div id=after>CCC</div></td>
                    </tr></table>";
                let doc = donnatella_html::parse(html);
                let css = format!("table {{writing-mode:{mode};direction:{direction};border-spacing:0}}
                    td {{padding:0;{property}:baseline;font:20px/30px monospace}}
                    #direct, #wrapped {{padding-block:4px 8px}}
                    #before {{block-size:12px}} #wrapped {{margin-block-start:6px}}");
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let node = |id| element_box(&tree.root, &doc, id);
                let table = node("table");
                assert_eq!((table.width, table.height), (120.0, 60.0), "{mode} {direction} {property}");
                let direct = &node("direct").children[0].children;
                let wrapped = &node("wrapped").children[0].children;
                assert_eq!((direct.len(), wrapped.len()), (2, 2));
                let reverse = matches!(mode, "vertical-rl" | "sideways-rl");
                let expected_first = if reverse { 68.0 } else { 22.0 };
                assert_eq!(direct[0].x - table.x, expected_first, "{mode} {direction} {property}");
                assert_eq!(direct[0].x, wrapped[0].x, "{mode} {direction} {property}");
                assert_eq!(direct[1].x, wrapped[1].x, "{mode} {direction} {property}");
                assert_eq!(node("before").width, 12.0);
                assert_eq!(node("after").width, 30.0);
            }
        }
    }
}

#[test]
fn vertical_simple_cells_align_their_synthesized_block_end_baselines() {
    let html = "<!doctype html><table id=table><tr><td id=first><div id=a></div></td>
                <td id=second><div id=b></div></td></tr></table>";
    for mode in ["vertical-lr", "vertical-rl"] {
        for property in ["vertical-align", "align-content"] {
            let css = format!("table {{ writing-mode:{mode}; border-spacing:0 }}
                td {{ {property}:baseline; padding-inline:0 }}
                #first {{ padding-block:17px 40px }} #second {{ padding-block:2px 3px }}
                #a {{ width:20px; height:40px }} #b {{ width:50px; height:40px }}");
            let doc = donnatella_html::parse(html);
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let table = element_box(&tree.root, &doc, "table");
            let a = element_box(&tree.root, &doc, "a");
            let b = element_box(&tree.root, &doc, "b");
            assert_eq!((table.width, table.height), (92.0, 80.0), "{mode}, {property}");
            let expected = if mode == "vertical-lr" { (32.0, 2.0) } else { (40.0, 40.0) };
            assert_eq!((a.x - table.x, b.x - table.x), expected, "{mode}, {property}");
        }
    }
}

#[test]
fn vertical_table_tracks_inherit_the_exact_writing_mode() {
    use donnatella_layout::WritingMode;
    for (mode, expected) in [("vertical-rl", WritingMode::VerticalRl), ("vertical-lr", WritingMode::VerticalLr)] {
        let html = "<table id=table><tbody id=group><tr id=row><td id=cell>text</td></tr></tbody></table>";
        let css = format!("table {{ writing-mode: {mode} }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        for id in ["table", "row", "cell"] {
            assert_eq!(element_box(&tree.root, &doc, id).props.writing_mode, expected, "{mode} {id}");
        }
    }
}

#[test]
fn vertical_separate_tables_place_tracks_on_physical_axes() {
    for (mode, rtl) in [("vertical-rl", false), ("vertical-lr", false), ("vertical-rl", true)] {
        let html = "<table id=table><tr><td id=a>A</td><td id=b>B</td></tr><tr><td id=c>C</td><td id=d>D</td></tr></table>";
        let css = format!("table {{ writing-mode: {mode}; direction: {}; border-spacing: 0 }} td {{ width: 20px; height: 30px; padding: 0 }}", if rtl { "rtl" } else { "ltr" });
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
        assert_eq!((a.width, a.height), (20.0, 30.0));
        assert_eq!(a.x, b.x, "{mode} {rtl}: row x");
        assert_eq!(c.x, d.x, "{mode} {rtl}: row x");
        assert_eq!(a.y, c.y, "{mode} {rtl}: column y");
        assert_eq!(b.y, d.y, "{mode} {rtl}: column y");
        assert_eq!(a.y > b.y, rtl, "{mode} {rtl}: inline direction");
        assert_eq!(a.x > c.x, mode == "vertical-rl", "{mode} {rtl}: block direction");
        let table = element_box(&tree.root, &doc, "table");
        assert_eq!((table.width, table.height), (40.0, 60.0));
    }
}

#[test]
fn vertical_auto_tables_use_row_block_size_before_cyclic_cell_percentages() {
    let html = "<!doctype html><table id=table><tr id=first><td id=a></td></tr>
                <tr id=second><td id=b><div id=content></div></td></tr></table>";
    for mode in ["vertical-lr", "vertical-rl"] {
        let css = format!("table {{ writing-mode:{mode}; height:100px; border-spacing:0 }}
            #first {{ width:50px }} #second {{ block-size:20px }}
            td {{ padding:0 }} #a {{ width:100% }} #b {{ block-size:25% }}
            #content {{ width:35px; height:10px }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let rect = |id| {
            let node = element_box(&tree.root, &doc, id);
            (node.width, node.height)
        };
        assert_eq!(rect("table"), (85.0, 100.0), "{mode}");
        assert_eq!(rect("first"), (50.0, 100.0), "{mode}");
        assert_eq!(rect("a"), rect("first"), "{mode}");
        assert_eq!(rect("second"), (35.0, 100.0), "{mode}");
        assert_eq!(rect("b"), rect("second"), "{mode}");
        let first = element_box(&tree.root, &doc, "first");
        let second = element_box(&tree.root, &doc, "second");
        assert_eq!(first.y, second.y, "{mode}");
        assert_eq!(first.x < second.x, mode == "vertical-lr", "{mode}");
    }
}

#[test]
fn vertical_tables_resolve_definite_sizes_on_their_logical_axes() {
    let doc = donnatella_html::parse("<!doctype html><div id=wrapper><table id=table><tr>
        <td id=cell><div id=content></div></td></tr></table></div>");
    for mode in ["vertical-lr", "vertical-rl"] {
        for (table, cell, content, expected) in [
            ("width:50px", "width:100px", "width:20px", [108.0, 8.0, 20.0, 0.0]),
            ("block-size:50px;inline-size:80px", "block-size:100px", "block-size:20px",
                [108.0, 80.0, 20.0, 72.0]),
            ("height:50px", "height:100px", "height:20px", [8.0, 50.0, 0.0, 20.0]),
            ("inline-size:50px", "inline-size:100px", "inline-size:80px", [8.0, 88.0, 0.0, 80.0]),
            ("max-inline-size:50px", "inline-size:100px", "inline-size:20px", [8.0, 50.0, 0.0, 20.0]),
        ] {
            for position in ["static", "absolute"] {
                let css = format!("
                    #wrapper {{ position:relative; width:200px; height:200px }}
                    #table {{ writing-mode:{mode}; position:{position}; right:0; bottom:0; {table} }}
                    #cell {{ border:1px solid green; {cell} }}
                    #content {{ {content} }}
                ");
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let node = |id| element_box(&tree.root, &doc, id);
                let table_box = node("table");
                let content_box = node("content");
                assert_eq!([table_box.width, table_box.height, content_box.width, content_box.height],
                    expected, "{mode}, {position}, {table}");
                assert_eq!([node("cell").width, node("cell").height],
                    [table_box.width - 4.0, table_box.height - 4.0]);
                if position == "absolute" {
                    assert_eq!([table_box.x + table_box.width, table_box.y + table_box.height],
                        [node("wrapper").x + 200.0, node("wrapper").y + 200.0]);
                }
            }
        }
    }
}

#[test]
fn definite_vertical_inline_size_distributes_space_above_content_minimums() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <tr><td colspan=2><div style='height:35px'></div></td></tr>
        <tr><td id=first style='height:100px'><div style='height:20px'></div></td>
            <td id=second style='height:50px'><div style='height:30px'></div></td></tr></table>");
    let css = "#table { writing-mode:vertical-rl; height:100px } td {border:1px solid green}";
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let node = |id| element_box(&tree.root, &doc, id);
    assert_eq!(node("table").height, 100.0);
    assert!((node("first").height - 52.8).abs() < 0.001);
    assert!((node("second").height - 41.2).abs() < 0.001);
}

#[test]
fn vertical_fixed_layout_uses_first_row_inline_hints_and_spacing() {
    let html = "<!doctype html><table id=table><tr><td id=a colspan=2></td><td id=b></td></tr>
                <tr><td id=c></td><td id=d></td><td id=e></td></tr></table>";
    for (mode, direction) in [("vertical-rl", "ltr"), ("vertical-lr", "rtl")] {
        let css = format!("table {{ writing-mode:{mode}; direction:{direction}; table-layout:fixed;
                                  height:150px; border-spacing:4px 2px }}
            tr {{ block-size:50px }} td {{ padding:0 }}
            #a {{ inline-size:52px }} #b {{ height:25% }} #c, #d, #e {{ height:200px }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let node = |id| element_box(&tree.root, &doc, id);
        let table = node("table");
        assert_eq!((table.width, table.height), (106.0, 150.0), "{mode}");
        assert_eq!(node("a").height, 104.5, "{mode}");
        assert_eq!(node("b").height, 33.5, "{mode}");
        assert_eq!(node("c").height, 50.25, "{mode}");
        assert_eq!(node("d").height, 50.25, "{mode}");
        assert_eq!(node("e").height, 33.5, "{mode}");
        assert_eq!(node("c").y > node("e").y, direction == "rtl", "{mode}");
        assert_eq!(node("a").x > node("c").x, mode == "vertical-rl", "{mode}");
    }
}

#[test]
fn vertical_fixed_layout_with_auto_inline_size_uses_automatic_tracks() {
    let html = "<!doctype html><table id=table><tr><td id=a></td></tr><tr><td id=b></td></tr></table>";
    let css = "table { writing-mode:vertical-lr; table-layout:fixed; width:100px; border-spacing:0 }
               td { width:50px; padding:0 } #a { height:15px } #b { height:40px }";
    assert_eq!(geometry(html, css, "table"), (100.0, 40.0));
    assert_eq!(geometry(html, css, "a"), (50.0, 40.0));
}

#[test]
fn vertical_fixed_layout_keeps_wide_internal_collapsed_borders_outside_track_sizing() {
    let html = "<!doctype html><table id=table><tr><td id=a></td><td id=b></td></tr>
                <tr><td></td><td></td></tr></table>";
    let css = "table { writing-mode:vertical-rl; table-layout:fixed; height:20px; border-collapse:collapse }
               tr { width:50px } td { padding:0 } td:first-child { border-bottom:100px solid green }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let table = element_box(&tree.root, &doc, "table");
    let a = element_box(&tree.root, &doc, "a");
    let b = element_box(&tree.root, &doc, "b");
    assert_eq!((table.width, table.height), (100.0, 20.0));
    assert_eq!((a.height, b.height), (10.0, 10.0));
    let [line] = table.collapsed_borders.as_slice() else { panic!("expected one internal edge") };
    assert!(line.horizontal);
    assert_eq!((line.start, line.end, line.center, line.width), (0.0, 100.0, 10.0, 100.0));
}

#[test]
fn vertical_fixed_grid_sizes_tracks_from_physical_cell_dimensions() {
    let html = "<table id=table><tr><td id=a>A</td><td id=b>B</td></tr><tr><td id=c>C</td><td id=d>D</td></tr></table>";
    let css = "table { writing-mode: vertical-rl; border-spacing: 3px 5px; border: 1px solid; padding: 2px }
               td { padding: 0 } #a { width:20px; height:30px } #b { width:40px; height:40px }
               #c { width:10px; height:50px } #d { width:30px; height:20px }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let table = element_box(&tree.root, &doc, "table");
    let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
    assert_eq!((table.width, table.height), (91.0, 105.0));
    assert_eq!((a.width, b.width, c.width, d.width), (40.0, 40.0, 30.0, 30.0));
    assert_eq!((a.height, b.height, c.height, d.height), (50.0, 40.0, 50.0, 40.0));
    assert_eq!(a.x, c.x + c.width + 5.0);
    assert_eq!(b.y, a.y + a.height + 3.0);
    assert_eq!((c.x - table.x, a.y - table.y), (8.0, 6.0));
}

#[test]
fn vertical_inline_table_reserves_its_physical_size() {
    let html = "<span>before</span><table id=table><tr><td id=a>A</td><td id=b>B</td></tr><tr><td id=c>C</td><td>D</td></tr></table><span id=after>after</span>";
    let css = "table { display:inline-table; vertical-align:top; writing-mode:vertical-rl; border-spacing:0 } td { width:20px; height:30px; padding:0 } #after { display:inline-block }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let table = element_box(&tree.root, &doc, "table");
    let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
    assert_eq!((table.width, table.height), (40.0, 60.0));
    assert_eq!(a.x, b.x);
    assert!(a.x > c.x);
    assert!(a.y < b.y);
    assert!(element_box(&tree.root, &doc, "after").x >= table.x + table.width);
}

#[test]
fn vertical_fixed_grid_respects_cell_box_sizing() {
    for (sizing, expected) in [("content-box", (30.0, 40.0)), ("border-box", (20.0, 30.0))] {
        let html = "<table><tr><td id=a>A</td></tr></table>";
        let css = format!("table {{ writing-mode:vertical-lr; border-spacing:0 }} td {{ width:20px; height:30px; padding:3px; border:2px solid; box-sizing:{sizing}; line-height:10px }}");
        assert_eq!(geometry(html, &css, "a"), expected, "{sizing}");
    }
}

#[test]
fn vertical_row_and_group_backgrounds_use_physical_track_areas() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <col style='background-color:green'><col>
        <tbody style='background:linear-gradient(to right, red, blue)'>
          <tr id=group><td id=a><td id=b>
          <tr id=row style='background:linear-gradient(to bottom, yellow, purple)'><td id=c><td>
        </tbody></table>");
    for (mode, direction) in [("vertical-rl", "ltr"), ("vertical-lr", "rtl"), ("sideways-lr", "ltr")] {
        let css = format!("table {{writing-mode:{mode};direction:{direction};border-spacing:0}}
            td {{width:20px;height:30px;padding:0}}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let node = |id| element_box(&tree.root, &doc, id);
        let table = node("table");
        assert_eq!((table.width, table.height), (40.0, 60.0), "{mode} {direction}");
        assert_eq!(node("a").x, node("b").x);
        assert_eq!(node("a").x > node("c").x, mode == "vertical-rl");
        assert_eq!(node("a").y > node("b").y, direction == "rtl" || mode == "sideways-lr");
        let [a, _, c, _] = table.table_cell_backgrounds.as_slice() else { panic!("four originating cells") };
        assert!(a.layers[1].color.is_some());
        assert_eq!(a.layers[2].image.as_ref().unwrap().area, [0.0, 0.0, 40.0, 60.0]);
        assert_eq!(c.layers[3].image.as_ref().unwrap().area, [node("c").x - table.x, 0.0, 20.0, 60.0]);
    }
}

#[test]
fn vertical_table_group_widths_distribute_on_the_block_axis() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <tfoot><tr id=footer><td></tfoot>
        <tbody><tr id=fixed><td><tr id=free><td></tbody>
        <thead><tr id=header><td></thead></table>");
    for mode in ["vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        let css = format!("table {{writing-mode:{mode};border-spacing:0}}
            td {{height:24px;padding:0}}
            thead {{block-size:24px}} tfoot {{width:22px}} tbody {{width:80px}}
            #fixed {{width:28px}}");
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let node = |id| element_box(&tree.root, &doc, id);
        let table = node("table");
        assert_eq!((table.width, table.height), (126.0, 24.0), "{mode}");
        let reverse = matches!(mode, "vertical-rl" | "sideways-rl");
        let mut start = 0.0;
        for (id, width) in [("header", 24.0), ("fixed", 28.0), ("free", 52.0), ("footer", 22.0)] {
            let x = if reverse { table.width - start - width } else { start };
            assert_eq!((node(id).x - table.x, node(id).width), (x, width), "{mode} {id}");
            start += width;
        }
    }
}

#[test]
fn vertical_table_block_budget_resolves_row_percentages_and_relative_offsets() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <tbody><tr id=a><td id=cell><tr id=b><td></tbody>
        <tbody><tr id=c><td></tbody></table>");
    let css = "table {writing-mode:sideways-lr;width:160px;border-spacing:0}
        td {height:40px;padding:0} #a {width:25%;position:relative;left:4px}
        #b {width:30px} tbody:first-child {position:relative;top:5px}";
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let node = |id| element_box(&tree.root, &doc, id);
    let table = node("table");
    assert_eq!((table.width, table.height), (160.0, 40.0));
    let bounds = |id| {
        let b = node(id);
        (b.x - table.x, b.y - table.y, b.width)
    };
    let first = 160.0 * 40.0 / 70.0;
    let a = bounds("a");
    let b = bounds("b");
    assert_eq!((a.0, a.1, b.1), (4.0, 5.0, 5.0));
    assert!((a.2 - first).abs() < 0.01 && (b.0 - first).abs() < 0.01);
    assert!((b.2 - (160.0 - first)).abs() < 0.01);
    assert_eq!(bounds("cell"), bounds("a"));
    assert_eq!(bounds("c"), (160.0, 0.0, 0.0));
}

#[test]
fn vertical_tables_compact_collapsed_tracks_and_clip_spans_on_physical_axes() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <col><col style='visibility:collapse'><col>
        <tr><td id=start><td id=column><td id=end>
        <tr style='visibility:collapse'><td id=row><td><td>
        <tr><td id=span colspan=3><div id=ink></div>
        </table>");
    for mode in ["vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        for direction in ["ltr", "rtl"] {
            for borders in ["separate", "collapse"] {
                let css = format!("table {{writing-mode:{mode};direction:{direction};
                        border-collapse:{borders};border-spacing:3px 7px}}
                    td {{width:20px;height:28px;padding:0}}
                    #ink {{width:10px;height:95px}}");
                let mut tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let geometry = |tree: &donnatella_layout::BoxTree| {
                    ["table", "start", "end", "span", "ink"].map(|id| {
                        let b = element_box(&tree.root, &doc, id);
                        [b.x, b.y, b.width, b.height]
                    })
                };
                let before = geometry(&tree);
                let [table, start, end, span, ink] = before;
                assert_eq!(table[2], if borders == "collapse" { 40.0 } else { 61.0 });
                assert_eq!(span[2], 20.0);
                assert!(span[3] < ink[3]);
                assert_eq!(start[0] > span[0], matches!(mode, "vertical-rl" | "sideways-rl"));
                let reverse_inline = (direction == "rtl") != (mode == "sideways-lr");
                assert_eq!(start[1] > end[1], reverse_inline);
                let start_edge = |b: [f64; 4]| b[1] + if reverse_inline { b[3] } else { 0.0 };
                assert!((start_edge(span) - start_edge(ink)).abs() < 0.01);
                for id in ["row", "column"] {
                    assert!(element_box(&tree.root, &doc, id).table_cell_fully_collapsed);
                }
                assert!(element_box(&tree.root, &doc, "span").table_cell_clip);
                let out = if reverse_inline { span[1] - 1.0 } else { span[1] + span[3] + 1.0 };
                assert_ne!(donnatella_layout::hit_test_visible_overflow(&tree.root, ink[0] + 2.0, out),
                    doc.get_element_by_id("ink"));
                donnatella_layout::Layout::new(&MockMetrics).run_with_viewport(&mut tree, 600.0, Some(480.0));
                assert_eq!(geometry(&tree), before, "{mode} {direction} {borders}");
            }
        }
    }
}

#[test]
fn collapsed_tracks_use_definite_cell_inline_minimums() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <col><col><col style='visibility:collapse'><col>
        <tr><td id=first><td id=second><td id=column><td id=last>
        <tr><td id=span colspan=2 rowspan=2><td><td>
        <tr style='visibility:collapse'><td><td id=row>
        <tr><td><td><td id=clipped colspan=2>
        </table>");
    for mode in ["horizontal-tb", "vertical-rl", "vertical-lr", "sideways-rl", "sideways-lr"] {
        for direction in ["ltr", "rtl"] {
            for (borders, table_size, span_size, track_size) in [
                ("separate", 112.0, 70.0, 34.0),
                ("collapse", 100.0, 66.0, 33.0),
            ] {
                let css = format!("table {{writing-mode:{mode};direction:{direction};border-collapse:{borders}}}
                    table,td {{border:1px solid;block-size:32px;min-inline-size:32px;white-space:nowrap;padding:0}}");
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let node = |id| element_box(&tree.root, &doc, id);
                let table = node("table");
                assert_eq!((table.width, table.height), (table_size, table_size),
                    "{mode} {direction} {borders}");
                let reverse_inline = (mode == "sideways-lr") != (direction == "rtl");
                let span = node("span");
                let clipped = node("clipped");
                if mode == "horizontal-tb" {
                    assert_eq!((span.width, span.height), (span_size, track_size));
                    assert_eq!((clipped.width, clipped.height), (track_size, track_size));
                    assert_eq!(node("first").x > node("last").x, reverse_inline);
                } else {
                    assert_eq!((span.width, span.height), (track_size, span_size));
                    assert_eq!((clipped.width, clipped.height), (track_size, track_size));
                    assert_eq!(node("first").y > node("last").y, reverse_inline);
                }
                assert!(span.table_cell_clip);
                assert!(clipped.table_cell_clip);
                assert!(node("row").table_cell_fully_collapsed);
                assert!(node("column").table_cell_fully_collapsed);
            }
        }
    }
}

#[test]
fn vertical_auto_table_cell_inline_limits_preserve_offsets_and_minimums() {
    for (sizing, minimum, maximum, expected) in [
        ("content-box", 0, 25, 31.0),
        ("content-box", 36, 25, 42.0),
        ("border-box", 36, 25, 36.0),
    ] {
        let css = format!("table {{writing-mode:vertical-lr;border-spacing:0}}
            td {{width:20px;height:48px;min-height:{minimum}px;max-height:{maximum}px;
                box-sizing:{sizing};border:1px solid;padding:2px}}");
        assert_eq!(geometry("<!doctype html><table><tr><td id=cell></table>", &css, "cell").1, expected);
    }
    let css = "table {writing-mode:vertical-lr;border-spacing:0}
        td {max-inline-size:10px;font-size:20px;line-height:20px;border:1px solid;padding:2px}";
    assert_eq!(geometry("<!doctype html><table><tr><td id=cell>AAAA</table>", css, "cell").1, 46.0);
}

#[test]
fn vertical_table_group_collapse_keeps_explicit_visibility_and_uncovered_tracks() {
    let doc = donnatella_html::parse("<!doctype html><table id=table>
        <colgroup style='visibility:collapse'><col style='visibility:visible'><col></colgroup><col>
        <thead style='visibility:collapse'><tr style='visibility:visible'><td id=header><td><td></thead>
        <tbody><tr><td id=a><td id=b><td id=c></tbody>
        </table>");
    let css = "table {writing-mode:vertical-rl;border-spacing:0} td {width:20px;height:28px;padding:0}";
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let node = |id| element_box(&tree.root, &doc, id);
    assert_eq!((node("table").width, node("table").height), (20.0, 56.0));
    assert!(node("header").table_cell_fully_collapsed);
    assert!(!node("a").table_cell_fully_collapsed);
    assert!(node("b").table_cell_fully_collapsed);
    assert!(!node("c").table_cell_fully_collapsed);
}

#[test]
fn vertical_collapsed_rows_use_physical_block_boundaries() {
    for mode in ["vertical-rl", "vertical-lr"] {
        let html = "<table id=table><tr><td id=a></td><td id=b></td></tr><tr><td id=c></td><td id=d></td></tr></table>";
        let css = format!("table {{ writing-mode:{mode}; border-collapse:collapse; border-style:hidden }} tr {{ border-left:2px solid; border-right:2px solid }} td {{ width:20px; height:30px; padding:0 }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
        assert_eq!(a.x, b.x, "{mode}: row shares x");
        assert_eq!(c.x, d.x, "{mode}: row shares x");
        assert_eq!(a.y, c.y, "{mode}: column shares y");
        assert!(a.y < b.y, "{mode}: inline progression");
        assert_eq!(a.x > c.x, mode == "vertical-rl", "{mode}: block progression");
        assert_eq!((table.width, table.height), (42.0, 60.0), "{mode}: winning half-borders participate in sizing");
        let lines: Vec<_> = table.collapsed_borders.iter().collect();
        assert_eq!(lines.len(), 1, "{mode}: only the inner boundary paints");
        assert!(!lines[0].horizontal, "{mode}: row boundary is vertical");
        assert_eq!(lines[0].width, 2.0);
        assert_eq!(lines[0].center, 21.0);
    }
}

#[test]
fn vertical_collapsed_cell_border_competes_with_row_border() {
    for (mode, side) in [("vertical-rl", "left"), ("vertical-lr", "right")] {
        let html = "<table id=table><tr><td id=a></td><td></td></tr><tr><td></td><td></td></tr></table>";
        let css = format!("table {{ writing-mode:{mode}; border-collapse:collapse; border-style:hidden }} tr {{ border-left:2px solid red; border-right:2px solid red }} td {{ width:20px; height:30px; padding:0 }} #a {{ border-{side}:3px solid blue }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        let mut lines: Vec<_> = table.collapsed_borders.iter().filter(|line| !line.horizontal).collect();
        lines.sort_by(|a, b| a.start.total_cmp(&b.start));
        assert_eq!(lines.len(), 2, "{mode}: per-cell border conflict");
        assert_eq!((lines[0].width, lines[1].width), (3.0, 2.0), "{mode}: cell wins only its segment");
        assert_eq!(lines[0].color, donnatella_css::Color { r: 0, g: 0, b: 255, a: 1.0 });
        assert_eq!(lines[1].color, donnatella_css::Color { r: 255, g: 0, b: 0, a: 1.0 });
    }
}

#[test]
fn vertical_collapsed_rtl_tracks_and_conflicts_follow_logical_direction() {
    for mode in ["vertical-rl", "vertical-lr"] {
        let html = "<table id=table><tr><td id=a></td><td id=b></td></tr><tr><td id=c></td><td id=d></td></tr></table>";
        let css = format!("table {{ writing-mode:{mode}; direction:rtl; border-collapse:collapse; border-style:hidden }} td {{ width:20px; height:30px; padding:0 }} #a {{ border-top:4px solid blue }} #b {{ border-bottom:4px solid red }} #b, #d {{ height:50px }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
        assert_eq!(a.x, b.x, "{mode}: row shares x");
        assert_eq!(c.x, d.x, "{mode}: row shares x");
        assert_eq!(a.y, c.y, "{mode}: first column shares y");
        assert!(a.y > b.y, "{mode}: RTL columns advance upward");
        assert_eq!(a.x > c.x, mode == "vertical-rl", "{mode}: block direction");
        assert_eq!((table.width, table.height), (40.0, 84.0));
        assert_eq!((a.height, b.height), (32.0, 52.0));
        let lines: Vec<_> = table.collapsed_borders.iter().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].horizontal);
        assert_eq!(lines[0].width, 4.0);
        assert_eq!(lines[0].center, 52.0, "{mode}: border follows the physical upper track");
        assert_eq!(lines[0].color, donnatella_css::Color { r: 0, g: 0, b: 255, a: 1.0 }, "{mode}: first logical column wins an equal conflict");
    }
}

#[test]
fn vertical_collapsed_rtl_places_missing_cells_in_the_logical_first_column() {
    let html = "<table><tr><td id=a>A</td></tr><tr><td id=b>B</td><td id=c>C</td></tr></table>";
    let css = "table { writing-mode:vertical-rl; direction:rtl; border-collapse:collapse } td { width:20px; height:30px; padding:0 }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
    assert_eq!(a.y, b.y);
    assert!(a.y > c.y);
    assert!(a.x > b.x);
}

#[test]
fn vertical_fixed_tracks_place_spans_on_logical_axes() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for direction in ["ltr", "rtl"] {
            for collapse in ["separate", "collapse"] {
                let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:{collapse}; border-spacing:0 }} td {{ width:20px; height:30px; padding:0 }}");
                let html = "<table id=table><tbody><tr><td id=a rowspan=2>A</td><td id=b>B</td></tr><tr><td id=c>C</td></tr></tbody></table>";
                let doc = donnatella_html::parse(html);
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
                assert_eq!((a.width, a.height), (40.0, 30.0), "rowspan {mode} {direction} {collapse}");
                assert_eq!(b.y, c.y, "occupied column {mode} {direction} {collapse}");
                assert_eq!((a.y > b.y), direction == "rtl", "inline progression");
                assert_eq!((b.x > c.x), mode == "vertical-rl", "block progression");
                let html = "<table id=table><tbody><tr><td id=a colspan=2>A</td></tr><tr><td id=b>B</td><td id=c>C</td></tr></tbody></table>";
                let doc = donnatella_html::parse(html);
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
                assert_eq!((a.width, a.height), (20.0, 60.0), "colspan {mode} {direction} {collapse}");
                assert_eq!(b.x, c.x, "second row shares x");
                assert_eq!((b.y > c.y), direction == "rtl", "inline progression");
                assert_eq!((a.x > b.x), mode == "vertical-rl", "block progression");
            }
        }
    }
}

#[test]
fn vertical_collapsed_spans_suppress_internal_borders() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for direction in ["ltr", "rtl"] {
            let html = "<table id=table><tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=c></td></tr></table>";
            let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:collapse; border-style:hidden }} tr {{ border-left:2px solid; border-right:2px solid }} td {{ width:20px; height:30px; padding:0 }}");
            let doc = donnatella_html::parse(html);
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let table = element_box(&tree.root, &doc, "table");
            let b = element_box(&tree.root, &doc, "b");
            let lines: Vec<_> = table.collapsed_borders.iter().filter(|line| !line.horizontal).collect();
            assert_eq!(lines.len(), 1, "rowspan {mode} {direction}");
            assert_eq!((lines[0].start, lines[0].end), (b.y - table.y, b.y + b.height - table.y), "rowspan does not paint through the spanning cell");

            let html = "<table id=table><tr><td id=a colspan=2></td></tr><tr><td id=b></td><td id=c></td></tr></table>";
            let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:collapse; border-style:hidden }} td {{ width:20px; height:30px; padding:0; border-top:2px solid; border-bottom:2px solid }}");
            let doc = donnatella_html::parse(html);
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let table = element_box(&tree.root, &doc, "table");
            let b = element_box(&tree.root, &doc, "b");
            let lines: Vec<_> = table.collapsed_borders.iter().filter(|line| line.horizontal).collect();
            assert_eq!(lines.len(), 1, "colspan {mode} {direction}");
            assert_eq!((lines[0].start, lines[0].end), (b.x - table.x, b.x + b.width - table.x), "colspan does not paint through the spanning cell");
        }
    }
}

#[test]
fn vertical_rowspan_zero_stops_at_its_row_group() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for collapse in ["separate", "collapse"] {
            let html = "<table><tbody><tr><td id=a rowspan=0>A</td><td id=b>B</td></tr><tr><td id=c>C</td></tr></tbody><tbody><tr><td id=d>D</td><td id=e>E</td></tr></tbody></table>";
            let css = format!("table {{ writing-mode:{mode}; border-collapse:{collapse}; border-spacing:0 }} td {{ width:20px; height:30px; padding:0 }}");
            let doc = donnatella_html::parse(html);
            let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
            let (a, b, c, d, e) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"), element_box(&tree.root, &doc, "e"));
            assert_eq!((a.width, a.height), (40.0, 30.0), "{mode} {collapse}");
            assert_eq!(a.y, d.y, "the next group starts with an unoccupied first column");
            assert_eq!(b.y, c.y);
            assert_eq!(b.y, e.y);
            if mode == "vertical-rl" { assert!(d.x + d.width <= a.x); }
            else { assert!(d.x >= a.x + a.width); }
        }
    }
}

#[test]
fn vertical_span_growth_preserves_collapsed_table_borders() {
    for (html, extra) in [
        ("<table id=table><tr><td id=span rowspan=2></td><td></td></tr><tr><td></td></tr></table>", "#span { width:200px }"),
        ("<table id=table><tr><td id=span colspan=2></td></tr><tr><td></td><td></td></tr></table>", "#span { height:200px }"),
    ] {
        let css = format!("table {{ writing-mode:vertical-rl; border-collapse:collapse; border:4px solid }} td {{ width:20px; height:30px; padding:0 }} {extra}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "table");
        assert_eq!(table.props.border_width, [donnatella_css::Length::Px(2.0); 4]);
        assert!(table.collapsed_borders.iter().all(|line| line.width == 4.0));
        assert!(!table.collapsed_borders.is_empty());
    }
}

#[test]
fn vertical_separate_spans_include_internal_border_spacing() {
    let css = "table { writing-mode:vertical-rl; border-collapse:separate; border-spacing:3px 5px } td { width:20px; height:30px; padding:0 }";
    for (html, expected) in [
        ("<table><tr><td id=a rowspan=2>A</td><td>B</td></tr><tr><td>C</td></tr></table>", (45.0, 30.0)),
        ("<table><tr><td id=a colspan=2>A</td></tr><tr><td>B</td><td>C</td></tr></table>", (20.0, 63.0)),
    ] {
        assert_eq!(geometry(html, css, "a"), expected);
    }
}

#[test]
fn vertical_spans_grow_definite_tracks_proportionally() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for direction in ["ltr", "rtl"] {
            for collapse in ["separate", "collapse"] {
                let base = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:{collapse}; border-spacing:0 }} td {{ width:20px; height:20px; padding:0 }}");
                let doc = donnatella_html::parse("<table id=t><tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=c></td></tr></table>");
                let css = format!("{base} #a {{ width:100px }} #c {{ width:40px }}");
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
                assert!((a.width - 100.0).abs() < 0.01, "rowspan {mode} {direction} {collapse}");
                assert!((b.width - 100.0 / 3.0).abs() < 0.01);
                assert!((c.width - 200.0 / 3.0).abs() < 0.01);
                assert_eq!(b.y, c.y);
                assert_eq!(b.x > c.x, mode == "vertical-rl");

                let doc = donnatella_html::parse("<table id=t><tr><td id=a colspan=2></td></tr><tr><td id=b></td><td id=c></td></tr></table>");
                let css = format!("{base} #a {{ height:100px }} #c {{ height:40px }}");
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
                assert!((a.height - 100.0).abs() < 0.01, "colspan {mode} {direction} {collapse}");
                assert!((b.height - 100.0 / 3.0).abs() < 0.01);
                assert!((c.height - 200.0 / 3.0).abs() < 0.01);
                assert_eq!(b.x, c.x);
                assert_eq!(b.y > c.y, direction == "rtl");
            }
        }
    }
}

#[test]
fn vertical_spans_distribute_empty_tracks_by_axis() {
    let css = "table { writing-mode:vertical-rl; border-spacing:0 } td { width:0; height:20px; padding:0 } #a { width:100px }";
    let html = "<table><tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=c></td></tr></table>";
    assert_eq!(geometry(html, css, "b").0, 0.0);
    assert_eq!(geometry(html, css, "c").0, 100.0);
    let css = "table { writing-mode:vertical-rl; border-spacing:0 } td { width:20px; height:0; padding:0 } #a { height:100px }";
    let html = "<table><tr><td id=a colspan=2></td></tr><tr><td id=b></td><td id=c></td></tr></table>";
    assert_eq!(geometry(html, css, "b").1, 50.0);
    assert_eq!(geometry(html, css, "c").1, 50.0);
}

#[test]
fn vertical_shorter_row_span_followed_by_longer_preserves_constraints() {
    let html = "<table><tr><td id=a rowspan=2></td><td id=x rowspan=3></td><td id=b></td></tr><tr><td id=c></td></tr><tr><td id=d></td></tr></table>";
    let css = "table { writing-mode:vertical-rl; border-spacing:0 } td { width:20px; height:30px; padding:0 } #a { width:100px } #x { width:150px } #c { width:40px } #d { width:60px }";
    assert!((geometry(html, css, "b").0 - 100.0 / 3.0).abs() < 0.01);
    assert!((geometry(html, css, "c").0 - 200.0 / 3.0).abs() < 0.01);
    assert_eq!(geometry(html, css, "d").0, 60.0);
    assert_eq!(geometry(html, css, "x").0, 160.0);
}

#[test]
fn vertical_span_growth_counts_collapsed_border_halves() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for direction in ["ltr", "rtl"] {
            let base = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:collapse }} td {{ width:20px; height:20px; padding:0; border:2px solid }}");
            let html = "<table id=t><tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=c></td></tr></table>";
            let doc = donnatella_html::parse(html);
            let tree = build_and_layout_vh(&doc, &format!("{base} #a {{ width:100px }} #c {{ width:40px }}"), 640.0, Some(480.0), &MockMetrics);
            let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
            assert!((a.width - 102.0).abs() < 0.01);
            assert!((b.width - 102.0 * 22.0 / 64.0).abs() < 0.01);
            assert!((c.width - 102.0 * 42.0 / 64.0).abs() < 0.01);
            let table = element_box(&tree.root, &doc, "t");
            assert_eq!(table.width, 104.0);
            assert!(table.collapsed_borders.iter().any(|line| line.width == 2.0));

            let html = "<table id=t><tr><td id=a colspan=2></td></tr><tr><td id=b></td><td id=c></td></tr></table>";
            let doc = donnatella_html::parse(html);
            let tree = build_and_layout_vh(&doc, &format!("{base} #a {{ height:100px }} #c {{ height:40px }}"), 640.0, Some(480.0), &MockMetrics);
            let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
            assert!((a.height - 102.0).abs() < 0.01);
            assert!((b.height - 102.0 * 22.0 / 64.0).abs() < 0.01);
            assert!((c.height - 102.0 * 42.0 / 64.0).abs() < 0.01);
            let table = element_box(&tree.root, &doc, "t");
            assert_eq!(table.height, 104.0);
            assert!(table.collapsed_borders.iter().any(|line| line.width == 2.0));
        }
    }
}

#[test]
fn vertical_equal_spans_follow_each_axis_distribution() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for direction in ["ltr", "rtl"] {
            for collapse in ["separate", "collapse"] {
                let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:{collapse}; border-spacing:0 }} td {{ width:20px; height:20px; padding:0 }}");
                let html = "<table><tr><td id=a colspan=2></td><td></td></tr><tr><td></td><td id=x colspan=2></td></tr><tr><td id=b></td><td id=c></td><td id=d></td></tr></table>";
                let col_css = format!("{css} #a, #x {{ height:100px }}");
                for id in ["b", "c", "d"] {
                    assert_eq!(geometry(html, &col_css, id).1, 50.0, "column {id} {mode} {direction} {collapse}");
                }
                let html = "<table><tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=x rowspan=2></td><td id=c></td></tr><tr><td id=d></td></tr></table>";
                let row_css = format!("{css} #a, #x {{ width:100px }}");
                assert!((geometry(html, &row_css, "b").0 - 50.0).abs() < 0.01);
                assert!((geometry(html, &row_css, "c").0 - 500.0 / 7.0).abs() < 0.01);
                assert!((geometry(html, &row_css, "d").0 - 200.0 / 7.0).abs() < 0.01);
            }
        }
    }
}

#[test]
fn vertical_span_growth_accounts_for_internal_spacing() {
    let css = "table { writing-mode:vertical-rl; border-spacing:3px 5px } td { width:20px; height:20px; padding:0 }";
    let html = "<table><tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=c></td></tr></table>";
    let row_css = format!("{css} #a {{ width:100px }} #c {{ width:40px }}");
    assert!((geometry(html, &row_css, "a").0 - 100.0).abs() < 0.01);
    assert!((geometry(html, &row_css, "b").0 - 95.0 / 3.0).abs() < 0.01);
    assert!((geometry(html, &row_css, "c").0 - 190.0 / 3.0).abs() < 0.01);
    let html = "<table><tr><td id=a colspan=2></td></tr><tr><td id=b></td><td id=c></td></tr></table>";
    let col_css = format!("{css} #a {{ height:100px }} #c {{ height:40px }}");
    assert!((geometry(html, &col_css, "a").1 - 100.0).abs() < 0.01);
    assert!((geometry(html, &col_css, "b").1 - 97.0 / 3.0).abs() < 0.01);
    assert!((geometry(html, &col_css, "c").1 - 194.0 / 3.0).abs() < 0.01);
}

#[test]
fn vertical_row_spans_grow_tracks_in_row_and_cell_order() {
    let html = "<table><tr><td id=x rowspan=3></td><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=c></td></tr><tr><td id=d></td></tr></table>";
    let css = "table { writing-mode:vertical-rl; border-spacing:0 } td { width:20px; height:30px; padding:0 } #a { width:100px } #x { width:150px } #c { width:40px } #d { width:60px }";
    assert!((geometry(html, css, "b").0 - 100.0 / 3.0).abs() < 0.01);
    assert!((geometry(html, css, "c").0 - 200.0 / 3.0).abs() < 0.01);
    assert_eq!(geometry(html, css, "d").0, 75.0);
    assert_eq!(geometry(html, css, "x").0, 175.0);
}

#[test]
fn vertical_empty_cells_support_automatic_physical_dimensions() {
    for mode in ["vertical-rl", "vertical-lr"] {
        for direction in ["ltr", "rtl"] {
            for collapse in ["separate", "collapse"] {
                let html = "<table id=t><tr><td id=a></td><td id=b></td></tr><tr><td id=c></td><td id=d></td></tr></table>";
                let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:{collapse}; border-spacing:0 }} td {{ width:auto; height:auto; padding:0 }} #a {{ width:20px }} #b {{ height:30px }} #c {{ width:40px; height:50px }}");
                let doc = donnatella_html::parse(html);
                let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
                let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
                assert_eq!((a.width, a.height), (20.0, 50.0), "{mode} {direction} {collapse}");
                assert_eq!((b.width, b.height), (20.0, 30.0));
                assert_eq!((c.width, c.height), (40.0, 50.0));
                assert_eq!((d.width, d.height), (40.0, 30.0));
                assert_eq!(a.x, b.x); assert_eq!(c.x, d.x);
                assert_eq!(a.y, c.y); assert_eq!(b.y, d.y);
                assert_eq!(a.x > c.x, mode == "vertical-rl");
                assert_eq!(a.y > b.y, direction == "rtl");
                assert_eq!(geometry(html, &css, "t"), (60.0, 80.0));
            }
        }
    }
}

#[test]
fn vertical_cells_size_to_single_fixed_block_children() {
    let html = "<table id=t><tr><td id=a><div id=ca></div></td><td id=b><div id=cb></div></td></tr><tr><td id=c><div id=cc></div></td><td id=d><div id=cd></div></td></tr></table>";
    for (mode, direction) in [("vertical-rl", "ltr"), ("vertical-lr", "rtl")] {
        let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-spacing:0 }} td {{ padding:0 }} #ca {{ width:20px; height:30px }} #cb {{ width:40px; height:50px }} #cc {{ width:30px; height:40px }} #cd {{ width:10px; height:20px }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "t");
        let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
        assert_eq!((table.width, table.height), (70.0, 90.0));
        assert_eq!((a.width, a.height), (40.0, 40.0));
        assert_eq!((b.width, b.height), (40.0, 50.0));
        assert_eq!((c.width, c.height), (30.0, 40.0));
        assert_eq!((d.width, d.height), (30.0, 50.0));
        let (ca, cb, cc, cd) = (element_box(&tree.root, &doc, "ca"), element_box(&tree.root, &doc, "cb"), element_box(&tree.root, &doc, "cc"), element_box(&tree.root, &doc, "cd"));
        assert_eq!((ca.x - a.x, cb.x - b.x, cc.x - c.x, cd.x - d.x), (10.0, 0.0, 0.0, 10.0));
        assert_eq!(ca.y - a.y, if direction == "rtl" { 10.0 } else { 0.0 });
        assert_eq!(cd.y - d.y, if direction == "rtl" { 30.0 } else { 0.0 });
    }
}


#[test]
fn vertical_empty_auto_cells_account_for_padding_and_borders() {
    let html = "<table id=t><tr><td id=a></td><td id=b></td></tr><tr><td id=c></td><td id=d></td></tr></table>";
    for (collapse, table_size) in [("separate", (16.0, 16.0)), ("collapse", (14.0, 14.0))] {
        let css = format!("table {{ writing-mode:vertical-rl; border-collapse:{collapse}; border-spacing:0 }} td {{ padding:2px; border:2px solid }}");
        assert_eq!(geometry(html, &css, "t"), table_size, "{collapse}");
        assert_eq!(geometry(html, &css, "a"), if collapse == "collapse" { (6.0, 6.0) } else { (8.0, 8.0) });
    }
}

#[test]
fn vertical_intrinsic_spanning_block_grows_existing_tracks() {
    let html = "<table id=t><tr><td id=a colspan=2><div id=content></div></td></tr><tr><td id=b></td><td id=c></td></tr></table>";
    let css = "table { writing-mode:vertical-rl; border-spacing:0 } td { padding:0 } #content { width:100px; height:100px } #b { width:20px; height:30px } #c { width:20px; height:40px }";
    let doc = donnatella_html::parse(html);
    let tree = build_and_layout_vh(&doc, css, 640.0, Some(480.0), &MockMetrics);
    let (a, b, c) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"));
    assert_eq!((a.width, a.height), (100.0, 100.0));
    assert!((b.height - 300.0 / 7.0).abs() < 0.01);
    assert!((c.height - 400.0 / 7.0).abs() < 0.01);
    assert_eq!(geometry(html, css, "t"), (120.0, 100.0));
}

#[test]
fn vertical_intrinsic_cells_preserve_mixed_authored_sizes() {
    let html = "<table id=t><tr><td id=a><div id=ca></div></td><td id=b><div id=cb></div></td></tr><tr><td id=c><div id=cc></div></td><td id=d><div id=cd></div></td></tr></table>";
    for (mode, direction) in [("vertical-rl", "ltr"), ("vertical-lr", "rtl")] {
        let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-spacing:0 }} td {{ padding:0 }} #a {{ width:50px }} #b {{ height:70px }} #c {{ width:40px; height:50px }} #ca {{ width:20px; height:30px }} #cb {{ width:40px; height:50px }} #cc {{ width:30px; height:40px }} #cd {{ width:10px; height:20px }}");
        let doc = donnatella_html::parse(html);
        let tree = build_and_layout_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics);
        let table = element_box(&tree.root, &doc, "t");
        assert_eq!((table.width, table.height), (90.0, 120.0));
        for (cell_id, child_id, expected) in [("a", "ca", 15.0), ("b", "cb", 5.0), ("c", "cc", 5.0), ("d", "cd", 15.0)] {
            let cell = element_box(&tree.root, &doc, cell_id);
            let child = element_box(&tree.root, &doc, child_id);
            assert_eq!(child.x - cell.x, expected, "{mode} {direction} {cell_id}");
        }
    }
}

#[test]
fn vertical_auto_cells_use_intrinsic_block_images() {
    let html = "<table id=t><tr><td id=a><img id=ia src=a.png></td><td id=b><img id=ib src=b.png></td></tr><tr><td id=c><img id=ic src=c.png></td><td id=d><img id=id src=d.png></td></tr></table>";
    for (mode, direction) in [("vertical-rl", "ltr"), ("vertical-lr", "rtl")] {
        for collapse in ["separate", "collapse"] {
            let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:{collapse}; border-spacing:0 }} td {{ padding:0 }} img {{ display:block }}");
            let doc = donnatella_html::parse(html);
            let sizes = [("ia", (20, 30)), ("ib", (40, 50)), ("ic", (30, 40)), ("id", (10, 5))].into_iter().map(|(id, size)| (doc.get_element_by_id(id).unwrap(), size)).collect();
            let mut tree = donnatella_layout::build_and_layout_with_images_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics, &sizes);
            let table = element_box(&tree.root, &doc, "t");
            let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
            let (ia, ib, ic, id) = (element_box(&tree.root, &doc, "ia"), element_box(&tree.root, &doc, "ib"), element_box(&tree.root, &doc, "ic"), element_box(&tree.root, &doc, "id"));
            assert_eq!((table.width, table.height), (70.0, 90.0), "{mode} {direction} {collapse}");
            assert_eq!((a.width, a.height, b.width, b.height), (40.0, 40.0, 40.0, 50.0));
            assert_eq!((c.width, c.height, d.width, d.height), (30.0, 40.0, 30.0, 50.0));
            assert_eq!((ia.x - a.x, ib.x - b.x, ic.x - c.x, id.x - d.x), (10.0, 0.0, 0.0, 10.0));
            assert_eq!(ia.y - a.y, if direction == "rtl" { 10.0 } else { 0.0 });
            assert_eq!(id.y - d.y, if direction == "rtl" { 45.0 } else { 0.0 });
            assert_eq!((id.width, id.height), (10.0, 5.0));
            for image_id in ["ia", "ib", "ic", "id"] {
                let image = element_box(&tree.root, &doc, image_id);
                assert_eq!(donnatella_layout::hit_test(&tree.root, image.x + image.width / 2.0, image.y + image.height / 2.0), doc.get_element_by_id(image_id), "{mode} {direction} {collapse}: hit {image_id}");
            }
            let before: Vec<_> = ["a", "b", "c", "d", "ia", "ib", "ic", "id"].into_iter().map(|name| {
                let node = element_box(&tree.root, &doc, name);
                (node.x, node.y, node.width, node.height)
            }).collect();
            donnatella_layout::Layout::new(&MockMetrics).run_with_viewport(&mut tree, 640.0, Some(480.0));
            let after: Vec<_> = ["a", "b", "c", "d", "ia", "ib", "ic", "id"].into_iter().map(|name| {
                let node = element_box(&tree.root, &doc, name);
                (node.x, node.y, node.width, node.height)
            }).collect();
            assert_eq!(after, before, "{mode} {direction} {collapse}: relayout geometry");
            donnatella_layout::Layout::new(&MockMetrics).run_with_viewport(&mut tree, 320.0, Some(480.0));
            let resized: Vec<_> = ["a", "b", "c", "d", "ia", "ib", "ic", "id"].into_iter().map(|name| {
                let node = element_box(&tree.root, &doc, name);
                (node.x, node.y, node.width, node.height)
            }).collect();
            assert_eq!(resized, before, "{mode} {direction} {collapse}: viewport resize");
            for image_id in ["ia", "ib", "ic", "id"] {
                let image = element_box(&tree.root, &doc, image_id);
                assert_eq!(donnatella_layout::hit_test(&tree.root, image.x + image.width / 2.0, image.y + image.height / 2.0), doc.get_element_by_id(image_id), "{mode} {direction} {collapse}: relayout hit {image_id}");
            }
        }
    }
}

#[test]
fn vertical_auto_cell_uses_authored_image_size_and_intrinsic_ratio() {
    let html = "<table id=t><tr><td id=c><img id=i src=image.png></td></tr></table>";
    let css = "table { writing-mode:vertical-rl; border-spacing:0 } td { padding:0 } img { display:block; width:20px; height:auto }";
    let doc = donnatella_html::parse(html);
    let image = doc.get_element_by_id("i").unwrap();
    let sizes = [(image, (40, 20))].into_iter().collect();
    let tree = donnatella_layout::build_and_layout_with_images_vh(&doc, css, 640.0, Some(480.0), &MockMetrics, &sizes);
    let (table, cell, img) = (element_box(&tree.root, &doc, "t"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "i"));
    assert_eq!((table.width, table.height), (20.0, 10.0));
    assert_eq!((cell.width, cell.height), (20.0, 10.0));
    assert_eq!((img.width, img.height), (20.0, 10.0));
    assert_eq!(donnatella_layout::hit_test(&tree.root, img.x + 10.0, img.y + 5.0), Some(image));
}

#[test]
fn vertical_intrinsic_block_image_span_grows_tracks() {
    let html = "<table id=t><tr><td id=a colspan=2><img id=i src=image.png></td></tr><tr><td id=b></td><td id=c></td></tr></table>";
    for direction in ["ltr", "rtl"] {
        for collapse in ["separate", "collapse"] {
            let css = format!("table {{ writing-mode:vertical-rl; direction:{direction}; border-collapse:{collapse}; border-spacing:0 }} td {{ padding:0 }} img {{ display:block }} #b {{ width:20px; height:30px }} #c {{ width:20px; height:40px }}");
            let doc = donnatella_html::parse(html);
            let image_id = doc.get_element_by_id("i").unwrap();
            let sizes = [(image_id, (100, 100))].into_iter().collect();
            let tree = donnatella_layout::build_and_layout_with_images_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics, &sizes);
            let (table, span, b, c, image) = (element_box(&tree.root, &doc, "t"), element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "i"));
            assert_eq!((table.width, table.height, span.width, span.height), (120.0, 100.0, 100.0, 100.0));
            assert!((b.height - 300.0 / 7.0).abs() < 0.01);
            assert!((c.height - 400.0 / 7.0).abs() < 0.01);
            assert_eq!((image.x, image.y), (span.x, span.y));
            assert_eq!(donnatella_layout::hit_test(&tree.root, image.x + 50.0, image.y + 50.0), Some(image_id));
        }
    }
}

#[test]
fn vertical_auto_cells_use_zero_line_height_inline_images() {
    let html = "<table id=t><tr><td id=a><img id=ia src=a.png></td><td id=b><img id=ib src=b.png></td></tr><tr><td id=c><img id=ic src=c.png></td><td id=d><img id=id src=d.png></td></tr></table>";
    for (mode, direction) in [("vertical-rl", "ltr"), ("vertical-lr", "rtl")] {
        for collapse in ["separate", "collapse"] {
            let css = format!("table {{ writing-mode:{mode}; direction:{direction}; border-collapse:{collapse}; border-spacing:0 }} td {{ padding:0; line-height:0 }} img {{ display:inline }}");
            let doc = donnatella_html::parse(html);
            let sizes = [("ia", (20, 30)), ("ib", (40, 50)), ("ic", (30, 40)), ("id", (10, 5))].into_iter().map(|(id, size)| (doc.get_element_by_id(id).unwrap(), size)).collect();
            let mut tree = donnatella_layout::build_and_layout_with_images_vh(&doc, &css, 640.0, Some(480.0), &MockMetrics, &sizes);
            let table = element_box(&tree.root, &doc, "t");
            let (a, b, c, d) = (element_box(&tree.root, &doc, "a"), element_box(&tree.root, &doc, "b"), element_box(&tree.root, &doc, "c"), element_box(&tree.root, &doc, "d"));
            let (ia, ib, ic, id) = (element_box(&tree.root, &doc, "ia"), element_box(&tree.root, &doc, "ib"), element_box(&tree.root, &doc, "ic"), element_box(&tree.root, &doc, "id"));
            assert_eq!((table.width, table.height), (70.0, 90.0), "{mode} {direction} {collapse}");
            assert_eq!((a.width, a.height, b.width, b.height), (40.0, 40.0, 40.0, 50.0));
            assert_eq!((c.width, c.height, d.width, d.height), (30.0, 40.0, 30.0, 50.0));
            assert_eq!((ia.x - a.x, ib.x - b.x, ic.x - c.x, id.x - d.x), (10.0, 0.0, 0.0, 10.0));
            assert_eq!(ia.y - a.y, if direction == "rtl" { 10.0 } else { 0.0 });
            assert_eq!(id.y - d.y, if direction == "rtl" { 45.0 } else { 0.0 });
            for image_id in ["ia", "ib", "ic", "id"] {
                let image = element_box(&tree.root, &doc, image_id);
                assert_eq!(donnatella_layout::hit_test(&tree.root, image.x + image.width / 2.0, image.y + image.height / 2.0), doc.get_element_by_id(image_id));
            }
            let before: Vec<_> = ["a", "b", "c", "d", "ia", "ib", "ic", "id"].into_iter().map(|name| {
                let node = element_box(&tree.root, &doc, name); (node.x, node.y, node.width, node.height)
            }).collect();
            donnatella_layout::Layout::new(&MockMetrics).run_with_viewport(&mut tree, 320.0, Some(480.0));
            let after: Vec<_> = ["a", "b", "c", "d", "ia", "ib", "ic", "id"].into_iter().map(|name| {
                let node = element_box(&tree.root, &doc, name); (node.x, node.y, node.width, node.height)
            }).collect();
            assert_eq!(after, before, "{mode} {direction} {collapse}: relayout");
        }
    }
}

#[test]
fn fit_content_width_bounds_use_unconstrained_content_and_minimum_precedence() {
    let doc = donnatella_html::parse(concat!(
        "<!doctype html><main><div id=minimum><i></i> <i></i></div>",
        "<div id=maximum><i></i> <i></i></div><div id=conflict><i></i> <i></i></div></main>",
        "<section><div id=child><i></i> <i></i></div></section>",
    ));
    let css = "
        main {width:200px}
        i {display:inline-block;width:60px}
        main > div, #child {font-size:0}
        #minimum {width:10px; min-inline-size:fit-content(50%); max-width:70px}
        #maximum {width:200px; min-width:110px; max-inline-size:fit-content(50%)}
        #conflict {width:20px; min-width:fit-content(100px); max-width:fit-content(70px)}
        section {width:min-content}
        #child {width:10px; min-width:fit-content(50%)}
    ";
    let tree = donnatella_layout::build_and_layout(&doc, css, 400.0, &MockMetrics);
    for (id, expected) in [("minimum", 100.0), ("maximum", 110.0), ("conflict", 100.0), ("child", 60.0)] {
        assert_eq!(element_box(&tree.root, &doc, id).width, expected, "{id}");
    }
}

#[test]
fn table_fit_content_width_bounds_size_cells_and_the_grid() {
    let doc = donnatella_html::parse(concat!(
        "<!doctype html><table id=t><tr><td id=cell colspan=2><i></i> <i></i> <i></i></td></tr>",
        "<tr><td></td><td></td></tr></table>",
        "<table id=limited><tr><td><i></i> <i></i> <i></i></td></tr></table>",
    ));
    let css = "
        table {border-spacing:0;font-size:0}
        td {padding:0}
        i {display:inline-block;width:50px}
        #t {width:0}
        #cell {min-width:fit-content(120px); max-width:fit-content(20px)}
        #limited {width:200px; max-width:fit-content(120px)}
    ";
    let tree = donnatella_layout::build_and_layout(&doc, css, 400.0, &MockMetrics);
    for id in ["t", "cell", "limited"] {
        assert_eq!(element_box(&tree.root, &doc, id).width, 120.0, "{id}");
    }
}
