use donnatella_dom::Document;
use donnatella_html::{parse, parse_with_mode, ParserMode};
use donnatella_layout::{build_and_layout, BoxNode, MockMetrics};

fn element_box<'a>(doc: &Document, root: &'a BoxNode, id: &str) -> &'a BoxNode {
    fn find(node: &BoxNode, id: u32) -> Option<&BoxNode> {
        if node.element == Some(id) {
            Some(node)
        } else {
            node.children.iter().find_map(|child| find(child, id))
        }
    }

    let node = doc
        .get_element_by_id(id)
        .unwrap_or_else(|| panic!("missing element {id}"));
    find(root, node).unwrap_or_else(|| panic!("missing box for {id}"))
}

#[test]
fn zero_and_positive_rowspans_stay_inside_their_row_group() {
    let doc = parse(
        r#"<table>
            <thead>
                <tr id="head-first"><th id="zero" rowspan="0">A</th><th id="long" rowspan="9">B</th><th id="right">C</th></tr>
                <tr id="head-second"><th id="head-tail">D</th></tr>
            </thead>
            <tbody><tr><td id="body-first">1</td><td id="body-second">2</td><td>3</td></tr></tbody>
        </table>"#,
    );
    let table = build_and_layout(&doc, "table { border-spacing: 0 }", 800.0, &MockMetrics);
    let get = |id| element_box(&doc, &table.root, id);
    let height = get("head-first").height + get("head-second").height;
    assert_eq!(get("zero").height, height);
    assert_eq!(get("long").height, height);
    assert_eq!(get("head-tail").x, get("right").x);
    assert_eq!(get("body-first").x, get("zero").x);
    assert_eq!(get("body-second").x, get("long").x);
}

#[test]
fn table_item_keeps_row_groups_when_grid_lays_it_out_again() {
    let doc = parse(
        r#"<div class="grid"><table>
            <tbody>
                <tr id="first"><td id="zero" rowspan="0">A</td><td>B</td></tr>
                <tr id="second"><td>C</td></tr>
            </tbody>
            <tbody><tr><td id="other">D</td><td>E</td></tr></tbody>
        </table></div>"#,
    );
    let css = ".grid { display: grid; grid-template-columns: 100px } table { border-spacing: 0 }";
    let table = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let get = |id| element_box(&doc, &table.root, id);
    assert_eq!(get("zero").height, get("first").height + get("second").height);
    assert_eq!(get("other").x, get("zero").x);
}

#[test]
fn rowspan_zero_starts_at_its_cell_and_uses_html_integer_parsing() {
    let doc = parse(
        r#"<table>
            <tbody>
                <tr id="first"><td>first</td><td>left</td></tr>
                <tr id="second"><td id="span" rowspan=" +0 remainder">span</td><td id="right">R</td></tr>
                <tr id="third"><td id="last">last</td></tr>
            </tbody>
        </table>"#,
    );
    let table = build_and_layout(&doc, "table { border-spacing: 0 }", 800.0, &MockMetrics);
    let get = |id| element_box(&doc, &table.root, id);
    assert_eq!(get("span").y, get("second").y);
    assert_eq!(
        get("span").height,
        get("second").height + get("third").height
    );
    assert_eq!(get("last").x, get("right").x);
}

#[test]
fn table_cell_spans_use_html_bounds_and_invalid_values() {
    let doc = parse(
        r#"<table><tr>
            <th id="large" colspan="9999999999999999999999" rowspan="9999999999999999999999">A</th>
            <td id="zero" colspan="0" rowspan="-0">B</td>
            <td id="negative" colspan="-8" rowspan="-8">C</td>
            <td id="invalid" colspan="bogus" rowspan="bogus">D</td>
            <td id="prefix" colspan=" +3 remainder" rowspan=" +3 remainder">E</td>
        </tr></table>"#,
    );
    let table = build_and_layout(&doc, "", 800.0, &MockMetrics);
    let spans = |id| {
        let cell = element_box(&doc, &table.root, id);
        (cell.colspan, cell.rowspan)
    };
    assert_eq!(spans("large"), (1000, 65534));
    assert_eq!(spans("zero"), (1, 0));
    assert_eq!(spans("negative"), (1, 1));
    assert_eq!(spans("invalid"), (1, 1));
    assert_eq!(spans("prefix"), (3, 3));
}

#[test]
fn early_legacy_footer_lays_out_last_without_changing_dom_order() {
    let html = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"
        "http://www.w3.org/TR/html4/loose.dtd">
        <table id="table">
            <caption id="caption">Caption</caption>
            <thead><tr id="head"><th>Heading</th></tr></thead>
            <tfoot><tr id="foot"><td>Footer</td></tr></tfoot>
            <tbody><tr id="body"><td>Body</td></tr></tbody>
        </table>"#;
    for mode in [ParserMode::Html4, ParserMode::Html5] {
        let doc = parse_with_mode(html, mode);
        let table = build_and_layout(&doc, "", 800.0, &MockMetrics);
        let get = |id| element_box(&doc, &table.root, id);
        assert!(get("caption").y < get("head").y);
        assert!(get("head").y < get("body").y);
        assert!(get("body").y < get("foot").y);
        let table_element = doc.get_element_by_id("table").unwrap();
        let groups: Vec<_> = doc
            .children(table_element)
            .iter()
            .filter_map(|&child| doc.element_name(child))
            .collect();
        assert_eq!(groups, ["caption", "thead", "tfoot", "tbody"]);
    }
}

#[test]
fn only_the_first_css_header_and_footer_are_reordered() {
    let doc = parse(
        r#"<div class="table">
            <div class="body"><div class="row" id="body-first"><span>B1</span></div></div>
            <div class="foot"><div class="row" id="foot-first"><span>F1</span></div></div>
            <div class="head"><div class="row" id="head-first"><span>H1</span></div></div>
            <div class="head"><div class="row" id="head-second"><span>H2</span></div></div>
            <div class="foot"><div class="row" id="foot-second"><span>F2</span></div></div>
            <div class="body"><div class="row" id="body-second"><span>B2</span></div></div>
        </div>"#,
    );
    let css = ".table { display: table } .row { display: table-row } span { display: table-cell }
        .body { display: table-row-group } .head { display: table-header-group }
        .foot { display: table-footer-group }";
    let table = build_and_layout(&doc, css, 800.0, &MockMetrics);
    let ordered = [
        "head-first",
        "body-first",
        "head-second",
        "foot-second",
        "body-second",
        "foot-first",
    ];
    for pair in ordered.windows(2) {
        let first = element_box(&doc, &table.root, pair[0]);
        let second = element_box(&doc, &table.root, pair[1]);
        assert!(first.y < second.y, "{} should precede {}", pair[0], pair[1]);
    }
}
