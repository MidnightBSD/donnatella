use donnatella_dom::Document;
use donnatella_layout::{BoxNode, BoxTree, MockMetrics};

fn find_box<'a>(node: &'a BoxNode, doc: &Document, id: &str) -> Option<&'a BoxNode> {
    let element = doc.get_element_by_id(id)?;
    if node.element == Some(element) {
        return Some(node);
    }
    node.children.iter().find_map(|child| find_box(child, doc, id))
}

fn geometry<'a>(tree: &'a BoxTree, doc: &Document, id: &str) -> (f64, f64, f64, f64) {
    let b = find_box(&tree.root, doc, id).unwrap_or_else(|| panic!("missing box #{id}"));
    (b.x, b.y, b.width, b.height)
}

fn layout(html: &str, css: &str) -> (Document, BoxTree) {
    let doc = donnatella_html::parse(html);
    let tree = donnatella_layout::build_and_layout(&doc, css, 800.0, &MockMetrics);
    (doc, tree)
}

#[test]
fn fixed_column_and_row_tracks_are_inherited() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=a>A</div><div id=b>B</div><div id=c>C</div></div></div></body>",
        r#"
        #parent { display: grid; width: 600px; grid-template-columns: 100px 200px 300px;
                  grid-template-rows: 50px 60px; }
        #sub { display: grid; grid-template-columns: subgrid; grid-template-rows: subgrid;
               grid-column: 2 / span 2; grid-row: 1 / span 2; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "sub"), (108.0, 8.0, 500.0, 110.0));
    assert_eq!(geometry(&tree, &doc, "a"), (108.0, 8.0, 200.0, 50.0));
    assert_eq!(geometry(&tree, &doc, "b"), (308.0, 8.0, 300.0, 50.0));
    assert_eq!(geometry(&tree, &doc, "c"), (108.0, 58.0, 200.0, 60.0));
}

#[test]
fn nested_subgrid_inherits_through_multiple_levels() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=nested><div id=item>X</div></div></div></div></body>",
        r#"
        #parent { display: grid; width: 600px; grid-template-columns: 100px 200px 300px;
                  grid-template-rows: 50px; }
        #sub, #nested { display: grid; grid-template-columns: subgrid; }
        #sub { grid-column: 1 / span 3; }
        #nested { grid-column: 2 / span 2; }
        #item { grid-column: 2; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "sub").2, 600.0);
    assert_eq!(geometry(&tree, &doc, "nested"), (108.0, 8.0, 500.0, 19.2));
    assert_eq!(geometry(&tree, &doc, "item"), (308.0, 8.0, 300.0, 19.2));
}

#[test]
fn subgrid_without_a_parent_uses_no_explicit_tracks() {
    let (doc, tree) = layout(
        "<body><div id=grid><div id=a></div><div id=b></div></div></body>",
        r#"
        #grid { display: grid; grid-template-columns: subgrid; grid-auto-columns: 40px;
                grid-auto-flow: column; width: 300px; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "a"), (8.0, 8.0, 40.0, 0.0));
    assert_eq!(geometry(&tree, &doc, "b"), (48.0, 8.0, 40.0, 0.0));
}

#[test]
fn fixed_name_repeats_determine_automatic_span() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=item>X</div></div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: repeat(4, 100px); grid-template-rows: 50px; }
        #sub { display: grid; grid-template-columns: subgrid [a] repeat(2, [b] [c]); }
        #item { grid-column: b 2 / c 2; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "sub"), (8.0, 8.0, 400.0, 50.0));
    assert_eq!(geometry(&tree, &doc, "item"), (308.0, 8.0, 100.0, 19.2));
}

#[test]
fn auto_fill_name_repeats_allow_zero_multiple_and_partial_patterns() {
    let (doc, tree) = layout(
        "<body><div id=parent>
           <div id=zero class=sub><div id=zero-item></div></div>
           <div id=multiple class=sub><div id=multiple-item></div></div>
           <div id=partial class=sub><div id=partial-item></div></div>
         </div></body>",
        r#"
        #parent { display: grid; grid-template-columns: repeat(12, 100px);
                  grid-template-rows: repeat(3, 50px); }
        .sub { display: grid; grid-template-rows: 50px; grid-column: 1 / span 4; }
        #zero { grid-row: 1; grid-template-columns: subgrid [x] [x] [x] [x] repeat(auto-fill, [y] [z]); }
        #multiple { grid-row: 2; grid-template-columns: subgrid repeat(auto-fill, [x] [y]) [z]; }
        #partial { grid-row: 3; grid-template-columns: subgrid repeat(auto-fill, [x] [y]); }
        #zero-item { grid-column: y -1; }
        #multiple-item { grid-column: x 2 / y 2; }
        #partial-item { grid-column: x -1; }
        "#,
    );
    // Zero complete patterns: the missing negative occurrence clamps to the first track.
    assert_eq!(geometry(&tree, &doc, "zero-item"), (8.0, 8.0, 100.0, 50.0));
    // Two complete [x] [y] patterns followed by [z].
    assert_eq!(geometry(&tree, &doc, "multiple-item"), (208.0, 58.0, 100.0, 50.0));
    // Two complete patterns plus an empty trailing line; the last explicit x is line 2.
    assert_eq!(geometry(&tree, &doc, "partial-item"), (208.0, 108.0, 100.0, 50.0));
}

#[test]
fn signed_names_and_start_span_resolve_end_first() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub>
           <div id=second></div><div id=start-span></div>
         </div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: [a] 100px [a] 200px [a] 300px [a];
                  grid-template-rows: 50px; }
        #sub { display: grid; grid-template-columns: subgrid; grid-column: 1 / span 3;
               grid-template-rows: 20px 20px; }
        #second { grid-row: 1; grid-column: a 2 / a 3; }
        #start-span { grid-row: 2; grid-column: span a 2 / a -1; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "second"), (108.0, 8.0, 200.0, 20.0));
    assert_eq!(geometry(&tree, &doc, "start-span"), (108.0, 28.0, 500.0, 20.0));
}

#[test]
fn clamped_items_record_occupancy_before_auto_placement() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=first></div><div id=second></div></div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: 100px; grid-template-rows: 50px; }
        #sub { display: grid; grid-template-columns: subgrid; grid-auto-rows: 20px; }
        #first { grid-row: 1; grid-column: missing 2; }
        "#,
    );
    let first = geometry(&tree, &doc, "first");
    let second = geometry(&tree, &doc, "second");
    assert_eq!(first, (8.0, 8.0, 100.0, 20.0));
    assert_eq!(second, (8.0, 28.0, 100.0, 20.0));
}

#[test]
fn named_areas_are_recomputed_for_partial_overlap_and_suffixes() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub>
           <div id=a></div><div id=b></div><div id=suffix></div>
         </div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: repeat(4, 100px); grid-template-rows: 50px;
                  grid-template-areas: "a a b b"; }
        #sub { display: grid; grid-template-columns: subgrid; grid-column: 2 / span 3;
               grid-template-rows: repeat(3, 20px); }
        #a { grid-row: 1; grid-column: a; }
        #b { grid-row: 2; grid-column: b; }
        #suffix { grid-row: 3; grid-column: a-start / b-end; }
        "#,
    );
    // Area a only overlaps the first local track; b covers the final two.
    assert_eq!(geometry(&tree, &doc, "a"), (108.0, 8.0, 100.0, 20.0));
    assert_eq!(geometry(&tree, &doc, "b"), (208.0, 28.0, 200.0, 20.0));
    assert_eq!(geometry(&tree, &doc, "suffix"), (108.0, 48.0, 300.0, 20.0));
}

#[test]
fn area_names_ending_in_end_keep_exact_suffix_meaning() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=item></div></div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: 100px 100px; grid-template-rows: 50px;
                  grid-template-areas: "x-end x-end"; }
        #sub { display: grid; grid-template-columns: subgrid; grid-column: 1 / span 2; }
        #item { grid-column: x-end-start / x-end-end; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "item"), (8.0, 8.0, 200.0, 0.0));
}

#[test]
fn grid_shorthand_feeds_subgrid_inheritance() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=item>X</div></div></div></body>",
        r#"
        #parent { display: grid; grid: 50px / [a] 100px [a] 200px [a]; }
        #sub { display: grid; grid: auto / subgrid; grid-column: 1 / span 2; }
        #item { grid-column: a 2; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "sub"), (8.0, 8.0, 300.0, 50.0));
    assert_eq!(geometry(&tree, &doc, "item"), (108.0, 8.0, 200.0, 19.2));
}

#[test]
fn used_zero_gaps_do_not_disable_inheritance() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=item>X</div></div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: 100px 200px; grid-template-rows: 50px 60px; }
        #sub { display: grid; grid-template-columns: subgrid; grid-template-rows: subgrid;
               grid-column: 1 / span 2; grid-row: 1 / span 2;
               column-gap: 0%; row-gap: 0em; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "sub"), (8.0, 8.0, 300.0, 110.0));
    assert_eq!(geometry(&tree, &doc, "item"), (8.0, 8.0, 100.0, 50.0));
}

#[test]
fn css_wide_placement_keywords_remain_automatic() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=first></div><div id=second></div></div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: 100px 200px; grid-template-rows: 50px; }
        #sub { display: grid; grid-template-columns: subgrid; grid-column: 1 / span 2;
               grid-template-rows: 20px 20px; }
        #first { grid-column: 2; }
        #second { grid-column: initial; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "first"), (108.0, 8.0, 200.0, 20.0));
    assert_eq!(geometry(&tree, &doc, "second"), (8.0, 8.0, 100.0, 20.0));
}

#[test]
fn hypothetical_overflow_is_clamped_after_auto_placement() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=first></div><div id=second></div></div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: 100px; grid-template-rows: 20px; }
        #sub { display: grid; grid-template-columns: subgrid; grid-template-rows: 20px 20px; }
        #first { grid-row: 1; grid-column: 1; }
        #second { grid-row: 1; }
        "#,
    );
    // Firefox also places the second item in hypothetical column 2 and then
    // clamps it onto column 1. This is distinct from occupancy for the next item.
    assert_eq!(geometry(&tree, &doc, "first"), (8.0, 8.0, 100.0, 20.0));
    assert_eq!(geometry(&tree, &doc, "second"), (8.0, 8.0, 100.0, 20.0));
}

#[test]
fn subgrid_contents_size_automatic_parent_rows() {
    // Two cards whose titles and texts line up, whichever is the tallest.
    let (doc, tree) = layout(
        "<body><div id=parent>
           <div class=card><div id=a1 style='height:20px'></div><div id=a2 style='height:50px'></div></div>
           <div class=card><div id=b1 style='height:40px'></div><div id=b2 style='height:10px'></div></div>
           <div id=after></div>
         </div></body>",
        r#"
        #parent { display: grid; width: 300px; grid-template-columns: 1fr 1fr; row-gap: 10px; }
        .card { display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "a1").1, 13.0);
    // The first row is 5 + 40 high, and the gap follows.
    assert_eq!(geometry(&tree, &doc, "a2").1, 8.0 + 45.0 + 10.0);
    assert_eq!(geometry(&tree, &doc, "b2").1, 8.0 + 45.0 + 10.0);
    // The second row is 50 + 5 high.
    assert_eq!(geometry(&tree, &doc, "after").1, 8.0 + 45.0 + 10.0 + 55.0 + 10.0);
}

#[test]
fn subgrid_gaps_and_edges_adjust_the_tracks() {
    let (doc, tree) = layout(
        "<body><div id=parent><div id=sub><div id=a></div><div id=b></div></div></div></body>",
        r#"
        #parent { display: grid; grid-template-columns: 100px 100px; column-gap: 20px; }
        #sub { display: grid; grid-column: span 2; grid-template-columns: subgrid; grid-template-rows: 10px;
               column-gap: 40px; padding: 0 5px; }
        "#,
    );
    // Each track gives up 10px next to the wider gap and 5px of padding.
    assert_eq!(geometry(&tree, &doc, "a"), (13.0, 8.0, 85.0, 10.0));
    assert_eq!(geometry(&tree, &doc, "b"), (138.0, 8.0, 85.0, 10.0));
}

#[test]
fn spanning_items_and_grids_contribute_their_width() {
    let (doc, tree) = layout(
        "<body><div id=grid><div id=wide></div><div id=a></div><div id=b></div></div></body>",
        r#"
        #grid { display: inline-grid; grid-template-columns: auto 50px; column-gap: 10px; }
        #wide { grid-column: span 2; width: 200px; height: 10px; }
        #a, #b { height: 10px; }
        "#,
    );
    assert_eq!(geometry(&tree, &doc, "grid").2, 200.0);
    assert_eq!(geometry(&tree, &doc, "a").2, 140.0);
    assert_eq!(geometry(&tree, &doc, "b").0, 158.0);
}

#[test]
fn spans_repeats_and_legacy_gaps_work_without_a_subgrid() {
    let (doc, tree) = layout(
        "<body><div id=grid><div id=wide></div><div id=next></div></div></body>",
        r#"
        #grid { display: grid; width: 230px; grid-gap: 10px; grid-auto-rows: 10px;
                grid-template-columns: repeat(auto-fill, 20px 40px); }
        #wide { grid-column: span 2; }
        "#,
    );
    // Three repetitions of 20 + 10 + 40 + 10 do not fit, two do.
    assert_eq!(geometry(&tree, &doc, "wide"), (8.0, 8.0, 70.0, 10.0));
    assert_eq!(geometry(&tree, &doc, "next"), (88.0, 8.0, 20.0, 10.0));
}
